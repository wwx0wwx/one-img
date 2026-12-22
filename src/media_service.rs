//! 媒体服务层（mediaService.js 对等）：resolveSiteUrl、validateMediaByConfig、createMediaRecord。

use std::sync::Arc;

use serde_json::{json, Value};

use crate::error::ApiError;
use crate::formats::{self, normalize_extension};
use crate::models::Media;
use crate::state::AppState;
use crate::utils::{iso_now, uuid_v4};

/// resolveSiteUrl：settings.siteUrl 或请求头推断（Host 白名单过滤）。
pub fn resolve_site_url(state: &AppState, headers: &axum::http::HeaderMap) -> String {
    let site_url = state
        .db
        .get_setting("appSettings")
        .and_then(|v| {
            v.get("siteUrl")
                .and_then(|s| s.as_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_default();
    if !site_url.is_empty() {
        return site_url.trim_end_matches('/').to_string();
    }
    let protocol = if state.config.trust_proxy {
        let xfp = headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("http");
        if xfp == "https" {
            "https"
        } else {
            "http"
        }
    } else {
        "http"
    };
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost");
    let host: String = host
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == ':' || *c == '-')
        .collect();
    format!("{}://{}", protocol, host)
        .trim_end_matches('/')
        .to_string()
}

/// 角色对应大小上限。
pub fn get_max_file_size_for_role(policy: &Value, role: &str) -> i64 {
    policy["sizeLimits"]
        .get(role)
        .and_then(|v| v.as_i64())
        .unwrap_or(10 * 1024 * 1024)
}

/// validateMediaByConfig：匿名门禁 → 扩展名白名单 → 类型识别 → MIME 精确匹配 → 角色限额 → 内容嗅探。
pub fn validate_media_by_config(
    _state: &AppState,
    file_name: &str,
    file_mime: &str,
    buffer: &[u8],
    role: &str,
    policy: &Value,
    allow_anonymous_upload: bool,
) -> Result<(), ApiError> {
    let extension = normalize_extension(&formats::get_extension(file_name));
    let media_type_by_ext = formats::media_type_by_extension(&extension);
    let declared_mime = formats::normalize_mime(file_mime);
    let expected_mime = formats::mime_by_extension(&extension);

    if role == "anonymous" && !allow_anonymous_upload {
        return Err(ApiError::forbidden("当前未开放匿名公开上传"));
    }

    let allowed = policy
        .get("allowedExtensions")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|e| e.as_str().map(|s| s.to_string()))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if !allowed.contains(&extension) {
        return Err(ApiError::bad_request(format!(
            "不支持的媒体格式：{}",
            if extension.is_empty() {
                "unknown".to_string()
            } else {
                extension.clone()
            }
        )));
    }

    if media_type_by_ext == "unknown" {
        return Err(ApiError::bad_request("无法识别的媒体类型"));
    }

    // MIME 与扩展名精确匹配（declaredMime 空串跳过）
    if !declared_mime.is_empty() && declared_mime != expected_mime {
        return Err(ApiError::bad_request(format!(
            "文件扩展名与 MIME 类型不匹配（.{} 应为 {}）",
            extension, expected_mime
        )));
    }

    let max_size = get_max_file_size_for_role(policy, role);
    if buffer.len() as i64 > max_size {
        return Err(ApiError::bad_request(format!(
            "文件大小超过限制（最大 {}MB）",
            (max_size as f64 / 1024.0 / 1024.0).round() as i64
        )));
    }

    // 内容嗅探：真实格式必须与声明一致（apng≡png 等价）
    let sniffed = crate::sniff::sniff_media_format(buffer, media_type_by_ext);
    let fmt_equiv = |f: &str| -> String {
        if f == "apng" {
            "png".to_string()
        } else {
            f.to_string()
        }
    };
    let sniffed_equiv = sniffed.clone().map(|s| fmt_equiv(&s));
    let extension_equiv = fmt_equiv(&extension);
    let matches = match &sniffed_equiv {
        Some(s) => *s == extension_equiv,
        None => false,
    };
    if !matches {
        let detected = sniffed.unwrap_or_else(|| "无法识别".to_string());
        return Err(ApiError::bad_request(format!(
            "文件内容与声明的格式不符（检测到：{}，声明：{}）",
            detected, extension
        )));
    }

    Ok(())
}

/// createMediaRecord 参数。
pub struct CreateMediaParams<'a> {
    pub original_filename: &'a str,
    pub buffer: &'a [u8],
    pub owner_id: Option<String>,
    pub owner_name: String,
    pub owner_role: String,
    pub uploaded_by_type: &'a str,
    pub visibility: String,
    pub upload_config: Value,
    pub enable_moderation: bool,
    pub source_url: String,
    pub api_key_id: Option<String>,
    pub ip: String,
}

