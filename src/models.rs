//! 数据模型与行映射（对齐 NeDB 集合文档 → SQLite 列 → 响应形状）。

use serde_json::{json, Value};

use crate::utils::{normalize_json_numbers, sha256_hex};

/// users 集合文档。
#[derive(Debug, Clone)]
pub struct User {
    pub id: String,
    pub username: String,
    pub password: String,
    pub role: String,
    pub status: String,
    pub require_password_change: bool,
    pub token_version: i64,
    pub created_at: String,
    pub updated_at: String,
    pub last_login_at: Option<String>,
}

impl User {
    /// sanitizeUser（不含 requirePasswordChange）
    pub fn sanitize(&self) -> Value {
        json!({
            "id": self.id,
            "username": self.username,
            "role": normalize_user_role(&self.role),
            "status": if self.status.is_empty() { "active".to_string() } else { self.status.clone() },
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
            "lastLoginAt": self.last_login_at.clone(),
        })
    }
}

pub fn normalize_user_role(role: &str) -> String {
    if role == "admin" {
        "admin".to_string()
    } else {
        "user".to_string()
    }
}

/// media 集合（NeDB 集合名 images）文档。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Media {
    pub id: String,
    pub uuid: String,
    pub original_name: String,
    pub filename: String,
    pub format: String,
    pub mime_type: String,
    pub media_type: String,
    pub size: i64,
    pub width: i64,
    pub height: i64,
    pub duration: f64,
    pub poster: String,
    pub cover_url: String,
    pub is_webp: bool,
    pub is_deleted: bool,
    pub is_nsfw: bool,
    pub visibility: String,
    pub owner_id: Option<String>,
    pub owner_name: String,
    pub owner_role: String,
    pub uploaded_by: String,
    pub uploaded_by_type: String,
    pub api_key_id: Option<String>,
    pub source_url: String,
    pub ip: String,
    pub uploaded_at: String,
    pub updated_at: String,
    pub moderation_status: String,
    pub moderation_result: Option<Value>,
    pub moderation_error: Option<String>,
    pub moderation_checked: bool,
    pub moderation_version: i64,
    pub deleted_at: Option<String>,
    pub deleted_by: Option<String>,
    pub unmarked_at: Option<String>,
    pub unmarked_by: Option<String>,
}

impl Media {
    /// media.js inferMediaType / normalizeVisibility / normalizeOwner / derivePresentation 归一化。
    pub fn media_type_norm(&self) -> String {
        if !self.media_type.is_empty() {
            return self.media_type.clone();
        }
        crate::formats::media_type_by_extension(&self.format).to_string()
    }

    pub fn visibility_norm(&self) -> String {
        if !self.visibility.is_empty() {
            return self.visibility.clone();
        }
        if self.uploaded_by_type == "public" {
            "public".to_string()
        } else {
            "private".to_string()
        }
    }

    pub fn owner_name_norm(&self) -> String {
        if !self.owner_name.is_empty() {
            return self.owner_name.clone();
        }
        if !self.uploaded_by.is_empty() {
            return self.uploaded_by.clone();
        }
        "匿名用户".to_string()
    }

    pub fn owner_role_norm(&self) -> String {
        if !self.owner_role.is_empty() {
            return self.owner_role.clone();
        }
        if self.owner_id.is_some() {
            "user".to_string()
        } else {
            "anonymous".to_string()
        }
    }

    pub fn uploaded_by_type_norm(&self) -> String {
        if crate::formats::UPLOADED_BY_TYPES.contains(&self.uploaded_by_type.as_str()) {
            self.uploaded_by_type.clone()
        } else {
            "user".to_string()
        }
    }

    /// derivePresentation：url/coverUrl/poster 唯一推导。
    pub fn presentation(&self) -> (String, String, String) {
        let ext = crate::formats::normalize_extension(&self.format);
        let url = format!("/i/{}.{}", self.uuid, ext);
        let cover = if !self.cover_url.is_empty() {
            self.cover_url.clone()
        } else {
            url.clone()
        };
        let poster = if !self.poster.is_empty() {
            self.poster.clone()
        } else {
            String::new()
        };
        (url, cover, poster)
    }

