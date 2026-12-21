//! /api/images*：图墙列表（可见性差异+owner 掩码+首页缓存）、软删/批量、NSFW 操作、admin 预览。

use axum::body::Body;
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

use crate::error::ApiError;
use crate::media_service;
use crate::routes::blacklist::js_parse_int;
use crate::routes::{ctx, respond, Api};
use crate::state::AppState;

static RE_PREVIEW_PATH: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)^([a-f0-9-]+)\.(\w+)$").unwrap());
static RE_PREVIEW_RANGE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^bytes=(\d*)-(\d*)$").unwrap());

pub async fn list(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(query): Query<Value>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/images"),
        Some(addr),
    );
    let result: Result<Value, ApiError> = (|| async {
        let page = js_parse_int(query.get("page").and_then(|v| v.as_str()).unwrap_or(""))
            .unwrap_or(1)
            .max(1);
        let limit = js_parse_int(query.get("limit").and_then(|v| v.as_str()).unwrap_or(""))
            .unwrap_or(20)
            .clamp(1, 100);
        let user = crate::auth::get_auth_user(&state, &headers);
        let site_url = media_service::resolve_site_url(&state, &headers);

        let (total, items) = media_service::list_visible_media(&state, user.as_ref(), page, limit);
        let is_admin = user.as_ref().map(|u| u.is_admin()).unwrap_or(false);

        let media: Vec<Value> = items
            .iter()
            .map(|item| {
                let mut resp = item.to_response(&site_url);
                if !is_admin
                    && (user.is_none()
                        || item.owner_id.as_deref() != user.as_ref().map(|u| u.id.as_str()))
                {
                    resp["ownerName"] = json!("用户");
                    resp["uploadedBy"] = json!("用户");
                    resp["ownerId"] = Value::Null;
                    resp["apiKeyId"] = Value::Null;
                    resp["uploadedByType"] = json!(if item.uploaded_by_type_norm() == "public" {
                        "public"
                    } else {
                        "user"
                    });
                }
                resp
            })
            .collect();

        Ok(json!({
            "success": true,
            "data": {
                "media": media,
                "pagination": {
                    "page": page,
                    "limit": limit,
                    "total": total,
                    "totalPages": if limit > 0 { (total + limit - 1) / limit } else { 0 },
                },
                "currentUserRole": match &user {
                    Some(u) => if u.role.is_empty() { "user".to_string() } else { u.role.clone() },
                    None => "anonymous".to_string(),
                },
                "isAdmin": is_admin,
            }
        }))
    })()
    .await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) => {
            crate::log_error!("[Media] 获取媒体列表失败: {}", e);
            respond(Err(ApiError::internal("获取媒体列表失败")), &req.url)
        }
    }
}

pub async fn delete_media(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/images/:id"),
        Some(addr),
    );
    let result: Result<Value, ApiError> = (|| async {
        let user = crate::auth::require_auth_user(&state, &headers, "/api/images/:id")?;
        media_service::soft_delete_media(&state, &id, &user)?;
        Ok(json!({ "success": true, "message": "删除成功" }))
    })()
    .await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => {
            crate::log_error!("[Images] 删除媒体失败: {}", e);
            respond(Err(ApiError::internal("删除媒体失败")), &req.url)
        }
        Err(e) => respond(Err(e), &req.url),
    }
}

pub async fn batch_delete(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/images/batch"),
        Some(addr),
    );
    let result = batch_delete_inner(&state, &headers, body).await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => {
            crate::log_error!("[Media] 批量删除媒体失败: {}", e);
            respond(Err(ApiError::internal("批量删除媒体失败")), &req.url)
        }
        Err(e) => respond(Err(e), &req.url),
    }
}

async fn batch_delete_inner(state: &Arc<AppState>, headers: &HeaderMap, body: Body) -> Api {
    let user = crate::auth::require_admin(state, headers, "/api/images/batch")?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }
    let ids: Vec<String> = body
        .get("ids")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|i| i.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let ids = crate::routes::dedup_preserve_order(ids);
    if ids.len() > 200 {
        return Err(ApiError::bad_request("单次最多删除 200 项"));
    }
    if ids.is_empty() {
        return Err(ApiError::bad_request("请选择要删除的媒体"));
    }

    let (deleted_count, errors) = media_service::batch_soft_delete_media(state, &ids, &user);
    Ok(json!({
        "success": true,
        "message": format!("成功删除 {} 个媒体项", deleted_count),
        "data": { "deletedCount": deleted_count, "errors": errors }
    }))
}