/// createMediaRecord：阻塞线程池执行图片压缩/转码/落盘 → 元数据 → 记录入库 → 审核任务（失败 fail-close）。
/// 返回 (记录, buildMediaResponse 响应)。
pub async fn create_media_record(
    state: &Arc<AppState>,
    site_url: &str,
    params: CreateMediaParams<'_>,
) -> Result<(Media, Value), ApiError> {
    if !crate::formats::UPLOADED_BY_TYPES.contains(&params.uploaded_by_type) {
        return Err(ApiError::bad_request(format!(
            "无效的上传来源类型：{}",
            params.uploaded_by_type
        )));
    }

    let extension = normalize_extension(&formats::get_extension(params.original_filename));
    let media_type = formats::media_type_by_extension(&extension).to_string();
    let original_name = formats::sanitize_original_name(
        params.original_filename,
        if extension.is_empty() {
            &media_type
        } else {
            &extension
        },
    );
    let uuid = uuid_v4();
    let uuid2 = uuid_v4();
    let uploads_dir = state.config.uploads_dir();

    // 图片压缩/转码、SHA-256 摘要与原子暂存落盘放入 spawn_blocking，避免阻塞 Tokio 异步工作线程
    #[allow(clippy::type_complexity)]
    let (buffer_len, final_format, is_webp, filename, staged, file_sha256, mut width, mut height) = {
        let raw_buf = params.buffer.to_vec();
        let ext_clone = extension.clone();
        let media_type_clone = media_type.clone();
        let upload_cfg = params.upload_config.clone();
        let uuid_clone = uuid.clone();
        let uploads_dir_clone = uploads_dir.clone();
        tokio::task::spawn_blocking(move || -> Result<(usize, String, bool, String, crate::imageproc::StagedUploadFile, String, u32, u32), ApiError> {
            let mut buffer = raw_buf;
            let mut final_format = ext_clone.clone();
            let mut is_webp = false;
            let (mut width, mut height) = (0u32, 0u32);

            if media_type_clone == "image" {
                let (processed, fmt, webp) =
                    crate::imageproc::process_image_with_config(&buffer, &ext_clone, &upload_cfg)?;
                buffer = processed;
                final_format = fmt;
                is_webp = webp;
                let (w, h) = crate::imageproc::get_image_metadata(&buffer);
                width = w;
                height = h;
            }
            if ext_clone == "bmp" && buffer.len() >= 26 {
                width = i32::from_le_bytes([buffer[18], buffer[19], buffer[20], buffer[21]]).unsigned_abs();
                height = i32::from_le_bytes([buffer[22], buffer[23], buffer[24], buffer[25]]).unsigned_abs();
            }
            if ext_clone == "ico" && buffer.len() >= 8 {
                width = if buffer[6] == 0 { 256 } else { buffer[6] as u32 };
                height = if buffer[7] == 0 { 256 } else { buffer[7] as u32 };
            }

            let filename = format!("{}.{}", uuid_clone, final_format);
            let file_sha256 = crate::utils::sha256_hex(&buffer);
            // 先写同分区暂存文件，完成全部探测与校验后再原子发布到最终路径
            let staged = crate::imageproc::stage_uploaded_file(&buffer, &filename, &uploads_dir_clone)?;
            Ok((buffer.len(), final_format, is_webp, filename, staged, file_sha256, width, height))
        })
        .await
        .map_err(|_| ApiError::internal("媒体处理任务异常中止"))??
    };

    let mut duration = 0.0f64;
    if media_type == "video" {
        let (w, h, d) = crate::imageproc::probe_video(staged.path()).await;
        width = w;
        height = h;
        duration = d;
    }

    // 原子发布暂存文件为最终文件名（此前任何中止/崩溃均只留 .tmp.*，不会出现半截最终文件）
    let _published_path = tokio::task::spawn_blocking(move || staged.publish())
        .await
        .map_err(|_| ApiError::internal("发布媒体文件任务异常中止"))??;

    let moderation_pending = params.enable_moderation && media_type == "image";
    let now = iso_now();
    let normalized_owner_name = if params.owner_name.is_empty() {
        "匿名用户".to_string()
    } else {
        params.owner_name.clone()
    };
    let normalized_owner_role = if params.owner_role.is_empty() {
        "anonymous".to_string()
    } else {
        params.owner_role.clone()
    };

    let media = Media {
        id: uuid2,
        uuid: uuid.clone(),
        original_name,
        filename: filename.clone(),
        format: final_format.clone(),
        mime_type: formats::mime_by_extension(&final_format).to_string(),
        media_type,
        size: buffer_len as i64,
        width: width as i64,
        height: height as i64,
        duration,
        poster: String::new(),
        cover_url: String::new(),
        is_webp,
        is_deleted: false,
        is_nsfw: false,
        visibility: params.visibility.clone(),
        owner_id: params.owner_id.clone(),
        owner_name: normalized_owner_name.clone(),
        owner_role: normalized_owner_role,
        uploaded_by: normalized_owner_name.clone(),
        uploaded_by_type: params.uploaded_by_type.to_string(),
        api_key_id: params.api_key_id.clone(),
        source_url: params.source_url.clone(),
        ip: params.ip.clone(),
        uploaded_at: now.clone(),
        updated_at: now,
        moderation_error: None,
        moderation_status: if moderation_pending {
            "pending".to_string()
        } else {
            "skipped".to_string()
        },
        moderation_result: if moderation_pending {
            None
        } else {
            Some(json!({ "skipped": true }))
        },
        moderation_checked: !moderation_pending,
        moderation_version: 0,
        deleted_at: None,
        deleted_by: None,
        unmarked_at: None,
        unmarked_by: None,
    };

    // DB 失败 → 删文件（同事务落库 media 与 media_checksums）
    if state
        .db
        .insert_media_with_checksum(&media, &file_sha256)
        .is_err()
    {
        crate::imageproc::delete_media_file(&filename, &uploads_dir, &state.config.cache_dir());
        return Err(ApiError::internal("保存媒体记录失败"));
    }

    let mut record = media;
    // 审核任务创建失败 → moderationStatus: failed（fail-close）
    if record.moderation_status == "pending"
        && crate::moderation::create_task(state, &record.id, &record.uuid, &record.filename, 0)
            .is_err()
    {
        record.moderation_status = "failed".to_string();
        state.db.execute_media(
            "UPDATE media SET moderationStatus = 'failed' WHERE _id = ?1",
            rusqlite::params![record.id],
        );
    }

    let response = record.to_response(site_url);
    Ok((record, response))
}

