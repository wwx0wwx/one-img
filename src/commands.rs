//! 管理子命令：`oneimg-rs reset-password <username>` 与 `oneimg-rs check-data <dir> [--strict]`
//! （scripts/reset-password.mjs 与 scripts/check-data.mjs 对等；供备份/恢复脚本离线调用）。

use rusqlite::Connection;
use std::io::Read;
use std::path::Path;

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
    if password.len() < 8 || password.len() > 128 || password.contains('\r') || password.contains('\n') {
        return Err("请提供用户名和 8-128 位单行密码".to_string());
    }
    Ok(password)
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

        let conn = Connection::open(&db_path).map_err(|e| e.to_string())?;
        let user: Option<(String, i64)> = conn
            .query_row(
                "SELECT _id, tokenVersion FROM users WHERE username = ?1",
                rusqlite::params![username],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map(Some)
            .map_err(|e| e.to_string())?;
        let Some((user_id, token_version)) = user else {
            return Err("未找到该用户".to_string());
        };
        let hash = bcrypt::hash(&password, 10).map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE users SET password = ?2, tokenVersion = ?3, requirePasswordChange = 1, updatedAt = ?4 WHERE _id = ?1",
            rusqlite::params![user_id, hash, token_version + 1, crate::utils::iso_now()],
        )
        .map_err(|e| e.to_string())?;
        drop(conn);

        restore_owner_and_mode(&db_path, uid, gid, mode);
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
        libc::chmod(cpath.as_ptr(), mode as u32);
    }
}

/// check-data：离线只读一致性检查（check-data.mjs 对等）。
/// 摘要打印 users/media/keys/orphanTasks/missing/detached/noTask/extraFiles；
/// missing → exit 1；--strict 下 detached/noTask 也算失败。
pub fn check_data(args: &[String]) -> i32 {
    let mut root: Option<std::path::PathBuf> = None;
    let mut strict = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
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
            other => {
                let _ = other;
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
        let users = Connection::open(db_dir.join("users.db")).map_err(|e| e.to_string())?;
        let media = Connection::open(db_dir.join("media.db")).map_err(|e| e.to_string())?;
        let keys = Connection::open(db_dir.join("apikeys.db")).map_err(|e| e.to_string())?;
        let settings = Connection::open(db_dir.join("settings.db")).map_err(|e| e.to_string())?;
        let tasks = Connection::open(db_dir.join("moderation_tasks.db")).map_err(|e| e.to_string())?;
        let _ = Connection::open(db_dir.join("ip_blacklist.db")).map_err(|e| e.to_string())?;

        // 核心数据完整性：至少一名 admin + appSettings
        let admin_count: i64 = users
            .query_row("SELECT COUNT(*) FROM users WHERE role = 'admin'", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        let settings_count: i64 = settings
            .query_row("SELECT COUNT(*) FROM settings WHERE key = 'appSettings'", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if admin_count == 0 || settings_count == 0 {
            return Err("核心数据不完整".to_string());
        }

        let user_ids: Vec<String> = users
            .prepare("SELECT _id FROM users")
            .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|m| m.filter_map(Result::ok).collect()))
            .map_err(|e| e.to_string())?;
        let user_set: std::collections::HashSet<String> = user_ids.into_iter().collect();

        let media_rows: Vec<(String, String, i64, Option<String>, String)> = media
            .prepare("SELECT _id, filename, size, ownerId, moderationStatus FROM media")
            .and_then(|mut s| {
                s.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, String>(4)?))
                })
                .map(|m| m.filter_map(Result::ok).collect())
            })
            .map_err(|e| e.to_string())?;

        let mut uploads_set: std::collections::HashSet<String> = std::fs::read_dir(&uploads_dir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();

        let active_task_ids: std::collections::HashSet<String> = tasks
            .prepare("SELECT imageId FROM moderation_tasks WHERE status IN ('pending','processing','failed')")
            .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|m| m.filter_map(Result::ok).collect()))
            .map_err(|e| e.to_string())?;
        let active_count = active_task_ids.len();

        let key_rows: Vec<Option<String>> = keys
            .prepare("SELECT ownerUserId FROM apikeys")
            .and_then(|mut s| s.query_map([], |r| r.get::<_, Option<String>>(0)).map(|m| m.filter_map(Result::ok).collect()))
            .map_err(|e| e.to_string())?;

        let mut missing = 0i64;
        let mut detached = 0i64;
        let mut no_task = 0i64;
        for (id, filename, size, owner_id, moderation_status) in &media_rows {
            let plain = std::path::Path::new(filename)
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_default();
            let size_ok = uploads_set.remove(filename)
                && std::fs::metadata(uploads_dir.join(filename)).map(|m| m.len()).unwrap_or(0) == *size as u64;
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
            .filter(|image_id| !media_rows.iter().any(|m| m.0 == **image_id))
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
        let _ = active_count;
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
  oneimg-rs                     启动服务（环境变量见 README）
  oneimg-rs reset-password <username>   从 stdin 读取新密码（8-128 位单行）重置并强制下次改密
  oneimg-rs check-data [目录] [--strict]  离线一致性检查（备份/恢复脚本调用）",
        env!("CARGO_PKG_VERSION")
    );
}
