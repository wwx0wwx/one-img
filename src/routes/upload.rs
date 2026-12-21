//! /api/upload/private|public：multipart 与 JSON/base64 双通道上传（含黑名单/限流/并发/槽位门禁）。

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

use crate::error::ApiError;
use crate::media_service::{self, CreateMediaParams};
use crate::models::User;
use crate::policy;
use crate::routes::{ctx, respond, Api};
use crate::state::AppState;

const MAX_BASE64_SIZE: usize = 12 * 1024 * 1024;

struct UploadOwner {
    user: User,
    role: String,
    uploaded_by_type: String,
    api_key_id: Option<String>,
}

/// 早退（未消费请求体即回错）前排空 body——Node http 自动排水语义，
/// 避免 hyper 关闭未读连接导致客户端 EPIPE。
async fn early_exit<T>(body: Body, err: ApiError) -> Result<T, ApiError> {
    crate::body::drain_body(body, 30_000).await;
    Err(err)
}

/// 解析上传身份：Bearer 优先（遵守 requirePasswordChange 门禁），否则 X-API-Key（仅请求头）。
async fn resolve_upload_owner(
    state: &Arc<AppState>,
    headers: &HeaderMap,
) -> Result<UploadOwner, ApiError> {
    if let Some(auth) = crate::auth::get_auth_user(state, headers) {
        if auth.require_password_change {
            return Err(ApiError::forbidden("请先修改初始密码后再继续操作"));
        }
        let user = state
            .db
            .find_user_by_id(&auth.id)
            .ok_or_else(|| ApiError::unauthorized("未登录或登录已失效"))?;
        let role = if user.role == "admin" {
            "admin".to_string()
        } else {
            "user".to_string()
        };
        return Ok(UploadOwner {
            user,
            role,
            uploaded_by_type: "user".to_string(),
            api_key_id: None,
        });
    }

    let api_key = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if api_key.is_empty() {
        return Err(ApiError::unauthorized(
            "未登录且缺少 API Key（请通过 X-API-Key 请求头传递）",
        ));
    }
    let hash = crate::routes::apikeys::hash_api_key(api_key);
    let key_doc = state
        .db
        .find_apikey_by_hash_enabled(&hash)
        .ok_or_else(|| ApiError::unauthorized("API Key 无效或已禁用"))?;
    if key_doc.owner_user_id.is_none() {
        return Err(ApiError::bad_request(
            "该 API Key 尚未绑定用户，无法上传私有媒体",
        ));
    }
    let owner_user = state
        .db
        .find_user_by_id_active(key_doc.owner_user_id.as_deref().unwrap())
        .ok_or_else(|| ApiError::forbidden("API Key 绑定的用户不存在或已被禁用"))?;
    let role = if owner_user.role == "admin" {
        "admin".to_string()
    } else {
        "user".to_string()
    };
    Ok(UploadOwner {
        user: owner_user,
        role,
        uploaded_by_type: "api-key".to_string(),
        api_key_id: Some(key_doc.id),
    })
}

fn parse_base64_media(base64_string: &str) -> Result<(Vec<u8>, String, String), String> {
    let trimmed = base64_string.trim();
    if trimmed.is_empty() {
        return Err("无效的 base64 数据".to_string());
    }
    let mut data = trimmed.to_string();
    let mut format = "png".to_string();
    let mut mime_type = "image/png".to_string();

    // data:...;base64,<payload>
    if let Some(rest) = trimmed.strip_prefix("data:") {
        // ^data:([a-zA-Z0-9/+.-]+)(?:;[^;,]*)*;base64,([\s\S]+)$
        let parts: Vec<&str> = rest.splitn(2, ";base64,").collect();
        if parts.len() == 2 {
            let mime = parts[0];
            if !mime.is_empty()
                && mime.chars().all(|c| {
                    c.is_ascii_alphanumeric() || c == '/' || c == '+' || c == '.' || c == '-'
                })
            {
                mime_type = mime.to_lowercase();
                format = {
                    let f = crate::formats::extension_from_mime(&mime_type);
                    if f.is_empty() {
                        "png".to_string()
                    } else {
                        f
                    }
                };
                data = parts[1].to_string();
            }
        }
    }
    // 去除全部空白
    data.retain(|c| !c.is_whitespace());

    if data.len() > ((MAX_BASE64_SIZE as f64) / 0.75).ceil() as usize {
        return Err(format!("base64 媒体大小超过限制（最大 {}MB）", 12));
    }
    use base64::Engine;
    let buffer = base64::engine::general_purpose::STANDARD
        .decode(&data)
        .map_err(|_| "无效的 base64 数据".to_string())?;
    if buffer.is_empty() {
        return Err("无效的 base64 数据".to_string());
    }
    if buffer.len() > MAX_BASE64_SIZE {
        return Err(format!("base64 媒体大小超过限制（最大 {}MB）", 12));
    }
    Ok((buffer, format, mime_type))
}

