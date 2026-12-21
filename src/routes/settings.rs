//! /api/settings*：应用设置 GET/PUT、公开设置、统计缓存、公告预览。
//! （cleanup/recover/hard-delete 属 M7 回收站面）

use axum::body::Body;
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

use crate::announce;
use crate::bootstrap::default_app_settings;
use crate::error::ApiError;
use crate::media_service;
use crate::routes::{ctx, respond, Api};
use crate::state::AppState;

fn announcement_default() -> Value {
    json!({ "enabled": false, "content": "", "displayType": "modal" })
}

/// validateAssetUrl：`/` 相对（非 //）、png/jpeg/jpg/gif/webp/avif data-URI、无 userinfo 的 http(s)。
fn validate_asset_url(raw: &str, label: &str) -> Result<String, ApiError> {
    let val = raw.trim().to_string();
    if val.is_empty() {
        return Ok(String::new());
    }
    if val.starts_with('/') && !val.starts_with("//") {
        return Ok(val);
    }
    static DATA_URI: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| {
        regex::Regex::new(
            r"(?i)^data:image/(?:png|jpeg|jpg|gif|webp|avif);base64,[A-Za-z0-9+/=\s]+$",
        )
        .unwrap()
    });
    if DATA_URI.is_match(&val) {
        return Ok(val);
    }
    if let Ok(parsed) = url::Url::parse(&val) {
        if (parsed.scheme() == "http" || parsed.scheme() == "https")
            && parsed.username().is_empty()
            && parsed.password().is_none()
        {
            return Ok(val);
        }
    }
    Err(ApiError::bad_request(format!(
        "{} 仅支持 HTTP/HTTPS 图片链接、站内相对路径或常见图片 Data URI",
        label
    )))
}

pub async fn get_settings(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/settings"),
        Some(addr),
    );
    let result: Result<Value, ApiError> = (|| async {
        crate::auth::require_admin(&state, &headers, "/api/settings")?;
        let settings = state
            .db
            .try_get_setting("appSettings")
            .map_err(|_| ApiError::internal("获取设置失败"))?;
        let deleted_count = state
            .db
            .try_count_deleted()
            .map_err(|_| ApiError::internal("获取设置失败"))?;
        match settings {
            None => Ok(json!({
                "success": true,
                "data": {
                    "appName": "OneImg",
                    "appLogo": "",
                    "backgroundUrl": "",
                    "backgroundBlur": 0,
                    "siteUrl": "",
                    "appDescription": "OneImg 是一个面向个人使用的媒体床，统一管理图片与视频。",
                    "deletedImagesCount": deleted_count,
                    "announcement": announcement_default(),
                }
            })),
            Some(value) => {
                let mut announcement = announcement_default();
                if let Some(stored) = value.get("announcement").and_then(|v| v.as_object()) {
                    for (k, v) in stored {
                        announcement[k] = v.clone();
                    }
                }
                let str_or = |key: &str, default: &str| -> String {
                    value.get(key).and_then(|v| v.as_str()).unwrap_or(default).to_string()
                };
                Ok(json!({
                    "success": true,
                    "data": {
                        "supportContact": str_or("supportContact", ""),
                        "appName": str_or("appName", "OneImg"),
                        "appLogo": str_or("appLogo", ""),
                        "backgroundUrl": str_or("backgroundUrl", ""),
                        "backgroundBlur": value.get("backgroundBlur").and_then(|v| v.as_i64()).unwrap_or(0),
                        "siteUrl": str_or("siteUrl", ""),
                        "appDescription": str_or("appDescription", "OneImg 是一个面向个人使用的媒体床，统一管理图片与视频。"),
                        "deletedImagesCount": deleted_count,
                        "announcement": announcement,
                    }
                }))
            }
        }
    })()
    .await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => {
            crate::log_error!("[Settings] 获取应用设置失败: {}", e);
            respond(Err(ApiError::internal("获取设置失败")), &req.url)
        }
        Err(e) => respond(Err(e), &req.url),
    }
}

pub async fn put_settings(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/settings"),
        Some(addr),
    );
    let result = put_settings_inner(&state, &headers, body).await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => {
            crate::log_error!("[Settings] 更新应用设置失败: {}", e);
            respond(Err(ApiError::internal("保存设置失败")), &req.url)
        }
        Err(e) => respond(Err(e), &req.url),
    }
}

