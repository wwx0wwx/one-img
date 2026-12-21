//! multipart/form-data 解析（busboy 语义对等）：
//! - 1 文件上限、8 字段上限、字段 4096B 帽
//! - 文件字段名必须为 file/image（否则 400）
//! - 仅捕获 visibility 字段；文件字节帽 maxBytes+1 → 413
//! - content-length > maxBytes+65536 → 413；空闲 30s / 总 120s 超时

use axum::body::Body;
use axum::http::HeaderMap;

use crate::error::ApiError;

#[derive(Debug, Clone)]
pub struct MultipartFile {
    pub original_filename: String,
    pub mimetype: String,
    pub size: usize,
    pub buffer: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct FormData {
    pub visibility: Option<String>,
    pub file: MultipartFile,
}

const UPLOAD_TIMEOUT_MS: u64 = 120_000;

fn invalid() -> ApiError {
    ApiError::bad_request("请提交一个有效的媒体文件")
}

fn too_big() -> ApiError {
    ApiError::too_large("文件大小超过限制")
}

fn timed_out() -> ApiError {
    ApiError::timeout("上传超时，请重试")
}

/// media.js parseFormData 对等。
pub async fn parse_form_data(body: Body, headers: &HeaderMap, limit: usize) -> Result<FormData, ApiError> {
    let max_bytes = limit.min(100 * 1024 * 1024);
    if let Some(len) = crate::body::content_length(headers) {
        if len > (max_bytes as u64) + 65536 {
            // 早退 413 前排空请求体（Node http 自动排水语义，防客户端 EPIPE）
            crate::body::drain_body(body, 30_000).await;
            return Err(too_big());
        }
    }

    // 总接收量帽（对应 req.on('data') received 计数）
    let bytes = crate::body::read_bytes(body, headers, max_bytes + 65536, Some(30_000), Some(UPLOAD_TIMEOUT_MS))
        .await
        .map_err(|e| if e.message == "__BODY_TOO_LARGE__" { too_big() } else if e.message == "上传超时，请重试" { timed_out() } else { e })?;

    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let boundary = extract_boundary(content_type).ok_or_else(invalid)?;

    parse_multipart(&bytes, &boundary, max_bytes)
}

fn extract_boundary(content_type: &str) -> Option<String> {
    let lower = content_type.to_lowercase();
    if !lower.starts_with("multipart/form-data") {
        return None;
    }
    for part in content_type.split(';') {
        let part = part.trim();
        if let Some(value) = part.strip_prefix("boundary=") {
            let value = value.trim().trim_matches('"');
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn parse_multipart(bytes: &[u8], boundary: &str, max_bytes: usize) -> Result<FormData, ApiError> {
    let delim = format!("--{}", boundary);
    let delim_bytes = delim.as_bytes();

    // 前导区（preamble）到第一个 boundary；循环中 pos 恒指向 `--<boundary>` 分隔符
    let mut pos = find(bytes, delim_bytes, 0).ok_or_else(invalid)?;

    let mut file: Option<MultipartFile> = None;
    let mut visibility: Option<String> = None;
    let mut field_count: usize = 0;
    let mut file_count: usize = 0;
    let mut name_failure = false;

    loop {
        if !bytes[pos..].starts_with(delim_bytes) {
            return Err(invalid());
        }
        pos += delim_bytes.len();
        // boundary 后跟 -- → 终止边界 --<boundary>--
        if bytes[pos..].starts_with(b"--") {
            break;
        }
        // boundary 后跟换行 → part 头部开始
        if bytes[pos..].starts_with(b"\r\n") {
            pos += 2;
        } else if bytes[pos..].starts_with(b"\n") {
            pos += 1;
        } else {
            return Err(invalid());
        }

        // part 头部块
        let header_end = find_header_end(bytes, pos).ok_or_else(invalid)?;
        let header_block = &bytes[pos..header_end.0];
        let body_start = header_end.1;

        let (name, filename_attr) = parse_content_disposition(header_block);

        // part 体到下一个边界（分隔符含前导换行）
        let next_delim = {
            let crlf_delim = format!("\r\n--{}", boundary);
            let lf_delim = format!("\n--{}", boundary);
            let d1 = find(bytes, crlf_delim.as_bytes(), body_start);
            let d2 = find(bytes, lf_delim.as_bytes(), body_start);
            match (d1, d2) {
                (Some(a), Some(b)) => Some((a.min(b), if a <= b { a + 2 } else { b + 1 })),
                (Some(a), None) => Some((a, a + 2)),
                (None, Some(b)) => Some((b, b + 1)),
                (None, None) => None,
            }
        };
        let (part_end, next_pos) = next_delim.ok_or_else(invalid)?;
        let part_body = &bytes[body_start..part_end];
        pos = next_pos;

        match filename_attr {
            Some(filename) => {
                file_count += 1;
                if file_count > 1 {
                    return Err(invalid()); // filesLimit
                }
                if name != "file" && name != "image" {
                    name_failure = true;
                }
                let mimetype = parse_content_type(header_block);
                let size = part_body.len();
                // busboy fileSize 语义：累计达到 maxBytes+1 即触发 limit → 文件字节 > maxBytes → 413
                if size > max_bytes {
                    return Err(too_big());
                }
                file = Some(MultipartFile {
                    original_filename: filename,
                    mimetype,
                    size,
                    buffer: part_body.to_vec(),
                });
            }
            None => {
                field_count += 1;
                if field_count > 8 {
                    return Err(invalid()); // fieldsLimit
                }
                // 字段值帽 4096：busboy 截断而不报错
                let value: Vec<u8> = part_body.iter().take(4096).copied().collect();
                if name == "visibility" {
                    visibility = Some(String::from_utf8_lossy(&value).to_string());
                }
            }
        }
    }

    if name_failure {
        return Err(invalid());
    }
    let file = file.ok_or_else(invalid)?;
    if file.size == 0 {
        return Err(invalid());
    }
    Ok(FormData { visibility, file })
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| i + from)
}

fn find_header_end(bytes: &[u8], from: usize) -> Option<(usize, usize)> {
    let d1 = find(bytes, b"\r\n\r\n", from).map(|i| (i, i + 4));
    let d2 = find(bytes, b"\n\n", from).map(|i| (i, i + 2));
    match (d1, d2) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (a, b) => a.or(b),
    }
}

fn parse_content_disposition(header_block: &[u8]) -> (String, Option<String>) {
    let text = String::from_utf8_lossy(header_block).to_lowercase();
    let mut name = String::new();
    let mut filename: Option<String> = None;
    // 小写化后找 name= / filename=（值可能带引号；此处取到分号/行尾）
    if let Some(idx) = text.find("name=\"") {
        let rest = &text[idx + 6..];
        if let Some(end) = rest.find('"') {
            name = rest[..end].to_string();
        }
    } else if let Some(idx) = text.find("name=") {
        let rest = &text[idx + 5..];
        let end = rest.find(';').unwrap_or(rest.len());
        name = rest[..end].trim().to_string();
    }
    if let Some(idx) = text.find("filename=\"") {
        let rest = &text[idx + 10..];
        if let Some(end) = rest.find('"') {
            filename = Some(rest[..end].to_string());
        }
    } else if let Some(idx) = text.find("filename=") {
        let rest = &text[idx + 9..];
        let end = rest.find(';').unwrap_or(rest.len());
        let raw = rest[..end].trim().trim_matches('"');
        // 无 filename 属性与空 filename 的区分：busboy 以属性存在与否判断；
        // "filename=" 空值也视为文件
        filename = Some(raw.to_string());
    }
    (name, filename)
}

fn parse_content_type(header_block: &[u8]) -> String {
    let text = String::from_utf8_lossy(header_block);
    for line in text.split("\r\n").chain(text.split('\n')) {
        let lower = line.to_lowercase();
        if lower.starts_with("content-type:") {
            let value = line[13..].trim();
            if !value.is_empty() {
                return value.to_string();
            }
        }
    }
    "application/octet-stream".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_form(boundary: &str, file_name: &str, file_field: &str, content: &[u8], fields: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (k, v) in fields {
            out.extend_from_slice(format!("--{}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{}\r\n", boundary, k, v).as_bytes());
        }
        out.extend_from_slice(
            format!(
                "--{}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: image/png\r\n\r\n",
                boundary, file_field, file_name
            )
            .as_bytes(),
        );
        out.extend_from_slice(content);
        out.extend_from_slice(format!("\r\n--{}--\r\n", boundary).as_bytes());
        out
    }

    #[test]
    fn test_parse_multipart_basic() {
        let bytes = build_form("X", "a.png", "file", b"PNGDATA", &[("visibility", "public")]);
        let form = parse_multipart(&bytes, "X", 1000).unwrap();
        assert_eq!(form.file.original_filename, "a.png");
        assert_eq!(form.file.buffer, b"PNGDATA");
        assert_eq!(form.visibility.as_deref(), Some("public"));
    }

    #[test]
    fn test_parse_multipart_wrong_field_name() {
        let bytes = build_form("X", "a.png", "blob", b"DATA", &[]);
        assert!(parse_multipart(&bytes, "X", 1000).is_err());
    }

    #[test]
    fn test_parse_multipart_empty_file() {
        let bytes = build_form("X", "a.png", "file", b"", &[]);
        assert!(parse_multipart(&bytes, "X", 1000).is_err());
    }

    #[test]
    fn test_parse_multipart_two_files() {
        // 完整两文件表单：文件数超 1 → 400
        let doubled = format!(
            "--X\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\n\r\nAA\r\n--X\r\nContent-Disposition: form-data; name=\"file\"; filename=\"b.png\"\r\n\r\nBB\r\n--X--\r\n"
        );
        assert!(parse_multipart(doubled.as_bytes(), "X", 1000).is_err());
    }

    #[test]
    fn test_parse_multipart_oversize_file() {
        let big = vec![0u8; 200];
        let bytes = build_form("X", "a.png", "file", &big, &[]);
        assert!(parse_multipart(&bytes, "X", 100).is_err());
    }

    #[test]
    fn test_extract_boundary() {
        assert_eq!(extract_boundary("multipart/form-data; boundary=abc"), Some("abc".into()));
        assert_eq!(extract_boundary("multipart/form-data; boundary=\"x y\""), Some("x y".into()));
        assert_eq!(extract_boundary("application/json"), None);
    }
}