pub async fn upload_private(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/upload/private"),
        Some(addr),
    );
    // upload-cap 槽位（POST 通道并发 2，RAII 守卫确保连接断开时自动释放）
    let Some(_slot_guard) = state.try_acquire_upload_slot("authenticated") else {
        let err = ApiError::rate_limited("正在处理其他媒体，请稍后重试");
        return crate::error::render_error(&err, &req.url);
    };
    let result = upload_private_inner(&state, &headers, &req, body).await;
    respond(result, &req.url)
}

async fn upload_private_inner(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    req: &crate::routes::Req,
    body: Body,
) -> Api {
    let client_ip = req.ip.clone();
    let result: Api = async {
        let owner = match resolve_upload_owner(state, headers).await {
            Ok(o) => o,
            Err(e) => return early_exit(body, e).await,
        };

        if state
            .db
            .is_blacklisted(&crate::routes::blacklist::normalize_blacklist_ip(
                &client_ip,
            ))
        {
            return early_exit(body, ApiError::forbidden("您的 IP 已被禁止上传")).await;
        }
        let policy = policy::get_upload_policy(&state.db);
        let upload_config = policy::processing_to_flat(&policy["processing"]);

        let rl = state.check_rate_limit(
            "private",
            &client_ip,
            policy::policy_limit_number(&policy, "authenticatedPerMin"),
        );
        if !rl.allowed {
            return early_exit(
                body,
                ApiError::rate_limited(format!(
                    "请求过于频繁，请 {} 秒后重试",
                    rl.retry_after.unwrap_or(60)
                )),
            )
            .await;
        }

        let moderation_enabled = policy["contentSafety"]["enabled"]
            .as_bool()
            .unwrap_or(false);

        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();

        let mut file: Option<(Vec<u8>, String, String)> = None; // (buffer, filename, mimetype)
        let mut visibility = "private".to_string();

        if content_type.contains("application/json") {
            let role_limit =
                media_service::get_max_file_size_for_role(&policy, &owner.role) as usize;
            let max_bytes = std::cmp::min(
                16 * 1024 * 1024,
                ((role_limit as f64) * 4.0 / 3.0).ceil() as usize + 65536,
            );
            let body_json =
                crate::body::read_upload_json(body, headers, max_bytes, 15_000, 120_000).await?;
            if body_json.get("visibility").and_then(|v| v.as_str()) == Some("public") {
                visibility = "public".to_string();
            }
            if let Some(b64) = body_json.get("base64").and_then(|v| v.as_str()) {
                let (buffer, format, mime) = parse_base64_media(b64)
                    .map_err(|e| ApiError::bad_request(format!("base64 媒体数据无效: {}", e)))?;
                let filename = body_json
                    .get("filename")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("media.{}", format));
                file = Some((buffer, filename, mime));
            }
        } else {
            let form = crate::multipart::parse_form_data(
                body,
                headers,
                media_service::get_max_file_size_for_role(&policy, &owner.role) as usize,
            )
            .await?;
            if form.visibility.as_deref() == Some("public") {
                visibility = "public".to_string();
            }
            file = Some((
                form.file.buffer,
                form.file.original_filename,
                form.file.mimetype,
            ));
        }

        let (buffer, filename, mimetype) = file.ok_or_else(|| {
            ApiError::bad_request(
                "请选择要上传的媒体，支持 multipart/form-data 或 JSON 格式的 base64 字符串",
            )
        })?;

        media_service::validate_media_by_config(
            state,
            &filename,
            &mimetype,
            &buffer,
            &owner.role,
            &policy,
            false,
        )?;

        let site_url = media_service::resolve_site_url(state, headers);
        let (record, response) = media_service::create_media_record(
            state,
            &site_url,
            CreateMediaParams {
                original_filename: &filename,
                buffer: &buffer,
                owner_id: Some(owner.user.id.clone()),
                owner_name: owner.user.username.clone(),
                owner_role: owner.role.clone(),
                uploaded_by_type: &owner.uploaded_by_type,
                visibility,
                upload_config,
                enable_moderation: moderation_enabled,
                source_url: String::new(),
                api_key_id: owner.api_key_id,
                ip: client_ip.clone(),
            },
        )
        .await?;

        // 上传通知（fire-and-forget）
        {
            let st = state.clone();
            let (id, fn_, fmt, size, url, name, mtype, ip) = (
                record.id.clone(),
                record.filename.clone(),
                record.format.clone(),
                record.size,
                response["fullUrl"].as_str().unwrap_or("").to_string(),
                owner.user.username.clone(),
                record.media_type.clone(),
                client_ip.clone(),
            );
            tokio::spawn(async move {
                crate::notify::send_upload_notification(
                    st, &id, &fn_, &fmt, size, &url, &name, &mtype, &ip,
                );
            });
        }

        Ok(json!({ "success": true, "message": "上传成功", "data": response }))
    }
    .await;

    match result {
        Ok(v) => Ok(v),
        Err(e) => {
            if e.status >= 400 && e.status < 500 {
                Err(e)
            } else {
                crate::log_error!("[Upload] 私有上传失败: {}", e);
                Err(ApiError::internal("上传失败，请稍后重试"))
            }
        }
    }
}

