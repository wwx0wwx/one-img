//! GET /i/{uuid}.{ext}：直链服务——ETag/304、Range/416、二态缓存头、TIFF 预览、SVG 下载保护、播放授权。

use axum::body::Body;
use axum::extract::{ConnectInfo, Path, Query, State};

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use std::net::SocketAddr;
use std::sync::Arc;

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;

use crate::error::ApiError;
use crate::formats::normalize_extension;
use crate::state::AppState;
use crate::utils::sha256_hex;

static RE_MEDIA_PATH: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^([a-f0-9-]+)\.(\w+)$").unwrap());
static RE_BYTE_RANGE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^bytes=(\d*)-(\d*)$").unwrap());

pub fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    let target = etag.strip_prefix("W/").unwrap_or(etag).trim();
    if_none_match.split(',').any(|part| {
        let p = part.trim();
        p == "*" || p.strip_prefix("W/").unwrap_or(p).trim() == target
    })
}

/// mediaService.assertMediaAccess。
pub fn assert_media_access(
    state: &AppState,
    user: Option<&crate::auth::AuthUser>,
    uuid: &str,
) -> Result<crate::models::Media, ApiError> {
    let media = state
        .db
        .find_media_by_uuid(uuid)
        .ok_or_else(|| ApiError::not_found("媒体不存在"))?;
    if media.is_deleted {
        return Err(ApiError::not_found("媒体不存在"));
    }
    if media.is_nsfw {
        return Err(ApiError::forbidden("该媒体因违规已被禁止访问"));
    }
    if !can_view_media(user, &media) {
        return Err(ApiError::forbidden("无权访问该媒体"));
    }
    Ok(media)
}

/// auth.js canViewMedia。
pub fn can_view_media(user: Option<&crate::auth::AuthUser>, media: &crate::models::Media) -> bool {
    if media.is_deleted || media.is_nsfw {
        return false;
    }
    // pending/failed 对非所有者/管理员不可见（fail-close）
    if media.moderation_status == "pending" || media.moderation_status == "failed" {
        return match user {
            None => false,
            Some(u) => u.is_admin() || media.owner_id.as_deref() == Some(u.id.as_str()),
        };
    }
    if media.visibility_norm() != "private" {
        return true;
    }
    match user {
        None => false,
        Some(u) => u.is_admin() || media.owner_id.as_deref() == Some(u.id.as_str()),
    }
}

/// canManageMedia：admin 或 owner。
pub fn can_manage_media(user: &crate::auth::AuthUser, media: &crate::models::Media) -> bool {
    if user.is_admin() {
        return true;
    }
    media.owner_id.as_deref() == Some(user.id.as_str())
}

#[axum::debug_handler]
pub async fn serve_media(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Path(path): Path<String>,
    Query(query): Query<Value>,
    request: axum::extract::Request,
) -> Response {
    let is_head = request.method() == axum::http::Method::HEAD;
    let headers = request.headers().clone();
    let result = serve_media_inner(&state, &headers, &query, &path, addr, is_head).await;
    match result {
        Ok(resp) => resp,
        Err(e) => {
            if e.status >= 500 {
                crate::log_error!("[Media] 获取媒体失败: {}", e);
            }
            let url = format!("http://localhost/i/{}", path);
            crate::error::render_error(&e, &url)
        }
    }
}

