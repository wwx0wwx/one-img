//! 通知通道（webhook / telegram / email / serverchan）与模板工具（template.js 对等）。
//! 渠道统一接口：send(config,payload) / test(channelConfig)，均返回 {success,...} 不抛错。

use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

use crate::state::AppState;

const TELEGRAM_TIMEOUT_MS: u64 = 15000;

// ============ template.js ============

/// encodeURIComponent 等价的 ASCII 集（保留 A-Za-z0-9 - _ . ! ~ * ' ( )）。
const ENCODE_COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'`')
    .add(b'?')
    .add(b'{')
    .add(b'}')
    .add(b'\\')
    .add(b'^')
    .add(b'|')
    .add(b'$')
    .add(b'&')
    .add(b'+')
    .add(b',')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'=')
    .add(b'@')
    .add(b'[')
    .add(b']');

pub fn encode_uri_component(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, ENCODE_COMPONENT).to_string()
}

/// String(v)：对象/数组 → JSON 文本，其余 → JS String() 形态。
pub fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(_) | Value::Array(_) => serde_json::to_string(v).unwrap_or_default(),
        other => other.to_string(),
    }
}

fn interpolate_text(value: &str, variables: &Value, encode: bool) -> String {
    static RE: once_cell::sync::Lazy<regex::Regex> =
        once_cell::sync::Lazy::new(|| regex::Regex::new(r"\{\{(\w+)\}\}").unwrap());
    RE.replace_all(value, |caps: &regex::Captures| -> String {
        let key = &caps[1];
        match variables.get(key) {
            None => caps[0].to_string(), // Object.hasOwn 检查：未定义变量保留原样
            Some(data) => {
                let s = js_string(data);
                if encode {
                    encode_uri_component(&s)
                } else {
                    s
                }
            }
        }
    })
    .to_string()
}

