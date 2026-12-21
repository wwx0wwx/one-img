//! axum 路由表与通用装配。

pub mod admin;
pub mod apikeys;
pub mod auth;
pub mod blacklist;
pub mod config_api;
pub mod i;
pub mod images;
pub mod media;
pub mod notification;
pub mod policy_api;
pub mod recovery;
pub mod settings;
pub mod upload;
pub mod users;
pub mod version;

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::Router;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

use crate::error::{into_json_response, render_error, ApiError};
use crate::state::AppState;

/// 请求上下文（IP、请求 URL 等）。
#[derive(Clone)]
pub struct Req {
    pub ip: String,
    pub url: String,
}

/// 从 extractor 组装请求上下文。
pub fn ctx(state: &AppState, headers: &HeaderMap, uri: &Uri, addr: Option<SocketAddr>) -> Req {
    Req {
        ip: crate::auth::client_ip(state, headers, addr),
        url: crate::error::request_url(headers, uri),
    }
}

/// 统一响应：Ok(Value) → 200 JSON；Err → Nitro 生产错误体。
pub fn respond(result: Result<Value, ApiError>, url: &str) -> Response {
    match result {
        Ok(v) => into_json_response(v),
        Err(e) => render_error(&e, url),
    }
}

pub type Api = Result<Value, ApiError>;

/// 业务 handler 通用包装（登录失败等 500 兜底由各 handler 自行 catch 完成）。
pub async fn api_handler<F, Fut>(f: F) -> Response
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Response>,
{
    f().await
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/verify", get(auth::verify))
        .route("/api/admin/password", put(admin::put_password))
        .route("/api/admin/username", put(admin::put_username))
        .route("/api/users", get(users::list).post(users::create))
        .route("/api/users/{id}", put(users::update))
        .route("/api/apikeys", get(apikeys::list).post(apikeys::create))
        .route("/api/apikeys/{id}", put(apikeys::update).delete(apikeys::delete))
        .route("/api/blacklist", get(blacklist::list).post(blacklist::create))
        .route("/api/blacklist/{id}", axum::routing::delete(blacklist::delete))
        .route("/api/upload/private", post(upload::upload_private))
        .route("/api/upload/public", post(upload::upload_public))
        .route("/api/upload/url", post(upload::upload_url))
        .route("/api/upload/urls", post(upload::upload_urls))
        .route("/api/media/config", get(media::get_config).put(media::put_config))
        .route("/api/media/play", post(media::play))
        .route("/api/settings", get(settings::get_settings).put(settings::put_settings))
        .route("/api/settings/public", get(settings::get_public))
        .route("/api/settings/stats", get(settings::get_stats))
        .route("/api/settings/preview", post(settings::preview))
        .route("/api/settings/cleanup", get(recovery::cleanup))
        .route("/api/settings/hard-delete", post(recovery::hard_delete))
        .route("/api/settings/recover", post(recovery::recover))
        .route("/api/upload-policy", get(policy_api::get_policy).put(policy_api::put_policy))
        .route("/api/config/public", get(config_api::get_public).put(config_api::put_public))
        .route("/api/config/private", get(config_api::get_private).put(config_api::put_private))
        .route("/api/version/check", get(version::check))
        .route("/api/media/links", post(media::links))
        .route("/api/media/{uuid}", get(media::get_media))
        .route("/api/notification", get(notification::get_notification).put(notification::put_notification))
        .route("/api/notification/test", post(notification::test_notification))
        .route("/api/images", get(images::list))
        .route("/api/images/batch", axum::routing::delete(images::batch_delete))
        .route("/api/images/nsfw", get(images::nsfw_list))
        .route("/api/images/nsfw-clear", post(images::nsfw_clear))
        .route("/api/images/{id}", axum::routing::delete(images::delete_media))
        .route("/api/images/{id}/unmark-nsfw", put(images::unmark_nsfw))
        .route("/api/images/preview/{*path}", get(images::preview).head(images::preview))
        .route("/i/{*path}", get(i::serve_media).head(i::serve_media))
        .fallback(fallback)
        .layer(axum::middleware::from_fn(method_fallthrough_to_shell))
        .with_state(state)
}

/// 一切未匹配路径 → SPA 托管（实测 Nitro prod：/api/未知、错误方法、/view/x 均 200 渲染壳；
/// 仅 /_nuxt/** 资产未命中 404 JSON）。
async fn fallback(method: axum::http::Method, uri: Uri, headers: HeaderMap) -> Response {
    crate::spa::handle(&method, &uri, &headers).await
}

/// h3 路由器不强制方法匹配：已注册路径的未注册方法会落到 catch-all 渲染壳。
/// axum 默认对方法不匹配回 405 —— 此处改写为 SPA 壳以对齐。
async fn method_fallthrough_to_shell(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let resp = next.run(req).await;
    if resp.status() == StatusCode::METHOD_NOT_ALLOWED {
        return crate::spa::handle(&method, &uri, &headers).await;
    }
    resp
}

/// JSON body 读取（h3 readBody 语义）。
pub async fn json_body(
    state: State<Arc<AppState>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Value, ApiError> {
    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    crate::body::read_body(body, &headers, &content_type).await
}

/// 公共：body 必须是 JSON 对象（多数 PUT/POST 端点的前置检查）。
pub fn require_object(body: &Value) -> Result<(), ApiError> {
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }
    Ok(())
}

pub fn json_ok() -> Value {
    json!({ "success": true })
}

/// ConnectInfo helper。
pub fn addr_of(info: &Option<ConnectInfo<SocketAddr>>) -> Option<SocketAddr> {
    info.as_ref().map(|c| c.0)
}

/// JS `[...new Set(arr)]`：保序全量去重。
pub fn dedup_preserve_order(items: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    items.into_iter().filter(|s| seen.insert(s.clone())).collect()
}
