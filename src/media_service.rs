//! 媒体服务层（mediaService.js 对等）：resolveSiteUrl、validateMediaByConfig、createMediaRecord。

use std::path::Path;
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
        .and_then(|v| v.get("siteUrl").and_then(|s| s.as_str()).map(|s| s.to_string()))
        .unwrap_or_default();
    if !site_url.is_empty() {
        return site_url.trim_end_matches('/').to_string();
    }
    let protocol = if state.config.trust_proxy {
        let xfp = headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("http");
        if xfp == "https" { "https" } else { "http" }
    } else {
        "http"
    };
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost");
    let host: String = host.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == ':' || *c == '-').collect();
    format!("{}://{}", protocol, host).trim_end_matches('/').to_string()
}

/// 角色对应大小上限。
pub fn get_max_file_size_for_role(policy: &Value, role: &str) -> i64 {
    policy["sizeLimits"]
        .get(role)
        .and_then(|v| v.as_i64())
        .unwrap_or(10 * 1024 * 1024)
}

#[derive(Debug)]
pub struct ValidatedMedia {
    pub extension: String,
    pub media_type: String,
    pub max_size: i64,
}

/// validateMediaByConfig：匿名门禁 → 扩展名白名单 → 类型识别 → MIME 精确匹配 → 角色限额 → 内容嗅探。
pub fn validate_media_by_config(
    state: &AppState,
    file_name: &str,
    file_mime: &str,
    buffer: &[u8],
    role: &str,
    policy: &Value,
    allow_anonymous_upload: bool,
) -> Result<ValidatedMedia, ApiError> {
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
        .map(|arr| arr.iter().filter_map(|e| e.as_str().map(|s| s.to_string())).collect::<Vec<_>>())
        .unwrap_or_default();
    if !allowed.contains(&extension) {
        return Err(ApiError::bad_request(format!("不支持的媒体格式：{}", if extension.is_empty() { "unknown".to_string() } else { extension.clone() })));
    }

    if media_type_by_ext == "unknown" {
        return Err(ApiError::bad_request("无法识别的媒体类型"));
    }

    // MIME 与扩展名精确匹配（declaredMime 空串跳过）
    if !declared_mime.is_empty() && declared_mime != expected_mime {
        return Err(ApiError::bad_request(format!("文件扩展名与 MIME 类型不匹配（.{} 应为 {}）", extension, expected_mime)));
    }

    let max_size = get_max_file_size_for_role(policy, role);
    if buffer.len() as i64 > max_size {
        return Err(ApiError::bad_request(format!("文件大小超过限制（最大 {}MB）", (max_size as f64 / 1024.0 / 1024.0).round() as i64)));
    }

    // 内容嗅探：真实格式必须与声明一致（apng≡png 等价）
    let sniffed = crate::sniff::sniff_media_format(buffer, media_type_by_ext);
    let fmt_equiv = |f: &str| -> String { if f == "apng" { "png".to_string() } else { f.to_string() } };
    let sniffed_equiv = sniffed.clone().map(|s| fmt_equiv(&s));
    let extension_equiv = fmt_equiv(&extension);
    let matches = match &sniffed_equiv {
        Some(s) => *s == extension_equiv,
        None => false,
    };
    if !matches {
        let detected = sniffed.unwrap_or_else(|| "无法识别".to_string());
        return Err(ApiError::bad_request(format!("文件内容与声明的格式不符（检测到：{}，声明：{}）", detected, extension)));
    }

    Ok(ValidatedMedia {
        extension,
        media_type: media_type_by_ext.to_string(),
        max_size,
    })
}

/// createMediaRecord 参数。
pub struct CreateMediaParams<'a> {
    pub original_filename: &'a str,
    pub mimetype: &'a str,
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