/// JSON.parse(template, reviver) 对等：字符串值 == "{{data}}" → 原对象注入；
/// 其余字符串做变量插值；键不做插值。
fn interpolate_json(value: &Value, variables: &Value) -> Value {
    match value {
        Value::String(s) => {
            if s == "{{data}}" {
                variables.get("data").cloned().unwrap_or(Value::Null)
            } else {
                Value::String(interpolate_text(s, variables, false))
            }
        }
        Value::Array(arr) => {
            Value::Array(arr.iter().map(|v| interpolate_json(v, variables)).collect())
        }
        Value::Object(obj) => Value::Object(
            obj.iter()
                .map(|(k, v)| (k.clone(), interpolate_json(v, variables)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// replaceTemplateVariables：非 form 时尝试 JSON 解析 + reviver（结果重新序列化），
/// 解析失败退回原文插值；form 时整段插值并 encodeURIComponent。
pub fn replace_template_variables(template: &str, variables: &Value, content_type: &str) -> String {
    let is_form = content_type
        .to_lowercase()
        .contains("application/x-www-form-urlencoded");
    if !is_form {
        match serde_json::from_str::<Value>(template) {
            Ok(parsed) => {
                let result = interpolate_json(&parsed, variables);
                serde_json::to_string(&result).unwrap_or_else(|_| result.to_string())
            }
            Err(_) => interpolate_text(template, variables, false),
        }
    } else {
        interpolate_text(template, variables, true)
    }
}

/// escapeHtmlText（邮件动态字段防注入）。
pub fn escape_html_text(v: &Value) -> String {
    js_string(v)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// escapeMarkdown（Telegram）：转义 \ _ * ` [ ] ( )
pub fn escape_markdown(text: &str) -> String {
    static RE: once_cell::sync::Lazy<regex::Regex> =
        once_cell::sync::Lazy::new(|| regex::Regex::new(r"([\\_*`\[\]()])").unwrap());
    RE.replace_all(text, |c: &regex::Captures| format!("\\{}", &c[1]))
        .to_string()
}

/// 邮件 HTML 骨架（template.js generateEmailTemplate 原文对等）。
pub fn generate_email_template(content: &str) -> String {
    format!(
        r#"
<!DOCTYPE html>
<html>
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1.0">
  <style>
    body {{
      font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, 'Helvetica Neue', Arial, sans-serif;
      line-height: 1.6;
      color: #333;
      max-width: 600px;
      margin: 0 auto;
      padding: 20px;
      background-color: #f5f5f5;
    }}
    .container {{
      background-color: #ffffff;
      border-radius: 8px;
      padding: 30px;
      box-shadow: 0 2px 4px rgba(0, 0, 0, 0.1);
    }}
    .header {{
      border-bottom: 2px solid #007bff;
      padding-bottom: 15px;
      margin-bottom: 20px;
    }}
    .header h1 {{
      margin: 0;
      color: #007bff;
      font-size: 24px;
    }}
    .content {{
      padding: 10px 0;
    }}
    .footer {{
      margin-top: 30px;
      padding-top: 15px;
      border-top: 1px solid #eee;
      font-size: 12px;
      color: #666;
      text-align: center;
    }}
    .info-item {{
      padding: 8px 0;
      border-bottom: 1px solid #f0f0f0;
    }}
    .info-item:last-child {{
      border-bottom: none;
    }}
    .info-label {{
      font-weight: 600;
      color: #555;
    }}
    .info-value {{
      color: #333;
    }}
  </style>
</head>
<body>
  <div class="container">
    {}
    <div class="footer">
      <p>此邮件由 OneImg 个人媒体床系统自动发送</p>
    </div>
  </div>
</body>
</html>
  "#,
        content
    )
}

/// isValidImageUrl：http/https 完整 URL。
pub fn is_valid_image_url(url: Option<&str>) -> bool {
    match url {
        Some(u) if !u.is_empty() => match url::Url::parse(u) {
            Ok(parsed) => parsed.scheme() == "http" || parsed.scheme() == "https",
            Err(_) => false,
        },
        _ => false,
    }
}

// ============ 编排：send / test ============

/// sendNotification 的通道分发（调用方 fire-and-forget spawn）。返回 {success,...}。
pub async fn dispatch(
    state: &Arc<AppState>,
    config: &Value,
    method: &str,
    payload: &Value,
) -> Value {
    match method {
        "webhook" => webhook_send(config, payload).await,
        "telegram" => telegram_send(state, config, payload).await,
        "email" => email_send(config, payload).await,
        "serverchan" => serverchan_send(config, payload).await,
        other => json!({ "success": false, "error": format!("不支持的通知方式: {}", other) }),
    }
}

/// 通道连通性测试（POST /api/notification/test）：返回 {success,...}，不抛错。
pub async fn channel_test(state: &Arc<AppState>, method: &str, channel_config: &Value) -> Value {
    match method {
        "webhook" => webhook_test(channel_config).await,
        "telegram" => telegram_test(state, channel_config).await,
        "email" => email_test(channel_config).await,
        "serverchan" => serverchan_test(channel_config).await,
        other => json!({ "success": false, "error": format!("不支持的通知方式: {}", other) }),
    }
}

// ============ Webhook ============

const DEFAULT_TEST_BODY_TEMPLATE: &str = "{\n  \"type\": \"{{type}}\",\n  \"title\": \"{{title}}\",\n  \"message\": \"{{message}}\",\n  \"timestamp\": \"{{timestamp}}\",\n  \"data\": \"{{data}}\"\n}";
const FORBIDDEN_HEADERS: [&str; 4] = ["host", "content-length", "transfer-encoding", "connection"];

async fn post_webhook(
    webhook_config: &Value,
    body: Option<String>,
) -> Result<crate::netguard::PinnedResponse, String> {
    let method = match webhook_config.get("method").and_then(|v| v.as_str()) {
        Some(m) if !m.is_empty() => m.to_uppercase(),
        _ => "POST".to_string(),
    };
    let mut headers = vec![(
        "Content-Type".to_string(),
        webhook_config
            .get("contentType")
            .and_then(|v| v.as_str())
            .unwrap_or("application/json")
            .to_string(),
    )];
    if let Some(custom) = webhook_config.get("headers").and_then(|h| h.as_object()) {
        for (k, v) in custom {
            let lower = k.to_lowercase();
            if FORBIDDEN_HEADERS.contains(&lower.as_str()) {
                continue;
            }
            if lower == "content-type" {
                headers.retain(|(hk, _)| !hk.eq_ignore_ascii_case("content-type"));
            }
            headers.push((k.clone(), js_string(v)));
        }
    }
    let send_body = if method == "GET" || method == "HEAD" {
        None
    } else {
        body
    };
    let raw_url = webhook_config
        .get("url")
        .map(|v| v.as_str().unwrap_or(""))
        .unwrap_or("");
    let response = crate::netguard::pinned_fetch(
        raw_url,
        &method,
        headers,
        send_body.map(|b| b.into_bytes()),
        15_000,
        10 * 1024 * 1024,
    )
    .await
    .map_err(|e| e.message)?;
    if response.status < 200 || response.status >= 300 {
        let error_text = String::from_utf8_lossy(&response.body).to_string();
        return Err(format!(
            "HTTP {}: {}",
            response.status,
            error_text.chars().take(200).collect::<String>()
        ));
    }
    Ok(response)
}

async fn webhook_send(config: &Value, payload: &Value) -> Value {
    let webhook = &config["webhook"];
    if webhook
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .is_empty()
    {
        crate::log_warn!("[Notification] Webhook URL 未配置");
        return json!({ "success": false, "error": "Webhook URL 未配置" });
    }
    let variables = json!({
        "type": payload.get("type").cloned().unwrap_or(Value::Null),
        "title": payload.get("title").cloned().unwrap_or(Value::Null),
        "message": payload.get("message").cloned().unwrap_or(Value::Null),
        "timestamp": payload
            .get("timestamp")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(|| json!(crate::utils::iso_now())),
        "data": payload.get("data").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!({})),
    });
    let content_type = webhook
        .get("contentType")
        .and_then(|v| v.as_str())
        .unwrap_or("application/json");
    let body = replace_template_variables(
        webhook
            .get("bodyTemplate")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        &variables,
        content_type,
    );
    match post_webhook(webhook, Some(body)).await {
        Ok(_) => {
            crate::log_info!(
                "[Notification] Webhook 通知发送成功: {}",
                payload.get("type").and_then(|v| v.as_str()).unwrap_or("")
            );
            json!({ "success": true })
        }
        Err(message) => {
            let error = if message.contains("HTTP") {
                format!("Webhook {}", message)
            } else {
                format!("Webhook 请求失败: {}", message)
            };
            crate::log_error!("[Notification] Webhook 发送失败: {}", message);
            json!({ "success": false, "error": error })
        }
    }
}

async fn webhook_test(webhook_config: &Value) -> Value {
    let test_payload = json!({
        "type": "test",
        "title": "测试通知",
        "message": "这是一条测试通知，用于验证 Webhook 配置是否正确。",
        "timestamp": crate::utils::iso_now(),
        "data": { "test": true },
    });
    let content_type = webhook_config
        .get("contentType")
        .and_then(|v| v.as_str())
        .unwrap_or("application/json");
    let body = replace_template_variables(
        webhook_config
            .get("bodyTemplate")
            .and_then(|v| v.as_str())
            .unwrap_or(DEFAULT_TEST_BODY_TEMPLATE),
        &test_payload,
        content_type,
    );
    match post_webhook(webhook_config, Some(body)).await {
        Ok(_) => json!({ "success": true, "message": "测试通知发送成功" }),
        Err(message) => {
            json!({ "success": false, "error": format!("Webhook 请求失败: {}", message) })
        }
    }
}

// ============ Telegram ============

fn telegram_api_base(state: &AppState) -> String {
    state
        .config
        .telegram_api_url
        .trim_end_matches('/')
        .to_string()
}

async fn call_telegram(
    state: &AppState,
    token: &str,
    method: &str,
    json_body: Option<Value>,
    form: Option<(String, Vec<u8>)>,
) -> Result<Value, String> {
    let url = format!(
        "{}/bot{}/{}",
        telegram_api_base(state),
        encode_uri_component(token),
        method
    );
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(TELEGRAM_TIMEOUT_MS))
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client.post(&url);
    if let Some(body) = json_body {
        req = req.header("Content-Type", "application/json").json(&body);
    } else if let Some((boundary, form)) = form {
        // multipart：boundary 必须在 Content-Type 声明（Node FormData 自动携带）
        req = req
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={}", boundary),
            )
            .body(form);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let data: Value = resp.json().await.unwrap_or_else(|_| json!({}));
    if !(200..300).contains(&status) || data.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err(data
            .get("description")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("Telegram API HTTP {}", status)));
    }
    Ok(data)
}

fn build_telegram_message(payload: &Value, include_image_url: bool) -> String {
    let mut message = format!(
        "*{}*\n{}",
        escape_markdown(payload.get("title").and_then(|v| v.as_str()).unwrap_or("")),
        escape_markdown(
            payload
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("")
        )
    );
    if let Some(data) = payload.get("data").and_then(|d| d.as_object()) {
        if !data.is_empty() {
            message.push_str("\n\n*详细信息:*");
            for (key, value) in data {
                if !include_image_url && (key == "url" || key == "imageUrl") {
                    continue;
                }
                // code span 内反引号与反斜杠转义即可，避免多余反斜杠破坏渲染
                let safe_val = js_string(value).replace('\\', "\\\\").replace('`', "\\`");
                message.push_str(&format!("\n• {}: `{}`", escape_markdown(key), safe_val));
            }
        }
    }
    message
}

async fn read_local_media(state: &AppState, filename: &str) -> Option<Vec<u8>> {
    match tokio::fs::read(state.config.uploads_dir().join(filename)).await {
        Ok(b) => Some(b),
        Err(e) => {
            crate::log_warn!("[Notification] 读取本地媒体出错: {}", e);
            None
        }
    }
}

async fn send_text_fallback(
    state: &AppState,
    token: &str,
    chat_id: &str,
    payload: &Value,
    image_url: Option<&str>,
    has_valid_image_url: bool,
) -> Result<(), String> {
    let mut fallback_message = build_telegram_message(payload, true);
    if has_valid_image_url {
        let safe_url = image_url
            .unwrap_or("")
            .replace('(', "%28")
            .replace(')', "%29");
        fallback_message.push_str(&format!("\n\n🔗 [查看媒体]({})", safe_url));
    }
    call_telegram(
        state,
        token,
        "sendMessage",
        Some(json!({
            "chat_id": chat_id,
            "text": fallback_message,
            "parse_mode": "Markdown",
            "disable_web_page_preview": false,
        })),
        None,
    )
    .await
    .map(|_| ())
}

async fn telegram_send(state: &Arc<AppState>, config: &Value, payload: &Value) -> Value {
    let telegram = &config["telegram"];
    let token = telegram.get("token").and_then(|v| v.as_str()).unwrap_or("");
    let chat_id = telegram
        .get("chatId")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if token.is_empty() || chat_id.is_empty() {
        crate::log_warn!("[Notification] Telegram Token 或 Chat ID 未配置");
        return json!({ "success": false, "error": "Telegram Token 或 Chat ID 未配置" });
    }
    crate::log_info!(
        "[Notification] Telegram 通知预发送: {}",
        payload.get("title").and_then(|v| v.as_str()).unwrap_or("")
    );

    let image_url = payload["data"]["url"]
        .as_str()
        .or_else(|| payload["data"]["imageUrl"].as_str());
    let has_valid_image_url = is_valid_image_url(image_url);
    let local_filename = payload["data"]
        .get("filename")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let format = payload["data"]
        .get("format")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            local_filename
                .rsplit('.')
                .next()
                .filter(|_| !local_filename.is_empty())
                .unwrap_or("jpg")
                .to_string()
        });
    let is_video = payload["data"].get("uploaderType").and_then(|v| v.as_str()) == Some("video")
        || ["mp4", "webm", "mov"].contains(&format.to_lowercase().as_str());

    let media_buffer = if !local_filename.is_empty() && !is_video {
        read_local_media(state, &local_filename).await
    } else if !local_filename.is_empty()
        && is_video
        && payload["data"]
            .get("size")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            <= 20 * 1024 * 1024
    {
        read_local_media(state, &local_filename).await
    } else {
        None
    };

    let result = if let Some(media) = media_buffer {
        let caption = build_telegram_message(payload, false);
        let content_type = crate::formats::mime_by_extension(&format);
        let boundary = format!("----oneimg-rs-{}", crate::utils::uuid_v4());
        let mut form: Vec<u8> = Vec::new();
        for (name, value) in [
            ("chat_id", chat_id.to_string()),
            ("caption", caption),
            ("parse_mode", "Markdown".to_string()),
        ] {
            form.extend_from_slice(
                format!(
                    "--{}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{}\r\n",
                    boundary, name, value
                )
                .as_bytes(),
            );
        }
        form.extend_from_slice(
            format!(
                "--{}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
                boundary,
                if is_video { "video" } else { "photo" },
                local_filename,
                content_type
            )
            .as_bytes(),
        );
        form.extend_from_slice(&media);
        form.extend_from_slice(format!("\r\n--{}--\r\n", boundary).as_bytes());

        match call_telegram(
            state,
            token,
            if is_video { "sendVideo" } else { "sendPhoto" },
            None,
            Some((boundary.clone(), form)),
        )
        .await
        {
            Ok(_) => Ok(()),
            Err(media_error) => {
                crate::log_warn!(
                    "[Notification] Telegram 媒体发送失败，回退文本: {}",
                    media_error
                );
                send_text_fallback(
                    state,
                    token,
                    chat_id,
                    payload,
                    image_url,
                    has_valid_image_url,
                )
                .await
            }
        }
    } else if has_valid_image_url {
        send_text_fallback(state, token, chat_id, payload, image_url, true).await
    } else {
        call_telegram(
            state,
            token,
            "sendMessage",
            Some(json!({
                "chat_id": chat_id,
                "text": build_telegram_message(payload, true),
                "parse_mode": "Markdown",
            })),
            None,
        )
        .await
        .map(|_| ())
    };

    match result {
        Ok(_) => {
            crate::log_info!(
                "[Notification] Telegram 通知发送成功: {}",
                payload.get("title").and_then(|v| v.as_str()).unwrap_or("")
            );
            json!({ "success": true })
        }
        Err(e) => {
            crate::log_error!("[Notification] Telegram 发送失败: {}", e);
            json!({ "success": false, "error": e })
        }
    }
}

