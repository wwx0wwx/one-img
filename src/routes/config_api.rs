//! /api/config/public|private：旧版配置视图（读写均映射 uploadPolicy 策略域）。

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

fn flat_view(policy: &Value) -> Value {
    let flat = policy::processing_to_flat(&policy["processing"]);
    json!({
        "enableCompression": flat["enableCompression"],
        "compressionQuality": flat["compressionQuality"],
        "convertToWebp": flat["convertToWebp"],
        "convertToPng": flat["convertToPng"],
        "rateLimit": policy["limits"]["anonymousPerMin"],
        "allowConcurrent": policy["allowConcurrent"],
        "contentSafety": policy["contentSafety"],
    })
}

pub async fn get_public(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/config/public"),
        Some(addr),
    );
    let result: Result<Value, ApiError> = (|| async {
        let user = crate::auth::get_auth_user(&state, &headers);
        let is_admin = user.as_ref().map(|u| u.is_admin()).unwrap_or(false);
        let policy_value = policy::get_upload_policy(&state.db);
        let view = flat_view(&policy_value);
        if !is_admin {
            return Ok(
                json!({ "success": true, "data": { "allowConcurrent": view["allowConcurrent"] } }),
            );
        }
        Ok(json!({ "success": true, "data": view }))
    })()
    .await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => {
            crate::log_error!("[Config] 获取公共 API 配置失败: {}", e);
            respond(Err(ApiError::internal("获取配置失败")), &req.url)
        }
        Err(e) => respond(Err(e), &req.url),
    }
}

pub async fn put_public(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/config/public"),
        Some(addr),
    );
    let result = put_public_inner(&state, &headers, body).await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => {
            crate::log_error!("[Config] 更新公共 API 配置失败: {}", e);
            respond(Err(ApiError::internal("保存配置失败")), &req.url)
        }
        Err(e) => respond(Err(e), &req.url),
    }
}

async fn put_public_inner(state: &Arc<AppState>, headers: &HeaderMap, body: Body) -> Api {
    crate::auth::require_admin(state, headers, "/api/config/public")?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }

    let current = policy::get_upload_policy(&state.db);

    // contentSafety 合并：默认 + 现值 + body，providers 逐名浅合并，apiKey 一律剥离
    let mut content_safety = current["contentSafety"].clone();
    if let Some(cs) = body.get("contentSafety") {
        if !cs.is_null() {
            if let Some(provider) = cs.get("provider").and_then(|p| p.as_str()) {
                let provider_config = cs
                    .get("providers")
                    .and_then(|ps| ps.get(provider).map(|p| p.clone()))
                    .unwrap_or(json!({}));
                policy::validate_provider_config(provider, &provider_config)
                    .map_err(ApiError::bad_request)?;
            }
            let mut merged_providers = current["contentSafety"]["providers"].clone();
            if let Some(body_providers) = cs.get("providers").and_then(|p| p.as_object()) {
                for (key, fields) in body_providers {
                    let mut merged = merged_providers.get(key).cloned().unwrap_or(json!({}));
                    if let (Some(mo), Some(fo)) = (merged.as_object_mut(), fields.as_object()) {
                        for (k, v) in fo {
                            mo.insert(k.clone(), v.clone());
                        }
                    }
                    // 客户端回传 apiKey 一律剥离（厂商密钥只允许来自服务端环境变量）
                    merged["apiKey"] = json!("");
                    merged_providers[key] = merged;
                }
            }
            let mut new_cs = policy::default_content_safety_config();
            // 现值浅覆盖
            if let (Some(target), Some(cur)) =
                (new_cs.as_object_mut(), current["contentSafety"].as_object())
            {
                for (k, v) in cur {
                    target.insert(k.clone(), v.clone());
                }
            }
            if let (Some(target), Some(incoming)) = (new_cs.as_object_mut(), cs.as_object()) {
                for (k, v) in incoming {
                    target.insert(k.clone(), v.clone());
                }
            }
            if let Some(auto) = cs.get("autoBlacklistIp") {
                new_cs["autoBlacklistIp"] = json!(auto.as_bool().unwrap_or(
                    current["contentSafety"]["autoBlacklistIp"]
                        .as_bool()
                        .unwrap_or(false)
                ));
            } else {
                new_cs["autoBlacklistIp"] = current["contentSafety"]["autoBlacklistIp"].clone();
            }
            new_cs["providers"] = merged_providers;
            content_safety = new_cs;
        }
    }

    let rate_limit = body.get("rateLimit").and_then(|v| v.as_f64());
    let mut next = current.clone();
    next["revision"] = current["revision"].clone();
    next["processing"] = policy::merge_processing(&current["processing"], &body);
    next["limits"]["anonymousPerMin"] = match rate_limit {
        Some(n) if n > 0.0 => json!(n.round() as u64),
        _ => current["limits"]["anonymousPerMin"].clone(),
    };
    next["allowConcurrent"] = body
        .get("allowConcurrent")
        .cloned()
        .unwrap_or(current["allowConcurrent"].clone());
    next["contentSafety"] = content_safety;

    let saved = policy::save_upload_policy(&state.db, next, false)?;

    Ok(json!({
        "success": true,
        "message": "配置已保存",
        "data": {
            "enableCompression": saved["processing"]["enableCompression"],
            "compressionQuality": saved["processing"]["quality"],
            "convertToWebp": json!(saved["processing"]["convertTo"] == "webp"),
            "convertToPng": json!(saved["processing"]["convertTo"] == "png"),
            "rateLimit": saved["limits"]["anonymousPerMin"],
            "allowConcurrent": saved["allowConcurrent"],
            "contentSafety": saved["contentSafety"],
        }
    }))
}

