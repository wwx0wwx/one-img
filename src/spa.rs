//! SPA 静态托管（Nitro prod 实测契约）：
//! - 一切 HTML 路径（/、/about、/view/x、/api/未知、错误方法、.html 直达）→ 渲染壳
//!   （200.html 源 + __NUXT_DATA__ payload 还原运行时形态 + 每请求随机 nonce + CSP）
//! - /_nuxt/**：精确命中 → 资产（`Cache-Control: public, max-age=31536000, immutable`、
//!   强 ETag `"<hex(size)>-<sha1 b64[0:27]>"`、Last-Modified、304）；未命中 → 404 JSON
//! - 根级非 HTML 资产（favicon.png/logo.png…）→ ETag + Last-Modified，无 Cache-Control
//! - 其余未匹配 → 渲染壳 200（notFoundStrategy: singlePageApplication）

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::Response;
use std::path::PathBuf;

fn looks_like_frontend_dir(dir: &std::path::Path) -> bool {
    dir.join("200.html").is_file() || dir.join("index.html").is_file()
}

/// 前端目录解析：
/// 1. `ONEIMG_FRONTEND_DIR` 环境变量
/// 2. 可执行文件同级 `frontend/`（适配官方 Linux 发布压缩包解压后开箱即用）
/// 3. 当前工作目录 `./frontend`
/// 4. 编译期源码目录 `CARGO_MANIFEST_DIR/frontend`
pub fn frontend_dir() -> PathBuf {
    if let Some(dir) = std::env::var("ONEIMG_FRONTEND_DIR")
        .ok()
        .filter(|s| !s.is_empty())
    {
        return PathBuf::from(dir);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let sibling = parent.join("frontend");
            if looks_like_frontend_dir(&sibling) {
                return sibling;
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let local = cwd.join("frontend");
        if looks_like_frontend_dir(&local) {
            return local;
        }
    }
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/frontend"))
}

/// csp-nonce.js 完整 CSP 策略（script-src 每次随机）。
fn csp_header(nonce: &str) -> String {
    format!(
        "default-src 'self'; img-src 'self' data: blob: https: http:; media-src 'self' blob:; style-src 'self' 'unsafe-inline'; script-src 'self' 'nonce-{}'; connect-src 'self'; font-src 'self' data:; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'self'",
        nonce
    )
}

/// 注入随机 nonce：先替换 generate 产物上烘焙的 nonce，再对无 nonce 的 script 补注。
fn inject_nonce(body: &str, nonce: &str) -> String {
    static STRIP: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| {
        regex::Regex::new(r#"<script([^>]*?)\snonce="[^"]*""#).unwrap()
    });
    // regex crate 无 look-ahead：<script([^>]*)> 捕获后人工判 attrs 是否已含 nonce=
    static ADD: once_cell::sync::Lazy<regex::Regex> =
        once_cell::sync::Lazy::new(|| regex::Regex::new(r#"<script([^>]*)>"#).unwrap());
    static NONCE_ATTR: once_cell::sync::Lazy<regex::Regex> =
        once_cell::sync::Lazy::new(|| regex::Regex::new(r#"(?:^|[\s"'])nonce="#).unwrap());
    let stripped = STRIP.replace_all(body, |c: &regex::Captures| format!("<script{}", &c[1]));
    ADD.replace_all(&stripped, |c: &regex::Captures| {
        let attrs = &c[1];
        if NONCE_ATTR.is_match(attrs) {
            c[0].to_string()
        } else {
            format!("<script nonce=\"{}\"{}>", nonce, attrs)
        }
    })
    .to_string()
}

/// 预渲染壳 → 运行时壳：__NUXT_DATA__ payload
/// `[{"prerenderedAt":1,"serverRendered":2},<ms>,false]` → `[{"serverRendered":1},false]`。
fn runtime_payload(body: &str) -> String {
    static RE: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| {
        regex::Regex::new(r#"\[\{"prerenderedAt":1,"serverRendered":2\},\d+,false\]"#).unwrap()
    });
    RE.replace_all(body, r#"[{"serverRendered":1},false]"#)
        .to_string()
}

/// etag npm 包算法：`"<hex(size)>-<sha1(content) base64 无填充前 27 位>"`。
fn asset_etag(bytes: &[u8]) -> String {
    use base64::Engine;
    use sha1::{Digest, Sha1};
    if bytes.is_empty() {
        return "\"0-2jmj7l5rSw0yVb/vlWAYkK/YBwk\"".to_string();
    }
    let digest = Sha1::digest(bytes);
    let hash = base64::engine::general_purpose::STANDARD.encode(digest);
    format!("\"{:x}-{}\"", bytes.len(), &hash[..27])
}

/// HTTP-date（IMF-fixdate）：`Mon, 21 Dec 2026 17:16:46 GMT`。
fn http_date(t: std::time::SystemTime) -> String {
    let dt: chrono::DateTime<chrono::Utc> = t.into();
    dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// web 资产 MIME（nitro mime 查表；文本类带 charset）。
fn asset_content_type(ext: &str) -> &'static str {
    match ext {
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "ico" => "image/vnd.microsoft.icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "eot" => "application/vnd.ms-fontobject",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "text/xml",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "pdf" => "application/pdf",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// 前端入口（routes fallback 调用；一切非匹配路径）。
pub async fn handle(method: &Method, uri: &Uri, headers: &HeaderMap) -> Response {
    handle_with_root(&frontend_dir(), method, uri, headers).await
}

fn safe_join_under(root: &std::path::Path, rel: &str) -> Option<PathBuf> {
    let joined = root.join(rel);
    let canon_root = std::fs::canonicalize(root).ok()?;
    let canon_target = std::fs::canonicalize(&joined).ok()?;
    if canon_target.starts_with(&canon_root) && canon_target.is_file() {
        Some(canon_target)
    } else {
        None
    }
}

pub async fn handle_with_root(
    root: &std::path::Path,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
) -> Response {
    let raw_path = uri.path();
    let decoded = percent_encoding::percent_decode_str(raw_path)
        .decode_utf8_lossy()
        .to_string();
    let clean = decoded.trim_start_matches('/');
    if clean
        .split('/')
        .any(|seg| seg == ".." || seg.contains('\0') || seg.contains('\\'))
    {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::empty())
            .unwrap();
    }

    // /_nuxt/**：命中 → immutable 资产；未命中 → 404 JSON（Nitro assets miss）
    if clean.starts_with("_nuxt/") {
        if let Some(path) = safe_join_under(root, clean) {
            return serve_asset(method, headers, &path, true).await;
        }
        let err = crate::error::ApiError::new(404, "");
        return crate::error::render_error(&err, &crate::error::request_url(headers, uri));
    }

    // 根级非 HTML 资产（favicon.png、logo.png…）：HTML 一律走渲染壳
    if !clean.is_empty() {
        if let Some(path) = safe_join_under(root, clean) {
            if path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e != "html")
                .unwrap_or(true)
            {
                return serve_asset(method, headers, &path, false).await;
            }
        }
    }

    // 渲染壳（/, /about, /view/x, /api/未知, .html 直达, 错误方法…）
    let shell = root.join("200.html");
    if !shell.is_file() {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::empty())
            .unwrap();
    }
    let bytes = match tokio::fs::read(&shell).await {
        Ok(b) => b,
        Err(_) => {
            return Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Body::empty())
                .unwrap()
        }
    };
    let body = runtime_payload(&String::from_utf8_lossy(&bytes));
    let nonce = crate::utils::random_base64url(16);
    let body = inject_nonce(&body, &nonce);
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html;charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache, no-store, must-revalidate")
        .header("x-content-type-options", "nosniff")
        .header("referrer-policy", "strict-origin-when-cross-origin");
    if body.contains("<script") {
        builder = builder.header("content-security-policy", csp_header(&nonce));
    }
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(body)
    };
    builder.body(body).unwrap()
}

/// Nitro 资产响应：强 ETag + Last-Modified + If-None-Match 304；
/// immutable 路径（/_nuxt/**）附 `Cache-Control: public, max-age=31536000, immutable`。
async fn serve_asset(
    method: &Method,
    headers: &HeaderMap,
    path: &std::path::Path,
    immutable: bool,
) -> Response {
    let bytes = match tokio::fs::read(path).await {
        Ok(b) => b,
        Err(_) => {
            return Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Body::empty())
                .unwrap()
        }
    };
    let etag = asset_etag(&bytes);
    let mtime = tokio::fs::metadata(path)
        .await
        .ok()
        .and_then(|m| m.modified().ok())
        .map(http_date)
        .unwrap_or_default();

    let if_none_match = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !if_none_match.is_empty() && crate::routes::i::etag_matches(if_none_match, &etag) {
        let mut builder = Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, etag.as_str());
        if !mtime.is_empty() {
            builder = builder.header(header::LAST_MODIFIED, mtime.as_str());
        }
        if immutable {
            builder = builder.header(header::CACHE_CONTROL, "public, max-age=31536000, immutable");
        }
        return builder.body(Body::empty()).unwrap();
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let content_type = asset_content_type(&ext);
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(bytes)
    };
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ETAG, etag.as_str());
    if let Ok(hv) = HeaderValue::from_str(&mtime) {
        builder = builder.header(header::LAST_MODIFIED, hv);
    }
    if immutable {
        builder = builder.header(header::CACHE_CONTROL, "public, max-age=31536000, immutable");
    }
    builder.body(body).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_nonce_injection() {
        let html = r#"<html><head>
<script nonce="BAKED_OLD" type="importmap">{"a":1}</script>
<script nonce="BAKED_OLD">var x=1</script>
<script type="module" src="/_nuxt/x.js"></script>
</head><body></body></html>"#;
        let out = inject_nonce(html, "FRESH_NONCE_9");
        assert!(
            out.contains(r#"<script nonce="FRESH_NONCE_9" type="importmap">"#),
            "烘焙 nonce 被替换"
        );
        assert!(out.contains(r#"<script nonce="FRESH_NONCE_9">var x=1"#));
        assert!(
            out.contains(r#"<script nonce="FRESH_NONCE_9" type="module" src="/_nuxt/x.js">"#),
            "无 nonce 的补注"
        );
        assert!(!out.contains("BAKED_OLD"));
    }

    #[test]
    fn test_runtime_payload_transform() {
        let shell = r#"id="__NUXT_DATA__">[{"prerenderedAt":1,"serverRendered":2},1797869402066,false]</script>"#;
        let out = runtime_payload(shell);
        assert_eq!(
            out,
            r#"id="__NUXT_DATA__">[{"serverRendered":1},false]</script>"#
        );
        // 幂等（已还原不再变更）
        assert_eq!(runtime_payload(&out), out);
    }

    #[test]
    fn test_asset_etag_algorithm() {
        // etag npm 包样例：favicon.png（12673 字节）
        let favicon =
            std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/frontend/favicon.png")).unwrap();
        assert_eq!(asset_etag(&favicon), "\"3181-n0eq1AZdjWwkqi9Gr56gBneQ2hQ\"");
        assert_eq!(asset_etag(b""), "\"0-2jmj7l5rSw0yVb/vlWAYkK/YBwk\"");
    }

    #[test]
    fn test_csp_header_shape() {
        let csp = csp_header("AbCdEf_12");
        assert!(csp.contains("script-src 'self' 'nonce-AbCdEf_12'"));
        assert!(csp.contains("style-src 'self' 'unsafe-inline'"));
        assert!(csp.contains("frame-ancestors 'self'"));
        assert!(csp.starts_with("default-src 'self'"));
    }

    #[tokio::test]
    async fn test_spa_routing_contract() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("about")).unwrap();
        std::fs::create_dir_all(root.join("_nuxt/v2.4.0-x")).unwrap();
        std::fs::write(root.join("_nuxt/v2.4.0-x/app.js"), b"console.log(1)").unwrap();
        std::fs::write(root.join("favicon.png"), b"\x89PNGfake").unwrap();
        std::fs::write(
            root.join("about/index.html"),
            r#"<script nonce="B">prerendered-about</script>"#,
        )
        .unwrap();
        std::fs::write(root.join("200.html"), r#"<script nonce="Z">spa</script>"#).unwrap();

        // / 与 /about → 渲染壳（非 about/index.html）；nonce 新鲜且禁止 CDN 缓存动态壳
        for path in ["/", "/about", "/view/abc", "/api/nonexistent"] {
            let resp = handle_with_root(
                &root,
                &Method::GET,
                &Uri::from_static(path),
                &HeaderMap::new(),
            )
            .await;
            assert_eq!(resp.status(), 200, "{} → 200 壳", path);
            let h = resp.headers().clone();
            assert_eq!(h.get("content-type").unwrap(), "text/html;charset=utf-8");
            assert_eq!(
                h.get("cache-control").unwrap(),
                "no-cache, no-store, must-revalidate"
            );
            assert_eq!(h.get("x-content-type-options").unwrap(), "nosniff");
            assert_eq!(
                h.get("referrer-policy").unwrap(),
                "strict-origin-when-cross-origin"
            );
            assert!(h
                .get("content-security-policy")
                .unwrap()
                .to_str()
                .unwrap()
                .contains("nonce-"));
            let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            let text = String::from_utf8_lossy(&body);
            assert!(text.contains("spa"), "{} 使用 200.html 壳", path);
            assert!(text.contains("nonce="), "{} script 有 nonce", path);
        }

        // /_nuxt 命中：immutable + 强 ETag；304（兼容强 ETag 与 W/ 弱 ETag）
        let resp = handle_with_root(
            &root,
            &Method::GET,
            &Uri::from_static("/_nuxt/v2.4.0-x/app.js"),
            &HeaderMap::new(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        assert_eq!(
            resp.headers().get("content-type").unwrap(),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            resp.headers().get("cache-control").unwrap(),
            "public, max-age=31536000, immutable"
        );
        let etag = resp
            .headers()
            .get("etag")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(!etag.starts_with("W/"), "强 ETag");
        let mut h304 = HeaderMap::new();
        h304.insert(header::IF_NONE_MATCH, HeaderValue::from_str(&etag).unwrap());
        let resp = handle_with_root(
            &root,
            &Method::GET,
            &Uri::from_static("/_nuxt/v2.4.0-x/app.js"),
            &h304,
        )
        .await;
        assert_eq!(resp.status(), 304);

        // /_nuxt 未命中 → 404 JSON
        let resp = handle_with_root(
            &root,
            &Method::GET,
            &Uri::from_static("/_nuxt/v2.4.0-x/nope.js"),
            &HeaderMap::new(),
        )
        .await;
        assert_eq!(resp.status(), 404);
        assert_eq!(resp.headers().get("x-powered-by").unwrap(), "");
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let err: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(err["statusCode"], 404);
        assert_eq!(err["statusMessage"], "Server Error");
        assert_eq!(err["message"], "");

        // 根级资产：ETag + Last-Modified，无 cache-control
        let resp = handle_with_root(
            &root,
            &Method::GET,
            &Uri::from_static("/favicon.png"),
            &HeaderMap::new(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
        assert!(resp.headers().get("etag").is_some());
        assert!(resp.headers().get("cache-control").is_none());

        // 目录穿越拒绝
        let resp = handle_with_root(
            &root,
            &Method::GET,
            &Uri::from_static("/../etc/passwd"),
            &HeaderMap::new(),
        )
        .await;
        assert_eq!(resp.status(), 404);
    }
}