pub async fn upload_public(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/upload/public"),
        Some(addr),
    );
    let Some(_slot_guard) = state.try_acquire_upload_slot("public") else {
        let err = ApiError::rate_limited("正在处理其他媒体，请稍后重试");
        return crate::error::render_error(&err, &req.url);
    };
    let result = upload_public_inner(&state, &headers, &req, body).await;
    respond(result, &req.url)
}

async fn upload_public_inner(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    req: &crate::routes::Req,
    body: Body,
) -> Api {
    let client_ip = req.ip.clone();
    let result: Api = async {
        // assertAnonymousUploadAllowed：黑名单 → 开关门禁
        if state
            .db
            .is_blacklisted(&crate::routes::blacklist::normalize_blacklist_ip(
                &client_ip,
            ))
        {
            return early_exit(body, ApiError::forbidden("您的 IP 已被禁止上传")).await;
        }
        let policy = policy::get_upload_policy(&state.db);
        if !policy["allowAnonymousUpload"].as_bool().unwrap_or(false) {
            return early_exit(body, ApiError::forbidden("当前未开放匿名公开上传")).await;
        }
        let upload_config = policy::processing_to_flat(&policy["processing"]);

        let rl = state.check_rate_limit(
            "public",
            &client_ip,
            policy::policy_limit_number(&policy, "anonymousPerMin"),
        );
        if !rl.allowed {
            return early_exit(
                body,
                ApiError::rate_limited(format!(
                    "请求过于频繁，请 {} 秒后重试",
                    rl.retry_after.unwrap_or(60)
                )),
            )
            .await;
        }

        let _concurrency_guard = if !policy["allowConcurrent"].as_bool().unwrap_or(false) {
            match state.try_acquire_public_concurrency(&client_ip) {
                Some(g) => Some(g),
                None => {
                    return early_exit(body, ApiError::rate_limited("请等待上一项媒体上传完成"))
                        .await
                }
            }
        } else {
            None
        };

        let form = crate::multipart::parse_form_data(
            body,
            headers,
            policy["sizeLimits"]["anonymous"].as_i64().unwrap_or(0) as usize,
        )
        .await?;
        let file = form.file;

        media_service::validate_media_by_config(
            state,
            &file.original_filename,
            &file.mimetype,
            &file.buffer,
            "anonymous",
            &policy,
            policy["allowAnonymousUpload"].as_bool().unwrap_or(false),
        )?;

        let site_url = media_service::resolve_site_url(state, headers);
        let (record, response) = media_service::create_media_record(
            state,
            &site_url,
            CreateMediaParams {
                original_filename: &file.original_filename,
                buffer: &file.buffer,
                owner_id: None,
                owner_name: "匿名用户".to_string(),
                owner_role: "anonymous".to_string(),
                uploaded_by_type: "public",
                visibility: "public".to_string(),
                upload_config,
                enable_moderation: policy["contentSafety"]["enabled"]
                    .as_bool()
                    .unwrap_or(false),
                source_url: String::new(),
                api_key_id: None,
                ip: client_ip.clone(),
            },
        )
        .await?;

        {
            let st = state.clone();
            let (id, fn_, fmt, size, url, mtype, ip) = (
                record.id.clone(),
                record.filename.clone(),
                record.format.clone(),
                record.size,
                response["fullUrl"].as_str().unwrap_or("").to_string(),
                record.media_type.clone(),
                client_ip.clone(),
            );
            tokio::spawn(async move {
                crate::notify::send_upload_notification(
                    st,
                    &id,
                    &fn_,
                    &fmt,
                    size,
                    &url,
                    "匿名用户",
                    &mtype,
                    &ip,
                );
            });
        }

        Ok(json!({ "success": true, "message": "上传成功", "data": response }))
    }
    .await;

    match result {
        Ok(v) => Ok(v),
        Err(e) => {
            if e.status >= 400 && e.status < 500 {
                Err(e)
            } else {
                crate::log_error!("[Upload] 公共上传失败: {}", e);
                Err(ApiError::internal("上传失败，请稍后重试"))
            }
        }
    }
}

