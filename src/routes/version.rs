//! GET /api/version/check：拉取 Rust 主仓库版本（Cargo.toml 主路径 + GitHub Releases 回退）并与 CARGO_PKG_VERSION 比较。

use axum::extract::{ConnectInfo, State};
use axum::http::HeaderMap;
use axum::response::Response;
use once_cell::sync::Lazy;
use regex::Regex;
use std::net::SocketAddr;
use std::sync::Arc;

use crate::error::ApiError;
use crate::routes::{ctx, respond};
use crate::state::AppState;

const CARGO_TOML_URL: &str = "https://raw.githubusercontent.com/wwx0wwx/one-img/main/Cargo.toml";
const RELEASES_API_URL: &str = "https://api.github.com/repos/wwx0wwx/one-img/releases/latest";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 从 Cargo.toml 的 `[package]` 段提取 `version = "x.y.z"`（忽略后续依赖段的 version）。
fn parse_cargo_toml_version(toml_text: &str) -> Option<String> {
    static RE_VER: Lazy<Regex> =
        Lazy::new(|| Regex::new(r#"^\s*version\s*=\s*"([^"]+)""#).unwrap());
    let mut in_package = false;
    for raw_line in toml_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package {
            if let Some(caps) = RE_VER.captures(line) {
                let ver = caps[1].trim().trim_start_matches('v');
                if !ver.is_empty() {
                    return Some(ver.to_string());
                }
            }
        }
    }
    None
}

async fn fetch_latest_version(http: &reqwest::Client) -> Option<String> {
    // 主路径：直接读取 Rust 主仓库 Cargo.toml（无 GitHub API 匿名频控问题）
    let resp = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        http.get(CARGO_TOML_URL)
            .header("Accept", "text/plain")
            .header("User-Agent", format!("OneImg-RS/{}", CURRENT_VERSION))
            .send(),
    )
    .await;
    if let Ok(Ok(r)) = resp {
        if r.status().is_success() {
            if let Ok(text) = r.text().await {
                if let Some(v) = parse_cargo_toml_version(&text) {
                    return Some(v);
                }
            }
        }
    }

    // 回退：GitHub Releases API 最新正式发布 tag_name
    let resp = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        http.get(RELEASES_API_URL)
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", format!("OneImg-RS/{}", CURRENT_VERSION))
            .send(),
    )
    .await;
    if let Ok(Ok(r)) = resp {
        if r.status().is_success() {
            if let Ok(json) = r.json::<serde_json::Value>().await {
                if let Some(tag) = json.get("tag_name").and_then(|v| v.as_str()) {
                    let clean = tag.trim().trim_start_matches('v');
                    if !clean.is_empty() {
                        return Some(clean.to_string());
                    }
                }
            }
        }
    }
    None
}

pub async fn check(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(
        &state,
        &headers,
        &axum::http::Uri::from_static("/api/version/check"),
        Some(addr),
    );
    let result: Result<serde_json::Value, ApiError> = async {
        crate::auth::require_auth_user(&state, &headers, "/api/version/check")?;

        let latest_version = fetch_latest_version(&state.http).await;
        let has_update = latest_version
            .as_deref()
            .map(|v| compare_versions(v, CURRENT_VERSION) > 0)
            .unwrap_or(false);
        let error = if latest_version.is_none() {
            Some("无法获取最新版本信息".to_string())
        } else {
            None
        };

        Ok(serde_json::json!({
            "success": true,
            "data": {
                "currentVersion": CURRENT_VERSION,
                "latestVersion": latest_version,
                "hasUpdate": has_update,
                "error": error,
            }
        }))
    }
    .await;
    match result {
        Ok(v) => respond(Ok(v), &req.url),
        Err(e) if e.status >= 500 => respond(
            Ok(serde_json::json!({ "success": false, "message": "版本检测失败" })),
            &req.url,
        ),
        Err(e) => respond(Err(e), &req.url),
    }
}

fn compare_versions(v1: &str, v2: &str) -> i32 {
    let parse = |v: &str| -> Vec<i64> {
        v.trim_start_matches('v')
            .split('.')
            .map(|p| crate::routes::blacklist::js_parse_int(p).unwrap_or(0))
            .collect()
    };
    let a = parse(v1);
    let b = parse(v2);
    let len = a.len().max(b.len());
    for i in 0..len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x > y {
            return 1;
        }
        if x < y {
            return -1;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_cargo_toml_version() {
        let sample = r#"
[package]
name = "oneimg-rs"
version = "0.1.1"
edition = "2021"

[dependencies]
axum = { version = "0.8" }
"#;
        assert_eq!(parse_cargo_toml_version(sample).as_deref(), Some("0.1.1"));
        assert_eq!(CURRENT_VERSION, env!("CARGO_PKG_VERSION"));
        assert!(compare_versions("0.1.2", "0.1.1") > 0);
        assert_eq!(compare_versions("v0.1.1", "0.1.1"), 0);
        assert!(compare_versions("0.1.0", "0.1.1") < 0);
    }
}
