//! /api/notification*：GET（脱敏读取）、PUT（掩码保留语义保存）、POST test（通道连通性测试）。

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

use crate::error::ApiError;
use crate::notify;
use crate::routes::{ctx, respond, Api};
use crate::secretbox;
use crate::state::AppState;

/// 取对象字段（null 视为未传）。
fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.get(key).filter(|x| !x.is_null())
}

/// GET /api/notification：脱敏配置。
pub async fn get_notification(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/notification"),
        Some(addr),
    );
    let result: Result<Value, ApiError> = async {
        crate::auth::require_admin(&state, &headers, "/api/notification")?;
        let config = notify::get_notification_config_masked(&state)
            .map_err(|_| ApiError::internal("获取通知配置失败"))?;
        Ok(json!({ "success": true, "data": config }))
    }
    .await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) => respond(Err(e), &req.url),
    }
}

/// PUT /api/notification：部分更新（未传字段保留现值，掩码值保留库中密钥）。
pub async fn put_notification(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/notification"),
        Some(addr),
    );
    let result = put_notification_inner(&state, &headers, body).await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) => respond(Err(e), &req.url),
    }
}

async fn put_notification_inner(state: &Arc<AppState>, headers: &HeaderMap, body: Body) -> Api {
    crate::auth::require_admin(state, headers, "/api/notification")?;

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }

    // webhook.headers 必须是 JSON 对象
    if let Some(webhook) = body.get("webhook") {
        if let Some(h) = webhook.get("headers") {
            if !h.is_object() {
                return Err(ApiError::bad_request("Webhook 请求头必须是 JSON 对象"));
            }
        }
    }

    let method = body.get("method").and_then(|v| v.as_str());
    if let Some(m) = method {
        if !["webhook", "telegram", "email", "serverchan"].contains(&m) {
            return Err(ApiError::bad_request(format!("不支持的通知方式: {}", m)));
        }
    }

    // 当前配置（解密后现值）
    let current =
        notify::get_notification_config(state).map_err(|_| ApiError::internal("保存配置失败"))?;

    // keepOr：未传/掩码 → 保留现值；keepStr：未传 → 现值（否则 String 强转）；
    // keepBool：未传 → 现值，否则仅严格 true 视为 true
    let keep_or = |incoming: Option<&Value>, existing: &str| -> String {
        match incoming {
            None => existing.to_string(),
            Some(v) => {
                let text = v
                    .as_str()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| crate::channels::js_string(v));
                if secretbox::is_masked_secret(&text) {
                    existing.to_string()
                } else {
                    text
                }
            }
        }
    };
    let keep_str = |incoming: Option<&Value>, existing: &str| -> String {
        match incoming {
            None => existing.to_string(),
            Some(v) => crate::channels::js_string(v),
        }
    };
    let keep_bool = |incoming: Option<&Value>, existing: bool| -> bool {
        match incoming {
            None => existing,
            Some(v) => v.as_bool() == Some(true),
        }
    };

    let enabled = keep_bool(
        field(&body, "enabled"),
        current["enabled"].as_bool().unwrap_or(false),
    );
    let method_final = method
        .filter(|m| !m.is_empty())
        .map(|m| m.to_string())
        .or_else(|| {
            current
                .get("method")
                .and_then(|m| m.as_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| "webhook".to_string());

    let types_in = body.get("types");
    let type_enabled = |key: &str, cur: bool| -> bool {
        keep_bool(
            types_in.and_then(|t| t.get(key)).filter(|v| !v.is_null()),
            cur,
        )
    };
    let types = json!({
        "login": type_enabled("login", current["types"]["login"].as_bool().unwrap_or(true)),
        "upload": type_enabled("upload", current["types"]["upload"].as_bool().unwrap_or(true)),
        "nsfw": type_enabled("nsfw", current["types"]["nsfw"].as_bool().unwrap_or(true)),
    });

    let webhook = notify::resolve_webhook(body.get("webhook"), &current["webhook"])?;

    let telegram_in = body.get("telegram");
    let telegram = json!({
        "token": keep_or(
            telegram_in.and_then(|t| t.get("token")).filter(|v| !v.is_null()),
            current["telegram"]["token"].as_str().unwrap_or(""),
        ),
        "chatId": keep_str(
            telegram_in.and_then(|t| t.get("chatId")).filter(|v| !v.is_null()),
            current["telegram"]["chatId"].as_str().unwrap_or(""),
        ),
    });

    let email_in = body.get("email");
    let cur_email = &current["email"];
    let port = match email_in.and_then(|e| e.get("port")) {
        None | Some(Value::Null) => cur_email
            .get("port")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        Some(v) => crate::channels::js_string(v),
    };
    let email = json!({
        "service": keep_str(email_in.and_then(|e| e.get("service")).filter(|v| !v.is_null()), cur_email["service"].as_str().unwrap_or("")),
        "host": keep_str(email_in.and_then(|e| e.get("host")).filter(|v| !v.is_null()), cur_email["host"].as_str().unwrap_or("")),
        "port": port,
        "secure": keep_bool(email_in.and_then(|e| e.get("secure")).filter(|v| !v.is_null()), cur_email["secure"].as_bool().unwrap_or(false)),
        "user": keep_str(email_in.and_then(|e| e.get("user")).filter(|v| !v.is_null()), cur_email["user"].as_str().unwrap_or("")),
        "pass": keep_or(email_in.and_then(|e| e.get("pass")).filter(|v| !v.is_null()), cur_email["pass"].as_str().unwrap_or("")),
        "to": keep_str(email_in.and_then(|e| e.get("to")).filter(|v| !v.is_null()), cur_email["to"].as_str().unwrap_or("")),
    });

    let serverchan_in = body.get("serverchan");
    let serverchan = json!({
        "sendKey": keep_or(
            serverchan_in.and_then(|s| s.get("sendKey")).filter(|v| !v.is_null()),
            current["serverchan"]["sendKey"].as_str().unwrap_or(""),
        ),
    });

    let config = json!({
        "enabled": enabled,
        "method": method_final,
        "types": types,
        "webhook": webhook,
        "telegram": telegram,
        "email": email,
        "serverchan": serverchan,
    });

    if let Err(e) = notify::save_notification_config(state, &config) {
        return Err(ApiError::internal(e));
    }

    // 响应与 GET 一律脱敏回显
    let masked = notify::get_notification_config_masked(state)
        .map_err(|_| ApiError::internal("保存配置失败"))?;
    Ok(json!({ "success": true, "message": "通知配置已保存", "data": masked }))
}

/// POST /api/notification/test：通道连通性测试（掩码值从库中还原）。
pub async fn test_notification(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/notification/test"),
        Some(addr),
    );
    let result = test_notification_inner(&state, &headers, body).await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) => respond(Err(e), &req.url),
    }
}