async fn telegram_test(state: &Arc<AppState>, telegram_config: &Value) -> Value {
    let token = telegram_config
        .get("token")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let chat_id = telegram_config
        .get("chatId")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if token.is_empty() || chat_id.is_empty() {
        return json!({ "success": false, "error": "请提供 Token 和 Chat ID" });
    }
    let message = format!(
        "*测试通知*\n这是一条测试通知，用于验证 Telegram 配置是否正确。\n\n_发送时间: {}_",
        crate::utils::iso_now()
    );
    match call_telegram(
        state,
        token,
        "sendMessage",
        Some(json!({
            "chat_id": chat_id,
            "text": message,
            "parse_mode": "Markdown",
        })),
        None,
    )
    .await
    {
        Ok(_) => json!({ "success": true, "message": "测试通知发送成功" }),
        Err(e) => {
            crate::log_error!("[Notification] Telegram 测试失败: {}", e);
            json!({ "success": false, "error": e })
        }
    }
}

// ============ Email ============

/// nodemailer services.json 常见服务商子集（未列出的服务名 → 报错）。
fn service_preset(name: &str) -> Option<(&'static str, u16, bool)> {
    let normalized: String = name
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '_'))
        .collect();
    match normalized.as_str() {
        "gmail" | "googlemail" => Some(("smtp.gmail.com", 465, true)),
        "qq" | "qqmail" => Some(("smtp.qq.com", 465, true)),
        "163" | "netease" | "netease163" => Some(("smtp.163.com", 465, true)),
        "126" | "netease126" => Some(("smtp.126.com", 465, true)),
        "outlook" | "outlook365" | "hotmail" => Some(("smtp.office365.com", 587, false)),
        "yahoo" => Some(("smtp.mail.yahoo.com", 465, true)),
        "icloud" | "me" | "mac" => Some(("smtp.mail.me.com", 587, false)),
        "zoho" => Some(("smtp.zoho.com", 465, true)),
        "sina" => Some(("smtp.sina.com", 465, true)),
        "sohu" => Some(("smtp.sohu.com", 465, true)),
        "aliyun" => Some(("smtpdm.aliyun.com", 465, true)),
        "yandex" => Some(("smtp.yandex.com", 465, true)),
        _ => None,
    }
}

