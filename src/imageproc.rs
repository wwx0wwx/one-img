//! 图片处理与文件存储：压缩/转码（processImageWithConfig）、TIFF 预览、ffprobe、独占落盘。

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::error::ApiError;
use crate::formats::normalize_extension;
use crate::sniff::MAX_INPUT_PIXELS;

const MAX_DECODE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;
const MAX_DECODE_DIM: u32 = 32_768;
const MAGICK_TIMEOUT_SECS: u64 = 20;

// ---------- 文件存储（原子暂存写 + sync_data + O_EXCL 原子发布）----------

/// 暂存上传文件句柄：落盘到同分区 `uploads/.tmp.<filename>.<rand>`，
/// 在 `publish()` 原子发布前若提前 Drop（例如任务取消、ffprobe 失败或异常中断），
/// 自动清理暂存文件，避免在 `uploads/` 留下半截损坏的最终文件。
pub struct StagedUploadFile {
    tmp_path: PathBuf,
    final_path: PathBuf,
    published: bool,
}

impl StagedUploadFile {
    pub fn path(&self) -> &Path {
        &self.tmp_path
    }

    /// 原子发布到最终路径 `uploads/<filename>`（保持不覆盖已有文件的 O_EXCL 语义）。
    pub fn publish(mut self) -> Result<PathBuf, ApiError> {
        let link_res = std::fs::hard_link(&self.tmp_path, &self.final_path);
        match link_res {
            Ok(()) => {
                let _ = std::fs::remove_file(&self.tmp_path);
                self.published = true;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(ApiError::internal(format!(
                    "文件已存在: {}",
                    self.final_path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default()
                )));
            }
            Err(_) => {
                // 极少数不支持硬链接的文件系统回退：检查不存在后 rename
                if self.final_path.exists() {
                    return Err(ApiError::internal(format!(
                        "文件已存在: {}",
                        self.final_path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default()
                    )));
                }
                std::fs::rename(&self.tmp_path, &self.final_path)
                    .map_err(|e| ApiError::internal(format!("发布上传文件失败: {}", e)))?;
                self.published = true;
            }
        }
        if let Some(dir) = self.final_path.parent() {
            if let Ok(d) = std::fs::File::open(dir) {
                let _ = d.sync_all();
            }
        }
        Ok(self.final_path.clone())
    }
}

impl Drop for StagedUploadFile {
    fn drop(&mut self) {
        if !self.published {
            let _ = std::fs::remove_file(&self.tmp_path);
        }
    }
}

/// 将完整上传内容写入同分区暂存文件并 `sync_data()`，不提前暴露最终文件名。
pub fn stage_uploaded_file(
    buffer: &[u8],
    filename: &str,
    uploads_dir: &Path,
) -> Result<StagedUploadFile, ApiError> {
    let final_path = uploads_dir.join(filename);
    if final_path.exists() {
        return Err(ApiError::internal(format!("文件已存在: {}", filename)));
    }
    let tmp_name = format!(".tmp.{}.{}", filename, crate::utils::uuid_v4());
    let tmp_path = uploads_dir.join(tmp_name);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|e| ApiError::internal(format!("保存文件失败: {}", e)))?;
    use std::io::Write;
    if let Err(e) = f.write_all(buffer).and_then(|_| f.sync_data()) {
        drop(f);
        let _ = std::fs::remove_file(&tmp_path);
        return Err(ApiError::internal(format!("保存文件失败: {}", e)));
    }
    Ok(StagedUploadFile {
        tmp_path,
        final_path,
        published: false,
    })
}

/// 清理 `uploads/` 下残留的 `.tmp.*` 暂存文件；`min_age_ms == 0` 表示启动时全量清理。
pub fn cleanup_upload_staging(uploads_dir: &Path, min_age_ms: i64) -> usize {
    let entries = match std::fs::read_dir(uploads_dir) {
        Ok(it) => it,
        Err(_) => return 0,
    };
    let now_ms = crate::state::js_now() as i64;
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with(".tmp.") {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if min_age_ms > 0 {
            let mtime_ms = std::fs::metadata(&path)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            if now_ms.saturating_sub(mtime_ms) <= min_age_ms {
                continue;
            }
        }
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[allow(dead_code)]
pub fn save_uploaded_file(
    buffer: &[u8],
    filename: &str,
    uploads_dir: &Path,
) -> Result<PathBuf, ApiError> {
    stage_uploaded_file(buffer, filename, uploads_dir)?.publish()
}

pub fn delete_media_file(filename: &str, uploads_dir: &Path, cache_dir: &Path) -> bool {
    let preview = cache_dir.join(format!("{}.preview.png", filename));
    if preview.exists() {
        let _ = std::fs::remove_file(&preview);
    }
    let filepath = uploads_dir.join(filename);
    if filepath.exists() {
        match std::fs::remove_file(&filepath) {
            Ok(()) => true,
            Err(e) => {
                crate::log_error!("[Media] 删除文件失败 {}: {}", filename, e);
                false
            }
        }
    } else {
        false
    }
}

pub fn preview_cache_path(filename: &str, cache_dir: &Path) -> PathBuf {
    cache_dir.join(format!("{}.preview.png", filename))
}

// ---------- 元数据 ----------

/// getImageMetadata：宽高；解析失败 → 0x0。
pub fn get_image_metadata(buffer: &[u8]) -> (u32, u32) {
    let (w, h, _) = crate::sniff::image_metadata(buffer);
    (w, h)
}

/// probeVideo：ffprobe（协议/格式白名单、5s 超时）→ {width, height, duration}。
pub async fn probe_video(filepath: &Path) -> (u32, u32, f64) {
    let path_str = filepath.to_string_lossy().to_string();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                "mov,matroska,webm,mp4,m4a,3gp,3g2,mj2",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=width,height:format=duration",
                "-of",
                "json",
                &path_str,
            ])
            .output(),
    )
    .await;
    let output = match result {
        Ok(Ok(out)) if out.status.success() => out,
        _ => return (0, 0, 0.0),
    };
    let parsed: serde_json::Value = match serde_json::from_slice(&output.stdout) {
        Ok(v) => v,
        Err(_) => return (0, 0, 0.0),
    };
    let stream = parsed
        .get("streams")
        .and_then(|s| s.as_array())
        .and_then(|a| a.first())
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let width = stream.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let height = stream.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let duration = parsed
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
        })
        .unwrap_or(0.0);
    (width, height, duration)
}