// ============ /api/upload/url（单条/数组 JSON）与 /api/upload/urls（SSE）============

use crate::url_import::{import_media_from_url, ImportParams, MAX_URL_IMPORT_BATCH};

async fn resolve_import_owner(
    state: &Arc<AppState>,
    headers: &HeaderMap,
) -> Result<(Option<String>, String, String, Option<String>, String), ApiError> {
    // 返回 (ownerId, ownerName, ownerRole, apiKeyId, uploadedByType)
    if let Some(api_key) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        if !api_key.is_empty() {
            let hash = crate::routes::apikeys::hash_api_key(api_key);
            let key_doc = state
                .db
                .find_apikey_by_hash_enabled(&hash)
                .ok_or_else(|| ApiError::unauthorized("API Key 无效或已禁用"))?;
            if key_doc.owner_user_id.is_none() {
                return Err(ApiError::bad_request(
                    "该 API Key 尚未绑定用户，无法导入私有媒体",
                ));
            }
            let owner = state
                .db
                .find_user_by_id_active(key_doc.owner_user_id.as_deref().unwrap())
                .ok_or_else(|| ApiError::forbidden("API Key 绑定的用户不存在或已被禁用"))?;
            let role = if owner.role == "admin" {
                "admin".to_string()
            } else {
                "user".to_string()
            };
            return Ok((
                Some(owner.id),
                owner.username,
                role,
                Some(key_doc.id),
                "url-api-key".to_string(),
            ));
        }
    }
    let user = crate::auth::require_auth_user(state, headers, "/api/upload/url")?;
    let role = if user.is_admin() {
        "admin".to_string()
    } else {
        "user".to_string()
    };
    Ok((Some(user.id), user.username, role, None, "url".to_string()))
}

