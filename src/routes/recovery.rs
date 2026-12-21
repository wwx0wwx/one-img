//! /api/settings/cleanup|hard-delete|recover：回收站两段式清除与恢复/人工放行/重试。

use axum::body::Body;
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

use crate::error::ApiError;
use crate::media_service;
use crate::routes::{ctx, respond, Api};
use crate::state::AppState;
use crate::utils::iso_now;

/// GET /api/settings/cleanup?kind=trash|nsfw：快照（顶层 {revision, items, failed}，无包络）。
pub async fn cleanup(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(query): Query<Value>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/settings/cleanup"),
        Some(addr),
    );
    let result: Result<Value, ApiError> = (|| async {
        crate::auth::require_admin(&state, &headers, "/api/settings/cleanup")?;
        let kind = if query.get("kind").and_then(|v| v.as_str()) == Some("nsfw") { "nsfw" } else { "trash" };
        let (revision, items) = state.db.purge_snapshot(kind);
        let failed = state.db.find_failed_media_not_deleted();
        let project = |m: &crate::models::Media| -> Value {
            let ext = crate::formats::normalize_extension(&m.format);
            let name = if m.original_name.is_empty() { m.filename.clone() } else { m.original_name.clone() };
            json!({
                "id": m.id,
                "uuid": m.uuid,
                "filename": m.filename,
                "originalName": name,
                "name": name,
                "format": ext,
                "mediaType": if m.media_type.is_empty() { "image".to_string() } else { m.media_type.clone() },
                "width": m.width,
                "height": m.height,
                "uploadedAt": if m.uploaded_at.is_empty() { Value::Null } else { json!(m.uploaded_at) },
                "uploadedByType": if m.uploaded_by_type.is_empty() { "user".to_string() } else { m.uploaded_by_type.clone() },
                "isDeleted": m.is_deleted,
                "deletedAt": m.deleted_at,
                "size": m.size,
                "previewUrl": if !m.uuid.is_empty() && !ext.is_empty() {
                    json!(format!("/api/images/preview/{}.{}", m.uuid, ext))
                } else { json!("") },
            })
        };
        Ok(json!({
            "revision": revision,
            "items": items.iter().map(|m| project(m)).collect::<Vec<_>>(),
            "failed": failed.iter().map(|m| project(m)).collect::<Vec<_>>(),
        }))
    })()
    .await;
    respond(result, &req.url)
}

/// POST /api/settings/hard-delete：purgeConfirmed(event, 'trash')。
pub async fn hard_delete(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/settings/hard-delete"),
        Some(addr),
    );
    let result = hard_delete_inner(&state, &headers, body).await;
    respond(result, &req.url)
}

async fn hard_delete_inner(state: &Arc<AppState>, headers: &HeaderMap, body: Body) -> Api {
    crate::auth::require_admin(state, headers, "/api/settings/hard-delete")?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    let revision = body.get("revision").and_then(|v| v.as_str());
    media_service::purge_confirmed(state, revision, "trash")
}

/// POST /api/settings/recover：restore / approve / retry。
pub async fn recover(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/settings/recover"),
        Some(addr),
    );
    let result = recover_inner(&state, &headers, body).await;
    respond(result, &req.url)
}

async fn recover_inner(state: &Arc<AppState>, headers: &HeaderMap, body: Body) -> Api {
    let admin = crate::auth::require_admin(state, headers, "/api/settings/recover")?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.get("id").map(|v| v.is_null()).unwrap_or(true) {
        return Err(ApiError::bad_request("请求体格式错误"));
    }
    let id = body
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let action = body.get("action").and_then(|v| v.as_str()).unwrap_or("");
    let m = state
        .db
        .find_media_by_id(&id)
        .ok_or_else(|| ApiError::not_found("媒体不存在"))?;
    let now = iso_now();

    if action == "restore" && m.is_deleted {
        let n = state
            .db
            .try_execute_media(
                "UPDATE media SET isDeleted = 0, deletedAt = NULL, deletedBy = NULL, updatedAt = ?2 WHERE _id = ?1 AND isDeleted = 1",
                rusqlite::params![m.id, now],
            )
            .map_err(|_| ApiError::internal("恢复媒体失败"))?;
        if n > 0 {
            return Ok(json!({ "success": true }));
        }
    } else if action == "approve" && m.moderation_status == "failed" && !m.is_deleted {
        let next_version = m.moderation_version + 1;
        let n = state
            .db
            .try_execute_media(
                "UPDATE media SET moderationStatus = 'unmarked_by_admin', moderationChecked = 1, moderationVersion = ?2, unmarkedAt = ?3, unmarkedBy = ?4, updatedAt = ?3 WHERE _id = ?1 AND moderationStatus = 'failed' AND isDeleted = 0",
                rusqlite::params![m.id, next_version, now, admin.username],
            )
            .map_err(|_| ApiError::internal("人工放行失败"))?;
        if n > 0 {
            let _ = state.db.execute_tasks(
                "UPDATE moderation_tasks SET status = 'error', claimToken = NULL, error = '管理员已人工放行', updatedAt = ?2 WHERE imageId = ?1 AND status IN ('pending','processing','failed')",
                rusqlite::params![m.id, now],
            );
            return Ok(json!({ "success": true }));
        }
    } else if action == "retry" && m.moderation_status == "failed" && !m.is_deleted {
        let policy = crate::policy::get_upload_policy(&state.db);
        if !policy["contentSafety"]["enabled"]
            .as_bool()
            .unwrap_or(false)
        {
            return Err(ApiError::conflict("请先启用内容审核"));
        }
        if state.db.find_active_task_by_image(&m.id).is_some() {
            return Err(ApiError::conflict("正在自动重试，请稍后刷新"));
        }
        let next_version = m.moderation_version + 1;
        let n = state
            .db
            .try_execute_media(
                "UPDATE media SET moderationStatus = 'pending', moderationVersion = ?2, updatedAt = ?3 WHERE _id = ?1 AND moderationStatus = 'failed' AND isDeleted = 0",
                rusqlite::params![m.id, next_version, now],
            )
            .map_err(|_| ApiError::internal("重试审核失败"))?;
        if n > 0 {
            match crate::moderation::create_task(state, &m.id, &m.uuid, &m.filename, next_version) {
                Ok(_) => return Ok(json!({ "success": true })),
                Err(e) => {
                    state.db.execute_media(
                        "UPDATE media SET moderationStatus = 'failed' WHERE _id = ?1",
                        rusqlite::params![m.id],
                    );
                    return Err(e);
                }
            }
        }
    }
    Err(ApiError::conflict("状态已变化，请刷新"))
}
