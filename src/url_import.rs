//! URL 导入核心（urlImport.js 对等）：钉死 IP 下载、拒 3xx、identity 编码、双重限额、
//! MIME 类型检查、nameFromUrl、落库、通知。

use std::sync::Arc;

use serde_json::{json, Value};

use crate::error::ApiError;
use crate::formats;
use crate::media_service::{self, CreateMediaParams};
use crate::policy;
use crate::state::AppState;

pub const MAX_URL_IMPORT_BATCH: usize = 20;
pub const MAX_REMOTE_FILE_SIZE: usize = 100 * 1024 * 1024;

/// fetchHeaders.getRandomHeaders（60% Chrome / 25% Edge / 15% Firefox）。
pub fn random_headers(image_url: &url::Url, spoof_referer: bool) -> Vec<(String, String)> {
    use rand::Rng;
    let mut rng = rand::thread_rng();

    let chrome_versions = [
        "120.0.0.0",
        "121.0.0.0",
        "122.0.0.0",
        "123.0.0.0",
        "119.0.0.0",
    ];
    let edge_versions = ["120.0.0.0", "121.0.0.0", "122.0.0.0", "119.0.0.0"];
    let firefox_versions = ["121.0", "122.0", "123.0", "120.0", "119.0"];
    let platforms = [
        ("Windows NT 10.0; Win64; x64", "Windows"),
        ("Windows NT 11.0; Win64; x64", "Windows"),
        ("Macintosh; Intel Mac OS X 10_15_7", "macOS"),
        ("Macintosh; Intel Mac OS X 13_0_0", "macOS"),
        ("X11; Linux x86_64", "Linux"),
    ];
    let languages = [
        "zh-CN,zh;q=0.9,en;q=0.8",
        "en-US,en;q=0.9",
        "zh-TW,zh;q=0.9,en;q=0.8",
        "ja-JP,ja;q=0.9,en;q=0.8",
        "en-GB,en;q=0.9",
    ];

    let (os, platform) = platforms[rng.gen_range(0..platforms.len())];
    let language = languages[rng.gen_range(0..languages.len())];
    let browser_type: f64 = rng.gen();

    let (user_agent, sec_ch_ua) = if browser_type < 0.6 {
        let version = chrome_versions[rng.gen_range(0..chrome_versions.len())];
        let major: String = version.split('.').next().unwrap_or("120").to_string();
        (
            format!(
                "Mozilla/5.0 ({}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{} Safari/537.36",
                os, version
            ),
            Some(format!(
                "\"Not_A Brand\";v=\"8\", \"Chromium\";v=\"{}\", \"Google Chrome\";v=\"{}\"",
                major, major
            )),
        )
    } else if browser_type < 0.85 {
        let version = edge_versions[rng.gen_range(0..edge_versions.len())];
        let major: String = version.split('.').next().unwrap_or("120").to_string();
        (
            format!("Mozilla/5.0 ({}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{} Safari/537.36 Edg/{}", os, version, version),
            Some(format!("\"Not_A Brand\";v=\"8\", \"Chromium\";v=\"{}\", \"Microsoft Edge\";v=\"{}\"", major, major)),
        )
    } else {
        let version = firefox_versions[rng.gen_range(0..firefox_versions.len())];
        (
            format!(
                "Mozilla/5.0 ({}; rv:{}) Gecko/20100101 Firefox/{}",
                os, version, version
            ),
            None,
        )
    };

    let mut headers = vec![
        ("User-Agent".to_string(), user_agent),
        (
            "Accept".to_string(),
            "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8".to_string(),
        ),
        ("Accept-Language".to_string(), language.to_string()),
        // 不主动请求压缩编码，避免魔数嗅探失败或解压炸弹
        ("Accept-Encoding".to_string(), "identity".to_string()),
        ("Cache-Control".to_string(), "no-cache".to_string()),
        ("Pragma".to_string(), "no-cache".to_string()),
        ("Sec-Fetch-Dest".to_string(), "image".to_string()),
        ("Sec-Fetch-Mode".to_string(), "no-cors".to_string()),
        ("Sec-Fetch-Site".to_string(), "cross-site".to_string()),
    ];

    if let Some(sec) = sec_ch_ua {
        headers.push(("Sec-Ch-Ua".to_string(), sec));
        headers.push(("Sec-Ch-Ua-Mobile".to_string(), "?0".to_string()));
        headers.push((
            "Sec-Ch-Ua-Platform".to_string(),
            format!("\"{}\"", platform),
        ));
    }

    if spoof_referer {
        let origin = format!(
            "{}://{}",
            image_url.scheme(),
            image_url.host_str().unwrap_or("")
        );
        headers.push(("Referer".to_string(), format!("{}/", origin)));
        headers.push(("Origin".to_string(), origin));
    }

    headers
}

/// importMediaFromUrl 参数。
pub struct ImportParams<'a> {
    pub url: &'a str,
    pub owner_id: Option<String>,
    pub owner_name: String,
    pub owner_role: String,
    pub uploaded_by_type: &'a str,
    pub visibility: String,
    pub upload_config: Value,
    pub enable_moderation: bool,
    pub return_base64: bool,
    pub api_key_id: Option<String>,
    pub ip: String,
    pub site_url: String,
}

