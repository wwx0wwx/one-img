//! /api/upload-policy：统一策略端点（GET 掩码 / PUT revision 乐观并发）。

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

use crate::error::ApiError;
use crate::policy;
use crate::routes::{ctx, respond, Api};
use crate::state::AppState;

/// secretBox.maskSecret：≤4 → '****'，否则 '****' + 末 4 位。
pub fn mask_secret(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= 4 {
        return "****".to_string();
    }
    format!(
        "****{}",
        chars[chars.len() - 4..].iter().collect::<String>()
    )
}

pub async fn get_policy(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/upload-policy"),
        Some(addr),
    );
    let result: Result<Value, ApiError> = (|| async {
        crate::auth::require_admin(&state, &headers, "/api/upload-policy")?;
        let mut policy_value = policy::get_upload_policy(&state.db);
        // providers 的 apiKey 一律脱敏回显
        if let Some(providers) = policy_value
            .get_mut("contentSafety")
            .and_then(|cs| cs.get_mut("providers"))
            .and_then(|p| p.as_object_mut())
        {
            for (_, v) in providers.iter_mut() {
                if let Some(api_key) = v.get("apiKey").and_then(|k| k.as_str()) {
                    v["apiKey"] = json!(mask_secret(api_key));
                }
            }
        }
        Ok(json!({ "success": true, "data": policy_value }))
    })()
    .await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) => respond(Err(e), &req.url),
    }
}

pub async fn put_policy(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/upload-policy"),
        Some(addr),
    );
    let result = put_policy_inner(&state, &headers, body).await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => {
            crate::log_error!("[Policy] 保存上传策略失败: {}", e);
            respond(Err(ApiError::internal("保存策略失败")), &req.url)
        }
        Err(e) => respond(Err(e), &req.url),
    }
}

async fn put_policy_inner(state: &Arc<AppState>, headers: &HeaderMap, body: Body) -> Api {
    crate::auth::require_admin(state, headers, "/api/upload-policy")?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }
    let next = policy::merge_policy_for_put(&state.db, &body)?;
    let saved = policy::save_upload_policy(&state.db, next, true)?;
    Ok(json!({ "success": true, "message": "上传策略已保存", "data": saved }))
}