fn build_email_html(payload: &Value) -> String {
    let image_url = payload["data"]["url"]
        .as_str()
        .or_else(|| payload["data"]["imageUrl"].as_str());
    let has_valid_image_url = is_valid_image_url(image_url);

    let mut html_content = format!(
        "\n      <div class=\"header\">\n        <h1>{}</h1>\n      </div>\n      <div class=\"content\">\n        <p>{}</p>\n    ",
        escape_html_text(&payload.get("title").cloned().unwrap_or(Value::Null)),
        escape_html_text(&payload.get("message").cloned().unwrap_or(Value::Null))
    );

    if has_valid_image_url {
        let url = image_url.unwrap_or("");
        html_content.push_str(&format!(
            "\n        <div style=\"margin-top: 20px; text-align: center;\">\n          <img src=\"{}\" alt=\"上传的图片\" style=\"max-width: 100%; max-height: 400px; border-radius: 8px; box-shadow: 0 2px 8px rgba(0,0,0,0.1);\" />\n          <p style=\"margin-top: 10px; font-size: 12px; color: #666;\">\n            <a href=\"{}\" target=\"_blank\" style=\"color: #007bff;\">点击查看原图</a>\n          </p>\n        </div>\n      ",
            escape_html_text(&json!(url)),
            escape_html_text(&json!(url))
        ));
    }

    if let Some(data) = payload.get("data").and_then(|d| d.as_object()) {
        if !data.is_empty() {
            html_content.push_str("\n      <div style=\"margin-top: 20px;\"><h3>详细信息</h3>");
            for (key, value) in data {
                if key == "url" || key == "imageUrl" {
                    continue;
                }
                html_content.push_str(&format!(
                    "\n          <div class=\"info-item\">\n            <span class=\"info-label\">{}:</span>\n            <span class=\"info-value\">{}</span>\n          </div>\n        ",
                    escape_html_text(&json!(key)),
                    escape_html_text(value)
                ));
            }
            html_content.push_str("\n      </div>");
        }
    }

    html_content.push_str("\n    </div>");
    html_content
}

