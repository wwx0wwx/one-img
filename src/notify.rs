//! 通知编排层（server/notification/index.js + config.js 对等）：
//! 配置读取（解密+默认合并）、保存（加密落库）、脱敏、resolveWebhook、
//! sendNotification 分发（fire-and-forget）与三类业务通知组装。

use serde_json::{json, Value};
use std::sync::Arc;

use crate::error::ApiError;
use crate::secretbox;
use crate::state::AppState;

pub const NOTIFICATION_TYPES_LOGIN: &str = "login";
pub const NOTIFICATION_TYPES_UPLOAD: &str = "upload";
pub const NOTIFICATION_TYPES_NSFW: &str = "nsfw";

/// getDefaultNotificationConfig。
pub fn default_notification_config() -> Value {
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

/// 读取通知配置（敏感字段解密 + 默认值深合并）。
/// Err = 读取/解密失败（调用方映射为对应 500 文案）。
pub fn get_notification_config(state: &AppState) -> Result<Value, String> {
    let stored = state
        .db
        .try_get_setting("notificationConfig")
        .map_err(|e| format!("读取通知配置失败: {}", e))?;
    let Some(config_value) = stored else {
        return Ok(default_notification_config());
    };

    // 解密 telegram.token / email.pass / serverchan.sendKey / webhook.encrypted
    let mut decrypted = config_value.clone();
    let decrypt_field = |v: &Value| -> Result<String, String> {
        secretbox::decrypt_secret(state, v.as_str().unwrap_or(""))
            .map_err(|_| "无法读取已有通知配置，请核对外置密钥".to_string())
    };
    if let Some(telegram) = decrypted.get_mut("telegram") {
        let token = decrypt_field(&telegram.get("token").cloned().unwrap_or(json!("")))?;
        telegram["token"] = json!(token);
    }
    if let Some(email) = decrypted.get_mut("email") {
        let pass = decrypt_field(&email.get("pass").cloned().unwrap_or(json!("")))?;
        email["pass"] = json!(pass);
    }
    if let Some(serverchan) = decrypted.get_mut("serverchan") {
        let send_key = decrypt_field(&serverchan.get("sendKey").cloned().unwrap_or(json!("")))?;
        serverchan["sendKey"] = json!(send_key);
    }
    if let Some(encrypted) = decrypted
        .get("webhook")
        .and_then(|w| w.get("encrypted"))
        .cloned()
    {
        let plain = secretbox::decrypt_secret(state, encrypted.as_str().unwrap_or(""))
            .map_err(|_| "无法读取已有通知配置，请核对外置密钥".to_string())?;
        let parsed: Value = serde_json::from_str(&plain)
            .map_err(|_| "无法读取已有通知配置，请核对外置密钥".to_string())?;
        if let Some(webhook) = decrypted.get_mut("webhook") {
            if let Some(obj) = webhook.as_object_mut() {
                obj.remove("encrypted");
                for (k, v) in parsed.as_object().into_iter().flatten() {
                    obj.insert(k.clone(), v.clone());
                }
            }
        }
    }

    // 默认值合并：顶层 + types + 四通道逐层
    let default = default_notification_config();
    let stored_value = decrypted;
    let mut merged = default.clone();
    if let (Some(dst), Some(src)) = (merged.as_object_mut(), stored_value.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    for section in ["types", "webhook", "telegram", "email", "serverchan"] {
        let mut sec = default.get(section).cloned().unwrap_or(json!({}));
        if let (Some(dst), Some(src)) = (
            sec.as_object_mut(),
            stored_value.get(section).and_then(|s| s.as_object()),
        ) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        merged[section] = sec;
    }
    Ok(merged)
}

/// 保存通知配置（敏感字段 AES-256-GCM 加密落库）。Ok(()) / Err(错误文本)。
pub fn save_notification_config(state: &AppState, config: &Value) -> Result<(), String> {
    let mut encrypted = config.clone();
    let enc_field = |v: &Value| -> Result<String, String> {
        secretbox::encrypt_secret(state, v.as_str().unwrap_or("")).map_err(|e| e.message)
    };
    if let Some(telegram) = encrypted.get_mut("telegram") {
        let token = enc_field(&telegram.get("token").cloned().unwrap_or(json!("")))?;
        telegram["token"] = json!(token);
    }
    if let Some(email) = encrypted.get_mut("email") {
        let pass = enc_field(&email.get("pass").cloned().unwrap_or(json!("")))?;
        email["pass"] = json!(pass);
    }
    if let Some(serverchan) = encrypted.get_mut("serverchan") {
        let send_key = enc_field(&serverchan.get("sendKey").cloned().unwrap_or(json!("")))?;
        serverchan["sendKey"] = json!(send_key);
    }
    // webhook：url + headers 打包加密为 encrypted；其余字段明文
    if let Some(webhook) = encrypted.get_mut("webhook") {
        let url = webhook.get("url").cloned().unwrap_or(json!(""));
        let headers = webhook.get("headers").cloned().unwrap_or(json!({}));
        let blob = json!({ "url": url, "headers": headers });
        let enc =
            secretbox::encrypt_secret(state, &serde_json::to_string(&blob).unwrap_or_default())
                .map_err(|e| e.message)?;
        if let Some(obj) = webhook.as_object_mut() {
            obj.remove("url");
            obj.remove("headers");
            obj.insert("encrypted".to_string(), json!(enc));
        }
    }
    state
        .db
        .upsert_setting("notificationConfig", &encrypted)
        .map_err(|e| format!("保存配置失败: {}", e))
}

/// getNotificationConfigMasked：脱敏展示（webhook.url 非空→'****'，headers 值全部 '****'；
/// 其余敏感字段 maskSecret）。
pub fn get_notification_config_masked(state: &AppState) -> Result<Value, String> {
    let mut config = get_notification_config(state)?;
    let webhook_url = config["webhook"]
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    config["webhook"]["url"] = json!(if webhook_url.is_empty() { "" } else { "****" });
    let masked_headers: Value = config["webhook"]
        .get("headers")
        .and_then(|h| h.as_object())
        .map(|obj| {
            obj.iter()
                .map(|(k, _)| (k.clone(), json!("****")))
                .collect::<serde_json::Map<String, Value>>()
        })
        .unwrap_or_default()
        .into();
    config["webhook"]["headers"] = masked_headers;
    config["telegram"]["token"] = json!(secretbox::mask_secret(
        config["telegram"]
            .get("token")
            .and_then(|v| v.as_str())
            .unwrap_or("")
    ));
    config["email"]["pass"] = json!(secretbox::mask_secret(
        config["email"]
            .get("pass")
            .and_then(|v| v.as_str())
            .unwrap_or("")
    ));
    config["serverchan"]["sendKey"] = json!(secretbox::mask_secret(
        config["serverchan"]
            .get("sendKey")
            .and_then(|v| v.as_str())
            .unwrap_or("")
    ));
    Ok(config)
}

/// resolveWebhook（config.js）：掩码密钥保留库中真实值；换 URL 必须重填请求头。
/// Err = 400 '修改目标后请重新填写请求头'。
pub fn resolve_webhook(input: Option<&Value>, stored: &Value) -> Result<Value, ApiError> {
    let empty = json!({});
    let input = input.unwrap_or(&empty);

    let input_url = input.get("url").and_then(|v| v.as_str());
    let stored_url = stored.get("url").and_then(|v| v.as_str()).unwrap_or("");
    // isMaskedSecret → 库中值；undefined → 库中值；否则新值
    let url = match input_url {
        Some(u) if secretbox::is_masked_secret(u) => stored_url.to_string(),
        Some(u) => u.to_string(),
        None => stored_url.to_string(),
    };
    let url_changed = url != stored_url;

    let stored_headers_empty = stored
        .get("headers")
        .and_then(|h| h.as_object())
        .map(|o| o.is_empty())
        .unwrap_or(true);

    let input_headers = input.get("headers");
    if url_changed && input_headers.is_none() && !stored_headers_empty {
        return Err(ApiError::bad_request("修改目标后请重新填写请求头"));
    }

    let source_headers = match input_headers {
        Some(h) => h.clone(),
        None => stored.get("headers").cloned().unwrap_or(json!({})),
    };
    let mut headers = serde_json::Map::new();
    if let Some(obj) = source_headers.as_object() {
        for (key, value) in obj {
            let text = crate::channels::js_string(value);
            if !secretbox::is_masked_secret(&text) {
                headers.insert(key.clone(), value.clone());
            } else {
                let in_stored = stored
                    .get("headers")
                    .and_then(|h| h.as_object())
                    .map(|o| o.contains_key(key))
                    .unwrap_or(false);
                if url_changed || !in_stored {
                    return Err(ApiError::bad_request("修改目标后请重新填写请求头"));
                }
                let stored_value = stored["headers"][key].clone();
                headers.insert(key.clone(), stored_value);
            }
        }
    }

    // { ...stored, ...input, url, headers }
    let mut result = stored.clone();
    if let (Some(dst), Some(src)) = (result.as_object_mut(), input.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    result["url"] = json!(url);
    result["headers"] = Value::Object(headers);
    Ok(result)
}

/// sendNotification：未启用/类型关闭跳过；通道发送 fire-and-forget（不阻塞调用方）。
pub fn send_notification(state: &Arc<AppState>, typ: &str, payload: Value) {
    let config = match get_notification_config(state) {
        Ok(c) => c,
        Err(e) => {
            crate::log_error!("[Notification] 发送通知失败: {}", e);
            return;
        }
    };
    if !config["enabled"].as_bool().unwrap_or(false) {
        return;
    }
    if !config["types"]
        .get(typ)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return;
    }
    let method = config
        .get("method")
        .and_then(|m| m.as_str())
        .unwrap_or("telegram")
        .to_string();
    let mut full = payload;
    full["type"] = json!(typ);
    full["timestamp"] = json!(crate::utils::iso_now());
    let st = state.clone();
    tokio::spawn(async move {
        let result = crate::channels::dispatch(&st, &config, &method, &full).await;
        if !result
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            if let Some(err) = result.get("error").and_then(|v| v.as_str()) {
                crate::log_error!("[Notification] 发送通知失败: {}", err);
            }
        }
    });
}

/// 登录通知（仅 admin 登录触发）。
pub fn send_login_notification(state: Arc<AppState>, username: &str, ip: &str, user_agent: &str) {
    send_notification(
        &state,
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
#[allow(clippy::too_many_arguments)]
pub fn send_upload_notification(
    state: Arc<AppState>,
    media_id: &str,
    filename: &str,
    format: &str,
    size: i64,
    url: &str,
    uploader: &str,
    uploader_type: &str,
    ip: &str,
) {
    send_notification(
        &state,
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
pub fn send_nsfw_notification(
    state: Arc<AppState>,
    media_id: &str,
    filename: &str,
    url: &str,
    is_nsfw: bool,
    score: f64,
    provider: &str,
) {
    send_notification(
        &state,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state() -> (tempfile::TempDir, Arc<AppState>) {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Db::open(dir.path());
        let mut config = crate::config::Config::from_env();
        config.data_root = dir.path().to_path_buf();
        config.jwt_secret = Some("test-secret".into());
        config.oneimg_secret_key = Some("oneimg-test-key".into());
        config.trust_proxy = false;
        (dir, Arc::new(AppState::new(config, db)))
    }

    #[test]
    fn test_notification_config_roundtrip_and_mask() {
        let (_dir, state) = test_state();
        // 默认配置
        let cfg = get_notification_config(&state).unwrap();
        assert_eq!(cfg["method"], "telegram");
        assert_eq!(cfg["enabled"], false);
        assert_eq!(cfg["types"]["nsfw"], true);

        // 保存：敏感字段加密落库
        let mut input = default_notification_config();
        input["enabled"] = json!(true);
        input["method"] = json!("webhook");
        input["webhook"]["url"] = json!("http://127.0.0.1:19999/hook");
        input["webhook"]["headers"] = json!({ "Authorization": "Bearer tok-123456" });
        input["telegram"]["token"] = json!("123456:ABC-DEF");
        input["email"]["pass"] = json!("mail-pass-99");
        input["serverchan"]["sendKey"] = json!("SCT1234XYZ");
        save_notification_config(&state, &input).unwrap();

        // 落库内容不含明文
        let raw = state.db.get_setting("notificationConfig").unwrap();
        assert!(
            raw["webhook"].get("encrypted").is_some(),
            "webhook url+headers 加密"
        );
        assert!(raw["webhook"].get("url").is_none(), "明文 url 不落库");
        assert!(
            raw["webhook"].get("headers").is_none(),
            "明文 headers 不落库"
        );
        assert!(raw["telegram"]["token"]
            .as_str()
            .unwrap()
            .starts_with("enc:v1:"));
        assert!(raw["email"]["pass"]
            .as_str()
            .unwrap()
            .starts_with("enc:v1:"));
        assert!(raw["serverchan"]["sendKey"]
            .as_str()
            .unwrap()
            .starts_with("enc:v1:"));
        let raw_text = serde_json::to_string(&raw).unwrap();
        assert!(!raw_text.contains("tok-123456"));
        assert!(!raw_text.contains("123456:ABC-DEF"));
        assert!(!raw_text.contains("mail-pass-99"));
        assert!(!raw_text.contains("SCT1234XYZ"));

        // 读取：解密还原
        let cfg = get_notification_config(&state).unwrap();
        assert_eq!(cfg["webhook"]["url"], "http://127.0.0.1:19999/hook");
        assert_eq!(
            cfg["webhook"]["headers"]["Authorization"],
            "Bearer tok-123456"
        );
        assert_eq!(cfg["telegram"]["token"], "123456:ABC-DEF");
        assert_eq!(cfg["email"]["pass"], "mail-pass-99");
        assert_eq!(cfg["serverchan"]["sendKey"], "SCT1234XYZ");

        // 脱敏（maskSecret = '****' + 末 4 字符）
        let masked = get_notification_config_masked(&state).unwrap();
        assert_eq!(masked["webhook"]["url"], "****");
        assert_eq!(masked["webhook"]["headers"]["Authorization"], "****");
        assert_eq!(masked["telegram"]["token"], "****-DEF");
        assert_eq!(masked["email"]["pass"], "****s-99");
        assert_eq!(masked["serverchan"]["sendKey"], "****4XYZ");

        // 明文旧值兼容
        state
            .db
            .upsert_setting(
                "notificationConfig",
                &json!({ "enabled": true, "method": "serverchan", "serverchan": { "sendKey": "plain-key-12345" } }),
            )
            .unwrap();
        let cfg = get_notification_config(&state).unwrap();
        assert_eq!(cfg["serverchan"]["sendKey"], "plain-key-12345");
        assert_eq!(cfg["telegram"]["token"], "", "缺失通道字段回退默认");
    }

    #[test]
    fn test_resolve_webhook_semantics() {
        let stored = json!({
            "url": "https://old.example.com/hook",
            "method": "POST",
            "contentType": "application/json",
            "headers": { "Authorization": "Bearer real-token", "X-Extra": "v" },
            "bodyTemplate": "tpl"
        });

        // 空 input → 原样返回
        let out = resolve_webhook(None, &stored).unwrap();
        assert_eq!(out["url"], "https://old.example.com/hook");
        assert_eq!(out["headers"]["Authorization"], "Bearer real-token");

        // 掩码 url → 保留库中 url；掩码 header 值 → 保留库中真实值；
        // input.headers 覆盖整组（Object.fromEntries 只从 input 构建，X-Extra 被丢弃）
        let input = json!({ "url": "****", "headers": { "Authorization": "****oken" } });
        let out = resolve_webhook(Some(&input), &stored).unwrap();
        assert_eq!(out["url"], "https://old.example.com/hook");
        assert_eq!(out["headers"]["Authorization"], "Bearer real-token");
        assert!(
            out["headers"].get("X-Extra").is_none(),
            "input headers 覆盖整组"
        );

        // 换 URL 未带 headers 且库中 headers 非空 → 400
        let input = json!({ "url": "https://new.example.com/hook" });
        let err = resolve_webhook(Some(&input), &stored).unwrap_err();
        assert_eq!(err.status, 400);
        assert_eq!(err.message, "修改目标后请重新填写请求头");

        // 换 URL + 新 headers → 通过
        let input = json!({ "url": "https://new.example.com/hook", "headers": { "X": "y" } });
        let out = resolve_webhook(Some(&input), &stored).unwrap();
        assert_eq!(out["url"], "https://new.example.com/hook");
        assert_eq!(out["headers"]["X"], "y");

        // 换 URL + 掩码值 header → 400
        let input = json!({ "url": "https://new.example.com/hook", "headers": { "Authorization": "****" } });
        assert!(resolve_webhook(Some(&input), &stored).is_err());

        // 其余字段（method/contentType/bodyTemplate）透传覆盖
        let input = json!({ "url": "****", "method": "GET", "contentType": "text/plain" });
        let out = resolve_webhook(Some(&input), &stored).unwrap();
        assert_eq!(out["method"], "GET");
        assert_eq!(out["contentType"], "text/plain");
        assert_eq!(out["bodyTemplate"], "tpl");
    }
}