pub async fn upload_url(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/upload/url"),
        Some(addr),
    );
    let Some(_slot_guard) = state.try_acquire_upload_slot("url_import") else {
        let err = ApiError::rate_limited("正在处理其他媒体，请稍后重试");
        return crate::error::render_error(&err, &req.url);
    };
    let result = upload_url_inner(&state, &headers, &req, body).await;
    respond(result, &req.url)
}

async fn upload_url_inner(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    req: &crate::routes::Req,
    body: Body,
) -> Api {
    let (owner_id, owner_name, owner_role, api_key_id, uploaded_by_type) =
        match resolve_import_owner(state, headers).await {
            Ok(o) => o,
            Err(e) => return early_exit(body, e).await,
        };

    let client_ip = req.ip.clone();
    if state
        .db
        .is_blacklisted(&crate::routes::blacklist::normalize_blacklist_ip(
            &client_ip,
        ))
    {
        return early_exit(body, ApiError::forbidden("您的 IP 已被禁止上传")).await;
    }
    let policy = policy::get_upload_policy(&state.db);
    let rl = state.check_rate_limit(
        "urlimport",
        &client_ip,
        policy::policy_limit_number(&policy, "urlImportPerMin"),
    );
    if !rl.allowed {
        return early_exit(
            body,
            ApiError::rate_limited(format!(
                "导入请求过于频繁，请 {} 秒后重试",
                rl.retry_after.unwrap_or(60)
            )),
        )
        .await;
    }

    let body_json =
        crate::body::read_upload_json(body, headers, 128 * 1024, 15_000, 30_000).await?;
    let return_base64 = body_json
        .get("returnBase64")
        .map(|v| v == &json!(true))
        .unwrap_or(false);
    let url_field = body_json.get("url").cloned().unwrap_or(json!(null));
    if url_field.is_null() {
        return Err(ApiError::bad_request("请提供媒体 URL"));
    }
    let is_array = url_field.is_array();
    let raw_urls: Vec<Value> = if is_array {
        url_field.as_array().cloned().unwrap_or_default()
    } else {
        vec![url_field.clone()]
    };
    if raw_urls.iter().any(|u| !u.is_string()) {
        return Err(ApiError::bad_request("URL 必须是字符串"));
    }
    if raw_urls.len() > MAX_URL_IMPORT_BATCH {
        return Err(ApiError::bad_request(format!(
            "单次最多导入 {} 个 URL",
            MAX_URL_IMPORT_BATCH
        )));
    }
    let urls: Vec<String> = raw_urls
        .iter()
        .filter_map(|u| u.as_str().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty())
        .collect();
    let urls = crate::routes::dedup_preserve_order(urls);
    if urls.is_empty() {
        return Err(ApiError::bad_request("请提供至少一个媒体 URL"));
    }

    let upload_config = policy::processing_to_flat(&policy["processing"]);
    let moderation_enabled = policy["contentSafety"]["enabled"]
        .as_bool()
        .unwrap_or(false);
    let visibility = if body_json.get("visibility").and_then(|v| v.as_str()) == Some("public") {
        "public".to_string()
    } else {
        "private".to_string()
    };
    let site_url = media_service::resolve_site_url(state, headers);

    let mut results: Vec<Value> = Vec::new();
    let mut errors: Vec<Value> = Vec::new();
    for (i, current_url) in urls.iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
        match import_media_from_url(
            state,
            ImportParams {
                url: current_url,
                owner_id: owner_id.clone(),
                owner_name: owner_name.clone(),
                owner_role: owner_role.clone(),
                uploaded_by_type: &uploaded_by_type,
                visibility: visibility.clone(),
                upload_config: upload_config.clone(),
                enable_moderation: moderation_enabled,
                return_base64,
                api_key_id: api_key_id.clone(),
                ip: client_ip.clone(),
                site_url: site_url.clone(),
            },
        )
        .await
        {
            Ok(data) => results.push(json!({ "success": true, "data": data })),
            Err(e) => errors.push(json!({
                "success": false,
                "error": if e.status < 500 { e.message.clone() } else { "导入失败，请稍后重试".to_string() },
            })),
        }
    }

    if is_array {
        return Ok(json!({
            "success": true,
            "message": format!("处理完成：{} 个成功，{} 个失败", results.len(), errors.len()),
            "data": {
                "results": results,
                "errors": errors,
                "total": urls.len(),
                "successCount": results.len(),
                "errorCount": errors.len(),
            }
        }));
    }
    if !results.is_empty() {
        return Ok(json!({ "success": true, "message": "导入成功", "data": results[0]["data"] }));
    }
    Err(ApiError::bad_request(
        errors
            .first()
            .and_then(|e| e.get("error"))
            .and_then(|v| v.as_str())
            .unwrap_or("导入失败")
            .to_string(),
    ))
}

