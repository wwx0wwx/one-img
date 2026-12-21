//! 内容审核队列（moderationQueue.js + moderation.js 对等）：
//! 任务态 pending → processing → completed | failed(可重试≤3, 60s 间隔) | error(终态)。
//! 认领写唯一 claimToken；所有回写经 claimToken + 媒体版本门控；fail-close。

use once_cell::sync::Lazy;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::Notify;

use serde_json::{json, Value};

use crate::models::ModerationTask;
use crate::policy;
use crate::state::AppState;
use crate::utils::{iso_now, uuid_v4};

const MAX_RETRY_COUNT: i64 = 3;
const RETRY_INTERVAL_MS: u64 = 60 * 1000;
const PROCESS_INTERVAL_MS: u64 = 5 * 1000;

static PROCESSOR_RUNNING: AtomicBool = AtomicBool::new(false);
static QUEUE_NOTIFY: Lazy<Notify> = Lazy::new(Notify::new);

/// createModerationTask：插入 pending 任务并启动处理器。
pub fn create_task(
    state: &Arc<AppState>,
    image_id: &str,
    image_uuid: &str,
    filename: &str,
    version: i64,
) -> Result<ModerationTask, crate::error::ApiError> {
    let now = iso_now();
    let task = ModerationTask {
        id: uuid_v4(),
        image_id: image_id.to_string(),
        image_uuid: image_uuid.to_string(),
        filename: filename.to_string(),
        version: Some(version),
        status: "pending".to_string(),
        claim_token: None,
        retry_count: 0,
        result: None,
        error: None,
        created_at: now.clone(),
        updated_at: now,
    };
    state.db.insert_task(&task)?;
    crate::log_info!(
        "[ModerationQueue] 创建审核任务: {} (图片: {})",
        task.id,
        image_uuid
    );
    start_processor(state);
    Ok(task)
}

/// 崩溃恢复：processing → pending（清 claimToken）。
pub fn recover_processing_tasks(state: &AppState) -> i64 {
    let n = state.db.execute_tasks(
        "UPDATE moderation_tasks SET status = 'pending', claimToken = NULL, updatedAt = ?1 WHERE status = 'processing'",
        rusqlite::params![iso_now()],
    );
    if n > 0 {
        crate::log_info!("[ModerationQueue] 已恢复 {} 个中断的 processing 任务", n);
    }
    n
}

/// startProcessor：原子启动单 worker，已运行时立即唤醒休眠中的重试/轮询循环。
pub fn start_processor(state: &Arc<AppState>) {
    if PROCESSOR_RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        QUEUE_NOTIFY.notify_one();
        return;
    }
    crate::log_info!("[ModerationQueue] 启动审核任务处理器");
    let state = state.clone();
    tokio::spawn(async move {
        struct RunningGuard;
        impl Drop for RunningGuard {
            fn drop(&mut self) {
                PROCESSOR_RUNNING.store(false, Ordering::SeqCst);
            }
        }
        let _running_guard = RunningGuard;
        // 确保崩溃恢复先于首次选取完成（避免空队列提前停转）
        recover_processing_tasks(&state);
        loop {
            let has_more = process_queue_once(&state).await;
            match has_more {
                QueueOutcome::Empty => {
                    crate::log_info!("[ModerationQueue] 队列已清空，处理器停止");
                    return;
                }
                QueueOutcome::RetryLater => {
                    crate::log_info!("[ModerationQueue] 服务不可用，60秒后重试...");
                    tokio::select! {
                        _ = tokio::time::sleep(std::time::Duration::from_millis(RETRY_INTERVAL_MS)) => {
                            crate::log_info!("[ModerationQueue] 开始重试...");
                        }
                        _ = QUEUE_NOTIFY.notified() => {
                            crate::log_info!("[ModerationQueue] 收到新任务通知，提前唤醒队列处理");
                        }
                    }
                }
                QueueOutcome::Continue => {
                    tokio::select! {
                        _ = tokio::time::sleep(std::time::Duration::from_millis(PROCESS_INTERVAL_MS)) => {}
                        _ = QUEUE_NOTIFY.notified() => {}
                    }
                }
            }
        }
    });
}

/// 启动时接线（scheduler 调用，startModerationProcessor() 语义）：
/// 先崩溃恢复，若有遗留任务则立即启动处理器；空队列保持待命（任务创建时自启）。
pub fn ensure_started_at_boot(state: &Arc<AppState>) {
    let recovered = recover_processing_tasks(state);
    let backlog = state.db.count_tasks_by_status("pending")
        + state.db.count_tasks_by_status("failed")
        + recovered;
    if backlog > 0 {
        start_processor(state);
    }
}

