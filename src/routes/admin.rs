//! /api/admin/password|username：自助改密（返回新 token、tv 撤销）与改名（级联）。

use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;

use crate::error::ApiError;
use crate::routes::{ctx, respond, Api};
use crate::state::AppState;

const PATH_PASSWORD: &str = "/api/admin/password";
const PATH_USERNAME: &str = "/api/admin/username";

/// JS /[\u0000-\u001f\u007f<>]/
fn has_forbidden_username_char(s: &str) -> bool {
    s.chars()
        .any(|c| (('\u{0}'..='\u{1f}').contains(&c)) || c == '\u{7f}' || c == '<' || c == '>')
}

pub async fn put_password(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/admin/password"),
        Some(addr),
    );
    let result = put_password_inner(&state, &headers, body).await;
    respond(result, &req.url)
}

async fn put_password_inner(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    body: axum::body::Body,
) -> Api {
    let user = crate::auth::require_auth_user(state, headers, PATH_PASSWORD)?;

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }
    let old_password = body.get("oldPassword").cloned().unwrap_or(json!(null));
    let new_password = body.get("newPassword").cloned().unwrap_or(json!(null));

    if old_password.is_null() || new_password.is_null() {
        return Err(ApiError::bad_request("请输入旧密码和新密码"));
    }
    let (old_password, new_password) = match (old_password.as_str(), new_password.as_str()) {
        (Some(o), Some(n)) => (o.to_string(), n.to_string()),
        _ => return Err(ApiError::bad_request("密码格式错误")),
    };
    if new_password.chars().count() < 8 {
        return Err(ApiError::bad_request("新密码长度至少 8 位"));
    }
    if old_password.chars().count() > 128 || new_password.chars().count() > 128 {
        return Err(ApiError::bad_request("密码长度不能超过 128 位"));
    }

    let db_user = state
        .db
        .find_user_by_id(&user.id)
        .ok_or_else(|| ApiError::not_found("用户不存在"))?;

    let valid = tokio::task::spawn_blocking({
        let p = old_password.clone();
        let h = db_user.password.clone();
        move || bcrypt::verify(&p, &h).unwrap_or(false)
    })
    .await
    .unwrap_or(false);
    if !valid {
        return Err(ApiError::bad_request("旧密码错误"));
    }

    let hashed = tokio::task::spawn_blocking(move || bcrypt::hash(&new_password, 10))
        .await
        .map_err(|_| ApiError::internal("修改密码失败"))?
        .map_err(|_| ApiError::internal("修改密码失败"))?;

    // 显式 tokenVersion +1：撤销所有旧 token；requirePasswordChange 关闭
    state.db.update_user_set(
        &user.id,
        None,
        Some(&hashed),
        None,
        None,
        Some(false),
        Some(user.token_version.max(1) + 1),
        None,
    )?;

    let updated = state
        .db
        .find_user_by_id(&user.id)
        .ok_or_else(|| ApiError::internal("修改密码失败"))?;
    let token = crate::auth::generate_token(state, &updated)
        .map_err(|_| ApiError::internal("修改密码失败"))?;

    Ok(json!({
        "success": true,
        "message": "密码修改成功",
        "data": { "token": token }
    }))
}

pub async fn put_username(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/admin/username"),
        Some(addr),
    );
    let result = put_username_inner(&state, &headers, body).await;
    respond(result, &req.url)
}

async fn put_username_inner(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    body: axum::body::Body,
) -> Api {
    let user = crate::auth::require_auth_user(state, headers, PATH_USERNAME)?;

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }
    let raw_username = body.get("username").cloned().unwrap_or(json!(null));
    let raw_username = match raw_username {
        serde_json::Value::String(s) => s,
        _ => return Err(ApiError::bad_request("用户名格式错误")),
    };
    let username = raw_username.trim().to_string();

    if username.is_empty() {
        return Err(ApiError::bad_request("请输入新用户名"));
    }
    if username.chars().count() < 3 || username.chars().count() > 64 {
        return Err(ApiError::bad_request("用户名长度需为 3 到 64 位"));
    }
    if has_forbidden_username_char(&username) {
        return Err(ApiError::bad_request("用户名包含不支持的字符"));
    }
    if username == user.username {
        return Ok(json!({
            "success": true,
            "message": "用户名未变化",
            "data": { "username": username }
        }));
    }
    if state.db.find_user_by_username(&username).is_some() {
        return Err(ApiError::bad_request("用户名已存在"));
    }

    state
        .db
        .update_user_set(
            &user.id,
            Some(&username),
            None,
            None,
            None,
            None,
            Some(user.token_version.max(1) + 1),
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

    // 冗余字段级联（失败吞错）
    state.db.execute_media(
        "UPDATE media SET ownerName = ?2, uploadedBy = ?2 WHERE ownerId = ?1",
        rusqlite::params![user.id, username],
    );
    state.db.cascade_rename_apikeys(&user.id, &username);

    let updated = state
        .db
        .find_user_by_id(&user.id)
        .ok_or_else(|| ApiError::internal("修改用户名失败"))?;
    let token = crate::auth::generate_token(state, &updated)
        .map_err(|_| ApiError::internal("修改用户名失败"))?;

    Ok(json!({
        "success": true,
        "message": "用户名修改成功",
        "data": { "token": token, "username": username }
    }))
}