/// createMediaRecord：处理 → 落盘 → 元数据 → 记录入库 → 审核任务（失败 fail-close）。
/// 返回 (记录, buildMediaResponse 响应)。
pub async fn create_media_record(
    state: &Arc<AppState>,
    site_url: &str,
    params: CreateMediaParams<'_>,
) -> Result<(Media, Value), ApiError> {
    let extension = normalize_extension(&formats::get_extension(params.original_filename));
    let media_type = formats::media_type_by_extension(&extension).to_string();
    let original_name = formats::sanitize_original_name(
        params.original_filename,
        if extension.is_empty() { &media_type } else { &extension },
    );
    let uuid = uuid_v4();
    let uuid2 = uuid_v4();

    let mut buffer: Vec<u8> = params.buffer.to_vec();
    let mut final_format = extension.clone();
    let mut is_webp = false;
    let (mut width, mut height, mut duration) = (0u32, 0u32, 0.0f64);

    if media_type == "image" {
        let (processed, fmt, webp) = crate::imageproc::process_image_with_config(params.buffer, &extension, &params.upload_config)?;
        buffer = processed;
        final_format = fmt;
        is_webp = webp;
        let (w, h) = crate::imageproc::get_image_metadata(&buffer);
        width = w;
        height = h;
    }

    let filename = format!("{}.{}", uuid, final_format);
    let uploads_dir = state.config.uploads_dir();

    if !crate::formats::UPLOADED_BY_TYPES.contains(&params.uploaded_by_type) {
        return Err(ApiError::bad_request(format!("无效的上传来源类型：{}", params.uploaded_by_type)));
    }

    let path = crate::imageproc::save_uploaded_file(&buffer, &filename, &uploads_dir)?;

    if media_type == "video" {
        let (w, h, d) = crate::imageproc::probe_video(&path).await;
        width = w;
        height = h;
        duration = d;
    }
    // BMP/ICO 头部尺寸
    if extension == "bmp" && buffer.len() >= 26 {
        width = i32::from_le_bytes([buffer[18], buffer[19], buffer[20], buffer[21]]).unsigned_abs();
        height = i32::from_le_bytes([buffer[22], buffer[23], buffer[24], buffer[25]]).unsigned_abs();
    }
    if extension == "ico" && buffer.len() >= 8 {
        width = if buffer[6] == 0 { 256 } else { buffer[6] as u32 };
        height = if buffer[7] == 0 { 256 } else { buffer[7] as u32 };
    }

    let moderation_pending = params.enable_moderation && media_type == "image";
    let now = iso_now();
    let normalized_owner_name = if params.owner_name.is_empty() { "匿名用户".to_string() } else { params.owner_name.clone() };
    let normalized_owner_role = if params.owner_role.is_empty() { "anonymous".to_string() } else { params.owner_role.clone() };

    let media = Media {
        id: uuid2,
        uuid: uuid.clone(),
        original_name,
        filename: filename.clone(),
        format: final_format.clone(),
        mime_type: formats::mime_by_extension(&final_format).to_string(),
        media_type,
        size: buffer.len() as i64,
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
        moderation_status: if moderation_pending { "pending".to_string() } else { "skipped".to_string() },
        moderation_result: if moderation_pending { None } else { Some(json!({ "skipped": true })) },
        moderation_checked: !moderation_pending,
        moderation_version: 0,
        deleted_at: None,
        deleted_by: None,
        unmarked_at: None,
        unmarked_by: None,
    };

    // DB 失败 → 删文件
    if state.db.insert_media(&media).is_err() {
        crate::imageproc::delete_media_file(&filename, &uploads_dir, &state.config.cache_dir());
        return Err(ApiError::internal("保存媒体记录失败"));
    }

    let mut record = media;
    // 审核任务创建失败 → moderationStatus: failed（fail-close）
    if record.moderation_status == "pending" {
        if crate::moderation::create_task(state, &record.id, &record.uuid, &record.filename, 0).is_err() {
            record.moderation_status = "failed".to_string();
            state.db.execute_media(
                "UPDATE media SET moderationStatus = 'failed' WHERE _id = ?1",
                rusqlite::params![record.id],
            );
        }
    }

    let response = record.to_response(site_url);
    Ok((record, response))
}

pub fn upload_file_path(state: &AppState, filename: &str) -> std::path::PathBuf {
    state.config.uploads_dir().join(filename)
}
