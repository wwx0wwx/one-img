//! 管理子命令：
//! - `oneimg-rs reset-password <username>`
//! - `oneimg-rs check-data [dir] [--strict]`
//! - `oneimg-rs snapshot-db <src-db-dir> <dst-db-dir>`（SQLite Online Backup API 导出 + quick_check）

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

const DB_FILES: [&str; 6] = [
    "users.db",
    "media.db",
    "apikeys.db",
    "settings.db",
    "moderation_tasks.db",
    "ip_blacklist.db",
];

fn data_root_from_env() -> std::path::PathBuf {
    match std::env::var("ONEIMG_DATA_DIR") {
        Ok(v) if !v.trim().is_empty() => std::path::PathBuf::from(v),
        _ => {
            if std::env::var("NODE_ENV").unwrap_or_default() == "production" {
                std::path::PathBuf::from("/app")
            } else {
                std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
            }
        }
    }
}

/// 解析单行密码（reset-password.mjs：stdin 读取、8–128、不含换行）。
fn read_stdin_password() -> Result<String, String> {
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| format!("读取标准输入失败: {}", e))?;
    let password = buf.trim_end_matches(['\r', '\n']).to_string();
    let len = password.chars().count();
    if !(8..=128).contains(&len) || password.contains('\r') || password.contains('\n') {
        return Err("请提供用户名和 8-128 位单行密码".to_string());
    }
    Ok(password)
}

fn open_existing_db(path: &Path) -> Result<Connection, String> {
    if !path.is_file() {
        return Err(format!("数据库文件不存在: {}", path.display()));
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)
        .map_err(|e| format!("打开数据库失败 ({}): {}", path.display(), e))?;
    let _ = conn.pragma_update(None, "busy_timeout", 5000);
    Ok(conn)
}

fn verify_quick_check(conn: &Connection, label: &str) -> Result<(), String> {
    let mut stmt = conn
        .prepare("PRAGMA quick_check")
        .map_err(|e| format!("{} PRAGMA quick_check 准备失败: {}", label, e))?;
    let rows: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| format!("{} PRAGMA quick_check 执行失败: {}", label, e))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("{} PRAGMA quick_check 读取失败: {}", label, e))?;
    if rows.len() != 1 || rows[0] != "ok" {
        return Err(format!("{} 完整性检查失败: {:?}", label, rows));
    }
    Ok(())
}

/// 流式计算文件 SHA-256（固定 64 KiB 缓冲，大视频不占内存）。
fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(path)
        .map_err(|e| format!("打开文件计算摘要失败 ({}): {}", path.display(), e))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("读取文件计算摘要失败 ({}): {}", path.display(), e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

struct TempDirGuard {
    path: PathBuf,
    active: bool,
}

impl TempDirGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }
    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

