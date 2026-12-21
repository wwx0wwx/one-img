//! /api/apikeys*：API Key 管理（admin）——列表掩码/创建/更新（含 regenerate）/删除（默认 Key 保护）。

use axum::extract::{ConnectInfo, Path, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;

use crate::error::ApiError;
use crate::models::ApiKey;
use crate::routes::{ctx, respond, Api};
use crate::state::AppState;
use crate::utils::{iso_now, sha256_hex, uuid_v4};

fn serialize_masked(key: &ApiKey) -> serde_json::Value {
    let masked = match &key.key_prefix {
        Some(p) if !p.is_empty() => format!("{}****", p),
        _ => "****".to_string(),
    };
    json!({
        "id": key.id,
        "key": masked,
        "keyPrefix": key.key_prefix,
        "name": key.name,
        "isDefault": key.is_default,
        "enabled": key.enabled,
        "ownerUserId": key.owner_user_id,
        "ownerUsername": key.owner_username,
        "createdAt": key.created_at,
        "updatedAt": key.updated_at,
    })
}

/// 明文 sk- + 24 字节 hex = 51 字符。
pub fn generate_api_key() -> String {
    use rand::RngCore;
    let mut buf = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut buf);
    format!("sk-{}", hex::encode(buf))
}

pub fn hash_api_key(key: &str) -> String {
    sha256_hex(key.as_bytes())
}

pub async fn list(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/apikeys"),
        Some(addr),
    );
    let result = (|| async {
        crate::auth::require_admin(&state, &headers, "/api/apikeys")?;
        let mut keys = state.db.list_apikeys();
        keys.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        Ok(json!({ "success": true, "data": keys.iter().map(serialize_masked).collect::<Vec<_>>() }))
    })()
    .await;
    respond(result, &req.url)
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/apikeys"),
        Some(addr),
    );
    let result = create_inner(&state, &headers, body).await;
    respond(result, &req.url)
}

async fn create_inner(state: &Arc<AppState>, headers: &HeaderMap, body: axum::body::Body) -> Api {
    crate::auth::require_admin(state, headers, "/api/apikeys")?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let owner_user_id = body
        .get("ownerUserId")
        .map(|v| match v {
            serde_json::Value::String(s) => s.trim().to_string(),
            serde_json::Value::Null => String::new(),
            other => other.to_string().trim().to_string(),
        })
        .unwrap_or_default()
        .trim()
        .to_string();

    if name.is_empty() {
        return Err(ApiError::bad_request("请输入 API Key 名称"));
    }
    if owner_user_id.is_empty() {
        return Err(ApiError::bad_request("请选择 API Key 归属用户"));
    }

    let owner_user = state
        .db
        .find_user_by_id_active(&owner_user_id)
        .ok_or_else(|| ApiError::bad_request("归属用户不存在或已被禁用"))?;

    let api_key = generate_api_key();
    let api_key_hash = hash_api_key(&api_key);
    let key_prefix: String = api_key.chars().take(7).collect();

    let now = iso_now();
    let key = ApiKey {
        id: uuid_v4(),
        key: api_key_hash,
        key_prefix: Some(key_prefix.clone()),
        name: name.clone(),
        is_default: false,
        enabled: true,
        owner_user_id: Some(owner_user.id.clone()),
        owner_username: Some(owner_user.username.clone()),
        created_at: now.clone(),
        updated_at: now,
    };
    state.db.insert_apikey(&key)?;

    Ok(json!({
        "success": true,
        "message": "API Key 创建成功",
        "data": {
            "id": key.id,
            "key": api_key, // 明文仅一次性返回
            "keyPrefix": key_prefix,
            "name": key.name,
            "isDefault": key.is_default,
            "enabled": key.enabled,
            "ownerUserId": key.owner_user_id,
            "ownerUsername": key.owner_username,
            "createdAt": key.created_at,
        }
    }))
}

pub async fn update(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/apikeys/:id"),
        Some(addr),
    );
    let result = update_inner(&state, &headers, &id, body).await;
    respond(result, &req.url)
}