/// POST /api/upload/urls：SSE 批量导入（start/progress/complete/error）。
pub async fn upload_urls(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/upload/urls"),
        Some(addr),
    );
    // 入口即持 RAII 槽位守卫：无论 prepare 阶段被取消、报错，还是移交 SSE 任务后结束，均保证释放
    let Some(slot_guard) = state.try_acquire_upload_slot("url_import") else {
        let err = ApiError::rate_limited("正在处理其他媒体，请稍后重试");
        return crate::error::render_error(&err, &req.url);
    };

    let prepared = upload_urls_prepare(&state, &headers, &req, body).await;
    let (owner, urls, upload_config, moderation_enabled, visibility, site_url) = match prepared {
        Ok(v) => v,
        Err(e) => return respond(Err(e), &req.url),
    };

    // SSE 流（客户端断开 → send 失败 → 中止导入，slot_guard 随任务 Drop 自动释放）
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(32);
    let st = state.clone();
    let client_ip = req.ip.clone();
    tokio::spawn(async move {
        let _guard = slot_guard;
        async fn send_event(
            tx: &tokio::sync::mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
            event_type: &str,
            data: &Value,
        ) -> bool {
            let payload = format!(
                "event: {}\ndata: {}\n\n",
                event_type,
                serde_json::to_string(data).unwrap_or_default()
            );
            tx.send(Ok(payload.into_bytes())).await.is_ok()
        }

        let total = urls.len();
        if !send_event(
            &tx,
            "start",
            &json!({ "total": total, "message": "开始导入媒体" }),
        )
        .await
        {
            return;
        }

        let mut results: Vec<Value> = Vec::new();
        let mut success_count = 0usize;
        let mut fail_count = 0usize;

        for (i, url) in urls.iter().enumerate() {
            let index = i + 1;
            if !send_event(
                &tx,
                "progress",
                &json!({
                    "index": index, "total": total, "url": url, "status": "downloading",
                    "message": format!("正在导入第 {}/{} 个媒体项", index, total),
                }),
            )
            .await
            {
                return;
            }

            match import_media_from_url(
                &st,
                ImportParams {
                    url,
                    owner_id: Some(owner.id.clone()),
                    owner_name: owner.username.clone(),
                    owner_role: if owner.is_admin() {
                        "admin".to_string()
                    } else {
                        "user".to_string()
                    },
                    uploaded_by_type: "url",
                    visibility: visibility.clone(),
                    upload_config: upload_config.clone(),
                    enable_moderation: moderation_enabled,
                    return_base64: false,
                    api_key_id: None,
                    ip: client_ip.clone(),
                    site_url: site_url.clone(),
                },
            )
            .await
            {
                Ok(data) => {
                    success_count += 1;
                    results.push(json!({ "url": url, "success": true, "data": data }));
                    if !send_event(
                        &tx,
                        "progress",
                        &json!({
                            "index": index, "total": total, "url": url, "status": "success",
                            "message": format!("第 {}/{} 个媒体项导入成功", index, total),
                            "data": data,
                        }),
                    )
                    .await
                    {
                        return;
                    }
                }
                Err(e) => {
                    fail_count += 1;
                    let error_message = if e.status < 500 {
                        e.message.clone()
                    } else {
                        "导入失败，请稍后重试".to_string()
                    };
                    results.push(json!({ "url": url, "success": false, "error": error_message }));
                    if !send_event(
                        &tx,
                        "progress",
                        &json!({
                            "index": index, "total": total, "url": url, "status": "error",
                            "message": format!("第 {}/{} 个媒体项导入失败: {}", index, total, error_message),
                            "error": error_message,
                        }),
                    )
                    .await
                    {
                        return;
                    }
                }
            }
            if i < urls.len() - 1 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }

        let _ = send_event(
            &tx,
            "complete",
            &json!({
                "total": total, "successCount": success_count, "failCount": fail_count,
                "message": format!("导入完成：成功 {} 个，失败 {} 个", success_count, fail_count),
                "results": results,
            }),
        )
        .await;
    });

    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    axum::http::Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .header("connection", "keep-alive")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(stream))
        .unwrap()
}