/// snapshot-db：使用 SQLite Online Backup API 将 6 个数据库（含 WAL 中全部已提交记录）
/// 原子导出为自包含单文件库。全部 6 库均在临时暂存目录完成导出与 `PRAGMA quick_check`
/// 后才整体替换目标目录；任一步失败均不会修改已有目标目录中的任何旧文件。
pub fn snapshot_db(args: &[String]) -> i32 {
    if args.len() != 2 {
        eprintln!("用法: oneimg-rs snapshot-db <源db目录> <目标db目录>");
        return 2;
    }
    let src_dir = Path::new(&args[0]);
    let dst_dir = Path::new(&args[1]);
    let run = || -> Result<(), String> {
        if !src_dir.is_dir() {
            return Err(format!("源数据库目录不存在: {}", src_dir.display()));
        }
        if dst_dir.exists() {
            if !dst_dir.is_dir() {
                return Err(format!("目标路径不是目录: {}", dst_dir.display()));
            }
            // 保护已有目录：若包含非 OneImg 数据库文件则拒绝覆盖，防止误操作
            for entry in std::fs::read_dir(dst_dir)
                .map_err(|e| format!("读取目标目录失败 ({}): {}", dst_dir.display(), e))?
            {
                let entry = entry.map_err(|e| e.to_string())?;
                let fname = entry.file_name().to_string_lossy().to_string();
                let allowed = DB_FILES.iter().any(|db| {
                    fname == *db || fname == format!("{}-wal", db) || fname == format!("{}-shm", db)
                });
                if !allowed {
                    return Err(format!(
                        "目标目录包含非数据库文件 ({})，请指定新的空目录",
                        fname
                    ));
                }
            }
        }

        let abs_dst = if dst_dir.is_absolute() {
            dst_dir.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|e| format!("获取当前目录失败: {}", e))?
                .join(dst_dir)
        };
        let parent = abs_dst
            .parent()
            .ok_or_else(|| format!("无法确定目标目录的父目录: {}", abs_dst.display()))?;
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建目标父目录失败 ({}): {}", parent.display(), e))?;

        let stage_dir = parent.join(format!(".snapshot-db-stage-{}", crate::utils::uuid_v4()));
        std::fs::create_dir(&stage_dir)
            .map_err(|e| format!("创建导出暂存目录失败 ({}): {}", stage_dir.display(), e))?;
        let mut stage_guard = TempDirGuard::new(stage_dir.clone());

        for name in DB_FILES {
            let src_path = src_dir.join(name);
            let staged_path = stage_dir.join(name);
            let src_conn = open_existing_db(&src_path)?;
            verify_quick_check(&src_conn, &format!("源库 {}", name))?;

            let mut dst_conn = Connection::open(&staged_path)
                .map_err(|e| format!("创建导出库失败 ({}): {}", staged_path.display(), e))?;
            {
                let backup = rusqlite::backup::Backup::new(&src_conn, &mut dst_conn)
                    .map_err(|e| format!("初始化备份失败 ({}): {}", name, e))?;
                backup
                    .run_to_completion(128, Duration::from_millis(5), None)
                    .map_err(|e| format!("导出数据库失败 ({}): {}", name, e))?;
            }
            // 确保导出库为单文件 DELETE 模式（不遗留 -wal/-shm）
            let mode: String = dst_conn
                .query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))
                .map_err(|e| format!("切换导出库日志模式失败 ({}): {}", name, e))?;
            if !mode.eq_ignore_ascii_case("delete") {
                return Err(format!("导出库日志模式异常 ({}): {}", name, mode));
            }
            verify_quick_check(&dst_conn, &format!("导出库 {}", name))?;
            drop(dst_conn);
            drop(src_conn);

            for suffix in ["-wal", "-shm"] {
                let extra = stage_dir.join(format!("{}{}", name, suffix));
                if extra.exists() {
                    return Err(format!("导出库存在意外附属文件: {}", extra.display()));
                }
            }
        }

        // 全部 6 库导出并校验通过后，再原子替换目标目录
        if !abs_dst.exists() {
            std::fs::rename(&stage_dir, &abs_dst)
                .map_err(|e| format!("提交导出目录失败 ({}): {}", abs_dst.display(), e))?;
            stage_guard.disarm();
        } else {
            let old_backup = parent.join(format!(".snapshot-db-old-{}", crate::utils::uuid_v4()));
            std::fs::rename(&abs_dst, &old_backup)
                .map_err(|e| format!("替换原有目标目录失败 ({}): {}", abs_dst.display(), e))?;
            if let Err(e) = std::fs::rename(&stage_dir, &abs_dst) {
                let _ = std::fs::rename(&old_backup, &abs_dst);
                return Err(format!("提交新导出目录失败 ({}): {}", abs_dst.display(), e));
            }
            stage_guard.disarm();
            let _ = std::fs::remove_dir_all(&old_backup);
        }
        Ok(())
    };
    match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{}", e);
            1
        }
    }
}