async fn update_inner(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    id: &str,
    body: axum::body::Body,
) -> Api {
    crate::auth::require_admin(state, headers, "/api/apikeys/:id")?;
    let _api_key = state
        .db
        .find_apikey_by_id(id)
        .ok_or_else(|| ApiError::not_found("API Key 不存在"))?;

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }

    let mut name_set: Option<String> = None;
    let mut key_set: Option<String> = None;
    let mut key_prefix_set: Option<String> = None;
    let mut enabled_set: Option<bool> = None;
    let mut owner_set: Option<Option<String>> = None;
    let mut owner_name_set: Option<Option<String>> = None;

    if let Some(v) = body.get("name") {
        let next = match v {
            serde_json::Value::String(s) => s.trim().to_string(),
            serde_json::Value::Null => String::new(),
            _ => String::new(),
        };
        if next.is_empty() {
            return Err(ApiError::bad_request("API Key 名称不能为空"));
        }
        name_set = Some(next);
    }

    if let Some(v) = body.get("enabled") {
        if !v.is_null() {
            enabled_set = Some(v == &json!(true));
        }
    }

    if let Some(v) = body.get("ownerUserId") {
        match v {
            serde_json::Value::Null => {
                owner_set = Some(None);
                owner_name_set = Some(None);
            }
            serde_json::Value::String(s) if s.trim().is_empty() => {
                owner_set = Some(None);
                owner_name_set = Some(None);
            }
            serde_json::Value::String(s) => {
                let owner = state
                    .db
                    .find_user_by_id_active(s.trim())
                    .ok_or_else(|| ApiError::bad_request("归属用户不存在或已被禁用"))?;
                owner_set = Some(Some(owner.id.clone()));
                owner_name_set = Some(Some(owner.username.clone()));
            }
            _ => {
                let owner = state
                    .db
                    .find_user_by_id_active(&v.to_string())
                    .ok_or_else(|| ApiError::bad_request("归属用户不存在或已被禁用"))?;
                owner_set = Some(Some(owner.id.clone()));
                owner_name_set = Some(Some(owner.username.clone()));
            }
        }
    }

    let regenerate = body
        .get("regenerate")
        .map(|v| v == &json!(true))
        .unwrap_or(false)
        || body
            .get("regenerate")
            .and_then(|v| v.as_str())
            .map(|s| !s.is_empty())
            .unwrap_or(false);
    let new_key = if regenerate {
        let k = generate_api_key();
        key_set = Some(hash_api_key(&k));
        key_prefix_set = Some(k.chars().take(7).collect());
        Some(k)
    } else {
        None
    };

    state.db.update_apikey_set(
        id,
        name_set.as_deref(),
        key_set.as_deref(),
        key_prefix_set.as_deref(),
        enabled_set,
        owner_set.as_ref().map(|o| o.as_deref()),
        owner_name_set.as_ref().map(|o| o.as_deref()),
    )?;

    let updated = state
        .db
        .find_apikey_by_id(id)
        .ok_or_else(|| ApiError::internal("更新 API Key 失败"))?;

    // 仅重新生成时一次性返回完整 key
    let key_value = if regenerate {
        json!(new_key.unwrap_or_default())
    } else {
        json!(match &updated.key_prefix {
            Some(p) if !p.is_empty() => format!("{}****", p),
            _ => "****".to_string(),
        })
    };

    Ok(json!({
        "success": true,
        "message": "API Key 更新成功",
        "data": {
            "id": updated.id,
            "key": key_value,
            "keyPrefix": updated.key_prefix,
            "name": updated.name,
            "isDefault": updated.is_default,
            "enabled": updated.enabled,
            "ownerUserId": updated.owner_user_id,
            "ownerUsername": updated.owner_username,
            "createdAt": updated.created_at,
            "updatedAt": updated.updated_at,
        }
    }))
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/apikeys/:id"),
        Some(addr),
    );
    let result = (|| async {
        crate::auth::require_admin(&state, &headers, "/api/apikeys/:id")?;
        let api_key = state
            .db
            .find_apikey_by_id(&id)
            .ok_or_else(|| ApiError::not_found("API Key 不存在"))?;
        if api_key.is_default {
            return Err(ApiError::bad_request("默认 API Key 不能删除，只能更新"));
        }
        state.db.delete_apikey(&id)?;
        Ok(json!({ "success": true, "message": "API Key 删除成功" }))
    })()
    .await;
    respond(result, &req.url)
}
