//! shared/mediaFormats.js 对等实现：15 格式表、扩展名归一化、MIME 映射、nameFromUrl。

pub const IMAGE_FORMATS: &[&str] = &[
    "jpeg", "jpg", "png", "gif", "webp", "avif", "svg", "bmp", "ico", "apng", "tiff", "tif",
];
pub const VIDEO_FORMATS: &[&str] = &["mp4", "webm", "mov"];
pub const ALL_MEDIA_FORMATS: &[&str] = &[
    "jpeg", "jpg", "png", "gif", "webp", "avif", "svg", "bmp", "ico", "apng", "tiff", "tif", "mp4",
    "webm", "mov",
];

/// normalizeExtension 后的全格式集合（Set 语义）。
pub fn media_formats_normalized() -> Vec<String> {
    let mut out = Vec::new();
    for f in ALL_MEDIA_FORMATS {
        let n = normalize_extension(f);
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

pub fn mime_by_ext_raw(ext: &str) -> Option<&'static str> {
    match ext {
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "avif" => Some("image/avif"),
        "svg" => Some("image/svg+xml"),
        "bmp" => Some("image/bmp"),
        "ico" => Some("image/x-icon"),
        "apng" => Some("image/apng"),
        "tiff" | "tif" => Some("image/tiff"),
        "mp4" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "mov" => Some("video/quicktime"),
        _ => None,
    }
}

/// normalizeExtension：小写 / 去点 / jpeg→jpg / tif→tiff。
pub fn normalize_extension(ext: &str) -> String {
    let normalized = ext.trim().trim_start_matches('.').to_lowercase();
    match normalized.as_str() {
        "jpeg" => "jpg".to_string(),
        "tif" => "tiff".to_string(),
        _ => normalized,
    }
}

pub fn mime_by_extension(ext: &str) -> &'static str {
    mime_by_ext_raw(&normalize_extension(ext)).unwrap_or("application/octet-stream")
}

/// extensionFromMime：image/jpg 特例 → jpg；image/vnd.microsoft.icon → ico；反查表。
pub fn extension_from_mime(mime_raw: &str) -> String {
    let mime = mime_raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if mime == "image/jpg" {
        return "jpg".to_string();
    }
    if mime == "image/vnd.microsoft.icon" {
        return "ico".to_string();
    }
    for key in [
        "jpg", "jpeg", "png", "gif", "webp", "avif", "svg", "bmp", "ico", "apng", "tiff", "tif",
        "mp4", "webm", "mov",
    ] {
        if let Some(m) = mime_by_ext_raw(key) {
            if m == mime {
                return normalize_extension(key);
            }
        }
    }
    String::new()
}

/// 上传来源枚举（uploadedByType 合法取值）。
pub const UPLOADED_BY_TYPES: &[&str] = &["public", "user", "api-key", "url", "url-api-key"];

/// path.extname(name).toLowerCase().replace('.', '')。
pub fn get_extension(filename: &str) -> String {
    match filename.rfind('.') {
        // JS extname 要求点不在路径分隔符后；name 无目录时直接取后缀
        Some(idx) => {
            let ext = &filename[idx + 1..];
            if ext.contains('/') || ext.contains('\\') {
                String::new()
            } else {
                ext.to_lowercase()
            }
        }
        None => String::new(),
    }
}

pub fn media_type_by_extension(ext: &str) -> &'static str {
    let normalized = normalize_extension(ext);
    if IMAGE_FORMATS.contains(&normalized.as_str()) {
        "image"
    } else if VIDEO_FORMATS.contains(&normalized.as_str()) {
        "video"
    } else {
        "unknown"
    }
}

/// getMediaTypeByMime：仅看大类前缀。
pub fn media_type_by_mime(mime_raw: &str) -> &'static str {
    let normalized = mime_raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if normalized.starts_with("image/") {
        "image"
    } else if normalized.starts_with("video/") {
        "video"
    } else {
        "unknown"
    }
}

/// 宽容 MIME 归一化（mediaService.normalizeMime）。
pub fn normalize_mime(mime_raw: &str) -> String {
    let normalized = mime_raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    match normalized.as_str() {
        "image/jpg" => "image/jpeg".to_string(),
        "image/x-icon" | "image/vnd.microsoft.icon" => "image/x-icon".to_string(),
        _ => normalized.to_string(),
    }
}