/// createTransporter：host 优先（端口缺省 secure?465:587），否则按 service 预设。
fn email_transport(email: &Value) -> Result<(String, u16, bool), String> {
    if let Some(host) = email
        .get("host")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        let secure = email
            .get("secure")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let port = email
            .get("port")
            .and_then(|v| v.as_str())
            .and_then(|s| s.trim().parse::<u16>().ok())
            .or_else(|| {
                email
                    .get("port")
                    .and_then(|v| v.as_i64())
                    .and_then(|n| u16::try_from(n).ok())
            })
            .unwrap_or(if secure { 465 } else { 587 });
        return Ok((host.to_string(), port, secure));
    }
    let service = email.get("service").and_then(|v| v.as_str()).unwrap_or("");
    match service_preset(service) {
        Some((h, p, s)) => Ok((h.to_string(), p, s)),
        None => Err(format!("服务未找到: {}", service)),
    }
}

async fn smtp_send(email: &Value, subject: &str, html: &str) -> Result<(), String> {
    use lettre::message::header::ContentType;
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

    let user = email
        .get("user")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let pass = email
        .get("pass")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let to = email
        .get("to")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&user)
        .to_string();
    let (host, port, secure) = email_transport(email)?;

    let builder = if secure {
        AsyncSmtpTransport::<Tokio1Executor>::relay(&host).map_err(|e| e.to_string())?
    } else {
        AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&host).map_err(|e| e.to_string())?
    };
    let mailer = builder
        .port(port)
        .timeout(Some(Duration::from_millis(15000)))
        .credentials(Credentials::new(user.clone(), pass))
        .build();

    let message = Message::builder()
        .from(
            user.parse::<lettre::message::Mailbox>()
                .map_err(|e| e.to_string())?,
        )
        .to(to
            .parse::<lettre::message::Mailbox>()
            .map_err(|e| e.to_string())?)
        .subject(subject)
        .header(ContentType::TEXT_HTML)
        .body(html.to_string())
        .map_err(|e| e.to_string())?;

    mailer
        .send(message)
        .await
        .map_err(|e| e.to_string())
        .map(|_| ())
}