async fn put_settings_inner(state: &Arc<AppState>, headers: &HeaderMap, body: Body) -> Api {
    crate::auth::require_admin(state, headers, "/api/settings")?;

    let current_value = state
        .db
        .try_get_setting("appSettings")
        .map_err(|_| ApiError::internal("读取当前设置失败"))?
        .unwrap_or_else(default_app_settings);
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }

    let mut updated = current_value.clone();
    let has = |key: &str| body.get(key).map(|v| !v.is_null()).unwrap_or(false);

    if has("supportContact") {
        let raw = body["supportContact"].as_str().unwrap_or("");
        updated["supportContact"] = json!(raw.trim().chars().take(200).collect::<String>());
    }
    if has("appName") {
        let raw = body["appName"].as_str().unwrap_or("OneImg");
        let trimmed: String = raw.trim().chars().take(64).collect();
        updated["appName"] = json!(if trimmed.is_empty() {
            "OneImg".to_string()
        } else {
            trimmed
        });
    }
    if has("appLogo") {
        updated["appLogo"] = json!(validate_asset_url(
            body["appLogo"].as_str().unwrap_or(""),
            "Logo URL"
        )?);
    }
    if has("backgroundUrl") {
        updated["backgroundUrl"] = json!(validate_asset_url(
            body["backgroundUrl"].as_str().unwrap_or(""),
            "背景图片 URL"
        )?);
    }
    if has("backgroundBlur") {
        let raw = &body["backgroundBlur"];
        let parsed = match raw {
            Value::Number(n) => n.as_f64().and_then(|f| Some(f as i64)),
            Value::String(s) => crate::routes::blacklist::js_parse_int(&s),
            _ => None,
        };
        let blur = parsed.unwrap_or(0).clamp(0, 20);
        updated["backgroundBlur"] = json!(blur);
    }
    if has("siteUrl") {
        let mut site_url = body["siteUrl"].as_str().unwrap_or("").trim().to_string();
        if !site_url.is_empty() {
            match url::Url::parse(&site_url) {
                Ok(u)
                    if (u.scheme() == "http" || u.scheme() == "https")
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.query().is_none()
                        && u.fragment().is_none() => {}
                _ => return Err(ApiError::bad_request("请填写有效的 HTTP 或 HTTPS 站点地址")),
            }
            site_url = site_url.trim_end_matches('/').to_string();
        }
        updated["siteUrl"] = json!(site_url);
    }
    if has("appDescription") {
        let raw = body["appDescription"].as_str().unwrap_or("");
        let trimmed = raw.trim().to_string();
        updated["appDescription"] = json!(if trimmed.is_empty() {
            "OneImg 是一个面向个人使用的媒体床，统一管理图片与视频。".to_string()
        } else {
            trimmed
        });
    }
    if has("announcement") {
        let ann = &body["announcement"];
        if ann.is_null() {
            updated["announcement"] = announcement_default();
        } else if ann.is_object() {
            let current_ann = updated
                .get("announcement")
                .cloned()
                .unwrap_or_else(announcement_default);
            let enabled = if ann.get("enabled").map(|v| !v.is_null()).unwrap_or(false) {
                ann["enabled"].as_bool().unwrap_or(false)
            } else {
                current_ann
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            };
            let content = if ann.get("content").map(|v| !v.is_null()).unwrap_or(false) {
                announce::sanitize_announcement_html(ann["content"].as_str().unwrap_or(""))
            } else {
                current_ann
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string()
            };
            let display_type = if ann
                .get("displayType")
                .map(|v| !v.is_null())
                .unwrap_or(false)
            {
                let dt = ann["displayType"].as_str().unwrap_or("modal");
                if dt == "modal" || dt == "banner" {
                    dt.to_string()
                } else {
                    "modal".to_string()
                }
            } else {
                current_ann
                    .get("displayType")
                    .and_then(|v| v.as_str())
                    .unwrap_or("modal")
                    .to_string()
            };
            updated["announcement"] =
                json!({ "enabled": enabled, "content": content, "displayType": display_type });
        }
    }

    state
        .db
        .upsert_setting("appSettings", &updated)
        .map_err(|e| {
            crate::log_error!("[Settings] 写入 appSettings 失败: {}", e);
            ApiError::internal("保存设置失败")
        })?;
    let saved = state
        .db
        .try_get_setting("appSettings")
        .map_err(|_| ApiError::internal("保存设置失败"))?
        .unwrap_or(updated);
    Ok(json!({ "success": true, "message": "设置已保存", "data": saved }))
}