/// backfill-sha256：为历史未记录 SHA-256 的媒体补建内容摘要基线（仅补齐缺失条目，绝不覆盖已有摘要）。
pub fn backfill_sha256(args: &[String]) -> i32 {
    let root = match args {
        [] => data_root_from_env(),
        [dir] if !dir.starts_with('-') => PathBuf::from(dir),
        _ => {
            eprintln!("用法: oneimg-rs backfill-sha256 [数据目录]");
            return 2;
        }
    };
    let db_path = root.join("db").join("media.db");
    let uploads_dir = root.join("uploads");
    let run = || -> Result<(), String> {
        let mut conn = open_existing_db(&db_path)?;
        verify_quick_check(&conn, "media.db")?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS media_checksums (
                mediaId TEXT PRIMARY KEY,
                sha256 TEXT NOT NULL,
                size INTEGER NOT NULL,
                createdAt TEXT NOT NULL
            )",
            [],
        )
        .map_err(|e| format!("初始化 media_checksums 表失败: {}", e))?;

        let existing: HashSet<String> = {
            let mut stmt = conn
                .prepare("SELECT mediaId FROM media_checksums")
                .map_err(|e| format!("读取 media_checksums 失败: {}", e))?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| format!("查询 media_checksums 失败: {}", e))?
                .collect::<Result<HashSet<_>, _>>()
                .map_err(|e| format!("media_checksums 行损坏: {}", e))?;
            rows
        };

        let items: Vec<crate::models::Media> = {
            let mut stmt = conn
                .prepare("SELECT * FROM media")
                .map_err(|e| format!("查询 media 表失败: {}", e))?;
            let rows = stmt
                .query_map([], crate::db::Db::row_to_media)
                .map_err(|e| format!("读取 media 表失败: {}", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("media 行数据损坏: {}", e))?;
            rows
        };

        let mut added = 0usize;
        let mut skipped = 0usize;
        let mut missing = 0usize;
        let tx = conn
            .transaction()
            .map_err(|e| format!("开启事务失败: {}", e))?;
        for m in &items {
            if existing.contains(&m.id) {
                skipped += 1;
                continue;
            }
            let fpath = uploads_dir.join(&m.filename);
            let Ok(meta) = std::fs::metadata(&fpath) else {
                missing += 1;
                eprintln!(
                    "[backfill-sha256] 缺失文件，跳过: {} ({})",
                    m.filename, m.id
                );
                continue;
            };
            if meta.len() != u64::try_from(m.size).unwrap_or(u64::MAX) {
                missing += 1;
                eprintln!(
                    "[backfill-sha256] 文件大小与数据库不一致，跳过: {} (db={}, disk={})",
                    m.filename,
                    m.size,
                    meta.len()
                );
                continue;
            }
            let digest = sha256_file_hex(&fpath)?;
            tx.execute(
                "INSERT OR IGNORE INTO media_checksums (mediaId, sha256, size, createdAt) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![m.id, digest, m.size, m.uploaded_at],
            )
            .map_err(|e| format!("写入摘要失败 ({}): {}", m.id, e))?;
            added += 1;
        }
        tx.commit().map_err(|e| format!("提交事务失败: {}", e))?;
        let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        println!(
            "SHA-256 基线补建完成: added={}, skipped={}, missing={}",
            added, skipped, missing
        );
        if missing > 0 {
            return Err(format!("有 {} 个媒体文件缺失或尺寸不符", missing));
        }
        Ok(())
    };
    match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{}", e);
            1
        }
    }
}

