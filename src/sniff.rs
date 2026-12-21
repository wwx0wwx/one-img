//! 内容嗅探（mediaService.sniffMediaFormat 对等）：
//! - 图片：魔数 + 头部解析（JPEG/PNG/GIF/WEBP/AVIF/TIFF 走 image 头解析；
//!   BMP 手动校验 24/32 位未压缩；ICO/CUR 魔数；严格 SVG）
//! - 视频：ISO BMFF ftyp 品牌白名单；EBML 头
//! 返回 normalizeExtension 后格式，无法识别返回 None。

use std::io::Cursor;

use crate::formats::normalize_extension;

pub const MAX_INPUT_PIXELS: u64 = 64 * 1024 * 1024;

pub fn sniff_media_format(buffer: &[u8], media_type: &str) -> Option<String> {
    if buffer.is_empty() {
        return None;
    }
    if media_type == "image" {
        sniff_image(buffer)
    } else if media_type == "video" {
        sniff_video(buffer)
    } else {
        None
    }
}

fn sniff_image(buffer: &[u8]) -> Option<String> {
    // 1) BMP：sharp 不支持，按 JS 的手动头校验（在 sharp 失败分支里）
    if sniff_bmp_manual(buffer) {
        return Some("bmp".to_string());
    }
    // 2) ICO/CUR 魔数（sharp 不支持）
    if buffer.len() > 4 {
        if buffer[0] == 0 && buffer[1] == 0 && buffer[2] == 1 && buffer[3] == 0 {
            return Some("ico".to_string());
        }
        if buffer[0] == 0 && buffer[1] == 0 && buffer[2] == 2 && buffer[3] == 0 {
            return Some("ico".to_string());
        }
    }
    // 3) AVIF：ftyp 品牌 avif/avis（sharp heif+av1 等价）；校验 ispe 存在（解析性代理）
    if sniff_avif(buffer) {
        return Some("avif".to_string());
    }
    // 4) image 头解析（对应 sharp metadata()）：jpeg/png/gif/webp/tiff
    if let Some(format) = sniff_with_image_crate(buffer) {
        return Some(format);
    }
    // 5) SVG 严格校验（拒 HTML 伪装）
    if sniff_svg(buffer) {
        return Some("svg".to_string());
    }
    None
}

fn sniff_bmp_manual(buffer: &[u8]) -> bool {
    if buffer.len() < 54 || &buffer[0..2] != b"BM" {
        return false;
    }
    let le16 = |off: usize| u16::from_le_bytes([buffer[off], buffer[off + 1]]);
    let le32 = |off: usize| {
        u32::from_le_bytes([
            buffer[off],
            buffer[off + 1],
            buffer[off + 2],
            buffer[off + 3],
        ])
    };
    let file_size = le32(2);
    let offset = le32(10);
    let header_size = le32(14);
    let width = le32(18) as i32;
    let height = le32(22) as i32;
    let planes = le16(26);
    let bpp = le16(28);
    let compression = le32(30);
    if file_size as usize > buffer.len() {
        return false;
    }
    if offset < 54 || offset as usize >= buffer.len() {
        return false;
    }
    if header_size < 40 || width <= 0 || height == 0 || planes != 1 {
        return false;
    }
    if !(bpp == 24 || bpp == 32) || compression != 0 {
        return false;
    }
    let abs_h = height.unsigned_abs() as u64;
    if (width as u64).saturating_mul(abs_h) > MAX_INPUT_PIXELS {
        return false;
    }
    let Some(row_bytes) = (width as u64)
        .checked_mul((bpp / 8) as u64)
        .and_then(|b| b.checked_add(3))
        .map(|b| (b / 4) * 4)
    else {
        return false;
    };
    let Some(pixel_bytes) = row_bytes.checked_mul(abs_h) else {
        return false;
    };
    let Some(total) = (offset as u64).checked_add(pixel_bytes) else {
        return false;
    };
    total <= buffer.len() as u64
}

fn sniff_avif(buffer: &[u8]) -> bool {
    if buffer.len() <= 12 || &buffer[4..8] != b"ftyp" {
        return false;
    }
    let brand = &buffer[8..12];
    if brand != b"avif" && brand != b"avis" {
        return false;
    }
    // 解析性代理：ispe（图像空间范围）box 必须存在且总像素未超上限
    match find_ispe(buffer) {
        Some((w, h)) => (w as u64).saturating_mul(h as u64) <= MAX_INPUT_PIXELS,
        None => false,
    }
}

/// AVIF/HEIF 容器里找 ispe box 的宽高。
pub fn avif_dimensions(buffer: &[u8]) -> Option<(u32, u32)> {
    find_ispe(buffer).map(|(w, h)| (w, h))
}

