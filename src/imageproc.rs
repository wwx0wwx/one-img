//! 图片处理与文件存储：压缩/转码（processImageWithConfig）、TIFF 预览、ffprobe、独占落盘。

use std::io::Cursor;
use std::path::{Path, PathBuf};

use crate::error::ApiError;
use crate::formats::normalize_extension;
use crate::sniff::MAX_INPUT_PIXELS;

// ---------- 文件存储（media.js 对等）----------

pub fn save_uploaded_file(buffer: &[u8], filename: &str, uploads_dir: &Path) -> Result<PathBuf, ApiError> {
    let filepath = uploads_dir.join(filename);
    // O_EXCL：独占写（对应 writeFile flag 'wx'）
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&filepath) {
        Ok(mut f) => {
            use std::io::Write;
            if let Err(e) = f.write_all(buffer) {
                // 写入失败：删除半成品后抛错
                let _ = std::fs::remove_file(&filepath);
                return Err(ApiError::internal(format!("保存文件失败: {}", e)));
            }
            Ok(filepath)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // EEXIST：抛错（uuid 冲突）
            Err(ApiError::internal(format!("文件已存在: {}", filename)))
        }
        Err(e) => Err(ApiError::internal(format!("保存文件失败: {}", e))),
    }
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

/// getImageMetadata：宽高 + 归一化格式；解析失败 → 0x0/unknown。
pub fn get_image_metadata(buffer: &[u8]) -> (u32, u32) {
    let (w, h, _) = crate::sniff::image_metadata(buffer);
    (w, h)
}