// ============ 图墙与统计（listVisibleMedia / softDeleteMedia / getMediaStats） ============

use crate::auth::AuthUser;

/// 可见性查询（对齐 listVisibleMedia 的 NeDB query 语义）。
pub enum Viewer {
    Anonymous,
    User { id: String },
    Admin,
}

impl Viewer {
    /// 缓存键（对应 JSON.stringify(query)；形状内部一致即可）
    pub fn cache_key(&self) -> String {
        match self {
            Viewer::Anonymous => "anon".to_string(),
            Viewer::User { id } => format!("user:{}", id),
            Viewer::Admin => "admin".to_string(),
        }
    }

    pub fn where_sql(&self) -> (String, Vec<String>) {
        let base = "isDeleted = 0 AND isNsfw != 1";
        match self {
            Viewer::Anonymous => (
                format!("{} AND visibility != 'private' AND moderationStatus NOT IN ('pending','failed')", base),
                vec![],
            ),
            Viewer::Admin => (base.to_string(), vec![]),
            Viewer::User { id } => (
                format!(
                    "{} AND ((visibility != 'private' AND moderationStatus NOT IN ('pending','failed')) OR ownerId = ?1)",
                    base
                ),
                vec![id.clone()],
            ),
        }
    }

    pub fn from_user(user: Option<&AuthUser>) -> Viewer {
        match user {
            None => Viewer::Anonymous,
            Some(u) if u.is_admin() => Viewer::Admin,
            Some(u) => Viewer::User { id: u.id.clone() },
        }
    }
}

