//! h3/Nitro 风格错误与响应包络。
//!
//! 生产环境错误体（nitropack prod.mjs defaultHandler）：
//! ```json
//! {
//!   "error": true,
//!   "url": "http://host/path?query",
//!   "statusCode": 400,
//!   "statusMessage": "Server Error",
//!   "message": "中文消息"
//! }
//! ```
//! （data 为 undefined 时 JSON.stringify 丢弃；createError 不填 statusMessage → 默认 "Server Error"）
//! 响应头：content-type application/json、x-content-type-options nosniff、x-frame-options DENY、
//! referrer-policy no-referrer、content-security-policy script-src 'none'; frame-ancestors 'none';、
//! cache-control no-cache。缩进与 JSON.stringify(body, null, 2) 一致。

use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

/// 业务错误（对应 createError({statusCode, message})）。
#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
}

impl ApiError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        ApiError { status, message: message.into() }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(400, message)
    }
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(401, message)
    }
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(403, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, message)
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(409, message)
    }
    pub fn too_large(message: impl Into<String>) -> Self {
        Self::new(413, message)
    }
    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(408, message)
    }
    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self::new(429, message)
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(500, message)
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.status, self.message)
    }
}

impl std::error::Error for ApiError {}

impl From<rusqlite::Error> for ApiError {
    fn from(err: rusqlite::Error) -> Self {
        crate::log_error!("[Database] 数据库操作失败: {}", err);
        ApiError::internal("服务器内部错误")
    }
}

/// Nitro 生产错误渲染（带请求 URL 回显与固定错误头）。
pub fn render_error(err: &ApiError, url: &str) -> Response {
    let body = json!({
        "error": true,
        "url": url,
        "statusCode": err.status,
        "statusMessage": "Server Error",
        "message": err.message,
    });
    let mut builder = Response::builder()
        .status(StatusCode::from_u16(err.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-content-type-options", "nosniff")
        .header("x-frame-options", "DENY")
        .header("referrer-policy", "no-referrer")
        .header("content-security-policy", "script-src 'none'; frame-ancestors 'none';")
        .header(header::CACHE_CONTROL, "no-cache");
    if let Some(hv) = HeaderValue::from_str(url).ok() {
        // url 含非 ASCII 时跳过（h3 会原样写入；此处防御性处理）
        builder = builder.header("x-oneimg-error-url", hv);
    }
    builder
        .body(axum::body::Body::from(serde_json::to_string_pretty(&body).unwrap_or_default()))
        .unwrap()
}

// ---------- 成功包络 ----------

pub fn ok_json(value: Value) -> Response {
    into_json_response(value)
}

/// `{ success: true }`
pub fn ok() -> Value {
    json!({ "success": true })
}

/// `{ success: true, message }`
pub fn ok_msg(message: &str) -> Value {
    json!({ "success": true, "message": message })
}

/// `{ success: true, message, data }`
pub fn ok_msg_data(message: &str, data: Value) -> Value {
    json!({ "success": true, "message": message, "data": data })
}

/// `{ success: true, data }`
pub fn ok_data(data: Value) -> Value {
    json!({ "success": true, "data": data })
}

pub fn into_json_response(value: Value) -> Response {
    let body = serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string());
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(body))
        .unwrap()
}

/// 重建请求 URL（getRequestURL 语义：协议 http、Host 头、path?query）。
pub fn request_url(headers: &HeaderMap, uri: &axum::http::Uri) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost");
    format!("http://{}{}", host, uri)
}