// ---------- 多帧/多页检测（对应 sharp pages > 1；不确定时保守跳过压缩）----------

/// PNG 是否多帧（APNG：acTL chunk）——防整数溢出。
fn png_is_animated(buffer: &[u8]) -> bool {
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if buffer.len() < 8 || buffer[..8] != PNG_SIG {
        return false;
    }
    let mut pos = 8usize;
    while let Some(header_end) = pos.checked_add(8) {
        if header_end > buffer.len() {
            break;
        }
        let len = u32::from_be_bytes([
            buffer[pos],
            buffer[pos + 1],
            buffer[pos + 2],
            buffer[pos + 3],
        ]) as usize;
        let ctype = &buffer[pos + 4..pos + 8];
        if ctype == b"acTL" {
            return true;
        }
        if ctype == b"IDAT" {
            return false; // acTL 必须先于 IDAT
        }
        match pos.checked_add(12).and_then(|p| p.checked_add(len)) {
            Some(next) if next <= buffer.len() => pos = next,
            _ => return true, // 截断/畸形 PNG，保守跳过重编码
        }
    }
    false
}

/// WebP 是否为动画（VP8X 动画标志位 0x02 或 ANIM / ANMF 块；畸形头保守返回 true）。
fn webp_is_animated(buffer: &[u8]) -> bool {
    if buffer.len() < 12 || &buffer[0..4] != b"RIFF" || &buffer[8..12] != b"WEBP" {
        return true;
    }
    let mut pos = 12usize;
    while let Some(header_end) = pos.checked_add(8) {
        if header_end > buffer.len() {
            break;
        }
        let fourcc = &buffer[pos..pos + 4];
        let size = u32::from_le_bytes([
            buffer[pos + 4],
            buffer[pos + 5],
            buffer[pos + 6],
            buffer[pos + 7],
        ]) as usize;
        let data_start = header_end;
        let Some(data_end) = data_start.checked_add(size) else {
            return true;
        };
        if data_end > buffer.len() {
            return true;
        }
        if fourcc == b"ANIM" || fourcc == b"ANMF" {
            return true;
        }
        if fourcc == b"VP8X" {
            if size < 10 {
                return true;
            }
            // VP8X flags bit 1 (0x02) = Animation
            if (buffer[data_start] & 0x02) != 0 {
                return true;
            }
        }
        // RIFF 块长度按偶数字节对齐
        let padded = size + (size & 1);
        match data_start.checked_add(padded) {
            Some(next) => pos = next,
            None => return true,
        }
    }
    false
}

/// TIFF 是否为多页或无法确认页数（支持经典 TIFF 0x2A 与 BigTIFF 0x2B；无法解析保守返回 true）。
fn tiff_is_multipage_or_uncertain(buffer: &[u8]) -> bool {
    if buffer.len() < 8 {
        return true;
    }
    let little = match &buffer[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return true,
    };
    let read_u16 = |off: usize| -> Option<u16> {
        let end = off.checked_add(2)?;
        if end > buffer.len() {
            return None;
        }
        Some(if little {
            u16::from_le_bytes([buffer[off], buffer[off + 1]])
        } else {
            u16::from_be_bytes([buffer[off], buffer[off + 1]])
        })
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let end = off.checked_add(4)?;
        if end > buffer.len() {
            return None;
        }
        Some(if little {
            u32::from_le_bytes([
                buffer[off],
                buffer[off + 1],
                buffer[off + 2],
                buffer[off + 3],
            ])
        } else {
            u32::from_be_bytes([
                buffer[off],
                buffer[off + 1],
                buffer[off + 2],
                buffer[off + 3],
            ])
        })
    };
    let read_u64 = |off: usize| -> Option<u64> {
        let end = off.checked_add(8)?;
        if end > buffer.len() {
            return None;
        }
        let mut arr = [0u8; 8];
        arr.copy_from_slice(&buffer[off..end]);
        Some(if little {
            u64::from_le_bytes(arr)
        } else {
            u64::from_be_bytes(arr)
        })
    };

    let magic = match read_u16(2) {
        Some(m) => m,
        None => return true,
    };
    if magic == 0x002a {
        let Some(ifd0) = read_u32(4).map(|v| v as usize) else {
            return true;
        };
        if ifd0 == 0 {
            return true;
        }
        let Some(entry_count) = read_u16(ifd0).map(|v| v as usize) else {
            return true;
        };
        let Some(next_ifd_pos) = ifd0.checked_add(2).and_then(|p| {
            entry_count
                .checked_mul(12)
                .and_then(|bytes| p.checked_add(bytes))
        }) else {
            return true;
        };
        let Some(next_ifd) = read_u32(next_ifd_pos) else {
            return true;
        };
        next_ifd != 0
    } else if magic == 0x002b {
        // BigTIFF: offset byte size(2)=8, zero(2)=0, first IFD offset(8)
        if buffer.len() < 16 || read_u16(4) != Some(8) || read_u16(6) != Some(0) {
            return true;
        }
        let Some(ifd0_u64) = read_u64(8) else {
            return true;
        };
        let Ok(ifd0) = usize::try_from(ifd0_u64) else {
            return true;
        };
        if ifd0 == 0 {
            return true;
        }
        let Some(entry_count_u64) = read_u64(ifd0) else {
            return true;
        };
        let Ok(entry_count) = usize::try_from(entry_count_u64) else {
            return true;
        };
        let Some(next_ifd_pos) = ifd0.checked_add(8).and_then(|p| {
            entry_count
                .checked_mul(20)
                .and_then(|bytes| p.checked_add(bytes))
        }) else {
            return true;
        };
        let Some(next_ifd) = read_u64(next_ifd_pos) else {
            return true;
        };
        next_ifd != 0
    } else {
        true
    }
}