/// reset-password：bcrypt-10 重置、tokenVersion+1、requirePasswordChange、保留属主/权限。
pub fn reset_password(username: Option<&str>) -> i32 {
    let Some(username) = username.filter(|s| !s.is_empty()) else {
        eprintln!("用法: oneimg-rs reset-password <username>（密码从标准输入读取，8-128 位单行）");
        return 1;
    };
    let run = || -> Result<(), String> {
        let password = read_stdin_password()?;
        let db_path = data_root_from_env().join("db").join("users.db");
        if !db_path.is_file() {
            return Err(format!("数据库文件不存在: {}", db_path.display()));
        }

        // 停机后以服务用户运行；root 运行时完成后恢复属主（对齐 reset-password.mjs）
        let (uid, gid, mode) = file_owner_and_mode(&db_path);
        let is_root = unsafe { libc::getuid() == 0 };
        if !is_root && uid != 0 && (unsafe { libc::getuid() }) != uid {
            return Err(format!(
                "当前运行 UID ({}) 与数据库属主 UID ({}) 不一致，请使用服务账号运行",
                unsafe { libc::getuid() },
                uid
            ));
        }
        if is_root && uid != 0 {
            eprintln!(
                "[reset-password] 警告：当前以 root 运行，完成后将自动恢复属主 ({uid}:{gid})；更推荐使用 sudo -u 对应服务账号运行"
            );
        }

        let conn = open_existing_db(&db_path)?;
        let user: Option<(String, i64)> = conn
            .query_row(
                "SELECT _id, tokenVersion FROM users WHERE username = ?1",
                rusqlite::params![username],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((user_id, token_version)) = user else {
            return Err("未找到该用户".to_string());
        };
        let hash = bcrypt::hash(&password, 10).map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE users SET password = ?2, tokenVersion = ?3, requirePasswordChange = 1, updatedAt = ?4 WHERE _id = ?1",
            rusqlite::params![user_id, hash, token_version.max(1) + 1, crate::utils::iso_now()],
        )
        .map_err(|e| e.to_string())?;
        let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        });
        drop(conn);

        restore_owner_and_mode(&db_path, uid, gid, mode);
        for suffix in ["-wal", "-shm"] {
            let side = db_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(format!("users.db{}", suffix));
            if side.exists() {
                restore_owner_and_mode(&side, uid, gid, mode);
            }
        }
        println!("已重置该用户密码，原有归属保持不变");
        Ok(())
    };
    match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{}", e);
            1
        }
    }
}

#[cfg(unix)]
fn file_owner_and_mode(path: &Path) -> (u32, u32, u32) {
    use std::os::unix::fs::MetadataExt;
    match std::fs::metadata(path) {
        Ok(meta) => (meta.uid(), meta.gid(), meta.mode() & 0o777),
        Err(_) => (0, 0, 0o600),
    }
}

#[cfg(unix)]
fn restore_owner_and_mode(path: &Path, uid: u32, gid: u32, mode: u32) {
    use std::os::unix::ffi::OsStrExt;
    let cpath = std::ffi::CString::new(path.as_os_str().as_bytes().to_vec()).unwrap_or_default();
    unsafe {
        if libc::getuid() == 0 && uid != 0 {
            libc::chown(cpath.as_ptr(), uid, gid);
        }
        libc::chmod(cpath.as_ptr(), mode);
    }
}