pub async fn nsfw_list(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(query): Query<Value>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/images/nsfw"),
        Some(addr),
    );
    let result: Result<Value, ApiError> = (|| async {
        crate::auth::require_admin(&state, &headers, "/api/images/nsfw")?;
        let page = js_parse_int(query.get("page").and_then(|v| v.as_str()).unwrap_or(""))
            .unwrap_or(1)
            .max(1);
        let limit = js_parse_int(query.get("limit").and_then(|v| v.as_str()).unwrap_or(""))
            .unwrap_or(20)
            .clamp(1, 100);
        let total = state.db.count_media_where("isNsfw = 1", &[]);
        let items = state.db.query_media(
            "SELECT * FROM media WHERE isNsfw = 1 ORDER BY uploadedAt DESC LIMIT ?1 OFFSET ?2",
            &[&limit, &((page - 1) * limit)],
        );
        let site_url = media_service::resolve_site_url(&state, &headers);
        let media: Vec<Value> = items
            .iter()
            .map(|item| {
                let mut resp = item.to_response(&site_url);
                resp["previewUrl"] =
                    json!(format!("/api/images/preview/{}.{}", item.uuid, item.format));
                resp["moderationCategories"] = item
                    .moderation_result
                    .as_ref()
                    .and_then(|r| r.get("categories").cloned())
                    .unwrap_or(Value::Null);
                resp
            })
            .collect();
        Ok(json!({
            "success": true,
            "data": {
                "media": media,
                "pagination": {
                    "page": page,
                    "limit": limit,
                    "total": total,
                    "totalPages": if limit > 0 { (total + limit - 1) / limit } else { 0 },
                }
            }
        }))
    })()
    .await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => {
            crate::log_error!("[Media] 获取违规媒体列表失败: {}", e);
            respond(Err(ApiError::internal("获取违规媒体列表失败")), &req.url)
        }
        Err(e) => respond(Err(e), &req.url),
    }
}

pub async fn nsfw_clear(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/images/nsfw-clear"),
        Some(addr),
    );
    let result = nsfw_clear_inner(&state, &headers, body).await;
    respond(result, &req.url)
}

async fn nsfw_clear_inner(state: &Arc<AppState>, headers: &HeaderMap, body: Body) -> Api {
    crate::auth::require_admin(state, headers, "/api/images/nsfw-clear")?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    let revision = body.get("revision").and_then(|v| v.as_str());
    media_service::purge_confirmed(state, revision, "nsfw")
}

pub async fn unmark_nsfw(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/images/:id/unmark-nsfw"),
        Some(addr),
    );
    let result = unmark_nsfw_inner(&state, &headers, &id).await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => {
            crate::log_error!("[Media] 取消违规标记失败: {}", e);
            respond(Err(ApiError::internal("取消违规标记失败")), &req.url)
        }
        Err(e) => respond(Err(e), &req.url),
    }
}

async fn unmark_nsfw_inner(state: &Arc<AppState>, headers: &HeaderMap, id: &str) -> Api {
    let admin = crate::auth::require_admin(state, headers, "/api/images/:id/unmark-nsfw")?;
    let media = state
        .db
        .find_media_by_id(id)
        .ok_or_else(|| ApiError::not_found("媒体不存在"))?;
    if !media.is_nsfw {
        return Ok(json!({ "success": true, "message": "该媒体未被标记为违规" }));
    }

    let now = crate::utils::iso_now();
    let was_deleted = media.is_deleted;
    let n = state
        .db
        .try_execute_media(
            "UPDATE media SET isNsfw = 0, moderationStatus = 'unmarked_by_admin', moderationVersion = moderationVersion + 1,
                unmarkedAt = ?2, unmarkedBy = ?3, updatedAt = ?2,
                isDeleted = CASE WHEN ?4 = 1 THEN 0 ELSE isDeleted END,
                deletedAt = CASE WHEN ?4 = 1 THEN NULL ELSE deletedAt END,
                deletedBy = CASE WHEN ?4 = 1 THEN NULL ELSE deletedBy END
             WHERE _id = ?1",
            rusqlite::params![id, now, admin.username, was_deleted as i64],
        )
        .map_err(|_| ApiError::internal("取消违规标记失败"))?;
    if n == 0 {
        return Err(ApiError::not_found("媒体不存在"));
    }
    let _ = state.db.execute_tasks(
        "UPDATE moderation_tasks SET status = 'error', claimToken = NULL, error = '管理员已取消违规标记', updatedAt = ?2 WHERE imageId = ?1 AND status IN ('pending','processing','failed')",
        rusqlite::params![id, now],
    );

    Ok(json!({
        "success": true,
        "message": if was_deleted { "已取消违规标记并恢复媒体" } else { "已取消违规标记" },
        "data": { "restored": was_deleted }
    }))
}

/// GET /api/images/preview/{uuid}.{ext}：admin 专用预览（no-store + Range + SVG 下载保护）。
pub async fn preview(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: axum::http::Method,
    Path(path): Path<String>,
    request: axum::extract::Request,
) -> Response {
    let headers = request.headers().clone();
    let _ = method;
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/images/preview"),
        Some(addr),
    );
    let result = preview_inner(&state, &headers, &path, request).await;
    match result {
        Ok(resp) => resp,
        Err(e) => {
            if e.status >= 500 {
                crate::log_error!("[Admin Preview] 获取媒体失败: {}", e);
            }
            respond(Err(e), &req.url)
        }
    }
}