pub async fn get_private(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/config/private"),
        Some(addr),
    );
    let result: Result<Value, ApiError> = (|| async {
        crate::auth::require_admin(&state, &headers, "/api/config/private")?;
        let policy_value = policy::get_upload_policy(&state.db);
        let flat = policy::processing_to_flat(&policy_value["processing"]);
        Ok(json!({
            "success": true,
            "data": {
                "enableCompression": flat["enableCompression"],
                "compressionQuality": flat["compressionQuality"],
                "convertToWebp": flat["convertToWebp"],
                "convertToPng": flat["convertToPng"],
                "rateLimit": policy_value["limits"]["authenticatedPerMin"],
            }
        }))
    })()
    .await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => {
            crate::log_error!("[Config] 获取私有 API 配置失败: {}", e);
            respond(Err(ApiError::internal("获取配置失败")), &req.url)
        }
        Err(e) => respond(Err(e), &req.url),
    }
}

pub async fn put_private(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/config/private"),
        Some(addr),
    );
    let result = put_private_inner(&state, &headers, body).await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => {
            crate::log_error!("[Config] 更新私有 API 配置失败: {}", e);
            respond(Err(ApiError::internal("保存配置失败")), &req.url)
        }
        Err(e) => respond(Err(e), &req.url),
    }
}

async fn put_private_inner(state: &Arc<AppState>, headers: &HeaderMap, body: Body) -> Api {
    crate::auth::require_admin(state, headers, "/api/config/private")?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }

    let current = policy::get_upload_policy(&state.db);
    let rate_limit = body.get("rateLimit").and_then(|v| v.as_f64());
    let mut next = current.clone();
    next["revision"] = current["revision"].clone();
    next["processing"] = policy::merge_processing(&current["processing"], &body);
    next["limits"]["authenticatedPerMin"] = match rate_limit {
        Some(n) if n > 0.0 => json!(n.round() as u64),
        _ => current["limits"]["authenticatedPerMin"].clone(),
    };

    let saved = policy::save_upload_policy(&state.db, next, false)?;
    Ok(json!({
        "success": true,
        "message": "配置已保存",
        "data": {
            "enableCompression": saved["processing"]["enableCompression"],
            "compressionQuality": saved["processing"]["quality"],
            "convertToWebp": json!(saved["processing"]["convertTo"] == "webp"),
            "convertToPng": json!(saved["processing"]["convertTo"] == "png"),
            "rateLimit": saved["limits"]["authenticatedPerMin"],
        }
    }))
}