type UrlsPrepared = (
    crate::auth::AuthUser,
    Vec<String>,
    Value,
    bool,
    String,
    String,
);

async fn upload_urls_prepare(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    req: &crate::routes::Req,
    body: Body,
) -> Result<UrlsPrepared, ApiError> {
    let user = match crate::auth::require_auth_user(state, headers, "/api/upload/urls") {
        Ok(u) => u,
        Err(e) => return early_exit(body, e).await,
    };

    let client_ip = req.ip.clone();
    if state
        .db
        .is_blacklisted(&crate::routes::blacklist::normalize_blacklist_ip(
            &client_ip,
        ))
    {
        return early_exit(body, ApiError::forbidden("您的 IP 已被禁止上传")).await;
    }
    let policy = policy::get_upload_policy(&state.db);
    let rl = state.check_rate_limit(
        "urlimport",
        &client_ip,
        policy::policy_limit_number(&policy, "urlImportPerMin"),
    );
    if !rl.allowed {
        return early_exit(
            body,
            ApiError::rate_limited(format!(
                "导入请求过于频繁，请 {} 秒后重试",
                rl.retry_after.unwrap_or(60)
            )),
        )
        .await;
    }

    let body_json =
        crate::body::read_upload_json(body, headers, 128 * 1024, 15_000, 30_000).await?;
    let urls_field = body_json.get("urls").cloned().unwrap_or(json!(null));
    if urls_field.is_null()
        || !urls_field.is_array()
        || urls_field.as_array().map(|a| a.is_empty()).unwrap_or(true)
    {
        return Err(ApiError::bad_request("请提供媒体 URL 列表"));
    }
    if urls_field
        .as_array()
        .unwrap()
        .iter()
        .any(|u| !u.is_string())
    {
        return Err(ApiError::bad_request("URL 必须是字符串"));
    }
    // importUrls：trim + 去重 + 过滤空行
    let urls: Vec<String> = urls_field
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|u| u.as_str().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty())
        .collect();
    let urls = crate::routes::dedup_preserve_order(urls);
    if urls.is_empty() {
        return Err(ApiError::bad_request("请提供有效的媒体 URL"));
    }
    if urls.len() > MAX_URL_IMPORT_BATCH {
        return Err(ApiError::bad_request(format!(
            "单次最多导入 {} 个 URL",
            MAX_URL_IMPORT_BATCH
        )));
    }

    let upload_config = policy::processing_to_flat(&policy["processing"]);
    let moderation_enabled = policy["contentSafety"]["enabled"]
        .as_bool()
        .unwrap_or(false);
    let visibility = if body_json.get("visibility").and_then(|v| v.as_str()) == Some("public") {
        "public".to_string()
    } else {
        "private".to_string()
    };
    let site_url = media_service::resolve_site_url(state, headers);
    Ok((
        user,
        urls,
        upload_config,
        moderation_enabled,
        visibility,
        site_url,
    ))
}