/// listVisibleMedia：仅缓存第一页（page=1&limit=20），LRU 32，按媒体代数失效。
pub fn list_visible_media(
    state: &AppState,
    user: Option<&AuthUser>,
    page: i64,
    limit: i64,
) -> (i64, Vec<crate::models::Media>) {
    let page = page.max(1);
    let limit = limit.clamp(1, 100);
    let viewer = Viewer::from_user(user);

    let generation = state.db.media_generation();
    let cacheable = page == 1 && limit == 20;
    if cacheable {
        let key = viewer.cache_key();
        if let Some(cached) = state.first_page_cache_get(&key, generation) {
            if let Ok(total) = cached["total"].as_i64().ok_or(0) {
                let items: Vec<crate::models::Media> = cached["items"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| serde_json::from_value(v.clone()).ok())
                            .collect()
                    })
                    .unwrap_or_default();
                return (total, items);
            }
        }
    }

    let (where_sql, params) = viewer.where_sql();
    let param_refs: Vec<&dyn rusqlite::ToSql> =
        params.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
    let total = state.db.count_media_where(&where_sql, &param_refs);
    let sql = format!(
        "SELECT * FROM media WHERE {} ORDER BY uploadedAt DESC, _id DESC LIMIT ?{} OFFSET ?{}",
        where_sql,
        param_refs.len() + 1,
        param_refs.len() + 2
    );
    let mut sql_params: Vec<Box<dyn rusqlite::ToSql>> = params
        .into_iter()
        .map(|s| Box::new(s) as Box<dyn rusqlite::ToSql>)
        .collect();
    sql_params.push(Box::new(limit));
    sql_params.push(Box::new((page - 1) * limit));
    let param_refs2: Vec<&dyn rusqlite::ToSql> = sql_params
        .iter()
        .map(|b| b.as_ref() as &dyn rusqlite::ToSql)
        .collect();
    let items = state.db.query_media(&sql, &param_refs2);

    if cacheable {
        let items_value: Vec<serde_json::Value> = items
            .iter()
            .map(|m| serde_json::to_value(m).unwrap_or_default())
            .collect();
        state.first_page_cache_put(
            &viewer.cache_key(),
            generation,
            json!({ "total": total, "items": items_value }),
        );
    }
    (total, items)
}

/// softDeleteMedia：软删 + pending→failed + 版本递增 + 任务闭合。
pub fn soft_delete_media(state: &AppState, id: &str, user: &AuthUser) -> Result<(), ApiError> {
    let media = state
        .db
        .find_media_by_id(id)
        .ok_or_else(|| ApiError::not_found("媒体不存在"))?;
    if !crate::routes::i::can_manage_media(user, &media) {
        return Err(ApiError::forbidden("无权删除该媒体"));
    }

    let now = iso_now();
    let had_pending_moderation =
        media.moderation_status == "pending" || media.moderation_status == "failed";
    let (status_update, checked_update, version_bump) = if media.moderation_status == "pending" {
        (Some("failed"), Some(false), true)
    } else if media.moderation_status == "failed" {
        (None, None, true)
    } else {
        (None, None, false)
    };
    let _ = status_update;
    let _ = checked_update;

    let n = state
        .db
        .try_execute_media(
            "UPDATE media SET isDeleted = 1, deletedAt = ?2, deletedBy = ?3, updatedAt = ?2,
                moderationStatus = CASE WHEN ?4 = 1 THEN 'failed' ELSE moderationStatus END,
                moderationChecked = CASE WHEN ?4 = 1 THEN 0 ELSE moderationChecked END,
                moderationVersion = CASE WHEN ?5 = 1 THEN moderationVersion + 1 ELSE moderationVersion END
             WHERE _id = ?1",
            rusqlite::params![
                id,
                now,
                user.username,
                (media.moderation_status == "pending") as i64,
                version_bump as i64,
            ],
        )
        .map_err(|_| ApiError::internal("删除失败"))?;
    if n == 0 {
        return Err(ApiError::internal("删除失败"));
    }

    if had_pending_moderation {
        let _ = state.db.execute_tasks(
            "UPDATE moderation_tasks SET status = 'error', claimToken = NULL, error = '媒体已移入回收站，审核任务终止', updatedAt = ?2 WHERE imageId = ?1 AND status IN ('pending','processing','failed')",
            rusqlite::params![id, now],
        );
    }
    Ok(())
}

/// batchSoftDeleteMedia：逐条软删，聚合 {deletedCount, errors}。
pub fn batch_soft_delete_media(
    state: &AppState,
    ids: &[String],
    user: &AuthUser,
) -> (i64, Vec<serde_json::Value>) {
    let mut deleted = 0i64;
    let mut errors = Vec::new();
    for id in ids {
        match soft_delete_media(state, id, user) {
            Ok(()) => deleted += 1,
            Err(e) => errors.push(json!({ "id": id, "message": e.message })),
        }
    }
    (deleted, errors)
}

