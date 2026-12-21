//! 管理子命令：
//! - `oneimg-rs reset-password <username>`
//! - `oneimg-rs check-data [dir] [--strict]`
//! - `oneimg-rs snapshot-db <src-db-dir> <dst-db-dir>`（SQLite Online Backup API 导出 + quick_check）

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::io::Read;
use std::path::Path;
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
    if len < 8 || len > 128 || password.contains('\r') || password.contains('\n') {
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

/// snapshot-db：使用 SQLite Online Backup API 将 6 个数据库（含 WAL 中全部已提交记录）
/// 导出为自包含单文件库，并对源/目标分别执行 PRAGMA quick_check。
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
        std::fs::create_dir_all(dst_dir)
            .map_err(|e| format!("创建目标数据库目录失败 ({}): {}", dst_dir.display(), e))?;

        for name in DB_FILES {
            let src_path = src_dir.join(name);
            let dst_path = dst_dir.join(name);
            let src_conn = open_existing_db(&src_path)?;
            verify_quick_check(&src_conn, &format!("源库 {}", name))?;

            // 目标库每次全新创建，避免混入旧页
            if dst_path.exists() {
                std::fs::remove_file(&dst_path)
                    .map_err(|e| format!("清理目标文件失败 ({}): {}", dst_path.display(), e))?;
            }
            let mut dst_conn = Connection::open(&dst_path)
                .map_err(|e| format!("创建导出库失败 ({}): {}", dst_path.display(), e))?;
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
                let extra = dst_dir.join(format!("{}{}", name, suffix));
                if extra.exists() {
                    return Err(format!("导出库存在意外附属文件: {}", extra.display()));
                }
            }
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
            other if !other.starts_with('-') => {
                if root.is_none() {
                    root = Some(std::path::PathBuf::from(other));
                } else {
                    eprintln!("用法: oneimg-rs check-data [目录] [--strict]");
                    return 2;
                }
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

        // 2. 全表严格读行校验（禁止 filter_map(Result::ok) 静默跳过损坏行）
        let user_rows: Vec<(String, String)> = {
            let mut stmt = users
                .prepare("SELECT _id, username, password, role, status, requirePasswordChange, tokenVersion, createdAt, updatedAt, lastLoginAt FROM users")
                .map_err(|e| format!("users 表查询失败: {}", e))?;
            let rows = stmt
                .query_map([], |r| {
                    let id: String = r.get(0)?;
                    let _username: String = r.get(1)?;
                    let _password: String = r.get(2)?;
                    let role: String = r.get(3)?;
                    let _status: String = r.get(4)?;
                    let _rpc: i64 = r.get(5)?;
                    let _tv: i64 = r.get(6)?;
                    let _created: String = r.get(7)?;
                    let _updated: String = r.get(8)?;
                    let _last_login: Option<String> = r.get(9)?;
                    Ok((id, role))
                })
                .map_err(|e| format!("users 表读取失败: {}", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("users 行数据损坏: {}", e))?;
            rows
        };
        let admin_count = user_rows.iter().filter(|(_, role)| role == "admin").count();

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
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("settings 行数据损坏: {}", e))?;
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

        // 校验 ip_blacklist 表结构与全部行
        {
            let mut stmt = blacklist
                .prepare("SELECT _id, ip, reason, createdAt FROM ip_blacklist")
                .map_err(|e| format!("ip_blacklist 表查询失败: {}", e))?;
            let _rows: Vec<(String, String, String, String)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .map_err(|e| format!("ip_blacklist 表读取失败: {}", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("ip_blacklist 行数据损坏: {}", e))?;
        }

        let user_set: std::collections::HashSet<String> =
            user_rows.into_iter().map(|(id, _)| id).collect();

        let media_rows: Vec<(String, String, i64, Option<String>, String)> = {
            let mut stmt = media
                .prepare(
                    "SELECT _id, uuid, originalName, filename, format, mimeType, mediaType, size, width, height, duration,
                            isWebp, isDeleted, isNsfw, visibility, ownerId, ownerName, ownerRole, uploadedBy, uploadedByType,
                            uploadedAt, updatedAt, moderationStatus, moderationChecked, moderationVersion
                     FROM media",
                )
                .map_err(|e| format!("media 表查询失败: {}", e))?;
            let rows = stmt
                .query_map([], |r| {
                    let id: String = r.get(0)?;
                    let _uuid: String = r.get(1)?;
                    let _orig: String = r.get(2)?;
                    let filename: String = r.get(3)?;
                    let _format: String = r.get(4)?;
                    let _mime: String = r.get(5)?;
                    let _mtype: String = r.get(6)?;
                    let size: i64 = r.get(7)?;
                    let width: i64 = r.get(8)?;
                    let height: i64 = r.get(9)?;
                    let _duration: f64 = r.get(10)?;
                    let _is_webp: i64 = r.get(11)?;
                    let _is_deleted: i64 = r.get(12)?;
                    let _is_nsfw: i64 = r.get(13)?;
                    let _vis: String = r.get(14)?;
                    let owner_id: Option<String> = r.get(15)?;
                    let _owner_name: String = r.get(16)?;
                    let _owner_role: String = r.get(17)?;
                    let _uploaded_by: String = r.get(18)?;
                    let _uploaded_by_type: String = r.get(19)?;
                    let _uploaded_at: String = r.get(20)?;
                    let _updated_at: String = r.get(21)?;
                    let mod_status: String = r.get(22)?;
                    let _mod_checked: i64 = r.get(23)?;
                    let _mod_ver: i64 = r.get(24)?;
                    if size < 0 || width < 0 || height < 0 {
                        return Err(rusqlite::Error::IntegralValueOutOfRange(7, size));
                    }
                    Ok((id, filename, size, owner_id, mod_status))
                })
                .map_err(|e| format!("media 表读取失败: {}", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("media 行数据损坏: {}", e))?;
            rows
        };

        let mut uploads_set: std::collections::HashSet<String> = std::fs::read_dir(&uploads_dir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();

        let all_tasks: Vec<(String, String)> = {
            let mut stmt = tasks
                .prepare("SELECT _id, imageId, imageUuid, filename, version, status, claimToken, retryCount, createdAt, updatedAt FROM moderation_tasks")
                .map_err(|e| format!("moderation_tasks 表查询失败: {}", e))?;
            let rows = stmt
                .query_map([], |r| {
                    let _id: String = r.get(0)?;
                    let image_id: String = r.get(1)?;
                    let _image_uuid: String = r.get(2)?;
                    let _filename: String = r.get(3)?;
                    let _ver: Option<i64> = r.get(4)?;
                    let status: String = r.get(5)?;
                    let _claim: Option<String> = r.get(6)?;
                    let _retry: i64 = r.get(7)?;
                    let _created: String = r.get(8)?;
                    let _updated: String = r.get(9)?;
                    Ok((image_id, status))
                })
                .map_err(|e| format!("moderation_tasks 表读取失败: {}", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("moderation_tasks 行数据损坏: {}", e))?;
            rows
        };
        let active_task_ids: std::collections::HashSet<String> = all_tasks
            .into_iter()
            .filter(|(_, status)| matches!(status.as_str(), "pending" | "processing" | "failed"))
            .map(|(image_id, _)| image_id)
            .collect();

        let key_rows: Vec<Option<String>> = {
            let mut stmt = keys
                .prepare("SELECT _id, key, keyPrefix, name, isDefault, enabled, ownerUserId, ownerUsername, createdAt, updatedAt FROM apikeys")
                .map_err(|e| format!("apikeys 表查询失败: {}", e))?;
            let rows = stmt
                .query_map([], |r| {
                    let _id: String = r.get(0)?;
                    let _key: String = r.get(1)?;
                    let _prefix: Option<String> = r.get(2)?;
                    let _name: String = r.get(3)?;
                    let _is_def: i64 = r.get(4)?;
                    let _enabled: i64 = r.get(5)?;
                    let owner_id: Option<String> = r.get(6)?;
                    let _owner_name: Option<String> = r.get(7)?;
                    let _created: String = r.get(8)?;
                    let _updated: String = r.get(9)?;
                    Ok(owner_id)
                })
                .map_err(|e| format!("apikeys 表读取失败: {}", e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("apikeys 行数据损坏: {}", e))?;
            rows
        };

        let mut missing = 0i64;
        let mut detached = 0i64;
        let mut no_task = 0i64;
        let media_id_set: std::collections::HashSet<&str> =
            media_rows.iter().map(|m| m.0.as_str()).collect();
        for (id, filename, size, owner_id, moderation_status) in &media_rows {
            let plain = std::path::Path::new(filename)
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_default();
            let expected_size = u64::try_from(*size).unwrap_or(u64::MAX);
            let size_ok = uploads_set.remove(filename)
                && std::fs::metadata(uploads_dir.join(filename))
                    .map(|m| m.len() == expected_size)
                    .unwrap_or(false);
            if filename.is_empty() || plain != *filename || !size_ok {
                missing += 1;
            }
            if owner_id.as_deref().is_some_and(|o| !user_set.contains(o)) {
                detached += 1;
            }
            if moderation_status == "pending" && !active_task_ids.contains(id) {
                no_task += 1;
            }
        }
        let mut detached_keys = 0i64;
        for owner in &key_rows {
            if owner.as_deref().is_some_and(|o| !user_set.contains(o)) {
                detached_keys += 1;
            }
        }
        let orphan_tasks = active_task_ids
            .iter()
            .filter(|image_id| !media_id_set.contains(image_id.as_str()))
            .count();

        let extra_files = uploads_set.len();
        println!(
            "{{ users: {}, media: {}, keys: {}, orphanTasks: {}, missing: {}, detached: {}, noTask: {}, extraFiles: {} }}",
            user_set.len(),
            media_rows.len(),
            key_rows.len(),
            orphan_tasks,
            missing,
            detached + detached_keys,
            no_task,
            extra_files
        );
        if missing > 0 || (strict && (detached + detached_keys > 0 || no_task > 0)) {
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
  oneimg-rs check-data [目录] [--strict]    离线一致性检查（6 库 quick_check + 严格行校验）
  oneimg-rs snapshot-db <源db目录> <目标db目录>  SQLite Backup API 导出自包含数据库副本",
        env!("CARGO_PKG_VERSION")
    );
}