/// sanitizeOriginalName：保留 CJK、字母数字、`.-_`；替换分隔符；≤120；补扩展名。
pub fn sanitize_original_name(filename: &str, fallback_ext: &str) -> String {
    let ext = normalize_extension(&{
        let e = get_extension(filename);
        if e.is_empty() {
            fallback_ext.to_string()
        } else {
            e
        }
    });
    let basename = if !filename.is_empty() {
        filename
    } else {
        "file"
    };
    let replaced: String = basename
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' {
                '_'
            } else if is_name_char(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    // _+ → _，再裁剪首尾下划线
    let mut collapsed = String::new();
    let mut prev_underscore = false;
    for c in replaced.chars() {
        if c == '_' {
            if !prev_underscore {
                collapsed.push('_');
            }
            prev_underscore = true;
        } else {
            collapsed.push(c);
            prev_underscore = false;
        }
    }
    let trimmed = collapsed.trim_matches('_');
    let mut limited: String = trimmed.chars().take(120).collect();
    if limited.is_empty() {
        limited = "file".to_string();
    }
    if limited.contains('.') || ext.is_empty() {
        return limited;
    }
    format!("{}.{}", limited, ext)
}

fn is_name_char(c: char) -> bool {
    c == '_'
        || c == '.'
        || c == '-'
        || c.is_ascii_alphanumeric()
        || ('\u{4e00}'..='\u{9fa5}').contains(&c)
}

/// nameFromUrl：MIME 优先于 URL 扩展名。
pub fn name_from_url(url: &url::Url, mime_type: &str) -> String {
    let path_segments: Vec<&str> = url.path().split('/').collect();
    let raw_name = path_segments
        .last()
        .copied()
        .filter(|s| !s.is_empty())
        .unwrap_or("remote")
        .to_string();

    let mime_ext = extension_from_mime(mime_type);

    // extMatch = rawName 的最后一个 `.ext`
    let ext_match = raw_name.rfind('.').map(|idx| {
        let tail = &raw_name[idx..];
        let ext = &tail[1..];
        if ext.chars().all(|c| c.is_ascii_alphanumeric()) && !ext.is_empty() {
            Some((tail.to_string(), normalize_extension(ext)))
        } else {
            None
        }
    });

    let ext_match = match ext_match {
        Some(Some(v)) => Some(v),
        _ => None,
    };

    if !mime_ext.is_empty() {
        let url_ext = ext_match
            .as_ref()
            .map(|(_, e)| e.clone())
            .unwrap_or_default();
        let mime_ok = crate::formats::media_formats_normalized();
        if url_ext.is_empty()
            || !mime_ok.contains(&url_ext)
            || (url_ext != mime_ext && !(url_ext == "apng" && mime_ext == "png"))
        {
            let stem = match &ext_match {
                Some((tail, _)) => raw_name[..raw_name.len() - tail.len()].to_string(),
                None => raw_name.clone(),
            };
            let stem = if stem.is_empty() {
                "remote".to_string()
            } else {
                stem
            };
            return format!("{}.{}", stem, mime_ext);
        }
        return raw_name;
    }

    match ext_match {
        Some((_, url_ext)) if !url_ext.is_empty() => raw_name,
        _ => raw_name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_extension() {
        assert_eq!(normalize_extension("JPEG"), "jpg");
        assert_eq!(normalize_extension(".tif"), "tiff");
        assert_eq!(normalize_extension(" png "), "png");
        assert_eq!(normalize_extension("mov"), "mov");
    }

    #[test]
    fn test_extension_from_mime() {
        assert_eq!(extension_from_mime("image/jpg"), "jpg");
        assert_eq!(extension_from_mime("image/vnd.microsoft.icon"), "ico");
        assert_eq!(extension_from_mime("image/png"), "png");
        assert_eq!(extension_from_mime("application/octet-stream"), "");
        assert_eq!(extension_from_mime("image/png; charset=binary"), "png");
    }

    #[test]
    fn test_name_from_url() {
        let u = url::Url::parse("https://example.org/download?id=1").unwrap();
        assert_eq!(name_from_url(&u, "image/png"), "download.png");
        let u2 = url::Url::parse("https://cdn.example.com/photo.jpg?format=webp").unwrap();
        assert_eq!(name_from_url(&u2, "image/webp"), "photo.webp");
        let u3 = url::Url::parse("https://example.com/file.v2").unwrap();
        assert_eq!(name_from_url(&u3, "image/png"), "file.png");
        let u4 = url::Url::parse("https://example.com/avatar").unwrap();
        assert_eq!(name_from_url(&u4, "image/heic"), "avatar");
        let u5 = url::Url::parse("https://example.com/a.b.png").unwrap();
        assert_eq!(name_from_url(&u5, ""), "a.b.png");
    }

    #[test]
    fn test_sanitize_original_name() {
        assert_eq!(sanitize_original_name("a/b\\c:d.png", ""), "a_b_c_d.png");
        assert_eq!(sanitize_original_name("猫.png", ""), "猫.png");
        assert_eq!(sanitize_original_name("___x___.png", ""), "x_.png");
        assert_eq!(sanitize_original_name("file", "png"), "file.png");
    }

    #[test]
    fn test_media_types() {
        assert_eq!(media_type_by_extension("apng"), "image");
        assert_eq!(media_type_by_extension("webm"), "video");
        assert_eq!(media_type_by_extension("exe"), "unknown");
        assert_eq!(media_type_by_mime("Video/MP4; codecs=avc1"), "video");
    }
}
