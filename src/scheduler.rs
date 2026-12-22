//! 定时任务（server/plugins/scheduler.js 对等）：
//! 每日维护（回收站>30d 物理删除 / 已完结审核任务>7d / 孤儿预览缓存 / VACUUM）、
//! 每小时重试失败审核任务、启动 60s 逾期维护检查（lastMaintenanceAt 持久化）。

use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::state::AppState;
use crate::utils::{iso_from_millis, iso_now, iso_to_millis};

const RETRY_FAILED_TASKS_INTERVAL_MS: u64 = 60 * 60 * 1000; // 1 小时
const DAILY_MAINTENANCE_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000; // 1 天
const RECYCLE_BIN_RETENTION_DAYS: i64 = 30;
const MODERATION_TASK_RETENTION_DAYS: i64 = 7;

static IS_MAINTENANCE_RUNNING: AtomicBool = AtomicBool::new(false);

/// Nitro 插件对等入口：审核处理器 + 两个定时器 + 启动 60s 逾期检查。
pub fn start(state: &Arc<AppState>) {
    crate::moderation::ensure_started_at_boot(state);
    crate::log_info!("[Scheduler] 内容审核任务处理器已启动");

    let st = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(RETRY_FAILED_TASKS_INTERVAL_MS)).await;
            retry_failed_moderation_tasks(&st);
        }
    });
    crate::log_info!("[Scheduler] 失败审核任务重试定时器已启动（每小时执行一次）");

    let st = state.clone();
    tokio::spawn(async move {
        // 启动 60s 检查一次逾期维护（持久化 lastMaintenanceAt，避免频繁重启永久延后清理）
        tokio::time::sleep(Duration::from_secs(60)).await;
        let st_bg = st.clone();
        let _ = tokio::task::spawn_blocking(move || check_overdue_maintenance(&st_bg)).await;
    });

    let st = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(DAILY_MAINTENANCE_INTERVAL_MS as u64)).await;
            let st_bg = st.clone();
            let _ = tokio::task::spawn_blocking(move || daily_maintenance(&st_bg)).await;
        }
    });
    crate::log_info!(
        "[Scheduler] 每日维护已启动（回收站保留{}天/审核任务保留{}天）",
        RECYCLE_BIN_RETENTION_DAYS,
        MODERATION_TASK_RETENTION_DAYS
    );
}

/// 每日维护主体（isMaintenanceRunning RAII 防重入，panic 安全）。
pub fn daily_maintenance(state: &Arc<AppState>) {
    if IS_MAINTENANCE_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    struct MaintenanceGuard;
    impl Drop for MaintenanceGuard {
        fn drop(&mut self) {
            IS_MAINTENANCE_RUNNING.store(false, Ordering::SeqCst);
        }
    }
    let _guard = MaintenanceGuard;
    if let Err(e) = run_daily_maintenance(state) {
        crate::log_error!("[Scheduler] 每日维护出错: {}", e);
    }
}

fn run_daily_maintenance(state: &Arc<AppState>) -> Result<(), String> {
    // 回收站：软删除超过 30 天 → 物理删除（文件 + 记录）
    let media_cutoff = iso_from_millis(
        crate::state::js_now() as i64 - RECYCLE_BIN_RETENTION_DAYS * 24 * 60 * 60 * 1000,
    );
    let expired = state.db.find_soft_deleted_expired(&media_cutoff);
    let mut removed = 0i64;
    for image in &expired {
        let deleted_at = image.deleted_at.clone().unwrap_or_default();
        match crate::media_service::remove_media_version(
            state,
            image,
            true,
            Some(&deleted_at),
            false,
        ) {
            Ok(true) => removed += 1,
            Ok(false) => {}
            Err(err) => {
                crate::log_error!("[Scheduler] 回收站清理失败 {}: {}", image.uuid, err.message);
            }
        }
    }
    if removed > 0 {
        crate::log_info!(
            "[Scheduler] 回收站已清理 {} 个超过 {} 天的媒体",
            removed,
            RECYCLE_BIN_RETENTION_DAYS
        );
    }

    // 已完结（completed/error）审核任务超过 7 天 → 删除记录
    let task_cutoff = iso_from_millis(
        crate::state::js_now() as i64 - MODERATION_TASK_RETENTION_DAYS * 24 * 60 * 60 * 1000,
    );
    let removed_tasks = state.db.execute_tasks(
        "DELETE FROM moderation_tasks WHERE status IN ('completed','error') AND updatedAt < ?1",
        rusqlite::params![task_cutoff],
    );
    if removed_tasks > 0 {
        crate::log_info!("[Scheduler] 已清理 {} 条过期审核任务记录", removed_tasks);
    }

    // cache/ 孤儿预览与过期临时文件 + uploads/ 超 1 小时残留暂存文件
    let removed_cache = cleanup_orphan_preview_cache(state);
    if removed_cache > 0 {
        crate::log_info!(
            "[Scheduler] 已清理 {} 个孤儿或过期预览缓存文件",
            removed_cache
        );
    }
    let removed_staging =
        crate::imageproc::cleanup_upload_staging(&state.config.uploads_dir(), 60 * 60 * 1000);
    if removed_staging > 0 {
        crate::log_info!(
            "[Scheduler] 已清理 {} 个过期未发布上传暂存文件",
            removed_staging
        );
    }

    // compactAllDatabases 对等：按空闲页比例决定是否 VACUUM + ANALYZE + optimize + checkpoint
    state.db.maintain_databases()?;

    // 仅维护与数据库整理成功后才持久化 lastMaintenanceAt
    state
        .db
        .upsert_setting(
            "maintenanceState",
            &json!({ "lastMaintenanceAt": iso_now() }),
        )
        .map_err(|e| format!("持久化维护时间失败: {}", e))?;
    Ok(())
}

