//! 通知编排层（server/notification/index.js 对等）。
//! M1 阶段先落地读取/跳过逻辑；四通道实现在 M8 补齐。

use serde_json::json;

use crate::state::AppState;

pub const NOTIFICATION_TYPES_LOGIN: &str = "login";
pub const NOTIFICATION_TYPES_UPLOAD: &str = "upload";
pub const NOTIFICATION_TYPES_NSFW: &str = "nsfw";

pub fn default_notification_config() -> serde_json::Value {
    json!({
        "enabled": false,
        "method": "telegram",
        "types": { "login": true, "upload": true, "nsfw": true },
        "webhook": {
            "url": "",
            "method": "POST",
            "contentType": "application/json",
            "headers": {},
            "bodyTemplate": "{\n  \"type\": \"{{type}}\",\n  \"title\": \"{{title}}\",\n  \"message\": \"{{message}}\",\n  \"timestamp\": \"{{timestamp}}\",\n  \"data\": \"{{data}}\"\n}"
        },
        "telegram": { "token": "", "chatId": "" },
        "email": { "service": "", "host": "", "port": "", "secure": false, "user": "", "pass": "", "to": "" },
        "serverchan": { "sendKey": "" }
    })
}

/// 读取通知配置（敏感字段解密）——M8 实现解密，此处直接读取。
pub fn get_notification_config(state: &AppState) -> serde_json::Value {
    match state.db.get_setting("notificationConfig") {
        Some(v) => v,
        None => default_notification_config(),
    }
}

/// sendNotification：未启用或类型关闭时跳过；通道分发不抛错。
pub fn send_notification(state: &AppState, typ: &str, payload: serde_json::Value) {
    let config = get_notification_config(state);
    if !config["enabled"].as_bool().unwrap_or(false) {
        return;
    }
    let enabled = config["types"].get(typ).and_then(|v| v.as_bool()).unwrap_or(false);
    if !enabled {
        return;
    }
    let method = config.get("method").and_then(|m| m.as_str()).unwrap_or("telegram");
    let mut full = payload;
    full["timestamp"] = json!(crate::utils::iso_now());
    crate::channels::dispatch(state, &config, method, full);
}

/// 登录通知（仅 admin 登录触发；异步不阻塞响应）。
pub fn send_login_notification(state: &AppState, username: &str, ip: &str, user_agent: &str) {
    send_notification(
        state,
        NOTIFICATION_TYPES_LOGIN,
        json!({
            "title": "登录通知",
            "message": format!("用户 {} 已登录", username),
            "data": {
                "username": username,
                "ip": ip,
                "userAgent": user_agent,
                "loginTime": crate::utils::iso_now(),
            }
        }),
    );
}

/// 上传通知。
pub fn send_upload_notification(state: &AppState, media_id: &str, filename: &str, format: &str, size: i64, url: &str, uploader: &str, uploader_type: &str, ip: &str) {
    send_notification(
        state,
        NOTIFICATION_TYPES_UPLOAD,
        json!({
            "title": "媒体上传通知",
            "message": format!("新媒体已上传: {}", filename),
            "data": {
                "imageId": media_id,
                "filename": filename,
                "format": format,
                "size": size,
                "url": url,
                "uploader": uploader,
                "uploaderType": uploader_type,
                "ip": ip,
                "uploadTime": crate::utils::iso_now(),
            }
        }),
    );
}

/// NSFW 检测结果通知。
pub fn send_nsfw_notification(state: &AppState, media_id: &str, filename: &str, url: &str, is_nsfw: bool, score: f64, provider: &str) {
    send_notification(
        state,
        NOTIFICATION_TYPES_NSFW,
        json!({
            "title": if is_nsfw { "⚠️ 检测到违规图片" } else { "图片审核通过" },
            "message": if is_nsfw {
                format!("图片 {} 被检测为违规内容", filename)
            } else {
                format!("图片 {} 审核通过", filename)
            },
            "data": {
                "imageId": media_id,
                "filename": filename,
                "url": url,
                "isNsfw": is_nsfw,
                "score": score,
                "provider": provider,
                "checkTime": crate::utils::iso_now(),
            }
        }),
    );
}