/// AVIF 是否为图像序列（avis / msf1 品牌；畸形头保守返回 true）。
fn avif_is_animated_or_uncertain(buffer: &[u8]) -> bool {
    if buffer.len() < 16 || &buffer[4..8] != b"ftyp" {
        return true;
    }
    let box_size = u32::from_be_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;
    if box_size < 16 || box_size > buffer.len() {
        return true;
    }
    let major = &buffer[8..12];
    if major == b"avis" || major == b"msf1" {
        return true;
    }
    let mut pos = 16usize;
    while pos + 4 <= box_size {
        let compat = &buffer[pos..pos + 4];
        if compat == b"avis" || compat == b"msf1" {
            return true;
        }
        pos += 4;
    }
    false
}

fn is_multiframe_or_uncertain(buffer: &[u8], format: &str) -> bool {
    match format {
        "png" => png_is_animated(buffer),
        "webp" => webp_is_animated(buffer),
        "tiff" => tiff_is_multipage_or_uncertain(buffer),
        "avif" => avif_is_animated_or_uncertain(buffer),
        _ => false,
    }
}

// ---------- EXIF 方向解析与像素归一（支持 1-8 全部旋转与镜像）----------

/// 从 TIFF 头（II/MM）的 IFD0 读取 EXIF Orientation 标签 (0x0112)，返回 1..=8。
fn parse_tiff_exif_orientation(tiff: &[u8]) -> Option<u16> {
    if tiff.len() < 8 {
        return None;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let read_u16 = |off: usize| -> Option<u16> {
        let b = tiff.get(off..off + 2)?;
        Some(if le {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        })
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let b = tiff.get(off..off + 4)?;
        Some(if le {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        })
    };
    if read_u16(2)? != 42 {
        return None;
    }
    let ifd0 = read_u32(4)? as usize;
    let count = read_u16(ifd0)? as usize;
    let mut pos = ifd0.checked_add(2)?;
    for _ in 0..count.min(256) {
        if pos.checked_add(12)? > tiff.len() {
            break;
        }
        let tag = read_u16(pos)?;
        let field_type = read_u16(pos + 2)?;
        let value_count = read_u32(pos + 4)?;
        if tag == 0x0112 && field_type == 3 && value_count >= 1 {
            let orient = read_u16(pos + 8)?;
            if (1..=8).contains(&orient) {
                return Some(orient);
            }
            return None;
        }
        pos += 12;
    }
    None
}

/// 从 JPEG (APP1 Exif)、TIFF、WebP (EXIF chunk) 或 PNG (eXIf chunk) 解析 EXIF 方向 1..=8。
pub fn read_exif_orientation(buffer: &[u8]) -> Option<u16> {
    // JPEG: SOI (FF D8) 后扫描标记直到 SOS (FF DA) / EOI (FF D9)
    if buffer.len() >= 4 && buffer[0] == 0xFF && buffer[1] == 0xD8 {
        let mut pos = 2usize;
        while pos + 4 <= buffer.len() {
            while pos < buffer.len() && buffer[pos] != 0xFF {
                pos += 1;
            }
            while pos < buffer.len() && buffer[pos] == 0xFF {
                pos += 1;
            }
            if pos >= buffer.len() {
                break;
            }
            let marker = buffer[pos];
            pos += 1;
            if marker == 0xDA || marker == 0xD9 {
                break;
            }
            if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
                continue;
            }
            if pos + 2 > buffer.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([buffer[pos], buffer[pos + 1]]) as usize;
            if seg_len < 2 || pos + seg_len > buffer.len() {
                break;
            }
            if marker == 0xE1 {
                let payload = &buffer[pos + 2..pos + seg_len];
                if payload.starts_with(b"Exif\0\0") {
                    if let Some(o) = parse_tiff_exif_orientation(&payload[6..]) {
                        return Some(o);
                    }
                }
            }
            pos += seg_len;
        }
        return None;
    }

    // Raw TIFF
    if buffer.len() >= 8 && (&buffer[0..2] == b"II" || &buffer[0..2] == b"MM") {
        return parse_tiff_exif_orientation(buffer);
    }

    // WebP RIFF EXIF chunk
    if buffer.len() >= 12 && &buffer[0..4] == b"RIFF" && &buffer[8..12] == b"WEBP" {
        let mut pos = 12usize;
        while let Some(hdr_end) = pos.checked_add(8) {
            if hdr_end > buffer.len() {
                break;
            }
            let fourcc = &buffer[pos..pos + 4];
            let sz = u32::from_le_bytes([
                buffer[pos + 4],
                buffer[pos + 5],
                buffer[pos + 6],
                buffer[pos + 7],
            ]) as usize;
            let data_end = match hdr_end.checked_add(sz) {
                Some(e) if e <= buffer.len() => e,
                _ => break,
            };
            if fourcc == b"EXIF" {
                let payload = &buffer[hdr_end..data_end];
                let tiff = payload.strip_prefix(b"Exif\0\0").unwrap_or(payload);
                if let Some(o) = parse_tiff_exif_orientation(tiff) {
                    return Some(o);
                }
            }
            let padded = sz.saturating_add(sz & 1);
            pos = match hdr_end.checked_add(padded) {
                Some(next) => next,
                None => break,
            };
        }
        return None;
    }

    // PNG eXIf chunk
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if buffer.len() >= 8 && buffer[..8] == PNG_SIG {
        let mut pos = 8usize;
        while let Some(hdr_end) = pos.checked_add(8) {
            if hdr_end > buffer.len() {
                break;
            }
            let len = u32::from_be_bytes([
                buffer[pos],
                buffer[pos + 1],
                buffer[pos + 2],
                buffer[pos + 3],
            ]) as usize;
            let ctype = &buffer[pos + 4..pos + 8];
            let next = match pos.checked_add(12).and_then(|p| p.checked_add(len)) {
                Some(n) if n <= buffer.len() => n,
                _ => break,
            };
            if ctype == b"eXIf" {
                if let Some(o) = parse_tiff_exif_orientation(&buffer[hdr_end..hdr_end + len]) {
                    return Some(o);
                }
            }
            pos = next;
        }
    }
    None
}