async fn email_send(config: &Value, payload: &Value) -> Value {
    let email = &config["email"];
    let missing = (email
        .get("service")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .is_empty()
        && email
            .get("host")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty())
        || email
            .get("user")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty()
        || email
            .get("pass")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty();
    if missing {
        crate::log_warn!("[Notification] Email 配置不完整");
        return json!({ "success": false, "error": "Email 配置不完整（需要 service 或 host，以及 user、pass）" });
    }
    crate::log_info!(
        "[Notification] 邮件通知预发送: {}",
        payload.get("title").and_then(|v| v.as_str()).unwrap_or("")
    );
    let subject = format!(
        "[OneImg] {}",
        payload.get("title").and_then(|v| v.as_str()).unwrap_or("")
    );
    match smtp_send(
        email,
        &subject,
        &generate_email_template(&build_email_html(payload)),
    )
    .await
    {
        Ok(_) => {
            crate::log_info!(
                "[Notification] 邮件通知发送成功: {}",
                payload.get("title").and_then(|v| v.as_str()).unwrap_or("")
            );
            json!({ "success": true })
        }
        Err(e) => {
            crate::log_error!("[Notification] 邮件发送失败: {}", e);
            json!({ "success": false, "error": e })
        }
    }
}

async fn email_test(email_config: &Value) -> Value {
    let email = email_config;
    let missing = (email
        .get("service")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .is_empty()
        && email
            .get("host")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty())
        || email
            .get("user")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty()
        || email
            .get("pass")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty();
    if missing {
        return json!({ "success": false, "error": "请提供完整的邮件配置（service 或 host，以及 user、pass）" });
    }
    let html_content = format!(
        "\n      <div class=\"header\">\n        <h1>测试通知</h1>\n      </div>\n      <div class=\"content\">\n        <p>这是一条测试通知，用于验证邮件配置是否正确。</p>\n        <div class=\"info-item\">\n          <span class=\"info-label\">发送时间:</span>\n          <span class=\"info-value\">{}</span>\n        </div>\n      </div>\n    ",
        crate::utils::iso_now()
    );
    match smtp_send(
        email,
        "[OneImg] 测试通知",
        &generate_email_template(&html_content),
    )
    .await
    {
        Ok(_) => json!({ "success": true, "message": "测试通知发送成功" }),
        Err(e) => {
            crate::log_error!("[Notification] Email 测试失败: {}", e);
            json!({ "success": false, "error": e })
        }
    }
}