async fn test_notification_inner(state: &Arc<AppState>, headers: &HeaderMap, body: Body) -> Api {
    crate::auth::require_admin(state, headers, "/api/notification/test")?;

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }

    // 掩码密钥替换为库中真实值（GET 返回掩码，管理员刷新后点测试回传 ****）
    let current = notify::get_notification_config(state)
        .map_err(|_| ApiError::internal("测试失败，请稍后重试"))?;
    let unmask = |incoming: Option<&Value>, existing: &str| -> String {
        match incoming {
            Some(v) => {
                let text = v
                    .as_str()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| crate::channels::js_string(v));
                if secretbox::is_masked_secret(&text) {
                    existing.to_string()
                } else {
                    text
                }
            }
            None => String::new(),
        }
    };
    let str_field = |v: &Value, key: &str| -> String {
        v.get(key)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    };

    let method = body.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let webhook = body.get("webhook");
    let telegram = body.get("telegram");
    let email = body.get("email");
    let serverchan = body.get("serverchan");

    let result = match method {
        "serverchan" => {
            let send_key_in = serverchan
                .and_then(|s| s.get("sendKey"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if send_key_in.is_empty() {
                return Err(ApiError::bad_request("请提供 Server酱 SendKey"));
            }
            crate::channels::channel_test(
                state,
                "serverchan",
                &json!({ "sendKey": unmask(serverchan.and_then(|s| s.get("sendKey")), current["serverchan"]["sendKey"].as_str().unwrap_or("")) }),
            )
            .await
        }
        "email" => {
            let service = str_field(email.unwrap_or(&Value::Null), "service");
            let host = str_field(email.unwrap_or(&Value::Null), "host");
            let user = str_field(email.unwrap_or(&Value::Null), "user");
            let pass_in = email
                .and_then(|e| e.get("pass"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if (service.is_empty() && host.is_empty()) || user.is_empty() || pass_in.is_empty() {
                return Err(ApiError::bad_request(
                    "请提供完整的邮件配置（service 或 host，以及 user、pass）",
                ));
            }
            let e = email.cloned().unwrap_or(json!({}));
            crate::channels::channel_test(
                state,
                "email",
                &json!({
                    "service": str_field(&e, "service"),
                    "host": str_field(&e, "host"),
                    "port": e.get("port").map(|v| crate::channels::js_string(v)).unwrap_or_default(),
                    "secure": e.get("secure").map(|v| v.as_bool() == Some(true)).unwrap_or(false),
                    "user": str_field(&e, "user"),
                    "pass": unmask(e.get("pass"), current["email"]["pass"].as_str().unwrap_or("")),
                    "to": str_field(&e, "to"),
                }),
            )
            .await
        }
        "telegram" => {
            let token_in = telegram
                .and_then(|t| t.get("token"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let chat_id = telegram.map(|t| str_field(t, "chatId")).unwrap_or_default();
            if token_in.is_empty() || chat_id.is_empty() {
                return Err(ApiError::bad_request("请提供 Telegram Token 和 Chat ID"));
            }
            let t = telegram.cloned().unwrap_or(json!({}));
            crate::channels::channel_test(
                state,
                "telegram",
                &json!({
                    "token": unmask(t.get("token"), current["telegram"]["token"].as_str().unwrap_or("")),
                    "chatId": str_field(&t, "chatId"),
                }),
            )
            .await
        }
        _ => {
            let url = webhook
                .and_then(|w| w.get("url"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if url.is_empty() {
                return Err(ApiError::bad_request("请提供 Webhook URL"));
            }
            let resolved = notify::resolve_webhook(webhook, &current["webhook"])?;
            crate::channels::channel_test(state, "webhook", &resolved).await
        }
    };

    let success = result
        .get("success")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let message = if success {
        result
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("测试通知发送成功")
            .to_string()
    } else {
        result
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("测试失败")
            .to_string()
    };
    Ok(json!({ "success": success, "message": message }))
}