/// 返回导入响应（可含 base64 字段）。
pub async fn import_media_from_url(
    state: &Arc<AppState>,
    params: ImportParams<'_>,
) -> Result<Value, ApiError> {
    let media_url =
        url::Url::parse(params.url).map_err(|_| ApiError::bad_request("无效的 URL 格式"))?;
    if media_url.scheme() != "http" && media_url.scheme() != "https" {
        return Err(ApiError::bad_request("无效的 URL 格式"));
    }

    // 异步解析并钉死 IP（单次解析防 TOCTOU/rebinding；私网拒绝保持原错误信息）
    let host = media_url.host_str().unwrap_or("").to_string();
    let port = media_url.port_or_known_default().unwrap_or(80);
    let pinned_addrs = crate::netguard::resolve_pinned_async(&host, port).await?;

    let policy = policy::get_upload_policy(&state.db);
    let max_bytes = MAX_REMOTE_FILE_SIZE
        .min(media_service::get_max_file_size_for_role(&policy, &params.owner_role) as usize);

    // 下载（钉死同一批已验证 IP、不跟随重定向、总超时 60s、双重限额）
    let headers = random_headers(&media_url, state.config.spoof_referer);
    let response = crate::netguard::pinned_fetch_with_addrs(
        media_url.clone(),
        &host,
        port,
        pinned_addrs,
        "GET",
        headers,
        None,
        60_000,
        max_bytes,
    )
    .await
    .map_err(|e| ApiError::bad_request(format!("无法下载媒体: {}", e.message)))?;

    if response.status >= 300 && response.status < 400 {
        return Err(ApiError::bad_request(format!(
            "无法下载媒体: 目标返回重定向（{}），已拒绝跟随",
            response.status
        )));
    }
    if response.status != 200 {
        return Err(ApiError::bad_request(format!(
            "无法下载媒体: HTTP {}",
            response.status
        )));
    }

    let get_header = |name: &str| -> String {
        response
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };

    let content_encoding = get_header("content-encoding").trim().to_lowercase();
    if !content_encoding.is_empty() && content_encoding != "identity" {
        return Err(ApiError::bad_request(format!(
            "无法下载媒体: 不支持的远程响应编码：{}",
            content_encoding
        )));
    }

    if let Some(len) = get_header("content-length").parse::<usize>().ok() {
        if len > max_bytes {
            return Err(ApiError::bad_request(format!(
                "无法下载媒体: 远程媒体大小超过限制（最大 {}MB）",
                (max_bytes as f64 / 1024.0 / 1024.0).round() as i64
            )));
        }
    }
    let buffer = response.body;
    if buffer.len() > max_bytes {
        return Err(ApiError::bad_request(format!(
            "无法下载媒体: 远程媒体大小超过限制（最大 {}MB）",
            (max_bytes as f64 / 1024.0 / 1024.0).round() as i64
        )));
    }

    let content_type = get_header("content-type");
    let media_type = formats::media_type_by_mime(&content_type);
    if media_type == "unknown" {
        return Err(ApiError::bad_request("URL 指向的不是支持的图片或视频资源"));
    }

    let original_filename = formats::name_from_url(&media_url, &content_type);
    let mimetype: String = content_type.split(';').next().unwrap_or("").to_string();

    media_service::validate_media_by_config(
        state,
        &original_filename,
        &mimetype,
        &buffer,
        &params.owner_role,
        &policy,
        false,
    )?;

    let (_record, mut response_value) = media_service::create_media_record(
        state,
        &params.site_url,
        CreateMediaParams {
            original_filename: &original_filename,
            buffer: &buffer,
            owner_id: params.owner_id.clone(),
            owner_name: params.owner_name.clone(),
            owner_role: params.owner_role.clone(),
            uploaded_by_type: params.uploaded_by_type,
            visibility: params.visibility.clone(),
            upload_config: params.upload_config.clone(),
            enable_moderation: params.enable_moderation,
            source_url: params.url.to_string(),
            api_key_id: params.api_key_id.clone(),
            ip: params.ip.clone(),
        },
    )
    .await?;

    // 通知（fire-and-forget）
    {
        let st = state.clone();
        let (id, fn_, fmt, size, full, name, mtype, ip) = (
            _record.id.clone(),
            _record.filename.clone(),
            _record.format.clone(),
            _record.size,
            response_value["fullUrl"].as_str().unwrap_or("").to_string(),
            params.owner_name.clone(),
            media_type.to_string(),
            params.ip.clone(),
        );
        tokio::spawn(async move {
            crate::notify::send_upload_notification(
                st, &id, &fn_, &fmt, size, &full, &name, &mtype, &ip,
            );
        });
    }

    if params.return_base64 && media_type == "image" {
        use base64::Engine;
        response_value["base64"] = json!(base64::engine::general_purpose::STANDARD.encode(&buffer));
    }

    Ok(response_value)
}