    /// mediaService.buildMediaResponse。
    pub fn to_response(&self, site_url: &str) -> Value {
        let (url, cover_url, poster) = self.presentation();
        let ext = crate::formats::normalize_extension(&self.format);
        let media_type = self.media_type_norm();
        let owner_name = self.owner_name_norm();
        let moderation_score = self
            .moderation_result
            .as_ref()
            .and_then(|r| r.get("score"))
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let mime = if !self.mime_type.is_empty() {
            self.mime_type.clone()
        } else {
            crate::formats::mime_by_extension(&ext).to_string()
        };
        let full_url = build_media_link(&self.uuid, &ext, site_url);
        normalize_json_numbers(json!({
            "id": self.id,
            "uuid": self.uuid,
            "filename": self.filename,
            "originalName": self.original_name,
            "format": ext,
            "mediaType": media_type,
            "mimeType": mime,
            "size": self.size,
            "width": if self.width != 0 { self.width } else { 0 },
            "height": if self.height != 0 { self.height } else { 0 },
            "duration": if self.duration != 0.0 { self.duration } else { 0.0 },
            "visibility": self.visibility_norm(),
            "ownerId": self.owner_id,
            "ownerName": owner_name,
            "ownerRole": self.owner_role_norm(),
            "uploadedBy": owner_name,
            "uploadedByType": self.uploaded_by_type_norm(),
            "apiKeyId": self.api_key_id,
            "uploadedAt": self.uploaded_at,
            "url": url,
            "viewUrl": format!("{}/view/{}", site_url, self.uuid),
            "fullUrl": full_url,
            "coverUrl": cover_url,
            "poster": poster,
            "isDeleted": self.is_deleted,
            "isNsfw": self.is_nsfw,
            "moderationStatus": self.moderation_status,
            "moderationScore": moderation_score,
        }))
    }
}

/// media.js buildMediaLink：origin + /i/<uuid>.<ext>。
pub fn build_media_link(uuid: &str, ext: &str, origin: &str) -> String {
    let base = origin.trim_end_matches('/');
    format!("{}/i/{}.{}", base, uuid, ext)
}

/// apikeys 集合文档。
#[derive(Debug, Clone)]
pub struct ApiKey {
    pub id: String,
    pub key: String,
    pub key_prefix: Option<String>,
    pub name: String,
    pub is_default: bool,
    pub enabled: bool,
    pub owner_user_id: Option<String>,
    pub owner_username: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// moderation_tasks 集合文档。
#[derive(Debug, Clone)]
pub struct ModerationTask {
    pub id: String,
    pub image_id: String,
    pub image_uuid: String,
    pub filename: String,
    pub version: Option<i64>,
    pub status: String,
    pub claim_token: Option<String>,
    pub retry_count: i64,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// ip_blacklist 集合文档。
#[derive(Debug, Clone)]
pub struct BlacklistRecord {
    pub id: String,
    pub ip: String,
    pub reason: String,
    pub created_at: String,
}

/// 回收站/NSFW 清除快照条目。
#[derive(Debug, Clone)]
pub struct PurgeItem {
    pub id: String,
    pub updated_at: Option<String>,
    pub deleted_at: Option<String>,
    pub filename: String,
    pub size: i64,
}

impl PurgeItem {
    /// purgeSnapshot revision 的分量（JSON.stringify 与 Node 语义一致：数组内 null 化 undefined）。
    pub fn revision_component(&self) -> Value {
        json!([
            self.id,
            self.updated_at,
            self.deleted_at,
            self.filename,
            self.size,
        ])
    }

    pub fn revision_hash(kind: &str, items: &[PurgeItem]) -> String {
        let mut arr = vec![json!(kind)];
        for item in items {
            arr.push(item.revision_component());
        }
        let s = serde_json::to_string(&json!(arr)).unwrap_or_default();
        sha256_hex(s.as_bytes())
    }
}