/// cleanupOrphanPreviewCache（media.js 对等）：
/// *.tmp 超 1 小时 → 删除；*.preview.png 对应原图已不存在 → 删除。
pub fn cleanup_orphan_preview_cache(state: &AppState) -> i64 {
    let cache_dir = state.config.cache_dir();
    let uploads_dir = state.config.uploads_dir();
    let entries = match std::fs::read_dir(&cache_dir) {
        Ok(it) => it,
        Err(_) => return 0,
    };
    let now_ms = crate::state::js_now() as i64;
    let mut removed = 0i64;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let full_path = entry.path();
        if name.ends_with(".tmp") {
            if let Ok(meta) = std::fs::metadata(&full_path) {
                let mtime_ms = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                if now_ms.saturating_sub(mtime_ms) > 60 * 60 * 1000
                    && std::fs::remove_file(&full_path).is_ok()
                {
                    removed += 1;
                }
            }
            continue;
        }
        if let Some(source_name) = name.strip_suffix(".preview.png") {
            if (source_name.is_empty() || !uploads_dir.join(source_name).exists())
                && std::fs::remove_file(&full_path).is_ok()
            {
                removed += 1;
            }
        }
    }
    removed
}

/// 启动 60s 逾期检查：lastMaintenanceAt 缺失或 ≥24h → 立即维护。
fn check_overdue_maintenance(state: &Arc<AppState>) {
    let last = state.db.get_setting("maintenanceState").and_then(|v| {
        v.get("lastMaintenanceAt")
            .and_then(|t| t.as_str())
            .map(|s| s.to_string())
    });
    let last_ms = last.as_deref().and_then(iso_to_millis).unwrap_or(0);
    if last_ms == 0 || crate::state::js_now() as i64 - last_ms >= DAILY_MAINTENANCE_INTERVAL_MS {
        daily_maintenance(state);
    }
}