/// probeVideo：ffprobe（协议/格式白名单、5s 超时）→ {width, height, duration}。
pub async fn probe_video(filepath: &Path) -> (u32, u32, f64) {
    let path_str = filepath.to_string_lossy().to_string();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::process::Command::new("ffprobe")
            .args([
                "-v", "error",
                "-protocol_whitelist", "file",
                "-format_whitelist", "mov,matroska,webm,mp4,m4a,3gp,3g2,mj2",
                "-select_streams", "v:0",
                "-show_entries", "stream=width,height:format=duration",
                "-of", "json",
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

// ---------- 处理管线 ----------

/// PNG 是否多帧（apng：acTL chunk）——对应 sharp 的 pages>1 检查。
fn png_is_animated(buffer: &[u8]) -> bool {
    // PNG 签名 8 字节 + IHDR；遍历 chunk 找 acTL
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if buffer.len() < 8 || buffer[..8] != PNG_SIG {
        return false;
    }
    let mut pos = 8usize;
    while pos + 8 <= buffer.len() {
        let len = u32::from_be_bytes([buffer[pos], buffer[pos + 1], buffer[pos + 2], buffer[pos + 3]]) as usize;
        let ctype = &buffer[pos + 4..pos + 8];
        if ctype == b"acTL" {
            return true;
        }
        if ctype == b"IDAT" {
            return false; // acTL 必须先于 IDAT
        }
        pos += 12 + len; // len + type + data + crc
    }
    false
}

fn decode_image(buffer: &[u8]) -> Result<image::DynamicImage, ApiError> {
    let reader = image::ImageReader::new(Cursor::new(buffer))
        .with_guessed_format()
        .map_err(|_| ApiError::internal("图片解码失败"))?;
    let img = reader.decode().map_err(|_| ApiError::internal("图片解码失败"))?;
    let (w, h) = (img.width() as u64, img.height() as u64);
    if w * h > MAX_INPUT_PIXELS {
        return Err(ApiError::internal("图片尺寸超出限制"));
    }
    Ok(img)
}

fn encode_to_format(img: &image::DynamicImage, format: &str, quality: u8) -> Result<Vec<u8>, ApiError> {
    let mut out = Vec::new();
    match format {
        "jpg" => {
            img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Jpeg)
                .map_err(|e| ApiError::internal(format!("JPEG 编码失败: {}", e)))?;
        }
        "png" => {
            img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
                .map_err(|e| ApiError::internal(format!("PNG 编码失败: {}", e)))?;
        }
        "webp" => {
            // 注：image crate 的 WebP 编码器仅支持无损（VP8L），quality 参数不生效（记入偏差报告）
            let _ = quality;
            img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::WebP)
                .map_err(|e| ApiError::internal(format!("WebP 编码失败: {}", e)))?;
        }
        "avif" => {
            let mut cursor = Cursor::new(&mut out);
            let encoder = image::codecs::avif::AvifEncoder::new_with_speed_quality(&mut cursor, 6, quality);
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

/// processImageWithConfig：enableCompression 时按 convertTo 转码（webp/png/原格式）。
pub fn process_image_with_config(buffer: &[u8], file_ext: &str, config: &serde_json::Value) -> Result<(Vec<u8>, String, bool), ApiError> {
    let final_format = normalize_extension(file_ext);
    let mut processed = buffer.to_vec();
    let mut out_format = final_format.clone();
    let mut is_webp = false;

    let enable_compression = config.get("enableCompression").map(|v| v == &serde_json::Value::Bool(true)).unwrap_or(false);
    let convertible = ["jpg", "png", "webp", "avif", "tiff"].contains(&final_format.as_str());
    // 单页检查：PNG 多帧（apng）跳过（对应 sharp pages>1）
    let single_page = !(final_format == "png" && png_is_animated(buffer));

    let quality = config
        .get("compressionQuality")
        .or_else(|| config.get("webpQuality"))
        .and_then(|v| v.as_f64())
        .unwrap_or(80.0) as u8;

    if enable_compression && convertible && single_page {
        let convert_to_webp = config.get("convertToWebp").map(|v| v == &serde_json::Value::Bool(true)).unwrap_or(false)
            || config.get("compressToWebp").map(|v| v == &serde_json::Value::Bool(true)).unwrap_or(false);
        let convert_to_png = config.get("convertToPng").map(|v| v == &serde_json::Value::Bool(true)).unwrap_or(false);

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
        processed = match decode_image(buffer) {
            Ok(img) => encode_to_format(&img, target, quality)?,
            // image crate 解码不了的变体（部分 TIFF/AVIF）经 ImageMagick 重编码
            //（sharp 经 libvips/libheif 可直接处理，此处以 convert 等价回退）
            Err(_) => magick_reencode(buffer, &final_format, target, quality)?,
        };
    }

    Ok((processed, out_format, is_webp))
}

/// 压缩路径的 ImageMagick 回退：image crate 解码失败的输入（TIFF 变体/AVIF）
/// 以目标格式 + 质量参数重编码（与 sharp 的 decode+re-encode 行为对等）。
fn magick_reencode(buffer: &[u8], source_ext: &str, target: &str, quality: u8) -> Result<Vec<u8>, ApiError> {
    use std::io::Write as _;
    let input = std::env::temp_dir().join(format!("oneimg-rs-{}.{}", crate::utils::uuid_v4(), source_ext));
    let mut f = std::fs::File::create(&input).map_err(|e| ApiError::internal(format!("图片处理失败: {}", e)))?;
    f.write_all(buffer).map_err(|e| ApiError::internal(format!("图片处理失败: {}", e)))?;
    drop(f);
    let output = std::process::Command::new("convert")
        .arg(&input)
        .arg("-quality")
        .arg(quality.to_string())
        .arg(format!("{}:-", target))
        .output();
    let _ = std::fs::remove_file(&input);
    let output = output.map_err(|e| ApiError::internal(format!("图片处理失败: {}", e)))?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err(ApiError::internal("图片处理失败"));
    }
    Ok(output.stdout)
}

/// TIFF 预览：宽 2048 PNG（withoutEnlargement）。
pub fn build_tiff_preview(source: &Path) -> Result<Vec<u8>, ApiError> {
    let img = image::ImageReader::open(source)
        .map_err(|_| ApiError::not_found("媒体文件不存在"))?
        .with_guessed_format()
        .map_err(|_| ApiError::internal("图片读取失败"))?
        .decode()
        .map_err(|_| ApiError::internal("TIFF 解码失败"))?;
    let (w, h) = (img.width() as u64, img.height() as u64);
    if w * h > MAX_INPUT_PIXELS {
        return Err(ApiError::internal("图片尺寸超出限制"));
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
pub fn build_tiff_preview_via_magick(source: &Path) -> Result<Vec<u8>, ApiError> {
    let output = std::process::Command::new("convert")
        .arg(source)
        .arg("-resize")
        .arg("2048x>") // 仅缩小、宽限 2048（withoutEnlargement 语义）
        .arg("png:-")
        .output()
        .map_err(|e| ApiError::internal(format!("预览生成失败: {}", e)))?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err(ApiError::internal("预览生成失败"));
    }
    Ok(output.stdout)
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
    fn test_process_png_to_webp() {
        let png = make_png(8, 8);
        let config = serde_json::json!({ "enableCompression": true, "convertToWebp": true, "compressionQuality": 80 });
        let (out, fmt, is_webp) = process_image_with_config(&png, "png", &config).unwrap();
        assert_eq!(fmt, "webp");
        assert!(is_webp);
        // 嗅探回来是 webp
        let (w, h, f) = crate::sniff::image_metadata(&out);
        assert_eq!((w, h, f.as_str()), (8, 8, "webp"));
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
}