fn find_ispe(buffer: &[u8]) -> Option<(u32, u32)> {
    let needle = b"ispe";
    let mut i = 0;
    while let Some(pos) = find(buffer, needle, i) {
        // ispe box：size(4) + 'ispe'(4) + version/flags(4) + width(4) + height(4)
        if pos >= 8 && pos + 16 <= buffer.len() {
            let w = u32::from_be_bytes([
                buffer[pos + 8],
                buffer[pos + 9],
                buffer[pos + 10],
                buffer[pos + 11],
            ]);
            let h = u32::from_be_bytes([
                buffer[pos + 12],
                buffer[pos + 13],
                buffer[pos + 14],
                buffer[pos + 15],
            ]);
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
        i = pos + 4;
    }
    None
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| i + from)
}

fn sniff_with_image_crate(buffer: &[u8]) -> Option<String> {
    let reader = image::ImageReader::new(Cursor::new(buffer))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    if let Ok((w, h)) = reader.into_dimensions() {
        if (w as u64) * (h as u64) > MAX_INPUT_PIXELS {
            return None;
        }
        let name = match format {
            image::ImageFormat::Jpeg => "jpg",
            image::ImageFormat::Png => "png",
            image::ImageFormat::Gif => "gif",
            image::ImageFormat::WebP => "webp",
            image::ImageFormat::Tiff => "tiff",
            _ => return None,
        };
        return Some(normalize_extension(name));
    }
    // 解码器不认识的变体（1-bit/palette TIFF 等）但魔数匹配 → IFD 手动解析（sharp/libtiff 宽容度）
    if is_tiff_magic(buffer) {
        if let Some((w, h)) = tiff_ifd_dimensions(buffer) {
            if (w as u64) * (h as u64) <= MAX_INPUT_PIXELS {
                return Some("tiff".to_string());
            }
        }
    }
    None
}

pub fn is_tiff_magic(buffer: &[u8]) -> bool {
    buffer.len() >= 4
        && ((buffer[0] == 0x49 && buffer[1] == 0x49 && buffer[2] == 0x2a && buffer[3] == 0)
            || (buffer[0] == 0x4d && buffer[1] == 0x4d && buffer[2] == 0 && buffer[3] == 0x2a))
}

/// TIFF IFD0 宽高解析（tag 0x0100/0x0101，溢出安全）。
pub fn tiff_ifd_dimensions(buffer: &[u8]) -> Option<(u32, u32)> {
    if buffer.len() < 8 {
        return None;
    }
    let little = buffer[0] == 0x49;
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
    let ifd_offset = read_u32(4)? as usize;
    let count = read_u16(ifd_offset)? as usize;
    let mut width = None;
    let mut height = None;
    for i in 0..count {
        let entry = ifd_offset.checked_add(2)?.checked_add(i.checked_mul(12)?)?;
        let tag = read_u16(entry)?;
        let typ = read_u16(entry.checked_add(2)?)?;
        let cnt = read_u32(entry.checked_add(4)?)? as u64;
        // SHORT(3)=2字节 LONG(4)=4字节
        let value = match typ {
            3 if cnt == 1 => read_u16(entry.checked_add(8)?).map(|v| v as u32),
            4 if cnt == 1 => read_u32(entry.checked_add(8)?),
            _ => None,
        };
        match tag {
            0x0100 => width = value,
            0x0101 => height = value,
            _ => {}
        }
    }
    match (width, height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
        _ => None,
    }
}

/// 剥离 BOM/XML 声明/注释后根元素必须为 <svg，拒绝 HTML 文档伪装。
fn sniff_svg(buffer: &[u8]) -> bool {
    use once_cell::sync::Lazy;
    use regex::Regex;
    static RE_HTML: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)<!doctype\s+html").unwrap());
    static RE_HTML_TAG: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)<html[\s>]").unwrap());
    static RE_XMLDECL: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?is)^\s*(<\?xml[\s\S]*?\?>\s*)?").unwrap());
    static RE_COMMENT: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?s)^(<!--[\s\S]*?-->\s*)*").unwrap());
    static RE_DOCTYPE_SVG: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?is)^(<!doctype\s+svg[^>]*>\s*)?").unwrap());
    static RE_SVG_ROOT: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^<svg(?:\s|>|/)").unwrap());

    let head_len = buffer.len().min(1024);
    let head_with_bom = String::from_utf8_lossy(&buffer[..head_len]).to_string();
    let head = head_with_bom
        .strip_prefix('\u{feff}')
        .unwrap_or(&head_with_bom)
        .to_string();

    if RE_HTML.is_match(&head) || RE_HTML_TAG.is_match(&head) {
        return false;
    }
    let stripped = RE_XMLDECL.replace(&head, "");
    let stripped = RE_COMMENT.replace(&stripped, "");
    let stripped = RE_DOCTYPE_SVG.replace(&stripped, "");
    let stripped = stripped.trim_start();
    RE_SVG_ROOT.is_match(stripped)
}

