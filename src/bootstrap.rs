//! 数据库初始化（plugins/database.js initDatabase 对等）：默认管理员、默认 API Key、
//! 应用设置、uploadPolicy 迁移、搁浅 pending 修复。

use serde_json::json;

use crate::models::{ApiKey, User};
use crate::policy;
use crate::state::AppState;
use crate::utils::{iso_now, random_base64url, sha256_hex, uuid_v4};

pub fn init_database(state: &AppState) {
    init_default_user(state);
    init_default_apikey(state);
    init_app_settings(state);
    policy::migrate_to_upload_policy(&state.db);
    // migrateApiKeysToHash：SQLite 侧只存哈希，无需迁移
    fix_stranded_pending(state);
    crate::log_info!("[Database] 数据库初始化完成");
}

fn init_default_user(state: &AppState) {
    let has_admin = state.db.list_users().iter().any(|u| u.role == "admin");
    if has_admin {
        return;
    }
    let default_username = "oneimg-admin";
    let temporary_password = format!("OneImg@{}", random_base64url(8));
    let hashed = bcrypt::hash(&temporary_password, 10).expect("bcrypt 哈希失败");
    let now = iso_now();
    let user = User {
        id: uuid_v4(),
        username: default_username.to_string(),
        password: hashed,
        role: "admin".to_string(),
        status: "active".to_string(),
        require_password_change: true,
        token_version: 1,
        created_at: now.clone(),
        updated_at: now,
        last_login_at: None,
    };
    if let Err(e) = state.db.insert_user(&user) {
        crate::log_error!("[Database] 初始化管理员账户失败: {}", e);
        return;
    }
    crate::log_info!(
        "[Database] 已初始化 OneImg 管理员账户，请立即登录后修改密码 (用户名: {}, 临时密码: {})",
        default_username,
        temporary_password
    );
}

fn init_default_apikey(state: &AppState) {
    if state.db.find_default_apikey().is_some() {
        return;
    }
    let default_admin = state.db.find_admin_not_disabled();
    let api_key = format!("sk-{}", {
        use rand::RngCore;
        let mut buf = [0u8; 24];
        rand::thread_rng().fill_bytes(&mut buf);
        hex::encode(buf)
    });
    let now = iso_now();
    let key = ApiKey {
        id: uuid_v4(),
        key: sha256_hex(api_key.as_bytes()),
        key_prefix: Some(api_key.chars().take(7).collect()),
        name: "默认密钥".to_string(),
        is_default: true,
        enabled: true,
        owner_user_id: default_admin.as_ref().map(|u| u.id.clone()),
        owner_username: default_admin.as_ref().map(|u| u.username.clone()),
        created_at: now.clone(),
        updated_at: now,
    };
    if let Err(e) = state.db.insert_apikey(&key) {
        crate::log_error!("[Database] 默认 API Key 创建失败: {}", e);
        return;
    }
    crate::log_info!("[Database] 默认 API Key 记录已创建（仅保存哈希；首次使用请在后台「API Key」中点击「重新生成」获取明文）");
}

pub fn default_app_settings() -> serde_json::Value {
    json!({
        "appName": "OneImg",
        "appLogo": "",
        "backgroundUrl": "",
        "backgroundBlur": 0,
        "siteUrl": "",
        "appDescription": "OneImg 是一个面向个人使用的媒体床，统一管理图片与视频。",
        "announcement": { "enabled": false, "content": "", "displayType": "modal" }
    })
}

fn init_app_settings(state: &AppState) {
    if state.db.get_setting("appSettings").is_some() {
        return;
    }
    let value = default_app_settings();
    if let Err(e) = state.db.insert_setting("appSettings", &value) {
        crate::log_error!("[Database] 应用设置初始化失败: {}", e);
        return;
    }
    crate::log_info!("[Database] 应用设置已初始化");
}

/// 兼容历史：pending 媒体无活跃任务 → failed。
fn fix_stranded_pending(state: &AppState) {
    let pending = state.db.query_media(
        "SELECT * FROM media WHERE moderationStatus = 'pending'",
        &[],
    );
    if pending.is_empty() {
        return;
    }
    for m in pending {
        let active = state.db.find_active_task_by_image(&m.id);
        if active.is_none() {
            state.db.execute_media(
                "UPDATE media SET moderationStatus = 'failed', moderationChecked = 0, updatedAt = ?2 WHERE _id = ?1",
                rusqlite::params![m.id, iso_now()],
            );
        }
    }
}