enum QueueOutcome {
    Continue,
    RetryLater,
    Empty,
}

async fn process_queue_once(state: &Arc<AppState>) -> QueueOutcome {
    // 先把重试耗尽的失败任务闭合为 error
    state.db.execute_tasks(
        "UPDATE moderation_tasks SET status = 'error', claimToken = NULL, error = '超过最大重试次数', updatedAt = ?1 WHERE status = 'failed' AND retryCount >= ?2",
        rusqlite::params![iso_now(), MAX_RETRY_COUNT],
    );

    let task = match state.db.find_next_claimable_task() {
        Some(t) => t,
        None => return QueueOutcome::Empty,
    };

    let result = process_task(state, &task).await;
    match result {
        TaskResult::Retry => QueueOutcome::RetryLater,
        _ => QueueOutcome::Continue,
    }
}

enum TaskResult {
    Done,
    Retry,
}

async fn process_task(state: &Arc<AppState>, task: &ModerationTask) -> TaskResult {
    let claim_token = uuid_v4();
    let now = iso_now();

    // 条件认领：已被人工处理则立即放弃
    let claimed = state.db.execute_tasks(
        "UPDATE moderation_tasks SET status = 'processing', claimToken = ?3, updatedAt = ?4 WHERE _id = ?1 AND status IN ('pending','failed')",
        rusqlite::params![task.id, task.id, claim_token, now],
    );
    if claimed == 0 {
        return TaskResult::Done;
    }

    let image = state.db.find_media_by_id(&task.image_id);
    let image = match image {
        Some(img) => img,
        None => {
            finalize_if_owned(
                state,
                &task.id,
                &claim_token,
                json!({"status": "error", "error": "媒体状态已变更，任务终止"}),
            );
            return TaskResult::Done;
        }
    };
    if image.is_deleted
        || !(image.moderation_status == "pending" || image.moderation_status == "failed")
    {
        finalize_if_owned(
            state,
            &task.id,
            &claim_token,
            json!({"status": "error", "error": "媒体状态已变更，任务终止"}),
        );
        if image.is_deleted && image.moderation_status == "pending" {
            let ver = image.moderation_version;
            state.db.execute_media(
                "UPDATE media SET moderationStatus = 'failed', moderationChecked = 0, updatedAt = ?3 WHERE _id = ?1 AND isDeleted = 1 AND moderationStatus = 'pending' AND moderationVersion = ?2",
                rusqlite::params![image.id, ver, iso_now()],
            );
        }
        return TaskResult::Done;
    }
    let expected_version = image.moderation_version;
    if let Some(task_version) = task.version {
        if task_version != expected_version {
            finalize_if_owned(
                state,
                &task.id,
                &claim_token,
                json!({"status": "error", "error": "审核版本已过期，任务终止"}),
            );
            return TaskResult::Done;
        }
    }

    crate::log_info!(
        "[ModerationQueue] 开始处理任务: {} (图片: {})",
        task.id,
        task.image_uuid
    );

    let policy = policy::get_upload_policy(&state.db);
    let content_safety = policy["contentSafety"].clone();

    if !content_safety
        .get("enabled")
        .map(|v| v == &Value::Bool(true))
        .unwrap_or(false)
    {
        let owned = finalize_if_owned(
            state,
            &task.id,
            &claim_token,
            json!({
                "status": "error",
                "result": { "skipped": true, "reason": "内容安全检测未启用" }
            }),
        );
        if owned {
            state.db.execute_media(
                "UPDATE media SET moderationStatus = 'failed', moderationChecked = 0, updatedAt = ?3 WHERE _id = ?1 AND moderationStatus = 'pending' AND moderationVersion = ?2",
                rusqlite::params![task.image_id, expected_version, iso_now()],
            );
        }
        crate::log_info!("[ModerationQueue] 任务跳过（未启用）: {}", task.id);
        return TaskResult::Done;
    }

    // moderateImage：fail-close（任何错误 → {success:false, error}，不抛）
    let result = moderate_image(state, &task.image_id, &task.filename, &content_safety).await;

    if result
        .get("success")
        .map(|v| v == &Value::Bool(true))
        .unwrap_or(false)
    {
        let owned = finalize_if_owned(
            state,
            &task.id,
            &claim_token,
            json!({
                "status": "completed",
                "result": result,
            }),
        );
        if !owned {
            crate::log_info!(
                "[ModerationQueue] 任务 {} 已被人工决定覆盖，忽略迟到的成功结果",
                task.id
            );
            return TaskResult::Done;
        }
        let is_nsfw = result
            .get("isNsfw")
            .map(|v| v == &Value::Bool(true))
            .unwrap_or(false);
        let n = state.db.execute_media(
            "UPDATE media SET moderationStatus = 'completed', moderationResult = ?3, moderationChecked = 1, isNsfw = ?4, updatedAt = ?5 WHERE _id = ?1 AND moderationStatus IN ('pending','failed') AND isDeleted = 0 AND moderationVersion = ?2",
            rusqlite::params![
                task.image_id,
                expected_version,
                serde_json::to_string(&result).unwrap_or_default(),
                is_nsfw as i64,
                iso_now()
            ],
        );
        if n == 0 {
            crate::log_info!(
                "[ModerationQueue] 图片 {} 已被人工处理，跳过结果写入",
                task.image_uuid
            );
            return TaskResult::Done;
        }

        if is_nsfw {
            crate::log_error!(
                "[ModerationQueue] 检测到违规内容: 图片 {} (score: {})",
                task.image_uuid,
                result
                    .get("score")
                    .map(|v| v.to_string())
                    .unwrap_or_default()
            );
            let auto_blacklist = content_safety
                .get("autoBlacklistIp")
                .map(|v| v == &Value::Bool(true))
                .unwrap_or(false);
            if auto_blacklist {
                if let Some(fresh) = state.db.find_media_by_id(&task.image_id) {
                    if !fresh.ip.is_empty() && fresh.ip != "unknown" {
                        let record = crate::models::BlacklistRecord {
                            id: uuid_v4(),
                            ip: crate::routes::blacklist::normalize_blacklist_ip(&fresh.ip),
                            reason: format!("自动拉黑：上传违规图片 {}", task.image_uuid),
                            created_at: iso_now(),
                        };
                        if !record.ip.is_empty() && state.db.insert_blacklist(&record).is_ok() {
                            crate::log_error!("[ModerationQueue] 已将 IP {} 加入黑名单", record.ip);
                        }
                    }
                }
            }
        }

        // NSFW 通知（异步不阻塞）
        let site_url = state
            .db
            .get_setting("appSettings")
            .and_then(|v| {
                v.get("siteUrl")
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_default()
            .trim_end_matches('/')
            .to_string();
        let ext = task.filename.rsplit('.').next().unwrap_or("").to_string();
        let full_url = if site_url.is_empty() {
            String::new()
        } else {
            format!("{}/i/{}.{}", site_url, task.image_uuid, ext)
        };
        let st = state.clone();
        let (tid, tfn, turl, score, provider) = (
            task.image_id.clone(),
            task.filename.clone(),
            full_url,
            result.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0),
            result
                .get("provider")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        );
        tokio::spawn(async move {
            crate::notify::send_nsfw_notification(st, &tid, &tfn, &turl, is_nsfw, score, &provider);
        });

        crate::log_info!(
            "[ModerationQueue] 任务完成: {} (isNsfw: {}, score: {})",
            task.id,
            is_nsfw,
            result
                .get("score")
                .map(|v| v.to_string())
                .unwrap_or_default()
        );
        return TaskResult::Done;
    }

    // 检测失败：可重试
    let new_retry = task.retry_count + 1;
    let owned = finalize_if_owned(
        state,
        &task.id,
        &claim_token,
        json!({
            "status": "failed",
            "retryCount": new_retry,
            "error": result.get("error").and_then(|v| v.as_str()).unwrap_or("检测请求失败"),
        }),
    );
    if !owned {
        crate::log_info!(
            "[ModerationQueue] 任务 {} 已被人工决定覆盖，忽略迟到的失败结果",
            task.id
        );
        return TaskResult::Done;
    }
    state.db.execute_media(
        "UPDATE media SET moderationStatus = 'failed', moderationError = ?3, updatedAt = ?4 WHERE _id = ?1 AND moderationStatus IN ('pending','failed') AND isDeleted = 0 AND moderationVersion = ?2",
        rusqlite::params![
            task.image_id,
            expected_version,
            result.get("error").and_then(|v| v.as_str()).unwrap_or("检测请求失败"),
            iso_now()
        ],
    );
    crate::log_info!(
        "[ModerationQueue] 任务失败: {} (error: {}, retry: {}/{})",
        task.id,
        result.get("error").and_then(|v| v.as_str()).unwrap_or(""),
        new_retry,
        MAX_RETRY_COUNT
    );
    TaskResult::Retry
}

/// finalizeTaskIfOwned：claimToken 门控的条件回写。
fn finalize_if_owned(state: &AppState, task_id: &str, claim_token: &str, fields: Value) -> bool {
    let status = fields.get("status").and_then(|v| v.as_str()).unwrap_or("");
    let result_json = fields
        .get("result")
        .map(|r| serde_json::to_string(r).unwrap_or_default());
    let error = fields.get("error").and_then(|v| v.as_str());
    let retry_count = fields.get("retryCount").and_then(|v| v.as_i64());
    let n = match (result_json, error, retry_count) {
        (Some(r), None, _) => state.db.execute_tasks(
            "UPDATE moderation_tasks SET status = ?3, result = ?4, claimToken = NULL, updatedAt = ?5 WHERE _id = ?1 AND status = 'processing' AND claimToken = ?2",
            rusqlite::params![task_id, claim_token, status, r, iso_now()],
        ),
        (None, Some(e), Some(rc)) => state.db.execute_tasks(
            "UPDATE moderation_tasks SET status = ?3, retryCount = ?6, error = ?4, claimToken = NULL, updatedAt = ?5 WHERE _id = ?1 AND status = 'processing' AND claimToken = ?2",
            rusqlite::params![task_id, claim_token, status, e, iso_now(), rc],
        ),
        (None, Some(e), None) => state.db.execute_tasks(
            "UPDATE moderation_tasks SET status = ?3, error = ?4, claimToken = NULL, updatedAt = ?5 WHERE _id = ?1 AND status = 'processing' AND claimToken = ?2",
            rusqlite::params![task_id, claim_token, status, e, iso_now()],
        ),
        _ => 0,
    };
    n > 0
}

/// retryFailedTasks（每小时调度 + /api/settings/recover retry 联动）。
pub fn retry_failed_tasks(state: &Arc<AppState>) -> i64 {
    let n = state.db.execute_tasks(
        "UPDATE moderation_tasks SET status = 'pending', claimToken = NULL, error = NULL, updatedAt = ?1 WHERE status = 'failed' AND retryCount < ?2",
        rusqlite::params![iso_now(), MAX_RETRY_COUNT],
    );
    crate::log_info!("[ModerationQueue] 重置 {} 个失败任务", n);
    if n > 0 {
        start_processor(state);
    }
    n
}

// ============ 检测器（moderation.js 对等）============

/// moderateImage：fail-close，永不抛错。
pub async fn moderate_image(
    state: &AppState,
    image_id: &str,
    filename: &str,
    content_safety: &Value,
) -> Value {
    if !content_safety
        .get("enabled")
        .map(|v| v == &Value::Bool(true))
        .unwrap_or(false)
    {
        return json!({ "success": true, "skipped": true, "reason": "内容安全检测未启用" });
    }
    let provider_key = content_safety
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or("nsfwdet")
        .to_string();
    let provider_config = content_safety
        .get("providers")
        .and_then(|p| p.get(&provider_key))
        .cloned()
        .unwrap_or_else(|| {
            policy::default_content_safety_config()["providers"][&provider_key].clone()
        });

    if provider_config.is_null() {
        return json!({ "success": false, "error": format!("检测服务 {} 配置不存在", provider_key) });
    }
    if provider_key != "nsfwdet" && provider_key != "nsfw_detector" {
        return json!({ "success": false, "error": format!("不支持的检测服务: {}", provider_key) });
    }

    let file_path = state.config.uploads_dir().join(filename);
    let image_buffer = match tokio::fs::read(&file_path).await {
        Ok(b) => b,
        Err(_) => return json!({ "success": false, "error": "图片文件不存在" }),
    };

    let result = match provider_key.as_str() {
        "nsfwdet" => detect_nsfwdet(state, &image_buffer, filename, &provider_config).await,
        "nsfw_detector" => {
            detect_nsfw_detector(state, &image_buffer, filename, &provider_config).await
        }
        _ => {
            return json!({ "success": false, "error": format!("不支持的检测服务: {}", provider_key) })
        }
    };

    match result {
        Ok(mut v) => {
            v["provider"] = json!(provider_key);
            v["imageId"] = json!(image_id);
            v
        }
        Err(e) => {
            json!({ "success": false, "error": e, "provider": provider_key, "imageId": image_id })
        }
    }
}

/// nsfwdet 适配器：POST https://nsfwdet.com/api/v1/detect-nsfw，multipart 字段 image，X-API-Key 头。
async fn detect_nsfwdet(
    state: &AppState,
    buffer: &[u8],
    filename: &str,
    config: &Value,
) -> Result<Value, String> {
    let api_url = config
        .get("apiUrl")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("https://nsfwdet.com/api/v1/detect-nsfw")
        .to_string();
    let api_key = config
        .get("apiKey")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| state.config.nsfwdet_api_key.clone())
        .unwrap_or_default();

    let boundary = format!("----oneimgboundary{}", uuid_v4().replace('-', ""));
    let mime = crate::formats::mime_by_extension(&crate::formats::get_extension(filename));
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{}\r\n", boundary).as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"image\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
            filename, mime
        )
        .as_bytes(),
    );
    body.extend_from_slice(buffer);
    body.extend_from_slice(format!("\r\n--{}--\r\n", boundary).as_bytes());

    let mut headers = vec![(
        "Content-Type".to_string(),
        format!("multipart/form-data; boundary={}", boundary),
    )];
    if !api_key.is_empty() {
        headers.push(("X-API-Key".to_string(), api_key));
    }

    let response = crate::netguard::pinned_fetch(
        &api_url,
        "POST",
        headers,
        Some(body),
        30_000,
        10 * 1024 * 1024,
    )
    .await
    .map_err(|e| format!("检测请求失败: {}", e.message))?;
    if response.status < 200 || response.status >= 300 {
        return Err(format!("API请求失败: HTTP {}", response.status));
    }
    let parsed: Value =
        serde_json::from_slice(&response.body).map_err(|_| "API响应不是有效 JSON".to_string())?;
    if parsed.get("code").and_then(|c| c.as_i64()) != Some(0) {
        return Err(format!(
            "API返回错误: code={}",
            parsed
                .get("code")
                .map(|c| c.to_string())
                .unwrap_or_default()
        ));
    }
    let nsfw_score = parsed["result"]["nsfw"].as_f64().unwrap_or(0.0);
    let threshold = config
        .get("threshold")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.5);
    Ok(json!({
        "success": true,
        "isNsfw": nsfw_score >= threshold,
        "score": nsfw_score,
        "threshold": threshold,
        "rawResult": parsed,
    }))
}