/// 按 EXIF 2.32 方向码 (1..=8) 对像素做旋转/镜像归一，归一后方向等价于 1 (TopLeft)。
pub fn apply_exif_orientation(img: image::DynamicImage, orientation: u16) -> image::DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

// ---------- 安全解码（前置尺寸与内存上限，防解压炸弹 OOM）----------

fn strict_decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIM);
    limits.max_image_height = Some(MAX_DECODE_DIM);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    limits
}

fn validate_dimensions(w: u32, h: u32) -> Result<(), ApiError> {
    if w == 0 || h == 0 || (w as u64).saturating_mul(h as u64) > MAX_INPUT_PIXELS {
        return Err(ApiError::internal("图片尺寸超出限制"));
    }
    Ok(())
}

fn decode_image(buffer: &[u8]) -> Result<image::DynamicImage, ApiError> {
    // 1. 解码前先检查头部宽高，拦截解压炸弹
    let dim_reader = image::ImageReader::new(Cursor::new(buffer))
        .with_guessed_format()
        .map_err(|_| ApiError::internal("图片解码失败"))?;
    let (w, h) = dim_reader
        .into_dimensions()
        .map_err(|_| ApiError::internal("图片解码失败"))?;
    validate_dimensions(w, h)?;

    // 2. 配置像素/内存硬上限后再正式解码，并按 EXIF 方向归一像素
    let mut reader = image::ImageReader::new(Cursor::new(buffer))
        .with_guessed_format()
        .map_err(|_| ApiError::internal("图片解码失败"))?;
    reader.limits(strict_decode_limits());
    let mut img = reader
        .decode()
        .map_err(|_| ApiError::internal("图片解码失败"))?;
    validate_dimensions(img.width(), img.height())?;
    if let Some(orient) = read_exif_orientation(buffer) {
        if orient != 1 {
            img = apply_exif_orientation(img, orient);
        }
    }
    Ok(img)
}

fn encode_to_format(
    img: &image::DynamicImage,
    format: &str,
    quality: u8,
) -> Result<Vec<u8>, ApiError> {
    let q = quality.clamp(1, 100);
    let mut out = Vec::new();
    match format {
        "jpg" => {
            // 显式透传 quality；JPEG 不支持透明通道，先转 RGB8
            let rgb = img.to_rgb8();
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q);
            encoder
                .encode_image(&rgb)
                .map_err(|e| ApiError::internal(format!("JPEG 编码失败: {}", e)))?;
        }
        "png" => {
            img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
                .map_err(|e| ApiError::internal(format!("PNG 编码失败: {}", e)))?;
        }
        "webp" => {
            // image crate 仅支持无损 VP8L，此处仅作为 convert 不可用时的兜底
            img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::WebP)
                .map_err(|e| ApiError::internal(format!("WebP 编码失败: {}", e)))?;
        }
        "avif" => {
            let mut cursor = Cursor::new(&mut out);
            let encoder =
                image::codecs::avif::AvifEncoder::new_with_speed_quality(&mut cursor, 6, q);
            img.write_with_encoder(encoder)
                .map_err(|e| ApiError::internal(format!("AVIF 编码失败: {}", e)))?;
        }
        "tiff" => {
            img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Tiff)
                .map_err(|e| ApiError::internal(format!("TIFF 编码失败: {}", e)))?;
        }
        "gif" => {
            img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Gif)
                .map_err(|e| ApiError::internal(format!("GIF 编码失败: {}", e)))?;
        }
        "bmp" => {
            img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Bmp)
                .map_err(|e| ApiError::internal(format!("BMP 编码失败: {}", e)))?;
        }
        "svg" => {
            return Err(ApiError::internal("SVG 不参与压缩转码"));
        }
        _ => return Err(ApiError::internal("不支持的转码格式")),
    }
    Ok(out)
}

/// 带硬超时与 ImageMagick 资源上限的子进程执行，避免恶意输入耗尽内存或挂死。
fn run_magick_with_timeout(args: &[String], timeout_secs: u64) -> Result<Vec<u8>, std::io::Error> {
    let mut cmd = std::process::Command::new("convert");
    cmd.args([
        "-limit",
        "memory",
        "256MiB",
        "-limit",
        "map",
        "512MiB",
        "-limit",
        "area",
        "256MiB",
        "-limit",
        "time",
        &timeout_secs.to_string(),
    ]);
    cmd.args(args);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    let stdout_handle = child.stdout.take();
    let stderr_handle = child.stderr.take();

    // 在独立线程读取 stdout/stderr，防止管道写满导致子进程阻塞死锁
    let out_thread = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout_handle {
            use std::io::Read as _;
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr_handle {
            use std::io::Read as _;
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let status = loop {
        match child.try_wait()? {
            Some(st) => break st,
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "ImageMagick 处理超时",
                    ));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };

    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    if !status.success() || stdout.is_empty() {
        let msg = String::from_utf8_lossy(&stderr);
        return Err(std::io::Error::other(format!(
            "convert 失败: {}",
            msg.trim()
        )));
    }
    Ok(stdout)
}

fn magick_format_prefix(ext: &str) -> &'static str {
    match ext {
        "jpg" | "jpeg" => "jpeg",
        "png" | "apng" => "png",
        "webp" => "webp",
        "tiff" | "tif" => "tiff",
        "avif" => "avif",
        "gif" => "gif",
        "bmp" => "bmp",
        _ => "",
    }
}

