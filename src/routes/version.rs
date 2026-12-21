//! GET /api/version/check：拉取上游仓库 package.json 做语义比较。

use axum::extract::{ConnectInfo, State};
use axum::http::HeaderMap;
use axum::response::Response;
use std::net::SocketAddr;
use std::sync::Arc;

use crate::error::ApiError;
use crate::routes::{ctx, respond};
use crate::state::AppState;

const DIRECT_URL: &str = "https://raw.githubusercontent.com/wwx0wwx/oneimg-new/main/package.json";
/// 与 package.json version 对齐
const CURRENT_VERSION: &str = "2.4.0";

pub async fn check(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let req = ctx(&state, &headers, &axum::http::Uri::from_static("/api/version/check"), Some(addr));
    let result: Result<serde_json::Value, ApiError> = async {
        crate::auth::require_auth_user(&state, &headers, "/api/version/check")?;

        let response = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            state.http.get(DIRECT_URL).header("Accept", "application/json").header("User-Agent", "OneImg-Version-Check").send(),
        )
        .await;
        let mut latest_version: Option<String> = None;
        let mut error: Option<String> = None;
        let mut has_update = false;

        if let Ok(Ok(resp)) = response {
            if resp.status().is_success() {
                if let Ok(package) = resp.json::<serde_json::Value>().await {
                    if let Some(v) = package.get("version").and_then(|v| v.as_str()) {
                        latest_version = Some(v.to_string());
                        has_update = compare_versions(v, CURRENT_VERSION) > 0;
                    }
                }
            }
        }
        if latest_version.is_none() {
            error = Some("无法获取最新版本信息".to_string());
        }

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
        Err(e) if e.status >= 500 => respond(Ok(serde_json::json!({ "success": false, "message": "版本检测失败" })), &req.url),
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