/// 每小时：重试失败的审核任务。
fn retry_failed_moderation_tasks(state: &Arc<AppState>) {
    let failed_count = state.db.count_tasks_by_status("failed");
    if failed_count == 0 {
        crate::log_info!("[Scheduler] 没有需要重试的失败审核任务");
        return;
    }
    crate::log_info!(
        "[Scheduler] 发现 {} 个失败的审核任务，开始重试...",
        failed_count
    );
    let result = crate::moderation::retry_failed_tasks(state);
    crate::log_info!("[Scheduler] 已重置 {} 个失败的审核任务", result);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Media, ModerationTask};

    fn test_state() -> (tempfile::TempDir, Arc<AppState>) {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Db::open(dir.path());
        let mut config = crate::config::Config::from_env();
        config.data_root = dir.path().to_path_buf();
        config.trust_proxy = false;
        std::fs::create_dir_all(config.uploads_dir()).unwrap();
        std::fs::create_dir_all(config.cache_dir()).unwrap();
        (dir, Arc::new(AppState::new(config, db)))
    }

    fn sample_media(id: &str, filename: &str, deleted_days_ago: i64) -> Media {
        let cutoff_ms = crate::state::js_now() as i64 - deleted_days_ago * 24 * 60 * 60 * 1000;
        Media {
            id: id.into(),
            uuid: crate::utils::uuid_v4(),
            original_name: "a.png".into(),
            filename: filename.into(),
            format: "png".into(),
            mime_type: "image/png".into(),
            media_type: "image".into(),
            size: 70,
            width: 1,
            height: 1,
            duration: 0.0,
            poster: String::new(),
            cover_url: String::new(),
            is_webp: false,
            is_deleted: true,
            is_nsfw: false,
            visibility: "private".into(),
            owner_id: None,
            owner_name: "admin".into(),
            owner_role: "admin".into(),
            uploaded_by: "admin".into(),
            uploaded_by_type: "image".into(),
            api_key_id: None,
            source_url: String::new(),
            ip: "127.0.0.1".into(),
            uploaded_at: iso_from_millis(cutoff_ms),
            updated_at: iso_from_millis(cutoff_ms),
            moderation_status: "approved".into(),
            moderation_result: None,
            moderation_error: None,
            moderation_checked: true,
            moderation_version: 1,
            deleted_at: Some(iso_from_millis(cutoff_ms)),
            deleted_by: None,
            unmarked_at: None,
            unmarked_by: None,
        }
    }

    #[test]
    fn test_orphan_preview_cache_cleanup() {
        let (_dir, state) = test_state();
        let cache = state.config.cache_dir();
        let uploads = state.config.uploads_dir();
        std::fs::write(uploads.join("src.png"), b"png").unwrap();
        std::fs::write(cache.join("src.png.preview.png"), b"preview").unwrap(); // 原图在 → 保留
        std::fs::write(cache.join("gone.png.preview.png"), b"preview").unwrap(); // 原图不在 → 删
        std::fs::write(cache.join("fresh.tmp"), b"tmp").unwrap(); // 1h 内 → 保留
        std::fs::write(cache.join("other.bin"), b"x").unwrap(); // 无关文件不动
        let removed = cleanup_orphan_preview_cache(&state);
        assert_eq!(removed, 1, "仅孤儿 preview 被删");
        assert!(cache.join("src.png.preview.png").exists());
        assert!(!cache.join("gone.png.preview.png").exists());
        assert!(cache.join("fresh.tmp").exists());
        assert!(cache.join("other.bin").exists());
    }

    #[test]
    fn test_daily_maintenance_recycle_bin_and_tasks() {
        let (_dir, state) = test_state();
        let uploads = state.config.uploads_dir();

        // 软删除 31 天前（应清理）与 1 天前（应保留）
        let old = sample_media("m-old", "old.png", 31);
        let recent = sample_media("m-recent", "recent.png", 1);
        std::fs::write(uploads.join("old.png"), b"png-old").unwrap();
        std::fs::write(uploads.join("recent.png"), b"png-recent").unwrap();
        for m in [&old, &recent] {
            state.db.insert_media(m).unwrap();
            // 软删除经 UPDATE 落 deletedAt（与 soft_delete_media 流程一致）
            state.db.execute_media(
                "UPDATE media SET isDeleted = 1, deletedAt = ?2 WHERE _id = ?1",
                rusqlite::params![m.id, m.deleted_at.clone().unwrap_or_default()],
            );
        }

        // 审核任务：8 天前 completed（删）/ 2 天前 error（留）
        let old_cutoff = iso_from_millis(crate::state::js_now() as i64 - 8 * 24 * 60 * 60 * 1000);
        let recent_cutoff =
            iso_from_millis(crate::state::js_now() as i64 - 2 * 24 * 60 * 60 * 1000);
        for (id, days_marker) in [("t-old", &old_cutoff), ("t-recent", &recent_cutoff)] {
            let task = ModerationTask {
                id: id.into(),
                image_id: "img".into(),
                image_uuid: crate::utils::uuid_v4(),
                filename: "a.png".into(),
                version: Some(1),
                status: "completed".into(),
                claim_token: None,
                retry_count: 0,
                result: None,
                error: None,
                created_at: days_marker.clone(),
                updated_at: days_marker.clone(),
            };
            state.db.insert_task(&task).unwrap();
        }

        daily_maintenance(&state);

        // 过期媒体物理删除（文件 + 记录），近期保留
        assert!(!uploads.join("old.png").exists(), "过期媒体文件被物理删除");
        assert!(uploads.join("recent.png").exists());
        assert!(state
            .db
            .query_media(
                "SELECT * FROM media WHERE _id = ?1",
                rusqlite::params!["m-old"]
            )
            .is_empty());
        assert_eq!(
            state
                .db
                .query_media(
                    "SELECT * FROM media WHERE _id = ?1",
                    rusqlite::params!["m-recent"]
                )
                .len(),
            1
        );

        // 任务清理
        assert_eq!(
            state
                .db
                .query_tasks(
                    "SELECT * FROM moderation_tasks WHERE _id = ?1",
                    rusqlite::params!["t-old"]
                )
                .len(),
            0
        );
        assert_eq!(
            state
                .db
                .query_tasks(
                    "SELECT * FROM moderation_tasks WHERE _id = ?1",
                    rusqlite::params!["t-recent"]
                )
                .len(),
            1
        );

        // lastMaintenanceAt 持久化
        let st = state.db.get_setting("maintenanceState").unwrap();
        assert!(st.get("lastMaintenanceAt").is_some());
    }
}
