//! /api/auth/*：登录（防时序假哈希、双限流）、登出（撤销播放授权）、verify。

use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;

use crate::error::{into_json_response, ApiError};
use crate::models::User;
use crate::policy;
use crate::routes::{ctx, json_ok, respond, Api};
use crate::state::AppState;

/// 防时序攻击：用户不存在时也执行一次 bcrypt 比对（恒定假哈希）。
const DUMMY_BCRYPT_HASH: &str = "$2a$10$C6UzMDM.H6dfI/f/IKcEeO7ZUn5oGSp7lBrUvB1OqEuXJLwPBjJm6";

const PATH_LOGIN: &str = "/api/auth/login";
const PATH_LOGOUT: &str = "/api/auth/logout";
const PATH_VERIFY: &str = "/api/auth/verify";

pub async fn login(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Response {
    let req = ctx(&state, &headers, &Uri_value(), Some(addr));
    let result = login_inner(&state, &headers, &req, body).await;
    respond(result, &req.url)
}

fn Uri_value() -> axum::http::Uri {
    // login 的错误体 url 回显取自 Host 头 + /api/auth/login
    axum::http::Uri::from_static("/api/auth/login")
}

async fn login_inner(state: &Arc<AppState>, headers: &HeaderMap, req: &crate::routes::Req, body: axum::body::Body) -> Api {
    let client_ip = req.ip.clone();

    // IP 限流（loginPerMin，默认 5/min）
    let policy = policy::get_upload_policy(&state.db);
    let login_per_min = policy::policy_limit_number(&policy, "loginPerMin");
    let rl = state.check_rate_limit("login", &format!("login:{}", client_ip), login_per_min);
    if !rl.allowed {
        return Err(ApiError::rate_limited(format!(
            "登录尝试过于频繁，请 {} 秒后重试",
            rl.retry_after.unwrap_or(60)
        )));
    }

    let content_type = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }
    let username = body.get("username").cloned().unwrap_or(json!(null));
    let password = body.get("password").cloned().unwrap_or(json!(null));

    if username.is_null() || password.is_null() {
        return Err(ApiError::bad_request("用户名和密码不能为空"));
    }
    // 类型必须为字符串：防查询操作符注入
    let (username, password) = match (username.as_str(), password.as_str()) {
        (Some(u), Some(p)) => (u.to_string(), p.to_string()),
        _ => return Err(ApiError::bad_request("用户名或密码格式错误")),
    };
    if username.chars().count() > 64 || password.chars().count() > 128 {
        return Err(ApiError::bad_request("用户名或密码长度超出限制"));
    }

    // 按账号退避限速：max(10, 2×loginPerMin)
    let account_limit = std::cmp::max(10, login_per_min.saturating_mul(2));
    let account_key = username.trim().to_lowercase();
    let al = state.check_rate_limit("login-user", &account_key, account_limit);
    if !al.allowed {
        return Err(ApiError::rate_limited(format!(
            "该账号登录尝试过于频繁，请 {} 秒后重试",
            al.retry_after.unwrap_or(60)
        )));
    }

    let user = state.db.find_user_by_username(&username);
    let user = match user {
        Some(u) => u,
        None => {
            // 假哈希比对消除时序侧信道
            let _ = bcrypt::verify(&password, DUMMY_BCRYPT_HASH);
            return Err(ApiError::unauthorized("用户名或密码错误"));
        }
    };

    let valid = tokio::task::spawn_blocking({
        let p = password.clone();
        let h = user.password.clone();
        move || bcrypt::verify(&p, &h).unwrap_or(false)
    })
    .await
    .unwrap_or(false);
    if !valid {
        return Err(ApiError::unauthorized("用户名或密码错误"));
    }

    if user.status == "disabled" {
        return Err(ApiError::forbidden("该账户已被禁用"));
    }

    let now = crate::utils::iso_now();
    let _ = state.db.update_user_set(&user.id, None, None, None, None, None, None, Some(&now));

    let token = crate::auth::generate_token(state, &user).map_err(|_| ApiError::internal("登录失败，请稍后重试"))?;

    // admin 登录异步触发通知（fire-and-forget）
    if user.role == "admin" {
        let st = state.clone();
        let (uname, ip) = (user.username.clone(), client_ip.clone());
        let ua = headers
            .get("user-agent")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("unknown")
            .to_string();
        tokio::spawn(async move {
            let st = st;
            crate::notify::send_login_notification(&st, &uname, &ip, &ua);
        });
    }

    Ok(json!({
        "success": true,
        "data": {
            "token": token,
            "user": {
                "id": user.id,
                "username": user.username,
                "role": if user.role.is_empty() { "user".to_string() } else { user.role.clone() },
                "status": if user.status.is_empty() { "active".to_string() } else { user.status.clone() },
                "requirePasswordChange": user.require_password_change,
            }
        }
    }))
}

pub async fn logout(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let cookie = cookie_value(&headers, "oneimg-play");
    state.revoke_playback(cookie.as_deref());
    let mut response = into_json_response(json!({ "success": true, "message": "本机退出成功" }));
    response.headers_mut().append(
        header::SET_COOKIE,
        axum::http::HeaderValue::from_str(&expired_play_cookie(state_is_secure(&state, &headers))).unwrap(),
    );
    response
}

fn state_is_secure(state: &Arc<AppState>, headers: &HeaderMap) -> bool {
    state.is_secure_request(headers, false)
}

fn expired_play_cookie(_secure: bool) -> String {
    // h3 deleteCookie：同名空值 + 过期时间
    "oneimg-play=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT".to_string()
}

pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    for value in headers.get_all(header::COOKIE) {
        let raw = value.to_str().ok()?;
        for pair in raw.split(';') {
            let pair = pair.trim();
            if let Some(eq) = pair.find('=') {
                if &pair[..eq] == name {
                    return Some(pair[eq + 1..].to_string());
                }
            }
        }
    }
    None
}

pub async fn verify(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(&state, &headers, &axum::http::Uri::from_static("/api/auth/verify"), Some(addr));
    match crate::auth::require_auth_user(&state, &headers, PATH_VERIFY) {
        Ok(user) => {
            let mut sanitized = user_sanitize(&user);
            sanitized["requirePasswordChange"] = json!(user.require_password_change);
            into_json_response(json!({
                "success": true,
                "authenticated": true,
                "data": { "user": sanitized }
            }))
        }
        Err(e) => {
            let status = if e.status == 401 { 401 } else { 500 };
            let message = if e.status == 401 { "Token 无效或已过期" } else { "验证失败" };
            let mut resp = into_json_response(json!({
                "success": false,
                "authenticated": false,
                "message": message,
            }));
            *resp.status_mut() = axum::http::StatusCode::from_u16(status).unwrap();
            resp
        }
    }
}

fn user_sanitize(user: &crate::auth::AuthUser) -> serde_json::Value {
    json!({
        "id": user.id,
        "username": user.username,
        "role": crate::models::normalize_user_role(&user.role),
        "status": if user.status.is_empty() { "active".to_string() } else { user.status.clone() },
        "createdAt": user.created_at,
        "updatedAt": user.updated_at,
        "lastLoginAt": user.last_login_at,
    })
}

/// 供 admin 模块复用的 sanitizeUser（db user 形状）。
pub fn db_user_sanitize(user: &User) -> serde_json::Value {
    user.sanitize()
}

pub fn _unused(_: &str) -> serde_json::Value {
    json_ok()
}