async fn preview_inner(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    path: &str,
    request: axum::extract::Request,
) -> Result<Response, ApiError> {
    crate::auth::require_admin(state, headers, "/api/images/preview")?;
    let caps = RE_PREVIEW_PATH
        .captures(path)
        .ok_or_else(|| ApiError::not_found("媒体不存在"))?;
    let uuid = caps.get(1).unwrap().as_str();
    let ext = caps.get(2).unwrap().as_str();

    let media = state
        .db
        .find_media_by_uuid(uuid)
        .ok_or_else(|| ApiError::not_found("媒体不存在"))?;
    if crate::formats::normalize_extension(ext)
        != crate::formats::normalize_extension(&media.format)
    {
        return Err(ApiError::not_found("媒体不存在"));
    }

    let file_path = state.config.uploads_dir().join(&media.filename);
    if !file_path.exists() {
        return Err(ApiError::not_found("媒体文件不存在"));
    }

    let size = std::fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0);
    let mime = if !media.mime_type.is_empty() {
        media.mime_type.clone()
    } else {
        crate::formats::mime_by_extension(&media.format).to_string()
    };

    // Range 解析（共享逻辑内联）
    let range_header = headers
        .get("range")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let mut range: Option<(u64, u64)> = None;
    let mut status = axum::http::StatusCode::OK;
    let mut content_length = size;
    let mut invalid_range = false;
    if !range_header.is_empty() {
        if let Some(caps) = RE_PREVIEW_RANGE.captures(range_header) {
            let start_s = caps.get(1).map(|c| c.as_str()).unwrap_or("");
            let end_s = caps.get(2).map(|c| c.as_str()).unwrap_or("");
            if start_s.is_empty() && end_s.is_empty() {
                invalid_range = true;
            } else {
                let (start, end) = compute(start_s, end_s, size);
                match (start, end) {
                    (Some(s), Some(e)) if s <= e && s < size => {
                        status = axum::http::StatusCode::PARTIAL_CONTENT;
                        content_length = e - s + 1;
                        range = Some((s, e));
                    }
                    _ => invalid_range = true,
                }
            }
        } else {
            invalid_range = true;
        }
    }

    let mut builder = axum::http::Response::builder()
        .status(if invalid_range {
            axum::http::StatusCode::RANGE_NOT_SATISFIABLE
        } else {
            status
        })
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "no-store, no-cache, must-revalidate")
        .header("X-Content-Type-Options", "nosniff")
        .header("Accept-Ranges", "bytes");
    if invalid_range {
        builder = builder.header("Content-Range", format!("bytes */{}", size));
        return Ok(builder.body(Body::empty()).unwrap());
    }
    if let Some((s, e)) = range {
        builder = builder.header("Content-Range", format!("bytes {}-{}/{}", s, e, size));
    }
    builder = builder.header(header::CONTENT_LENGTH, content_length);
    if crate::formats::normalize_extension(ext) == "svg" {
        builder = builder
            .header(
                "Content-Disposition",
                format!("attachment; filename=\"{}.svg\"", media.uuid),
            )
            .header(
                "Content-Security-Policy",
                "default-src 'none'; style-src 'unsafe-inline'; sandbox",
            );
    }

    if request.method() == axum::http::Method::HEAD {
        return Ok(builder.body(Body::empty()).unwrap());
    }

    let file = tokio::fs::File::open(&file_path)
        .await
        .map_err(|_| ApiError::not_found("媒体文件不存在"))?;
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let stream = match range {
        Some((start, end)) => {
            let mut file = file;
            if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
                return Err(ApiError::not_found("媒体文件不存在"));
            }
            let reader: Box<dyn tokio::io::AsyncRead + Unpin + Send> =
                Box::new(file.take(end - start + 1));
            tokio_util::io::ReaderStream::new(reader)
        }
        None => {
            let reader: Box<dyn tokio::io::AsyncRead + Unpin + Send> = Box::new(file);
            tokio_util::io::ReaderStream::new(reader)
        }
    };
    Ok(builder.body(Body::from_stream(stream)).unwrap())
}

fn compute(start_s: &str, end_s: &str, size: u64) -> (Option<u64>, Option<u64>) {
    let start = if !start_s.is_empty() {
        start_s.parse::<u64>().ok()
    } else {
        let suffix: u64 = end_s.parse().unwrap_or(0);
        Some(size.saturating_sub(suffix))
    };
    let end = if !start_s.is_empty() && !end_s.is_empty() {
        end_s
            .parse::<u64>()
            .ok()
            .map(|e| std::cmp::min(size.saturating_sub(1), e))
    } else {
        size.checked_sub(1)
    };
    (start, end)
}