fn sniff_video(buffer: &[u8]) -> Option<String> {
    // ISO BMFF：前 4 字节 size + 'ftyp' + major brand 白名单
    if buffer.len() > 12 && &buffer[4..8] == b"ftyp" {
        let brand: &[u8] = &buffer[8..12];
        if brand == b"qt  " {
            return Some("mov".to_string());
        }
        const MP4_BRANDS: [&[u8]; 18] = [
            b"isom", b"iso2", b"iso3", b"iso4", b"iso5", b"iso6", b"mp41", b"mp42", b"avc1",
            b"M4V ", b"m4v ", b"dash", b"3gp4", b"3gp5", b"3gp6", b"3gp7", b"3g2a", b"MSNV",
        ];
        if MP4_BRANDS.contains(&brand) {
            return Some("mp4".to_string());
        }
        return None;
    }
    // Matroska/WebM：EBML magic 1A 45 DF A3
    if buffer.len() > 4
        && buffer[0] == 0x1a
        && buffer[1] == 0x45
        && buffer[2] == 0xdf
        && buffer[3] == 0xa3
    {
        return Some("webm".to_string());
    }
    None
}

/// 图片尺寸嗅探（uploadPipeline 的 getImageMetadata 等价；失败 → 0x0）。
pub fn image_metadata(buffer: &[u8]) -> (u32, u32, String) {
    let media_type = "image";
    // AVIF：ispe 解析
    if buffer.len() > 12 && &buffer[4..8] == b"ftyp" {
        let brand = &buffer[8..12];
        if brand == b"avif" || brand == b"avis" {
            if let Some((w, h)) = avif_dimensions(buffer) {
                return (w, h, "avif".to_string());
            }
            return (0, 0, "unknown".to_string());
        }
    }
    // BMP
    if sniff_bmp_manual(buffer) {
        let w = i32::from_le_bytes([buffer[18], buffer[19], buffer[20], buffer[21]]);
        let h = i32::from_le_bytes([buffer[22], buffer[23], buffer[24], buffer[25]]);
        return (w.unsigned_abs(), h.unsigned_abs(), "bmp".to_string());
    }
    // ICO：宽高字节（0 表示 256）
    if buffer.len() >= 8
        && buffer[0] == 0
        && buffer[1] == 0
        && (buffer[2] == 1 || buffer[2] == 2)
        && buffer[3] == 0
    {
        return (
            if buffer[6] == 0 {
                256
            } else {
                buffer[6] as u32
            },
            if buffer[7] == 0 {
                256
            } else {
                buffer[7] as u32
            },
            "ico".to_string(),
        );
    }
    // SVG：解析 width/height/viewBox 属性（sharp 会给 SVG 尺寸）
    if let Some((w, h)) = svg_dimensions(buffer) {
        return (w, h, "svg".to_string());
    }
    if let Some(format) = sniff_with_image_crate(buffer) {
        if let Ok(reader) = image::ImageReader::new(Cursor::new(buffer)).with_guessed_format() {
            if let Ok((w, h)) = reader.into_dimensions() {
                return (w, h, format);
            }
        }
        if format == "tiff" {
            if let Some((w, h)) = tiff_ifd_dimensions(buffer) {
                return (w, h, "tiff".to_string());
            }
        }
    }
    let _ = media_type;
    (0, 0, "unknown".to_string())
}

