//! /api/users*：用户管理（admin）——列表/创建/更新（守卫：不能禁用自己、最后管理员保护）。

use axum::extract::{ConnectInfo, Path, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;

use crate::error::ApiError;
use crate::models::User;
use crate::routes::{ctx, respond, Api};
use crate::state::AppState;

const PATH_LIST: &str = "/api/users";
const PATH_ITEM: &str = "/api/users/:id";

/// JS /[\u0000-\u001f\u007f<>]/
fn has_forbidden_username_char(s: &str) -> bool {
    s.chars()
        .any(|c| (('\u{0}'..='\u{1f}').contains(&c)) || c == '\u{7f}' || c == '<' || c == '>')
}

pub async fn list(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/users"),
        Some(addr),
    );
    let result = (|| async {
        crate::auth::require_admin(&state, &headers, PATH_LIST)?;
        let mut users = state.db.list_users();
        users.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(json!({ "success": true, "data": users.iter().map(|u| u.sanitize()).collect::<Vec<_>>() }))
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
        &axum::http::Uri::from_static("/api/users"),
        Some(addr),
    );
    let result = create_inner(&state, &headers, body).await;
    respond(result, &req.url)
}

async fn create_inner(state: &Arc<AppState>, headers: &HeaderMap, body: axum::body::Body) -> Api {
    crate::auth::require_admin(state, headers, PATH_LIST)?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }
    let username = match body.get("username") {
        Some(serde_json::Value::String(s)) => s.trim().to_string(),
        _ => return Err(ApiError::bad_request("用户名和密码格式错误")),
    };
    let password = match body.get("password") {
        Some(serde_json::Value::String(s)) => s.clone(), // 密码不做 trim
        _ => return Err(ApiError::bad_request("用户名和密码格式错误")),
    };

    if username.chars().count() < 3 || username.chars().count() > 64 {
        return Err(ApiError::bad_request("用户名长度需为 3 到 64 位"));
    }
    if has_forbidden_username_char(&username) {
        return Err(ApiError::bad_request("用户名包含不支持的字符"));
    }
    if password.chars().count() < 8 || password.chars().count() > 128 {
        return Err(ApiError::bad_request("密码长度需为 8 到 128 位"));
    }

    if state.db.find_user_by_username(&username).is_some() {
        return Err(ApiError::bad_request("用户名已存在"));
    }

    let hashed = tokio::task::spawn_blocking(move || bcrypt::hash(&password, 10))
        .await
        .map_err(|_| ApiError::internal("用户创建失败"))?
        .map_err(|_| ApiError::internal("用户创建失败"))?;

    let now = crate::utils::iso_now();
    let user = User {
        id: crate::utils::uuid_v4(),
        username,
        password: hashed,
        role: "user".to_string(),
        status: "active".to_string(),
        require_password_change: false,
        token_version: 1,
        created_at: now.clone(),
        updated_at: now,
        last_login_at: None,
    };
    state.db.insert_user(&user).map_err(|e| {
        if let rusqlite::Error::SqliteFailure(err, _) = &e {
            if err.code == rusqlite::ErrorCode::ConstraintViolation {
                return ApiError::bad_request("用户名已存在");
            }
        }
        ApiError::from(e)
    })?;
    Ok(json!({ "success": true, "message": "用户创建成功", "data": user.sanitize() }))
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
        &axum::http::Uri::from_static("/api/users/:id"),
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
    let admin = crate::auth::require_admin(state, headers, PATH_ITEM)?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }

    let user = state
        .db
        .find_user_by_id(id)
        .ok_or_else(|| ApiError::not_found("用户不存在"))?;

    let mut username_set: Option<String> = None;
    let mut password_set: Option<String> = None;
    let mut status_set: Option<String> = None;
    let mut role_set: Option<String> = None;
    let mut revoke_tokens = false;
    let mut renamed_to: Option<String> = None;

    if let Some(v) = body.get("username") {
        let username = match v {
            serde_json::Value::String(s) => s.trim().to_string(),
            _ => return Err(ApiError::bad_request("用户名格式错误")),
        };
        if username.chars().count() < 3 || username.chars().count() > 64 {
            return Err(ApiError::bad_request("用户名长度需为 3 到 64 位"));
        }
        if has_forbidden_username_char(&username) {
            return Err(ApiError::bad_request("用户名包含不支持的字符"));
        }
        if username != user.username {
            if let Some(exists) = state.db.find_user_by_username(&username) {
                if exists.id != id {
                    return Err(ApiError::bad_request("用户名已存在"));
                }
            }
            username_set = Some(username.clone());
            renamed_to = Some(username);
            revoke_tokens = true;
        }
    }

    if let Some(v) = body.get("password") {
        if !v.is_null() {
            let plain = match v {
                serde_json::Value::String(s) => s.clone(),
                _ => return Err(ApiError::bad_request("密码格式错误")),
            };
            if plain.chars().count() < 8 || plain.chars().count() > 128 {
                return Err(ApiError::bad_request("密码长度需为 8 到 128 位"));
            }
            let hashed = tokio::task::spawn_blocking(move || bcrypt::hash(&plain, 10))
                .await
                .map_err(|_| ApiError::internal("用户更新失败"))?
                .map_err(|_| ApiError::internal("用户更新失败"))?;
            password_set = Some(hashed);
            // 管理员重置密码 → requirePasswordChange:true + 撤销全部旧 token（与其他字段合并为一次更新）
        }
    }

    if let Some(v) = body.get("status") {
        let next = if *v == json!("disabled") {
            "disabled"
        } else {
            "active"
        };
        status_set = Some(next.to_string());
        if next == "disabled" {
            revoke_tokens = true;
        }
    }

    if let Some(v) = body.get("role") {
        let next = if *v == json!("admin") {
            "admin"
        } else {
            "user"
        };
        if user.role == "admin" && next != "admin" {
            let active_admins = state.db.count_active_admins();
            if active_admins <= 1 {
                return Err(ApiError::bad_request("不能降级唯一的管理员账户"));
            }
        }
        if next != user.role {
            role_set = Some(next.to_string());
            revoke_tokens = true;
        }
    }

    if id == admin.id && status_set.as_deref() == Some("disabled") {
        return Err(ApiError::bad_request("不能禁用当前管理员账户"));
    }

    let mut tv_set: Option<i64> = None;
    if password_set.is_some() || revoke_tokens {
        tv_set = Some(user.token_version.max(1) + 1);
    }
    let rpc_set = if password_set.is_some() {
        Some(true)
    } else {
        None
    };

    state
        .db
        .update_user_set(
            id,
            username_set.as_deref(),
            password_set.as_deref(),
            role_set.as_deref(),
            status_set.as_deref(),
            rpc_set,
            tv_set,
            None,
        )
        .map_err(|e| {
            if let rusqlite::Error::SqliteFailure(err, _) = &e {
                if err.code == rusqlite::ErrorCode::ConstraintViolation {
                    return ApiError::bad_request("用户名已存在");
                }
            }
            ApiError::from(e)
        })?;
    if let Some(renamed) = renamed_to {
        state.db.execute_media(
            "UPDATE media SET ownerName = ?2, uploadedBy = ?2 WHERE ownerId = ?1",
            rusqlite::params![id, renamed],
        );
        state.db.cascade_rename_apikeys(id, &renamed);
    }

    let updated = state
        .db
        .find_user_by_id(id)
        .ok_or_else(|| ApiError::internal("用户更新失败"))?;
    Ok(json!({ "success": true, "message": "用户更新成功", "data": updated.sanitize() }))
}