/// nsfw_detector 适配器：须 apiUrl；multipart 字段 file；Authorization: Bearer；status==='success'。
async fn detect_nsfw_detector(
    state: &AppState,
    buffer: &[u8],
    filename: &str,
    config: &Value,
) -> Result<Value, String> {
    let api_url = config
        .get("apiUrl")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();
    let api_key = config
        .get("apiKey")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| state.config.nsfw_detector_api_key.clone())
        .unwrap_or_default();

    if api_url.is_empty() {
        return Err("nsfw_detector 服务 API 地址未配置，请在设置中配置".to_string());
    }

    let boundary = format!("----oneimgboundary{}", uuid_v4().replace('-', ""));
    let mime = crate::formats::mime_by_extension(&crate::formats::get_extension(filename));
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{}\r\n", boundary).as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
            filename, mime
        )
        .as_bytes(),
    );
    body.extend_from_slice(buffer);
    body.extend_from_slice(format!("\r\n--{}--\r\n", boundary).as_bytes());

    let mut headers = vec![
        (
            "Content-Type".to_string(),
            format!("multipart/form-data; boundary={}", boundary),
        ),
        (
            "Accept".to_string(),
            "application/json, text/plain, */*".to_string(),
        ),
    ];
    if !api_key.is_empty() {
        headers.push(("Authorization".to_string(), format!("Bearer {}", api_key)));
    }

    let response = crate::netguard::pinned_fetch(
        &api_url,
        "POST",
        headers,
        Some(body),
        30_000,
        10 * 1024 * 1024,
    )
    .await
    .map_err(|e| format!("检测请求失败: {}", e.message))?;
    if response.status < 200 || response.status >= 300 {
        return Err(format!("API请求失败: HTTP {}", response.status));
    }
    let parsed: Value =
        serde_json::from_slice(&response.body).map_err(|_| "API响应不是有效 JSON".to_string())?;
    if parsed.get("status").and_then(|v| v.as_str()) != Some("success") {
        return Err(format!(
            "API返回错误状态: {}",
            parsed
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .chars()
                .take(64)
                .collect::<String>()
        ));
    }
    let nsfw_score = parsed["result"]["nsfw"].as_f64().unwrap_or(0.0);
    let threshold = match config.get("threshold") {
        Some(Value::Null) | None => 0.8,
        Some(t) => t.as_f64().unwrap_or(0.8),
    };
    Ok(json!({
        "success": true,
        "isNsfw": nsfw_score >= threshold,
        "score": nsfw_score,
        "threshold": threshold,
        "rawResult": parsed,
    }))
}