/// removeMediaVersion：条件删除（乐观并发）+ 文件删除失败回插。
pub fn remove_media_version(
    state: &AppState,
    item: &crate::models::Media,
    require_deleted: bool,
    require_deleted_at: Option<&str>,
    require_nsfw: bool,
) -> Result<bool, ApiError> {
    let mut where_clause = String::from("_id = ?1 AND filename = ?2 AND updatedAt = ?3");
    let mut params: Vec<Box<dyn rusqlite::ToSql>> = vec![
        Box::new(item.id.clone()),
        Box::new(item.filename.clone()),
        Box::new(item.updated_at.clone()),
    ];
    if require_deleted {
        where_clause.push_str(" AND isDeleted = 1");
    }
    if require_nsfw {
        where_clause.push_str(" AND isNsfw = 1");
    }
    if let Some(da) = require_deleted_at {
        where_clause.push_str(&format!(" AND deletedAt = ?{}", params.len() + 1));
        params.push(Box::new(da.to_string()));
    }
    let prev_checksum = state.db.get_media_checksum(&item.id);
    let sql = format!("DELETE FROM media WHERE {}", where_clause);
    let refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|b| b.as_ref()).collect();
    let removed = state
        .db
        .try_execute_media(&sql, &refs)
        .map_err(|_| ApiError::internal("删除媒体记录失败"))?
        > 0;
    if !removed {
        return Ok(false);
    }
    match std::fs::remove_file(state.config.uploads_dir().join(&item.filename)) {
        Ok(()) => {
            state.db.delete_media_checksum(&item.id);
            let _ = state.db.execute_tasks(
                "DELETE FROM moderation_tasks WHERE imageId = ?1",
                rusqlite::params![item.id],
            );
            let _ = crate::imageproc::delete_media_file(
                &item.filename,
                &state.config.uploads_dir(),
                &state.config.cache_dir(),
            );
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // 文件已不存在：允许清理残余记录与缓存（与 Node existsSync 语义一致）
            state.db.delete_media_checksum(&item.id);
            let _ = state.db.execute_tasks(
                "DELETE FROM moderation_tasks WHERE imageId = ?1",
                rusqlite::params![item.id],
            );
            let _ = crate::imageproc::delete_media_file(
                &item.filename,
                &state.config.uploads_dir(),
                &state.config.cache_dir(),
            );
            Ok(true)
        }
        Err(e) => {
            // 真实 IO/权限失败：回插记录与摘要，保持视图一致
            state.db.reinsert_media(item);
            if let Some(sha) = prev_checksum {
                state
                    .db
                    .upsert_media_checksum(&item.id, &sha, item.size, &item.uploaded_at);
            }
            Err(ApiError::internal(format!("删除文件失败: {}", e)))
        }
    }
}

/// purgeConfirmed：快照 revision 乐观确认后逐条硬删。
pub fn purge_confirmed(
    state: &AppState,
    body_revision: Option<&str>,
    kind: &str,
) -> Result<serde_json::Value, ApiError> {
    let (revision, items) = state.db.purge_snapshot(kind);
    if body_revision != Some(revision.as_str()) {
        return Err(ApiError::conflict("清单有变化，请刷新后重新确认"));
    }
    let mut errors: Vec<String> = Vec::new();
    let mut deleted_count = 0i64;
    for item in items {
        match remove_media_version(state, &item, kind == "trash", None, kind == "nsfw") {
            Ok(true) => deleted_count += 1,
            Ok(false) => errors.push(item.uuid.clone()),
            Err(_) => errors.push(item.uuid.clone()),
        }
    }
    Ok(json!({
        "success": true,
        "data": { "deletedCount": deleted_count, "errors": errors },
        "message": format!("已永久删除 {} 项，未完成 {} 项", deleted_count, errors.len()),
    }))
}

/// getMediaStats：单次聚合统计（NSFW 率仅计 moderationStatus=completed）。
pub fn get_media_stats(state: &AppState) -> Result<serde_json::Value, ApiError> {
    let agg = state
        .db
        .try_media_stats_agg()
        .map_err(|_| ApiError::internal("获取统计数据失败"))?;
    let nsfw_rate = if agg.moderated > 0 {
        let ratio = agg.nsfw as f64 / agg.moderated as f64 * 100.0;
        (ratio * 100.0).round() / 100.0
    } else {
        0.0
    };
    Ok(json!({
        "totalImages": agg.total_images,
        "publicImages": agg.public_images,
        "privateImages": agg.private_images,
        "imageCount": agg.image_count,
        "videoCount": agg.video_count,
        "totalSize": agg.total_size,
        "activeSize": agg.total_size - agg.deleted_size,
        "deletedSize": agg.deleted_size,
        "deletedImagesCount": agg.deleted_media,
        "moderatedImagesCount": agg.moderated,
        "nsfwImagesCount": agg.nsfw,
        "nsfwRate": crate::utils::normalize_json_numbers(json!(nsfw_rate)),
    }))
}
