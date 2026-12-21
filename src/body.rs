//! 请求体读取：readBody / readUploadJson 对等实现（大小帽 + 空闲/总超时）。

use axum::body::Body;
use axum::http::header::CONTENT_LENGTH;
use axum::http::HeaderMap;
use futures::StreamExt;
use serde_json::{json, Value};

use crate::error::ApiError;

/// h3 readBody：Content-Type 为 application/json 时严格 JSON 解析（400 Invalid JSON body），
/// 其他类型尝试解析失败回退原始文本；空体 → Value::Null。
pub async fn read_body(body: Body, headers: &HeaderMap, content_type: &str) -> Result<Value, ApiError> {
    let bytes = read_bytes(body, headers, 16 * 1024 * 1024, None, None).await?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    if content_type == "application/json" {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) => Ok(v),
            Err(_) => Err(ApiError::with_status_message(400, "Bad Request", "Invalid JSON body")),
        }
    } else if content_type.starts_with("application/x-www-form-urlencoded") {
        // _parseURLEncodedBody：URLSearchParams → 对象；重复键 → 数组
        let mut map = serde_json::Map::new();
        for (k, v) in form_urlencoded::parse(&bytes) {
            let key = k.into_owned();
            let val = json!(v.into_owned());
            match map.remove(&key) {
                None => {
                    map.insert(key, val);
                }
                Some(existing) if existing.is_array() => {
                    let mut arr = existing.as_array().cloned().unwrap();
                    arr.push(val);
                    map.insert(key, Value::Array(arr));
                }
                Some(existing) => {
                    map.insert(key, json!([existing, val]));
                }
            }
        }
        Ok(Value::Object(map))
    } else {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) => Ok(v),
            Err(_) => Ok(Value::String(String::from_utf8_lossy(&bytes).to_string())),
        }
    }
}

/// media.js readUploadJson：Content-Length 预检 + 空闲/总超时 + 字节帽。
/// 返回解析后的 JSON 对象（非对象 → 400 请提交 JSON 对象）。
pub async fn read_upload_json(
    body: Body,
    headers: &HeaderMap,
    max_bytes: usize,
    idle_timeout_ms: u64,
    total_timeout_ms: u64,
) -> Result<Value, ApiError> {
    let too_big = || ApiError::too_large("请求体超过限制，请使用表单上传文件");
    let timed_out = || ApiError::timeout("上传超时，请重试");

    if let Some(len) = content_length(headers) {
        if len > max_bytes as u64 {
            drain_body(body, idle_timeout_ms).await;
            return Err(too_big());
        }
    }

    let bytes = read_bytes(body, headers, max_bytes, Some(idle_timeout_ms), Some(total_timeout_ms))
        .await
        .map_err(|e| e)?;
    if bytes.is_empty() {
        return Err(ApiError::bad_request("请提交 JSON 对象"));
    }
    let value = serde_json::from_slice::<Value>(&bytes).map_err(|_| ApiError::bad_request("请提交 JSON 对象"))?;
    if !value.is_object() {
        return Err(ApiError::bad_request("请提交 JSON 对象"));
    }
    Ok(value)
}

pub fn content_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
}

/// 早退响应前排空请求体（Node http 自动排水；上限 16MB，空闲 30s 防挂死）。
pub async fn drain_body(body: Body, idle_timeout_ms: u64) {
    use futures::StreamExt;
    let mut stream = body.into_data_stream();
    drain_remaining(&mut stream, idle_timeout_ms).await;
}

async fn drain_remaining<S>(stream: &mut S, idle_timeout_ms: u64)
where
    S: futures::Stream<Item = Result<axum::body::Bytes, axum::Error>> + Unpin + ?Sized,
{
    use futures::StreamExt;
    let mut drained: usize = 0;
    const DRAIN_HARD_CAP: usize = 16 * 1024 * 1024;
    while drained < DRAIN_HARD_CAP {
        let next = stream.next();
        let mut fut = std::pin::pin!(next);
        let polled = tokio::select! {
            chunk = &mut fut => chunk,
            _ = tokio::time::sleep(std::time::Duration::from_millis(idle_timeout_ms.max(30_000))) => break,
        };
        match polled {
            Some(Ok(bytes)) => drained += bytes.len(),
            _ => break,
        }
    }
}

/// 流式读取字节，可选空闲/总超时。超过 max_bytes 时先排空剩余（Node http
/// 自动排水语义，防 hyper 关闭连接致客户端 EPIPE）再由调用方映射 413。
pub async fn read_bytes(
    mut body: Body,
    _headers: &HeaderMap,
    max_bytes: usize,
    idle_timeout_ms: Option<u64>,
    total_timeout_ms: Option<u64>,
) -> Result<Vec<u8>, ApiError> {
    use tokio::time::Instant;

    let mut stream = body.into_data_stream();
    let total_start = Instant::now();
    let mut size: usize = 0;
    let mut chunks: Vec<Vec<u8>> = Vec::new();

    loop {
        let next = stream.next();
        let mut fut = std::pin::pin!(next);
        loop {
            let polled = tokio::select! {
                chunk = &mut fut => chunk,
                _ = tokio::time::sleep(std::time::Duration::from_millis(idle_timeout_ms.unwrap_or(86_400_000))) => {
                    return Err(ApiError::timeout("上传超时，请重试"));
                }
            };
            match polled {
                Some(Ok(bytes)) => {
                    size += bytes.len();
                    if size > max_bytes {
                        drain_remaining(&mut stream, idle_timeout_ms.unwrap_or(86_400_000)).await;
                        return Err(ApiError::too_large("__BODY_TOO_LARGE__"));
                    }
                    chunks.push(bytes.to_vec());
                    break;
                }
                Some(Err(_)) => return Err(ApiError::bad_request("读取请求体失败")),
                None => {
                    let mut out = Vec::with_capacity(size);
                    for c in chunks {
                        out.extend_from_slice(&c);
                    }
                    return Ok(out);
                }
            }
        }
        if let Some(total) = total_timeout_ms {
            if total_start.elapsed().as_millis() as u64 > total {
                return Err(ApiError::timeout("上传超时，请重试"));
            }
        }
    }
}