// ============ Server酱 ============

async fn post_serverchan(send_key: &str, params: String) -> Result<Value, String> {
    static RE: once_cell::sync::Lazy<regex::Regex> =
        once_cell::sync::Lazy::new(|| regex::Regex::new(r"^[A-Za-z0-9_]+$").unwrap());
    if !RE.is_match(send_key) {
        return Err("无效的 SendKey 格式".to_string());
    }
    let url = format!("https://sctapi.ftqq.com/{}.send", send_key);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(15000))
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .post(&url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(params)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    if data.get("code").and_then(|c| c.as_i64()) != Some(0) {
        return Err(data
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Server酱发送失败")
            .to_string());
    }
    Ok(data)
}

fn escape_md(v: &Value) -> String {
    static RE: once_cell::sync::Lazy<regex::Regex> =
        once_cell::sync::Lazy::new(|| regex::Regex::new(r"([\\_*`\[\]()])").unwrap());
    RE.replace_all(&js_string(v), |c: &regex::Captures| format!("\\{}", &c[1]))
        .to_string()
}

async fn serverchan_send(config: &Value, payload: &Value) -> Value {
    let serverchan = &config["serverchan"];
    let send_key = serverchan
        .get("sendKey")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if send_key.is_empty() {
        crate::log_warn!("[Notification] Server酱 SendKey 未配置");
        return json!({ "success": false, "error": "Server酱 SendKey 未配置" });
    }
    crate::log_info!(
        "[Notification] Server酱通知预发送: {}",
        payload.get("title").and_then(|v| v.as_str()).unwrap_or("")
    );

    let image_url = payload["data"]["url"]
        .as_str()
        .or_else(|| payload["data"]["imageUrl"].as_str());
    let has_valid_image_url = is_valid_image_url(image_url);

    let mut parts = vec![escape_md(
        &payload.get("message").cloned().unwrap_or(Value::Null),
    )];
    if has_valid_image_url
        && payload["data"].get("uploaderType").and_then(|v| v.as_str()) != Some("video")
    {
        let safe_url = image_url
            .unwrap_or("")
            .replace('(', "%28")
            .replace(')', "%29");
        parts.push(format!("![图片预览]({})", safe_url));
    }
    if let Some(data) = payload.get("data").and_then(|d| d.as_object()) {
        if !data.is_empty() {
            let mut lines = vec!["### 详细信息".to_string()];
            for (key, value) in data {
                if key == "url" || key == "imageUrl" {
                    continue;
                }
                lines.push(format!(
                    "- **{}**: {}",
                    escape_md(&json!(key)),
                    escape_md(value)
                ));
            }
            parts.push(lines.join("\n"));
        }
    }
    let params = form_urlencoded::Serializer::new(String::new())
        .append_pair(
            "text",
            &escape_md(&payload.get("title").cloned().unwrap_or(Value::Null)),
        )
        .append_pair("desp", &parts.join("\n\n"))
        .finish();
    match post_serverchan(send_key, params).await {
        Ok(_) => {
            crate::log_info!(
                "[Notification] Server酱通知发送成功: {}",
                payload.get("title").and_then(|v| v.as_str()).unwrap_or("")
            );
            json!({ "success": true })
        }
        Err(e) => {
            crate::log_error!("[Notification] Server酱发送失败: {}", e);
            json!({ "success": false, "error": e })
        }
    }
}