/// check-data：离线一致性检查（check-data.mjs 对等 + 6 库 quick_check + 严格行反序列化）。
/// 摘要打印 users/media/keys/orphanTasks/missing/detached/noTask/extraFiles；
/// 任何库损坏、行解析异常、missing → exit 1；--strict 下 detached/noTask 也算失败。
pub fn check_data(args: &[String]) -> i32 {
    let mut root: Option<std::path::PathBuf> = None;
    let mut strict = false;
    for arg in args {
        match arg.as_str() {
            "--strict" => strict = true,
            other if !other.starts_with('-') && root.is_none() => {
                root = Some(std::path::PathBuf::from(other));
            }
            _ => {
                eprintln!("用法: oneimg-rs check-data [目录] [--strict]");
                return 2;
            }
        }
    }
    let root = root.unwrap_or_else(data_root_from_env);
    let db_dir = root.join("db");
    let uploads_dir = root.join("uploads");

    let run = || -> Result<(), String> {
        for name in DB_FILES {
            let path = db_dir.join(name);
            if !path.is_file() {
                return Err(format!("数据库文件不存在: {}", path.display()));
            }
        }
        if !uploads_dir.is_dir() {
            return Err(format!("uploads 目录不存在: {}", uploads_dir.display()));
        }

        let users = open_existing_db(&db_dir.join("users.db"))?;
        let media = open_existing_db(&db_dir.join("media.db"))?;
        let keys = open_existing_db(&db_dir.join("apikeys.db"))?;
        let settings = open_existing_db(&db_dir.join("settings.db"))?;
        let tasks = open_existing_db(&db_dir.join("moderation_tasks.db"))?;
        let blacklist = open_existing_db(&db_dir.join("ip_blacklist.db"))?;

        // 1. 全部 6 个数据库逐一执行 PRAGMA quick_check
        verify_quick_check(&users, "users.db")?;
        verify_quick_check(&media, "media.db")?;
        verify_quick_check(&keys, "apikeys.db")?;
        verify_quick_check(&settings, "settings.db")?;
        verify_quick_check(&tasks, "moderation_tasks.db")?;
        verify_quick_check(&blacklist, "ip_blacklist.db")?;

        // 2. 全表严格读行校验：直接复用运行时行解析器（覆盖全部列，零字段漂移）
        let user_rows: Vec<crate::models::User> = {
            let mut stmt = users
                .prepare("SELECT * FROM users")
                .map_err(|e| format!("users 表查询失败: {}", e))?;
            let rows = stmt
                .query_map([], crate::db::Db::row_to_user)
                .map_err(|e| format!("users 表读取失败: {}", e))?
                .enumerate()
                .map(|(idx, r)| r.map_err(|e| format!("users 第 {} 行数据损坏: {}", idx + 1, e)))
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        let admin_count = user_rows.iter().filter(|u| u.role == "admin").count();

        let setting_rows: Vec<(String, String)> = {
            let mut stmt = settings
                .prepare("SELECT _id, key, value, createdAt, updatedAt FROM settings")
                .map_err(|e| format!("settings 表查询失败: {}", e))?;
            let rows = stmt
                .query_map([], |r| {
                    let _id: String = r.get(0)?;
                    let key: String = r.get(1)?;
                    let val: String = r.get(2)?;
                    let _created: String = r.get(3)?;
                    let _updated: String = r.get(4)?;
                    Ok((key, val))
                })
                .map_err(|e| format!("settings 表读取失败: {}", e))?
                .enumerate()
                .map(|(idx, r)| r.map_err(|e| format!("settings 第 {} 行数据损坏: {}", idx + 1, e)))
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        let mut has_app_settings = false;
        for (key, val) in &setting_rows {
            serde_json::from_str::<serde_json::Value>(val)
                .map_err(|e| format!("settings.{} JSON 解析失败: {}", key, e))?;
            if key == "appSettings" {
                has_app_settings = true;
            }
        }
        if admin_count == 0 || !has_app_settings {
            return Err("核心数据不完整".to_string());
        }

        // 校验 ip_blacklist 表全部列（复用 Db::row_to_blacklist）
        {
            let mut stmt = blacklist
                .prepare("SELECT * FROM ip_blacklist")
                .map_err(|e| format!("ip_blacklist 表查询失败: {}", e))?;
            let _rows: Vec<crate::models::BlacklistRecord> = stmt
                .query_map([], crate::db::Db::row_to_blacklist)
                .map_err(|e| format!("ip_blacklist 表读取失败: {}", e))?
                .enumerate()
                .map(|(idx, r)| {
                    r.map_err(|e| format!("ip_blacklist 第 {} 行数据损坏: {}", idx + 1, e))
                })
                .collect::<Result<Vec<_>, _>>()?;
        }

        let user_set: HashSet<String> = user_rows.into_iter().map(|u| u.id).collect();

        // 校验 media 表全部 36 列（复用 Db::row_to_media，确保 poster/coverUrl/sourceUrl 等任何列损坏必拦截）
        let media_rows: Vec<crate::models::Media> = {
            let mut stmt = media
                .prepare("SELECT * FROM media")
                .map_err(|e| format!("media 表查询失败: {}", e))?;
            let rows = stmt
                .query_map([], |r| {
                    let m = crate::db::Db::row_to_media(r)?;
                    // 校验非空 moderationResult 字符串是否为合法 JSON
                    if let Some(raw_res) = r.get::<_, Option<String>>("moderationResult")? {
                        if !raw_res.trim().is_empty()
                            && serde_json::from_str::<serde_json::Value>(&raw_res).is_err()
                        {
                            return Err(rusqlite::Error::InvalidColumnType(
                                28,
                                "moderationResult".to_string(),
                                rusqlite::types::Type::Text,
                            ));
                        }
                    }
                    if m.size < 0 || m.width < 0 || m.height < 0 {
                        return Err(rusqlite::Error::IntegralValueOutOfRange(7, m.size));
                    }
                    Ok(m)
                })
                .map_err(|e| format!("media 表读取失败: {}", e))?
                .enumerate()
                .map(|(idx, r)| r.map_err(|e| format!("media 第 {} 行数据损坏: {}", idx + 1, e)))
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };

        // 读取可选的 media_checksums 内容摘要基线（兼容历史无该表的旧库）
        let has_checksum_table: bool = media
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='media_checksums'",
                [],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| format!("检查 media_checksums 表失败: {}", e))?
            .is_some();
        let checksum_map: HashMap<String, (String, i64)> = if has_checksum_table {
            let mut stmt = media
                .prepare("SELECT mediaId, sha256, size, createdAt FROM media_checksums")
                .map_err(|e| format!("media_checksums 表查询失败: {}", e))?;
            let rows = stmt
                .query_map([], |r| {
                    let id: String = r.get(0)?;
                    let sha: String = r.get(1)?;
                    let sz: i64 = r.get(2)?;
                    let _created: String = r.get(3)?;
                    Ok((id, (sha, sz)))
                })
                .map_err(|e| format!("media_checksums 表读取失败: {}", e))?
                .enumerate()
                .map(|(idx, r)| {
                    r.map_err(|e| format!("media_checksums 第 {} 行数据损坏: {}", idx + 1, e))
                })
                .collect::<Result<HashMap<_, _>, _>>()?;
            rows
        } else {
            HashMap::new()
        };

        let mut uploads_set: HashSet<String> = HashSet::new();
        let mut staging_tmp: Vec<String> = Vec::new();
        for entry in std::fs::read_dir(&uploads_dir).map_err(|e| e.to_string())? {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                continue;
            }
            let fname = entry.file_name().to_string_lossy().to_string();
            if fname.starts_with(".tmp.") {
                staging_tmp.push(fname);
            } else {
                uploads_set.insert(fname);
            }
        }

        // 校验 moderation_tasks 全部列（复用 Db::row_to_task）
        let all_tasks: Vec<crate::models::ModerationTask> = {
            let mut stmt = tasks
                .prepare("SELECT * FROM moderation_tasks")
                .map_err(|e| format!("moderation_tasks 表查询失败: {}", e))?;
            let rows = stmt
                .query_map([], |r| {
                    let t = crate::db::Db::row_to_task(r)?;
                    if let Some(raw_res) = r.get::<_, Option<String>>("result")? {
                        if !raw_res.trim().is_empty()
                            && serde_json::from_str::<serde_json::Value>(&raw_res).is_err()
                        {
                            return Err(rusqlite::Error::InvalidColumnType(
                                8,
                                "result".to_string(),
                                rusqlite::types::Type::Text,
                            ));
                        }
                    }
                    Ok(t)
                })
                .map_err(|e| format!("moderation_tasks 表读取失败: {}", e))?
                .enumerate()
                .map(|(idx, r)| {
                    r.map_err(|e| format!("moderation_tasks 第 {} 行数据损坏: {}", idx + 1, e))
                })
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        let active_task_ids: HashSet<String> = all_tasks
            .into_iter()
            .filter(|t| matches!(t.status.as_str(), "pending" | "processing" | "failed"))
            .map(|t| t.image_id)
            .collect();

        // 校验 apikeys 全部列（复用 Db::row_to_apikey）
        let key_rows: Vec<crate::models::ApiKey> = {
            let mut stmt = keys
                .prepare("SELECT * FROM apikeys")
                .map_err(|e| format!("apikeys 表查询失败: {}", e))?;
            let rows = stmt
                .query_map([], crate::db::Db::row_to_apikey)
                .map_err(|e| format!("apikeys 表读取失败: {}", e))?
                .enumerate()
                .map(|(idx, r)| r.map_err(|e| format!("apikeys 第 {} 行数据损坏: {}", idx + 1, e)))
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };

        let mut missing = 0i64;
        let mut corrupted = 0i64;
        let mut detached = 0i64;
        let mut no_task = 0i64;
        let media_id_set: HashSet<&str> = media_rows.iter().map(|m| m.id.as_str()).collect();
        for m in &media_rows {
            let plain = Path::new(&m.filename)
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_default();
            let expected_size = u64::try_from(m.size).unwrap_or(u64::MAX);
            let fpath = uploads_dir.join(&m.filename);
            let size_ok = uploads_set.remove(&m.filename)
                && std::fs::metadata(&fpath)
                    .map(|meta| meta.len() == expected_size)
                    .unwrap_or(false);
            if m.filename.is_empty() || plain != m.filename || !size_ok {
                missing += 1;
            } else if let Some((expected_sha, expected_ck_size)) = checksum_map.get(&m.id) {
                let actual_sha = sha256_file_hex(&fpath)?;
                if &actual_sha != expected_sha || *expected_ck_size != m.size {
                    corrupted += 1;
                    eprintln!(
                        "[check-data] 文件内容 SHA-256 校验失败: {} (mediaId={}, 预期={}, 实际={})",
                        m.filename, m.id, expected_sha, actual_sha
                    );
                }
            }
            if m.owner_id.as_deref().is_some_and(|o| !user_set.contains(o)) {
                detached += 1;
            }
            if m.moderation_status == "pending" && !active_task_ids.contains(&m.id) {
                no_task += 1;
            }
        }
        let mut detached_keys = 0i64;
        for key in &key_rows {
            if key
                .owner_user_id
                .as_deref()
                .is_some_and(|o| !user_set.contains(o))
            {
                detached_keys += 1;
            }
        }
        let orphan_tasks = active_task_ids
            .iter()
            .filter(|image_id| !media_id_set.contains(image_id.as_str()))
            .count();

        let extra_files = uploads_set.len();
        if !staging_tmp.is_empty() {
            staging_tmp.sort();
            eprintln!(
                "[check-data] 提示：检测到 {} 个未发布上传暂存文件（重启服务将自动清理）: {:?}",
                staging_tmp.len(),
                &staging_tmp[..staging_tmp.len().min(10)]
            );
        }
        if extra_files > 0 {
            let mut extras: Vec<&str> = uploads_set.iter().map(|s| s.as_str()).collect();
            extras.sort();
            eprintln!(
                "[check-data] 提示：uploads 目录存在 {} 个未登记文件（请人工核对后决定保留或清理）: {:?}",
                extra_files,
                &extras[..extras.len().min(10)]
            );
        }
        println!(
            "{{ users: {}, media: {}, keys: {}, orphanTasks: {}, missing: {}, corrupted: {}, detached: {}, noTask: {}, extraFiles: {} }}",
            user_set.len(),
            media_rows.len(),
            key_rows.len(),
            orphan_tasks,
            missing,
            corrupted,
            detached + detached_keys,
            no_task,
            extra_files
        );
        if missing > 0 || corrupted > 0 || (strict && (detached + detached_keys > 0 || no_task > 0))
        {
            return Err(String::new()); // 已打印摘要，仅以退出码表达失败
        }
        Ok(())
    };
    match run() {
        Ok(()) => 0,
        Err(e) if e.is_empty() => 1,
        Err(e) => {
            eprintln!("{}", e);
            1
        }
    }
}

/// 简短用法。
pub fn usage() {
    println!(
        "oneimg-rs v{}

用法:
  oneimg-rs                                 启动服务（环境变量见 README）
  oneimg-rs reset-password <username>       从 stdin 读取新密码（8-128 位单行）重置并强制下次改密
  oneimg-rs check-data [目录] [--strict]    离线一致性检查（6 库 quick_check + 全字段行校验 + SHA-256 核对）
  oneimg-rs snapshot-db <源db目录> <目标db目录>  SQLite Backup API 原子导出自包含数据库副本
  oneimg-rs backfill-sha256 [目录]          为历史媒体补建入库 SHA-256 摘要基线（不覆盖已有记录）",
        env!("CARGO_PKG_VERSION")
    );
}