/// 经 ImageMagick（libwebp / libtiff / libheif）按质量参数重编码单帧图像。
fn magick_reencode(
    buffer: &[u8],
    source_ext: &str,
    target: &str,
    quality: u8,
) -> Result<Vec<u8>, std::io::Error> {
    use std::io::Write as _;
    let q = quality.clamp(1, 100);
    let input = std::env::temp_dir().join(format!(
        "oneimg-rs-{}.{}",
        crate::utils::uuid_v4(),
        source_ext
    ));
    struct TmpCleanup(PathBuf);
    impl Drop for TmpCleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = TmpCleanup(input.clone());
    let mut f = std::fs::File::create(&input)?;
    f.write_all(buffer)?;
    drop(f);

    let in_prefix = magick_format_prefix(source_ext);
    let input_spec = if in_prefix.is_empty() {
        format!("{}[0]", input.display())
    } else {
        format!("{}:{}[0]", in_prefix, input.display())
    };
    let out_prefix = magick_format_prefix(target);
    let output_spec = format!(
        "{}:-",
        if out_prefix.is_empty() {
            target
        } else {
            out_prefix
        }
    );

    let mut args = vec![
        input_spec,
        "-auto-orient".to_string(),
        "-strip".to_string(),
        "-quality".to_string(),
        q.to_string(),
    ];
    if target == "webp" {
        // 显式使用有损 WebP，避免无损 VP8L 导致照片体积膨胀数倍
        args.push("-define".to_string());
        args.push("webp:lossless=false".to_string());
        args.push("-define".to_string());
        args.push("webp:method=4".to_string());
    }
    args.push(output_spec);
    run_magick_with_timeout(&args, MAGICK_TIMEOUT_SECS)
}

/// processImageWithConfig：enableCompression 时按 convertTo 转码（webp/png/原格式）。
/// 所有多帧/多页或页数不确定的图像均原样保留，避免丢帧丢页。
pub fn process_image_with_config(
    buffer: &[u8],
    file_ext: &str,
    config: &serde_json::Value,
) -> Result<(Vec<u8>, String, bool), ApiError> {
    let final_format = normalize_extension(file_ext);
    let mut processed = buffer.to_vec();
    let mut out_format = final_format.clone();
    let mut is_webp = false;

    let enable_compression = config
        .get("enableCompression")
        .map(|v| v == &serde_json::Value::Bool(true))
        .unwrap_or(false);
    let convertible = ["jpg", "png", "webp", "avif", "tiff"].contains(&final_format.as_str());
    let single_page = !is_multiframe_or_uncertain(buffer, &final_format);

    let quality = config
        .get("compressionQuality")
        .or_else(|| config.get("webpQuality"))
        .and_then(|v| v.as_f64())
        .unwrap_or(80.0)
        .round()
        .clamp(1.0, 100.0) as u8;

    if enable_compression && convertible && single_page {
        let convert_to_webp = config
            .get("convertToWebp")
            .map(|v| v == &serde_json::Value::Bool(true))
            .unwrap_or(false)
            || config
                .get("compressToWebp")
                .map(|v| v == &serde_json::Value::Bool(true))
                .unwrap_or(false);
        let convert_to_png = config
            .get("convertToPng")
            .map(|v| v == &serde_json::Value::Bool(true))
            .unwrap_or(false);

        let target = if convert_to_webp {
            out_format = "webp".to_string();
            is_webp = true;
            "webp"
        } else if convert_to_png {
            out_format = "png".to_string();
            "png"
        } else {
            final_format.as_str()
        };

        // 先前置尺寸校验（防解压炸弹进入外部 convert 或内存解码器）
        let (w, h, _) = crate::sniff::image_metadata(buffer);
        if w > 0 && h > 0 {
            validate_dimensions(w, h)?;
        }

        let encoded = if target == "webp" {
            // WebP 有损编码优先经 ImageMagick (libwebp)，仅在系统缺少 convert 时回退到 image crate
            match magick_reencode(buffer, &final_format, "webp", quality) {
                Ok(out) => out,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    crate::log_warn!("[ImageProc] 未检测到 convert，WebP 编码回退到无损内置编码器");
                    let img = decode_image(buffer)?;
                    encode_to_format(&img, "webp", quality)?
                }
                Err(e) => {
                    return Err(ApiError::internal(format!("WebP 编码失败: {}", e)));
                }
            }
        } else {
            match decode_image(buffer) {
                Ok(img) => encode_to_format(&img, target, quality)?,
                // image crate 解码不了的变体（部分 TIFF/AVIF）经 ImageMagick 重编码
                Err(e) if e.message == "图片尺寸超出限制" => return Err(e),
                Err(_) => magick_reencode(buffer, &final_format, target, quality)
                    .map_err(|e| ApiError::internal(format!("图片处理失败: {}", e)))?,
            }
        };

        // 同格式仅压缩场景（未切换格式）：若产物反而比原图更大，保留原文件避免膨胀
        if target == final_format && encoded.len() >= buffer.len() {
            processed = buffer.to_vec();
        } else {
            processed = encoded;
        }
    }

    Ok((processed, out_format, is_webp))
}