async fn serverchan_test(serverchan_config: &Value) -> Value {
    let send_key = serverchan_config
        .get("sendKey")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if send_key.is_empty() {
        return json!({ "success": false, "error": "请提供 Server酱 SendKey" });
    }
    let content = format!(
        "这是一条测试通知，用于验证 Server酱 配置是否正确。\n\n发送时间: {}",
        crate::utils::iso_now()
    );
    let params = form_urlencoded::Serializer::new(String::new())
        .append_pair("text", "测试通知")
        .append_pair("desp", &content)
        .finish();
    match post_serverchan(send_key, params).await {
        Ok(_) => json!({ "success": true, "message": "测试通知发送成功" }),
        Err(e) => {
            crate::log_error!("[Notification] Server酱测试失败: {}", e);
            json!({ "success": false, "error": e })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_replace_template_variables_json() {
        let variables = json!({
            "type": "upload",
            "title": "新媒体 <已上传>",
            "message": "hello",
            "timestamp": "2026-01-01T00:00:00.000Z",
            "data": { "size": 100, "nested": { "a": 1 } }
        });
        let template = r#"{
  "type": "{{type}}",
  "title": "{{title}}",
  "message": "{{message}}",
  "timestamp": "{{timestamp}}",
  "data": "{{data}}"
}"#;
        let out = replace_template_variables(template, &variables, "application/json");
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["type"], "upload");
        assert_eq!(parsed["title"], "新媒体 <已上传>");
        // {{data}} → 实际对象注入（JSON.parse reviver）
        assert_eq!(parsed["data"]["size"], 100);
        assert_eq!(parsed["data"]["nested"]["a"], 1);
        assert_eq!(parsed["timestamp"], "2026-01-01T00:00:00.000Z");
    }

    #[test]
    fn test_replace_template_variables_form() {
        let variables = json!({
            "type": "login",
            "title": "标 题&=/+值",
            "message": "m",
            "timestamp": "t",
            "data": { "a": 1 }
        });
        let template = "type={{type}}&title={{title}}&data={{data}}&raw={{undefined}}";
        let out =
            replace_template_variables(template, &variables, "application/x-www-form-urlencoded");
        assert!(out.contains("type=login"));
        assert!(out.contains(&format!("title={}", encode_uri_component("标 题&=/+值"))));
        // 未定义变量保留原文（replace 回调返回 raw，不编码）
        assert!(out.contains("raw={{undefined}}"));
        // 对象在 form 模式 → JSON 文本再编码
        assert!(out.contains(&encode_uri_component("{\"a\":1}")));
    }

    #[test]
    fn test_replace_template_non_json_fallback() {
        let variables = json!({ "title": "T", "data": { "k": "v" } });
        let out = replace_template_variables(
            "plain {{title}} and {{data}}",
            &variables,
            "application/json",
        );
        assert_eq!(out, "plain T and {\"k\":\"v\"}");
    }

    #[test]
    fn test_escape_markdown_and_html() {
        assert_eq!(escape_markdown("a_b*c[d]"), "a\\_b\\*c\\[d\\]");
        let html = escape_html_text(&json!("<img src=x> & ' \""));
        assert_eq!(html, "&lt;img src=x&gt; &amp; &#39; &quot;");
        assert_eq!(escape_html_text(&json!(123)), "123");
        assert_eq!(escape_html_text(&json!(null)), "null");
    }

    #[test]
    fn test_js_string_object_vs_array() {
        assert_eq!(js_string(&json!([1, 2])), "[1,2]"); // JSON.stringify 语义
        assert_eq!(js_string(&json!("x")), "x");
        assert_eq!(js_string(&json!(65)), "65");
        assert_eq!(js_string(&json!(null)), "null");
    }

    #[test]
    fn test_encode_uri_component() {
        // encodeURIComponent 保留 ! ~ * ' ( ) - _ .
        assert_eq!(encode_uri_component("a-b_c.d!~*'()"), "a-b_c.d!~*'()");
        assert_eq!(encode_uri_component("foo bar&baz"), "foo%20bar%26baz");
        assert_eq!(encode_uri_component("中文"), "%E4%B8%AD%E6%96%87");
    }
}