fn svg_dimensions(buffer: &[u8]) -> Option<(u32, u32)> {
    if !sniff_svg(buffer) {
        return None;
    }
    let head_len = buffer.len().min(4096);
    let text = String::from_utf8_lossy(&buffer[..head_len]).to_string();
    let lower = text.to_lowercase();
    let svg_start = lower.find("<svg")?;
    let svg_end = lower[svg_start..].find('>').map(|e| svg_start + e)?;
    let tag = &text[svg_start..svg_end];
    let attr = |name: &str| -> Option<f64> {
        let pat = format!("{}=\"", name);
        if let Some(i) = tag.find(&pat) {
            let rest = &tag[i + pat.len()..];
            if let Some(j) = rest.find('"') {
                return rest[..j]
                    .trim_end_matches("px")
                    .trim_end_matches("pt")
                    .parse()
                    .ok();
            }
        }
        None
    };
    if let (Some(w), Some(h)) = (attr("width"), attr("height")) {
        if w > 0.0 && h > 0.0 {
            return Some((w as u32, h as u32));
        }
    }
    if let Some(i) = tag.find("viewBox=\"") {
        let rest = &tag[i + 9..];
        if let Some(j) = rest.find('"') {
            let nums: Vec<f64> = rest[..j]
                .split_whitespace()
                .filter_map(|s| s.parse().ok())
                .collect();
            if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
                return Some((nums[2] as u32, nums[3] as u32));
            }
        }
    }
    Some((0, 0))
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
    fn test_sniff_png() {
        let png = make_png(8, 6);
        assert_eq!(sniff_media_format(&png, "image").unwrap(), "png");
        let (w, h, f) = image_metadata(&png);
        assert_eq!((w, h, f.as_str()), (8, 6, "png"));
    }

    #[test]
    fn test_sniff_garbage() {
        assert!(sniff_media_format(b"PNGGARBAGE", "image").is_none());
        assert!(sniff_media_format(b"", "image").is_none());
        assert!(sniff_media_format(b"RANDOMBYTESHERE", "video").is_none());
    }

    #[test]
    fn test_sniff_svg_strict() {
        let svg =
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"48\" height=\"48\"><rect/></svg>";
        assert_eq!(sniff_media_format(svg, "image").unwrap(), "svg");
        let (w, h, _) = image_metadata(svg);
        assert_eq!((w, h), (48, 48));

        let html = b"<!doctype html><svg></svg>";
        assert!(sniff_media_format(html, "image").is_none());
        let html2 = b"<html><svg></svg>";
        assert!(sniff_media_format(html2, "image").is_none());

        let xmldecl = b"<?xml version=\"1.0\"?><svg xmlns=\"x\"><rect/></svg>";
        assert_eq!(sniff_media_format(xmldecl, "image").unwrap(), "svg");

        let with_comment = b"<!-- hi --><svg xmlns=\"x\"></svg>";
        assert_eq!(sniff_media_format(with_comment, "image").unwrap(), "svg");
    }

    #[test]
    fn test_sniff_ico_bmp() {
        let mut ico = vec![0u8, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0];
        ico.extend(std::iter::repeat(0).take(16));
        assert_eq!(sniff_media_format(&ico, "image").unwrap(), "ico");

        // 24 位未压缩 BMP（54 字节头 + 像素数据）
        let (w, h) = (4u32, 3u32);
        let offset = 54u32;
        let row_bytes = ((w as usize * 3) + 3) / 4 * 4;
        let data_len = row_bytes * h as usize;
        let file_size = 54 + data_len;
        let mut bmp = vec![0u8; 54 + data_len];
        bmp[0..2].copy_from_slice(b"BM");
        bmp[2..6].copy_from_slice(&(file_size as u32).to_le_bytes());
        bmp[10..14].copy_from_slice(&offset.to_le_bytes());
        bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&(w as i32).to_le_bytes());
        bmp[22..26].copy_from_slice(&(h as i32).to_le_bytes());
        bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
        bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
        bmp[30..34].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(sniff_media_format(&bmp, "image").unwrap(), "bmp");
        let (mw, mh, _) = image_metadata(&bmp);
        assert_eq!((mw, mh), (4, 3));
    }

    #[test]
    fn test_sniff_video() {
        // mp4 isom 品牌
        let mut mp4 = vec![0u8, 0, 0, 32];
        mp4.extend_from_slice(b"ftypisom");
        mp4.extend(std::iter::repeat(0).take(16));
        assert_eq!(sniff_media_format(&mp4, "video").unwrap(), "mp4");

        // mov
        let mut mov = vec![0u8, 0, 0, 32];
        mov.extend_from_slice(b"ftypqt  ");
        mov.extend(std::iter::repeat(0).take(16));
        assert_eq!(sniff_media_format(&mov, "video").unwrap(), "mov");

        // 拒绝 heic 品牌
        let mut heic = vec![0u8, 0, 0, 32];
        heic.extend_from_slice(b"ftypheic");
        heic.extend(std::iter::repeat(0).take(16));
        assert!(sniff_media_format(&heic, "video").is_none());

        // webm EBML
        let mut webm = vec![0x1a, 0x45, 0xdf, 0xa3, 0x96];
        webm.extend(std::iter::repeat(0).take(24));
        assert_eq!(sniff_media_format(&webm, "video").unwrap(), "webm");
    }

    #[test]
    fn test_sniff_gif() {
        let mut gif = Vec::new();
        let img = image::RgbImage::new(5, 4);
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut gif), image::ImageFormat::Gif)
            .unwrap();
        assert_eq!(sniff_media_format(&gif, "image").unwrap(), "gif");
        let (w, h, f) = image_metadata(&gif);
        assert_eq!((w, h, f.as_str()), (5, 4, "gif"));
    }
}
