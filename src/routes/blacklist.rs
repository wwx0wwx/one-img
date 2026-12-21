//! /api/blacklist*：IP 黑名单（admin）——分页列表/添加（归一化+查重）/删除。

use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

use crate::error::ApiError;
use crate::models::BlacklistRecord;
use crate::routes::{ctx, respond, Api};
use crate::state::AppState;
use crate::utils::uuid_v4;

/// ipBlacklist.js normalizeBlacklistIp：trim、剥方括号、小写、IPv6 规范化、'unknown' → 空。
pub fn normalize_blacklist_ip(ip_raw: &str) -> String {
    let trimmed = ip_raw.trim();
    let trimmed = trimmed.trim_start_matches('[');
    let trimmed = trimmed.trim_end_matches(']');
    let trimmed = trimmed.to_lowercase();
    if trimmed.is_empty() || trimmed == "unknown" {
        return String::new();
    }
    // net.isIPv4 / net.isIPv6
    if is_ipv4(&trimmed) {
        return trimmed;
    }
    if is_ipv6(&trimmed) {
        // JS: new URL(`http://[${ip}]/`).hostname —— 规范化小写与压缩形式
        if let Ok(url) = url::Url::parse(&format!("http://[{}]/", trimmed)) {
            return url
                .host_str()
                .unwrap_or(&trimmed)
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_string();
        }
        return trimmed;
    }
    trimmed
}

pub fn is_ipv4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    for p in parts {
        if p.is_empty() || p.len() > 3 || (p.len() > 1 && p.starts_with('0')) {
            return false;
        }
        if !p.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        if p.parse::<u16>().map(|v| v > 255).unwrap_or(true) {
            return false;
        }
    }
    true
}

pub fn is_ipv6(s: &str) -> bool {
    if s.contains(':') {
        let clean = s.split('%').next().unwrap_or("");
        return parse_ipv6_hextets(clean).is_some();
    }
    false
}

/// netGuard.js parseIpv6Hextets 对等：返回 8 组 u16。
pub fn parse_ipv6_hextets(addr: &str) -> Option<Vec<u16>> {
    let clean = addr.split('%').next().unwrap_or("");
    if clean.is_empty() {
        return None;
    }
    let dbl: Vec<&str> = clean.split("::").collect();
    if dbl.len() > 2 {
        return None;
    }

    let parse_side = |side: &str| -> Option<Vec<u16>> {
        if side.is_empty() {
            return Some(Vec::new());
        }
        let tokens: Vec<&str> = side.split(':').collect();
        let mut result = Vec::new();
        for (i, tok) in tokens.iter().enumerate() {
            if tok.contains('.') {
                // 仅允许最后一段为点分 IPv4
                if i != tokens.len() - 1 || !is_ipv4(tok) {
                    return None;
                }
                let octets: Vec<u16> = tok.split('.').map(|o| o.parse().unwrap_or(0)).collect();
                result.push((octets[0] << 8) | octets[1]);
                result.push((octets[2] << 8) | octets[3]);
            } else {
                if tok.is_empty() || tok.len() > 4 || !tok.chars().all(|c| c.is_ascii_hexdigit()) {
                    return None;
                }
                result.push(u16::from_str_radix(tok, 16).ok()?);
            }
        }
        Some(result)
    };

    if dbl.len() == 2 {
        let left = parse_side(dbl[0])?;
        let right = parse_side(dbl[1])?;
        let zeros = 8usize.checked_sub(left.len() + right.len())?;
        if zeros < 1 {
            return None;
        }
        let mut out = left;
        out.extend(std::iter::repeat(0u16).take(zeros));
        out.extend(right);
        return Some(out);
    }
    let all = parse_side(clean)?;
    if all.len() != 8 {
        return None;
    }
    Some(all)
}

