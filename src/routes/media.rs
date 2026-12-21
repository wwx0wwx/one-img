//! /api/media/config（旧形状视图读写 uploadPolicy）与 /api/media/play（播放授权 cookie）。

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

fn media_config_view(policy: &Value) -> Value {
    json!({
        "allowAnonymousUpload": policy["allowAnonymousUpload"],
        "allowedExtensions": policy["allowedExtensions"],
        "anonymousMaxFileSize": policy["sizeLimits"]["anonymous"],
        "userMaxFileSize": policy["sizeLimits"]["user"],
        "adminMaxFileSize": policy["sizeLimits"]["admin"],
        "defaultUserVisibility": policy["defaultUserVisibility"],
    })
}

pub async fn get_config(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(&state, &headers, &axum::http::Uri::from_static("/api/media/config"), Some(addr));
    let policy = policy::get_upload_policy(&state.db);
    let view = media_config_view(&policy);
    respond(Ok(json!({ "success": true, "data": view })), &req.url)
}

pub async fn put_config(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(&state, &headers, &axum::http::Uri::from_static("/api/media/config"), Some(addr));
    let result = put_config_inner(&state, &headers, body).await;
    respond(result, &req.url)
}

async fn put_config_inner(state: &Arc<AppState>, headers: &HeaderMap, body: Body) -> Api {
    crate::auth::require_admin(state, headers, "/api/media/config")?;
    let content_type = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;

    let policy = policy::get_upload_policy(&state.db);
    let round_positive = |v: Option<&Value>, default: i64| -> i64 {
        match v.and_then(|x| x.as_f64()) {
            Some(n) if n > 0.0 => n.round() as i64,
            _ => default,
        }
    };
    let size = |key: &str, body_key: &str| -> i64 {
        round_positive(body.get(body_key), policy["sizeLimits"][key].as_i64().unwrap_or(0))
    };
    let next = json!({
        "revision": policy["revision"],
        "allowAnonymousUpload": body.get("allowAnonymousUpload").cloned().unwrap_or(policy["allowAnonymousUpload"].clone()),
        "allowedExtensions": body.get("allowedExtensions").cloned().unwrap_or(policy["allowedExtensions"].clone()),
        "sizeLimits": {
            "anonymous": size("anonymous", "anonymousMaxFileSize"),
            "user": size("user", "userMaxFileSize"),
            "admin": size("admin", "adminMaxFileSize"),
        },
        "defaultUserVisibility": match body.get("defaultUserVisibility").and_then(|v| v.as_str()) {
            Some("public") => json!("public"),
            Some("private") => json!("private"),
            _ => policy["defaultUserVisibility"].clone(),
        },
        "processing": policy["processing"].clone(),
        "limits": policy["limits"].clone(),
        "allowConcurrent": policy["allowConcurrent"].clone(),
        "contentSafety": policy["contentSafety"].clone(),
    });

    let saved = policy::save_upload_policy(&state.db, next, false)?;
    Ok(json!({
        "success": true,
        "message": "媒体配置已保存",
        "data": media_config_view(&saved)
    }))
}

/// POST /api/media/play：为私有或待审视频签发播放授权 cookie。
pub async fn play(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(&state, &headers, &axum::http::Uri::from_static("/api/media/play"), Some(addr));
    match play_inner(&state, &headers, body).await {
        Ok(outcome) => match outcome {
            PlayOutcome::Plain(v) => respond(Ok(v), &req.url),
            PlayOutcome::WithCookie(v, cookie) => {
                let mut resp = crate::error::into_json_response(v);
                if let Some(c) = cookie {
                    if let Ok(hv) = axum::http::HeaderValue::from_str(&c) {
                        resp.headers_mut().append(header::SET_COOKIE, hv);
                    }
                }
                resp
            }
        },
        Err(e) => respond(Err(e), &req.url),
    }
}

enum PlayOutcome {
    Plain(Value),
    WithCookie(Value, Option<String>),
}

async fn play_inner(state: &Arc<AppState>, headers: &HeaderMap, body: Body) -> Result<PlayOutcome, ApiError> {
    let user = crate::auth::require_auth_user(state, headers, "/api/media/play")?;
    let content_type = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() {
        return Err(ApiError::bad_request("缺少有效的媒体标识"));
    }
    let uuid = match body.get("uuid").and_then(|v| v.as_str()) {
        Some(u) if !u.is_empty() => u.to_string(),
        _ => return Err(ApiError::bad_request("缺少有效的媒体标识")),
    };

    let media = crate::routes::i::assert_media_access(state, Some(&user), &uuid)?;
    if media.media_type_norm() != "video" {
        return Err(ApiError::bad_request("仅用于视频播放"));
    }
    // 公开且已过审：不签发（{success:true} 无操作）
    if media.visibility_norm() != "private"
        && media.moderation_status != "pending"
        && media.moderation_status != "failed"
    {
        return Ok(PlayOutcome::Plain(json!({ "success": true })));
    }

    let token = crate::auth::extract_token(headers).unwrap_or_default();
    let cookie_id = crate::routes::auth::cookie_value(headers, "oneimg-play");
    let grant_id = state.grant_playback(cookie_id.as_deref(), &token, &uuid);

    let secure = state.is_secure_request(headers, false);
    let cookie = format!(
        "oneimg-play={}; Path=/; Max-Age=3600; HttpOnly; SameSite=Strict{}",
        grant_id,
        if secure { "; Secure" } else { "" }
    );

    Ok(PlayOutcome::WithCookie(json!({ "success": true }), Some(cookie)))
}