async fn serve_media_inner(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    query: &Value,
    path: &str,
    _addr: SocketAddr,
    is_head: bool,
) -> Result<Response, ApiError> {
    let caps = RE_MEDIA_PATH
        .captures(path)
        .ok_or_else(|| ApiError::not_found("媒体不存在"))?;
    let uuid = caps.get(1).unwrap().as_str().to_string();
    let ext = caps.get(2).unwrap().as_str().to_string();

    let cookie_id = crate::routes::auth::cookie_value(headers, "oneimg-play");
    let user = crate::auth::get_auth_user(state, headers)
        .or_else(|| state.playback_user(cookie_id.as_deref(), &uuid));

    let media = assert_media_access(state, user.as_ref(), &uuid)?;
    let requested_ext = normalize_extension(&ext);
    let actual_ext = normalize_extension(&media.format);
    if requested_ext != actual_ext {
        return Err(ApiError::not_found("媒体不存在"));
    }

    let file_path = state.config.uploads_dir().join(&media.filename);
    if !file_path.exists() {
        return Err(ApiError::not_found("媒体文件不存在"));
    }

    let is_public_approved = media.visibility_norm() != "private"
        && media.moderation_status != "pending"
        && media.moderation_status != "failed";

    let cache_control = if is_public_approved {
        "private, max-age=0, must-revalidate"
    } else {
        "private, no-store, max-age=0"
    };

    // TIFF ?preview=1 → 宽 2048 PNG
    if actual_ext == "tiff" && query.get("preview").and_then(|v| v.as_str()) == Some("1") {
        let preview_etag = format!(
            "\"{}\"",
            sha256_hex(format!("{}{}:preview", media.uuid, media.updated_at).as_bytes())
        );
        if headers
            .get("if-none-match")
            .and_then(|v| v.to_str().ok())
            .map(|h| etag_matches(h, &preview_etag))
            .unwrap_or(false)
        {
            return Ok(empty_response(
                StatusCode::NOT_MODIFIED,
                &[
                    ("ETag", preview_etag),
                    ("Cache-Control", cache_control.to_string()),
                    ("X-Content-Type-Options", "nosniff".to_string()),
                ],
            ));
        }
        let image = get_or_build_tiff_preview(state, &file_path, &media.filename).await?;
        let builder = Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "image/png")
            .header(header::CONTENT_LENGTH, image.len())
            .header("ETag", preview_etag)
            .header(header::CACHE_CONTROL, cache_control)
            .header("X-Content-Type-Options", "nosniff");
        let body = if is_head {
            Body::empty()
        } else {
            Body::from(image)
        };
        return Ok(builder.body(body).unwrap());
    }

    let mime = if !media.mime_type.is_empty() {
        media.mime_type.clone()
    } else {
        crate::formats::mime_by_extension(&actual_ext).to_string()
    };
    let etag = format!(
        "\"{}\"",
        sha256_hex(format!("{}{}", media.uuid, media.updated_at).as_bytes())
    );
    if headers
        .get("if-none-match")
        .and_then(|v| v.to_str().ok())
        .map(|h| etag_matches(h, &etag))
        .unwrap_or(false)
    {
        let mut resp = Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header("ETag", etag.clone())
            .header(header::CACHE_CONTROL, cache_control)
            .header("X-Content-Type-Options", "nosniff")
            .body(Body::empty())
            .unwrap();
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            axum::http::HeaderValue::from_str(&mime).unwrap(),
        );
        return Ok(resp);
    }

    let size = std::fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0);
    let range_header = headers.get("range").and_then(|v| v.to_str().ok());
    let if_range = headers.get("if-range").and_then(|v| v.to_str().ok());
    let use_range =
        range_header.is_some() && (if_range.is_none() || if_range == Some(etag.as_str()));
    let range_header = range_header.unwrap_or("");

    let mut content_range_416: Option<String> = None;
    let mut range: Option<(u64, u64)> = None;
    let mut status = StatusCode::OK;
    let mut content_length = size;

    if use_range {
        if let Some(caps) = RE_BYTE_RANGE.captures(range_header) {
            let start_s = caps.get(1).map(|c| c.as_str()).unwrap_or("");
            let end_s = caps.get(2).map(|c| c.as_str()).unwrap_or("");
            if start_s.is_empty() && end_s.is_empty() {
                content_range_416 = Some(format!("bytes */{}", size));
            } else {
                let (start, end) = compute_range(start_s, end_s, size);
                match (start, end) {
                    (Some(s), Some(e)) if s <= e && s < size => {
                        status = StatusCode::PARTIAL_CONTENT;
                        content_length = e - s + 1;
                        range = Some((s, e));
                    }
                    _ => {
                        content_range_416 = Some(format!("bytes */{}", size));
                    }
                }
            }
        } else {
            content_range_416 = Some(format!("bytes */{}", size));
        }
    }

    let mut builder = Response::builder()
        .status(if content_range_416.is_some() {
            StatusCode::RANGE_NOT_SATISFIABLE
        } else {
            status
        })
        .header(header::CONTENT_TYPE, mime)
        .header(
            header::CACHE_CONTROL,
            if is_public_approved {
                "private, max-age=0, must-revalidate"
            } else {
                "private, no-store, max-age=0"
            },
        )
        .header("X-Content-Type-Options", "nosniff")
        .header("Accept-Ranges", "bytes")
        .header("ETag", etag.clone());

    if let Some(cr) = content_range_416 {
        builder = builder.header("Content-Range", cr);
        return Ok(builder.body(Body::empty()).unwrap());
    }
    if let Some((s, e)) = range {
        builder = builder.header("Content-Range", format!("bytes {}-{}/{}", s, e, size));
    }
    builder = builder.header(header::CONTENT_LENGTH, content_length);

    // SVG 强制下载 + 沙箱 CSP（纵深防御）
    if actual_ext == "svg" {
        builder = builder
            .header(
                "Content-Disposition",
                format!("attachment; filename=\"{}.svg\"", media.uuid),
            )
            .header(
                "Content-Security-Policy",
                "default-src 'none'; style-src 'unsafe-inline'; sandbox",
            );
    }

    if is_head {
        return Ok(builder.body(Body::empty()).unwrap());
    }

    // 流式文件（容忍客户端断开；ENOENT → 404 由上面的 exists 检查前置）
    let file = tokio::fs::File::open(&file_path)
        .await
        .map_err(|_| ApiError::not_found("媒体文件不存在"))?;
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let stream = match range {
        Some((start, end)) => {
            let mut file = file;
            if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
                return Err(ApiError::not_found("媒体文件不存在"));
            }
            let take_len = end - start + 1;
            let reader: Box<dyn tokio::io::AsyncRead + Unpin + Send> =
                Box::new(file.take(take_len));
            tokio_util::io::ReaderStream::new(reader)
        }
        None => {
            let reader: Box<dyn tokio::io::AsyncRead + Unpin + Send> = Box::new(file);
            tokio_util::io::ReaderStream::new(reader)
        }
    };
    Ok(builder.body(Body::from_stream(stream)).unwrap())
}