pub async fn list(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(query): Query<Value>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/blacklist"),
        Some(addr),
    );
    let result = (|| async {
        crate::auth::require_admin(&state, &headers, "/api/blacklist")?;
        let page = parse_page(&query, "page");
        let limit = parse_limit(&query);
        let (total, records) = state.db.blacklist_page(page, limit);
        Ok(json!({
            "success": true,
            "data": {
                "records": records.iter().map(|r| json!({
                    "_id": r.id, "ip": r.ip, "reason": r.reason, "createdAt": r.created_at
                })).collect::<Vec<_>>(),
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
    respond(result, &req.url)
}

fn parse_page(query: &Value, key: &str) -> i64 {
    let raw = query.get(key).and_then(|v| v.as_str()).unwrap_or("");
    js_parse_int(raw).unwrap_or(1).max(1)
}

fn parse_limit(query: &Value) -> i64 {
    let raw = query.get("limit").and_then(|v| v.as_str()).unwrap_or("");
    js_parse_int(raw).unwrap_or(20).clamp(1, 100)
}

/// JS parseInt：trim、可选正负号、取最长数字前缀；无数字 → None（NaN）。
pub fn js_parse_int(s: &str) -> Option<i64> {
    let t = s.trim();
    let mut chars = t.chars().peekable();
    let mut sign = 1i64;
    if let Some(&c) = chars.peek() {
        if c == '+' || c == '-' {
            chars.next();
            if c == '-' {
                sign = -1;
            }
        }
    }
    let digits: String = chars.take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<i64>().ok().map(|n| sign * n)
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/blacklist"),
        Some(addr),
    );
    let result = create_inner(&state, &headers, body).await;
    respond(result, &req.url)
}

async fn create_inner(state: &Arc<AppState>, headers: &HeaderMap, body: axum::body::Body) -> Api {
    crate::auth::require_admin(state, headers, "/api/blacklist")?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let body = crate::body::read_body(body, headers, content_type).await?;
    if body.is_null() || !body.is_object() || body.is_array() {
        return Err(ApiError::bad_request("请求体格式错误"));
    }
    let raw_ip = match body.get("ip") {
        Some(serde_json::Value::String(s)) => s.trim().to_string(),
        _ => String::new(),
    };
    let reason = match body.get("reason") {
        Some(serde_json::Value::String(s)) => {
            let r = s.trim().to_string();
            r.chars().take(200).collect()
        }
        _ => String::new(),
    };

    if raw_ip.is_empty() {
        return Err(ApiError::bad_request("请输入 IP 地址"));
    }

    let ip = normalize_blacklist_ip(&raw_ip);
    if !(is_ipv4(&ip) || is_ipv6(&ip)) {
        return Err(ApiError::bad_request("IP 地址格式不正确"));
    }

    if state.db.find_blacklist_by_ip(&ip).is_some() {
        return Err(ApiError::bad_request("IP 已在黑名单中"));
    }

    let record = BlacklistRecord {
        id: uuid_v4(),
        ip: ip.clone(),
        reason: if reason.is_empty() {
            "手动添加".to_string()
        } else {
            reason
        },
        created_at: crate::utils::iso_now(),
    };
    state.db.insert_blacklist(&record).map_err(|e| {
        if let rusqlite::Error::SqliteFailure(err, _) = &e {
            if err.code == rusqlite::ErrorCode::ConstraintViolation {
                return ApiError::bad_request("IP 已在黑名单中");
            }
        }
        ApiError::from(e)
    })?;
    crate::log_info!("[IPBlacklist] IP {} 已加入黑名单: {}", ip, record.reason);

    Ok(json!({
        "success": true,
        "message": format!("IP {} 已添加到黑名单", ip),
        "data": {
            "_id": record.id, "ip": record.ip, "reason": record.reason, "createdAt": record.created_at
        }
    }))
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/blacklist/:id"),
        Some(addr),
    );
    let result = (|| async {
        crate::auth::require_admin(&state, &headers, "/api/blacklist/:id")?;
        let record = state
            .db
            .delete_blacklist_by_id(&id)?
            .ok_or_else(|| ApiError::not_found("记录不存在"))?;
        crate::log_info!("[IPBlacklist] IP {} 已从黑名单中移除", record.ip);
        Ok(json!({ "success": true, "message": format!("IP {} 已从黑名单中移除", record.ip) }))
    })()
    .await;
    respond(result, &req.url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_blacklist_ip() {
        assert_eq!(normalize_blacklist_ip(" 1.2.3.4 "), "1.2.3.4");
        assert_eq!(normalize_blacklist_ip("[2001:DB8::1]"), "2001:db8::1");
        assert_eq!(normalize_blacklist_ip("unknown"), "");
        assert_eq!(normalize_blacklist_ip(""), "");
        // 注：Node WHATWG URL 保留点分形式 ::ffff:127.0.0.1；url crate 按 RFC 5952 输出 hex。
        // 黑名单仅做内部一致的精确匹配，此处以本实现归一为准（记入偏差报告）。
        assert_eq!(normalize_blacklist_ip("::FFFF:127.0.0.1"), "::ffff:7f00:1");
    }

    #[test]
    fn test_ip_validation() {
        assert!(is_ipv4("192.168.1.1"));
        assert!(!is_ipv4("256.1.1.1"));
        assert!(!is_ipv4("1.2.3"));
        assert!(is_ipv6("2001:db8::1"));
        assert!(is_ipv6("2001:db8::"));
        assert_eq!(parse_ipv6_hextets("::1").unwrap()[7], 1);
        assert_eq!(parse_ipv6_hextets("::ffff:127.0.0.1").unwrap()[5], 0xffff);
        assert_eq!(parse_ipv6_hextets("2001:db8::dead:beef").unwrap().len(), 8);
        assert!(parse_ipv6_hextets("1:2:3:4:5:6:7:8:9").is_none());
    }

    #[test]
    fn test_js_parse_int() {
        assert_eq!(js_parse_int("42"), Some(42));
        assert_eq!(js_parse_int(" 7 "), Some(7));
        assert_eq!(js_parse_int("-3"), Some(-3));
        assert_eq!(js_parse_int("+9abc"), Some(9));
        assert_eq!(js_parse_int("abc"), None);
        assert_eq!(js_parse_int(""), None);
        assert_eq!(js_parse_int("0"), Some(0));
    }
}