pub async fn get_public(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/settings/public"),
        Some(addr),
    );
    let result: Result<Value, ApiError> = (|| async {
        let value = state.db.get_setting("appSettings");
        let str_or = |v: &Value, key: &str, default: &str| -> String {
            v.get(key).and_then(|x| x.as_str()).unwrap_or(default).to_string()
        };
        match value {
            Some(v) => {
                let mut announcement = announcement_default();
                if let Some(stored) = v.get("announcement").and_then(|x| x.as_object()) {
                    for (k, val) in stored {
                        announcement[k] = val.clone();
                    }
                }
                Ok(json!({
                    "success": true,
                    "data": {
                        "supportContact": str_or(&v, "supportContact", ""),
                        "appName": str_or(&v, "appName", "OneImg"),
                        "appLogo": str_or(&v, "appLogo", ""),
                        "backgroundUrl": str_or(&v, "backgroundUrl", ""),
                        "backgroundBlur": v.get("backgroundBlur").and_then(|x| x.as_i64()).unwrap_or(0),
                        "announcement": announcement,
                    }
                }))
            }
            None => {
                let d = default_app_settings();
                Ok(json!({
                    "success": true,
                    "data": {
                        "appName": d["appName"],
                        "appLogo": d["appLogo"],
                        "backgroundUrl": d["backgroundUrl"],
                        "backgroundBlur": d["backgroundBlur"],
                        "announcement": d["announcement"],
                    }
                }))
            }
        }
    })()
    .await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => {
            crate::log_error!("[Settings] 获取公共应用设置失败: {}", e);
            respond(Err(ApiError::internal("获取设置失败")), &req.url)
        }
        Err(e) => respond(Err(e), &req.url),
    }
}

/// GET /api/settings/stats：60s 缓存按媒体代数；?refresh=true 绕过。
pub async fn get_stats(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(query): Query<Value>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/settings/stats"),
        Some(addr),
    );
    let result: Result<Value, ApiError> = (|| async {
        crate::auth::require_admin(&state, &headers, "/api/settings/stats")?;
        let force_refresh = query.get("refresh").and_then(|v| v.as_str()) == Some("true");
        let generation = state.db.media_generation() as i64;
        {
            let cache = state.stats_cache.lock().unwrap();
            let (cached_gen, cached) = &*cache;
            if !force_refresh && *cached_gen == generation {
                if let Some((_gen, data, at)) = cached {
                    if at.elapsed().as_millis() < 60_000 {
                        return Ok(json!({ "success": true, "data": data, "cached": true }));
                    }
                }
            }
        }
        let stats = media_service::get_media_stats(&state)?;
        let fresh_generation = state.db.media_generation() as i64;
        let mut cache = state.stats_cache.lock().unwrap();
        if generation == fresh_generation {
            *cache = (
                generation,
                Some((generation as u64, stats.clone(), std::time::Instant::now())),
            );
        }
        Ok(json!({ "success": true, "data": stats, "cached": false }))
    })()
    .await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => {
            crate::log_error!("[Settings] 获取统计数据失败: {}", e);
            respond(Err(ApiError::internal("获取统计数据失败")), &req.url)
        }
        Err(e) => respond(Err(e), &req.url),
    }
}

/// POST /api/settings/preview：公告消毒预览（返回 {content}，无包络）。
pub async fn preview(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/settings/preview"),
        Some(addr),
    );
    let result: Result<Value, ApiError> = (|| async {
        crate::auth::require_admin(&state, &headers, "/api/settings/preview")?;
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let body = crate::body::read_body(body, &headers, content_type)
            .await
            .unwrap_or(Value::Null);
        let content = body.get("content").and_then(|v| v.as_str()).unwrap_or("");
        Ok(json!({ "content": announce::sanitize_announcement_html(content) }))
    })()
    .await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) => respond(Err(e), &req.url),
    }
}