fn empty_response(status: StatusCode, headers: &[(&str, String)]) -> Response {
    let mut builder = Response::builder().status(status);
    for (k, v) in headers {
        builder = builder.header(*k, v.clone());
    }
    builder.body(Body::empty()).unwrap()
}

fn compute_range(start_s: &str, end_s: &str, size: u64) -> (Option<u64>, Option<u64>) {
    // JS: start = parts[1] ? Number(parts[1]) : max(0, size - Number(parts[2]))
    //     end = parts[1] && parts[2] ? min(size-1, Number(parts[2])) : size-1
    let start = if !start_s.is_empty() {
        start_s.parse::<u64>().ok()
    } else {
        let suffix: u64 = end_s.parse().unwrap_or(0);
        Some(size.saturating_sub(suffix))
    };
    let end = if !start_s.is_empty() && !end_s.is_empty() {
        end_s
            .parse::<u64>()
            .ok()
            .map(|e| std::cmp::min(size.saturating_sub(1), e))
    } else {
        size.checked_sub(1)
    };
    (start, end)
}

async fn get_or_build_tiff_preview(
    state: &Arc<AppState>,
    file_path: &std::path::Path,
    filename: &str,
) -> Result<Vec<u8>, ApiError> {
    let cache_path = crate::imageproc::preview_cache_path(filename, &state.config.cache_dir());
    if cache_path.exists() {
        return tokio::fs::read(&cache_path)
            .await
            .map_err(|_| ApiError::internal("读取预览失败"));
    }
    // 原子抢占预览槽位与 inflight（RAII 守卫确保连接取消或报错时永不泄漏）
    let Some(_preview_guard) = state.try_acquire_preview_slot(filename) else {
        // 同文件正在构建则短等结果，否则返回 429
        let already_inflight = state.preview_inflight.lock().unwrap().contains(filename);
        if already_inflight {
            for _ in 0..100 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                if let Ok(data) = tokio::fs::read(&cache_path).await {
                    return Ok(data);
                }
                if !state.preview_inflight.lock().unwrap().contains(filename) {
                    break;
                }
            }
            return tokio::fs::read(&cache_path)
                .await
                .map_err(|_| ApiError::rate_limited("预览正在生成中，请稍后重试"));
        }
        return Err(ApiError::rate_limited("预览正在生成中，请稍后重试"));
    };

    let built = tokio::task::spawn_blocking({
        let source = file_path.to_path_buf();
        move || {
            crate::imageproc::build_tiff_preview(&source).or_else(|e| {
                if e.message == "图片尺寸超出限制" {
                    Err(e)
                } else {
                    crate::imageproc::build_tiff_preview_via_magick(&source)
                }
            })
        }
    })
    .await
    .map_err(|_| ApiError::internal("预览生成失败"))?
    .map_err(|e| {
        crate::log_error!("[Media] TIFF 预览失败: {}", e);
        ApiError::internal("预览生成失败")
    })?;

    // 写盘前复核源文件仍在
    if !file_path.exists() {
        return Ok(built);
    }
    let tmp_path = cache_path.with_extension(format!(
        "preview.{}.{}.tmp",
        std::process::id(),
        crate::state::js_now()
    ));
    if let Err(e) = tokio::fs::write(&tmp_path, &built).await {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(ApiError::internal(format!("预览写入失败: {}", e)));
    }
    if let Err(e) = tokio::fs::rename(&tmp_path, &cache_path).await {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(ApiError::internal(format!("预览写入失败: {}", e)));
    }
    if !file_path.exists() {
        let _ = tokio::fs::remove_file(&cache_path).await;
    }
    Ok(built)
}