/// TIFF 预览：宽 2048 PNG（withoutEnlargement），解码前先校验尺寸与内存上限。
pub fn build_tiff_preview(source: &Path) -> Result<Vec<u8>, ApiError> {
    let dim_reader = image::ImageReader::open(source)
        .map_err(|_| ApiError::not_found("媒体文件不存在"))?
        .with_guessed_format()
        .map_err(|_| ApiError::internal("图片读取失败"))?;
    let (w, h) = dim_reader
        .into_dimensions()
        .map_err(|_| ApiError::internal("TIFF 解码失败"))?;
    validate_dimensions(w, h)?;

    let mut reader = image::ImageReader::open(source)
        .map_err(|_| ApiError::not_found("媒体文件不存在"))?
        .with_guessed_format()
        .map_err(|_| ApiError::internal("图片读取失败"))?;
    reader.limits(strict_decode_limits());
    let mut img = reader
        .decode()
        .map_err(|_| ApiError::internal("TIFF 解码失败"))?;
    validate_dimensions(img.width(), img.height())?;
    if let Ok(raw) = std::fs::read(source) {
        if let Some(orient) = read_exif_orientation(&raw) {
            if orient != 1 {
                img = apply_exif_orientation(img, orient);
            }
        }
    }

    let resized = if img.width() > 2048 {
        let ratio = 2048.0 / img.width() as f64;
        let new_h = ((img.height() as f64 * ratio).round() as u32).max(1);
        img.resize_exact(2048, new_h, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let mut out = Vec::new();
    resized
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|e| ApiError::internal(format!("PNG 编码失败: {}", e)))?;
    Ok(out)
}

/// build_tiff_preview 的 ImageMagick 回退：image crate 解码失败的变体（1-bit/palette）。
/// 显式限定仅取第 0 页 `[0]` 与资源上限，防止多页 TIFF 拼接出非法 PNG 或 OOM。
pub fn build_tiff_preview_via_magick(source: &Path) -> Result<Vec<u8>, ApiError> {
    // 若能从头部读出像素数且超限，拒绝启动子进程
    if let Ok(head) = std::fs::read(source) {
        if let Some((w, h)) = crate::sniff::tiff_ifd_dimensions(&head) {
            validate_dimensions(w, h)?;
        }
    }
    let args = vec![
        format!("tiff:{}[0]", source.display()),
        "-auto-orient".to_string(),
        "-resize".to_string(),
        "2048x>".to_string(),
        "png:-".to_string(),
    ];
    run_magick_with_timeout(&args, MAGICK_TIMEOUT_SECS)
        .map_err(|e| ApiError::internal(format!("预览生成失败: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::new(w, h);
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn make_noisy_png(w: u32, h: u32) -> Vec<u8> {
        let mut img = image::RgbImage::new(w, h);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let r = ((x * 37 + y * 17) ^ (x * y)) as u8;
            let g = ((x * 13 + y * 53) ^ (x + y * 3)) as u8;
            let b = ((x * 71 + y * 29) ^ (x * 5 + y)) as u8;
            *px = image::Rgb([r, g, b]);
        }
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn test_process_png_noop() {
        let png = make_png(4, 4);
        let config = serde_json::json!({ "enableCompression": false });
        let (out, fmt, is_webp) = process_image_with_config(&png, "png", &config).unwrap();
        assert_eq!(fmt, "png");
        assert!(!is_webp);
        assert_eq!(out, png, "未启用压缩时原样返回");
    }

    #[test]
    fn test_process_png_to_webp_quality_effective() {
        let png = make_noisy_png(128, 96);
        let cfg_low = serde_json::json!({ "enableCompression": true, "convertToWebp": true, "compressionQuality": 25 });
        let cfg_high = serde_json::json!({ "enableCompression": true, "convertToWebp": true, "compressionQuality": 95 });
        let (out_low, fmt_low, is_webp_low) =
            process_image_with_config(&png, "png", &cfg_low).unwrap();
        let (out_high, fmt_high, is_webp_high) =
            process_image_with_config(&png, "png", &cfg_high).unwrap();
        assert_eq!((fmt_low.as_str(), is_webp_low), ("webp", true));
        assert_eq!((fmt_high.as_str(), is_webp_high), ("webp", true));
        assert_ne!(out_low, out_high, "WebP quality 25 与 95 应产生不同产物");
        assert!(
            out_low.len() < out_high.len(),
            "低质量 WebP 应更小: {} vs {}",
            out_low.len(),
            out_high.len()
        );
        let (w, h, f) = crate::sniff::image_metadata(&out_low);
        assert_eq!((w, h, f.as_str()), (128, 96, "webp"));
    }

    #[test]
    fn test_process_jpeg_quality_effective() {
        let png = make_noisy_png(128, 96);
        let img = image::load_from_memory(&png).unwrap();
        let mut src_jpg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut src_jpg, 98)
            .encode_image(&img.to_rgb8())
            .unwrap();

        let cfg_low = serde_json::json!({ "enableCompression": true, "compressionQuality": 25 });
        let cfg_high = serde_json::json!({ "enableCompression": true, "compressionQuality": 95 });
        let (out_low, fmt_low, _) = process_image_with_config(&src_jpg, "jpg", &cfg_low).unwrap();
        let (out_high, fmt_high, _) =
            process_image_with_config(&src_jpg, "jpg", &cfg_high).unwrap();
        assert_eq!(fmt_low, "jpg");
        assert_eq!(fmt_high, "jpg");
        assert_ne!(out_low, out_high, "JPEG quality 25 与 95 应产生不同产物");
        assert!(
            out_low.len() < out_high.len(),
            "低质量 JPEG 应更小: {} vs {}",
            out_low.len(),
            out_high.len()
        );
    }

    #[test]
    fn test_process_gif_skipped() {
        let mut gif = Vec::new();
        let img = image::RgbImage::new(3, 3);
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut gif), image::ImageFormat::Gif)
            .unwrap();
        let config = serde_json::json!({ "enableCompression": true, "convertToWebp": true });
        let (out, fmt, is_webp) = process_image_with_config(&gif, "gif", &config).unwrap();
        assert_eq!(fmt, "gif");
        assert!(!is_webp);
        assert_eq!(out, gif, "gif 不在可转码列表");
    }

    #[test]
    fn test_png_is_animated() {
        let png = make_png(3, 3);
        assert!(!png_is_animated(&png));
    }

    #[test]
    fn test_webp_and_tiff_multiframe_detection() {
        // 构造带 VP8X anim 位 (0x02) 的 WebP 头
        let mut anim_webp = Vec::new();
        anim_webp.extend_from_slice(b"RIFF");
        anim_webp.extend_from_slice(&22u32.to_le_bytes());
        anim_webp.extend_from_slice(b"WEBP");
        anim_webp.extend_from_slice(b"VP8X");
        anim_webp.extend_from_slice(&10u32.to_le_bytes());
        anim_webp.extend_from_slice(&[0x02, 0, 0, 0, 1, 0, 0, 1, 0, 0]);
        assert!(webp_is_animated(&anim_webp));

        // 静态 VP8X（anim 位为 0）
        let mut static_webp = anim_webp.clone();
        static_webp[20] = 0x00;
        assert!(!webp_is_animated(&static_webp));

        // 2 页经典 TIFF（IFD0 的 next_ifd_offset 非 0）
        let mut tiff2 = Vec::new();
        tiff2.extend_from_slice(b"II");
        tiff2.extend_from_slice(&42u16.to_le_bytes());
        tiff2.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset = 8
        tiff2.extend_from_slice(&0u16.to_le_bytes()); // 0 entries
        tiff2.extend_from_slice(&14u32.to_le_bytes()); // next IFD offset = 14 (non-zero -> multipage)
        assert!(tiff_is_multipage_or_uncertain(&tiff2));

        // 单页经典 TIFF（next_ifd_offset = 0）
        let mut tiff1 = tiff2.clone();
        tiff1[10..14].copy_from_slice(&0u32.to_le_bytes());
        assert!(!tiff_is_multipage_or_uncertain(&tiff1));

        // 开启转 PNG 时，多帧 WebP 与多页 TIFF 必须原样保留
        let cfg_png = serde_json::json!({ "enableCompression": true, "convertToPng": true, "compressionQuality": 80 });
        let (out_w, fmt_w, _) = process_image_with_config(&anim_webp, "webp", &cfg_png).unwrap();
        assert_eq!(fmt_w, "webp");
        assert_eq!(out_w, anim_webp);
        let (out_t, fmt_t, _) = process_image_with_config(&tiff2, "tiff", &cfg_png).unwrap();
        assert_eq!(fmt_t, "tiff");
        assert_eq!(out_t, tiff2);
    }

    #[test]
    fn test_decompression_bomb_rejected_before_decode() {
        // 构造一个带合法 IHDR CRC-32 且声称 20000x20000 (400M 像素 > 64M 上限) 的 PNG
        fn png_crc32(data: &[u8]) -> u32 {
            let mut crc: u32 = 0xffff_ffff;
            for &b in data {
                crc ^= b as u32;
                for _ in 0..8 {
                    crc = if (crc & 1) != 0 {
                        (crc >> 1) ^ 0xedb8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        let mut png = make_png(2, 2);
        // IHDR: bytes 8..12 len=13, 12..16 "IHDR", 16..20 width, 20..24 height, 24..29 fields, 29..33 CRC
        png[16..20].copy_from_slice(&20000u32.to_be_bytes());
        png[20..24].copy_from_slice(&20000u32.to_be_bytes());
        let crc = png_crc32(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());
        let err = decode_image(&png).unwrap_err();
        assert_eq!(err.message, "图片尺寸超出限制");
    }

    #[test]
    fn test_all_eight_exif_orientations_pixels_and_dims() {
        // 标准正放 64x40 四象限图：左上红、右上绿、左下蓝、右下黄
        let mut upright = image::RgbImage::new(64, 40);
        for (x, y, px) in upright.enumerate_pixels_mut() {
            *px = match (x < 32, y < 20) {
                (true, true) => image::Rgb([240, 20, 20]),    // TL = Red
                (false, true) => image::Rgb([20, 220, 20]),   // TR = Green
                (true, false) => image::Rgb([20, 40, 240]),   // BL = Blue
                (false, false) => image::Rgb([240, 230, 20]), // BR = Yellow
            };
        }
        let upright_dyn = image::DynamicImage::ImageRgb8(upright);

        // 对给定 EXIF 方向 o，构造存储态像素（使得应用 o 后还原为 upright_dyn）
        let inverse_for_storage = |img: &image::DynamicImage, orient: u16| -> image::DynamicImage {
            match orient {
                2 => img.fliph(),
                3 => img.rotate180(),
                4 => img.flipv(),
                5 => img.rotate90().fliph(),  // 5 为自逆（transpose）
                6 => img.rotate270(),         // 6 为顺时针 90°，逆变换为逆时针 90°
                7 => img.rotate270().fliph(), // 7 为自逆（transverse）
                8 => img.rotate90(),          // 8 为逆时针 90°，逆变换为顺时针 90°
                _ => img.clone(),
            }
        };

        let inject_exif = |jpeg: &[u8], orient: u16, big_endian: bool| -> Vec<u8> {
            assert_eq!(&jpeg[0..2], &[0xFF, 0xD8]);
            let mut exif = Vec::from(&b"Exif\0\0"[..]);
            if big_endian {
                exif.extend_from_slice(b"MM");
                exif.extend_from_slice(&42u16.to_be_bytes());
                exif.extend_from_slice(&8u32.to_be_bytes());
                exif.extend_from_slice(&1u16.to_be_bytes());
                exif.extend_from_slice(&0x0112u16.to_be_bytes());
                exif.extend_from_slice(&3u16.to_be_bytes());
                exif.extend_from_slice(&1u32.to_be_bytes());
                exif.extend_from_slice(&orient.to_be_bytes());
                exif.extend_from_slice(&0u16.to_be_bytes());
                exif.extend_from_slice(&0u32.to_be_bytes());
            } else {
                exif.extend_from_slice(b"II");
                exif.extend_from_slice(&42u16.to_le_bytes());
                exif.extend_from_slice(&8u32.to_le_bytes());
                exif.extend_from_slice(&1u16.to_le_bytes());
                exif.extend_from_slice(&0x0112u16.to_le_bytes());
                exif.extend_from_slice(&3u16.to_le_bytes());
                exif.extend_from_slice(&1u32.to_le_bytes());
                exif.extend_from_slice(&orient.to_le_bytes());
                exif.extend_from_slice(&0u16.to_le_bytes());
                exif.extend_from_slice(&0u32.to_le_bytes());
            }
            let seg_len = (exif.len() + 2) as u16;
            let mut out = Vec::with_capacity(jpeg.len() + exif.len() + 4);
            out.extend_from_slice(&jpeg[0..2]);
            out.extend_from_slice(&[0xFF, 0xE1]);
            out.extend_from_slice(&seg_len.to_be_bytes());
            out.extend_from_slice(&exif);
            out.extend_from_slice(&jpeg[2..]);
            out
        };

        let check_quadrants = |bytes: &[u8], label: &str| {
            let decoded = image::ImageReader::new(Cursor::new(bytes))
                .with_guessed_format()
                .unwrap()
                .decode()
                .unwrap()
                .to_rgb8();
            assert_eq!(
                (decoded.width(), decoded.height()),
                (64, 40),
                "{} 方向归一后尺寸应为 64x40",
                label
            );
            let tl = decoded.get_pixel(10, 10).0;
            let tr = decoded.get_pixel(54, 10).0;
            let bl = decoded.get_pixel(10, 30).0;
            let br = decoded.get_pixel(54, 30).0;
            assert!(
                tl[0] > 180 && tl[1] < 80 && tl[2] < 80,
                "{} TL 应为红色: {:?}",
                label,
                tl
            );
            assert!(
                tr[1] > 160 && tr[0] < 80 && tr[2] < 80,
                "{} TR 应为绿色: {:?}",
                label,
                tr
            );
            assert!(
                bl[2] > 180 && bl[0] < 80 && bl[1] < 90,
                "{} BL 应为蓝色: {:?}",
                label,
                bl
            );
            assert!(
                br[0] > 180 && br[1] > 170 && br[2] < 80,
                "{} BR 应为黄色: {:?}",
                label,
                br
            );
        };

        for orient in 1u16..=8 {
            let stored = inverse_for_storage(&upright_dyn, orient);
            let mut raw_jpg = Vec::new();
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut raw_jpg, 99);
            enc.encode_image(&stored.to_rgb8()).unwrap();
            let jpg = inject_exif(&raw_jpg, orient, orient % 2 == 0);
            assert_eq!(read_exif_orientation(&jpg), Some(orient));

            // 1. 保持 JPEG（质量 75 保证比 q=99 更小，必走重编码分支）
            let cfg_jpg =
                serde_json::json!({ "enableCompression": true, "compressionQuality": 75 });
            let (out_j, fmt_j, _) = process_image_with_config(&jpg, "jpg", &cfg_jpg).unwrap();
            assert_eq!(fmt_j, "jpg");
            assert_eq!(
                read_exif_orientation(&out_j),
                None,
                "重编码 JPEG 不应残留旧 EXIF 方向"
            );
            check_quadrants(&out_j, &format!("orient={} jpg", orient));

            // 2. 转 PNG
            let cfg_png = serde_json::json!({ "enableCompression": true, "convertToPng": true, "compressionQuality": 80 });
            let (out_p, fmt_p, _) = process_image_with_config(&jpg, "jpg", &cfg_png).unwrap();
            assert_eq!(fmt_p, "png");
            check_quadrants(&out_p, &format!("orient={} png", orient));

            // 3. 转 WebP（经 ImageMagick -auto-orient -strip）
            let cfg_webp = serde_json::json!({ "enableCompression": true, "convertToWebp": true, "compressionQuality": 85 });
            let (out_w, fmt_w, is_webp) =
                process_image_with_config(&jpg, "jpg", &cfg_webp).unwrap();
            assert_eq!(fmt_w, "webp");
            assert!(is_webp);
            check_quadrants(&out_w, &format!("orient={} webp", orient));
        }
    }

    #[test]
    fn test_staged_upload_drop_cleans_tmp_and_publish_atomic() {
        let dir = tempfile::tempdir().unwrap();
        // 未调用 publish 即 Drop：不留下任何文件
        {
            let staged = stage_uploaded_file(b"hello-world", "dropme.png", dir.path()).unwrap();
            assert!(staged.path().exists());
            assert!(!dir.path().join("dropme.png").exists());
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

        // 正常 publish：仅留最终文件，不留 .tmp.*
        let staged = stage_uploaded_file(b"final-bytes", "ok.png", dir.path()).unwrap();
        let published = staged.publish().unwrap();
        assert_eq!(std::fs::read(&published).unwrap(), b"final-bytes");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        // cleanup_upload_staging(min_age_ms=0) 只清理 .tmp.*，不动正常文件
        std::fs::write(dir.path().join(".tmp.crash.png.123"), b"partial").unwrap();
        assert_eq!(cleanup_upload_staging(dir.path(), 0), 1);
        assert!(dir.path().join("ok.png").exists());
        assert!(!dir.path().join(".tmp.crash.png.123").exists());
    }
}
