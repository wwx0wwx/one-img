//! SQLite 数据层：6 个库文件对齐 6 个 NeDB 集合（users/media/apikeys/settings/
//! moderation_tasks/ip_blacklist），WAL 模式；媒体代数计数对齐 mediaGeneration()。

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::models::{ApiKey, BlacklistRecord, Media, ModerationTask, PurgeItem, User};
use crate::utils::{iso_now, uuid_v4};

pub struct MediaStatsAgg {
    pub total_size: i64,
    pub deleted_size: i64,
    pub deleted_media: i64,
    pub total_images: i64,
    pub public_images: i64,
    pub private_images: i64,
    pub image_count: i64,
    pub video_count: i64,
    pub moderated: i64,
    pub nsfw: i64,
}

pub struct Db {
    pub users: Mutex<Connection>,
    pub media: Mutex<Connection>,
    pub apikeys: Mutex<Connection>,
    pub settings: Mutex<Connection>,
    pub moderation_tasks: Mutex<Connection>,
    pub ip_blacklist: Mutex<Connection>,
    /// 每次媒体库写入 +1（对应 mediaGeneration()）
    pub media_generation: AtomicU64,
}

fn open_db(path: &Path) -> Connection {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let conn = Connection::open(path).expect("打开 SQLite 数据库失败");
    conn.pragma_update(None, "journal_mode", "WAL").ok();
    let sync_mode = match std::env::var("ONEIMG_SQLITE_SYNCHRONOUS")
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase()
        .as_str()
    {
        "FULL" => "FULL",
        "EXTRA" => "EXTRA",
        _ => "NORMAL",
    };
    conn.pragma_update(None, "synchronous", sync_mode).ok();
    conn.pragma_update(None, "busy_timeout", 5000).ok();
    conn
}

impl Db {
    pub fn open(db_dir: &Path) -> Db {
        let users = open_db(&db_dir.join("users.db"));
        let media = open_db(&db_dir.join("media.db"));
        let apikeys = open_db(&db_dir.join("apikeys.db"));
        let settings = open_db(&db_dir.join("settings.db"));
        let moderation_tasks = open_db(&db_dir.join("moderation_tasks.db"));
        let ip_blacklist = open_db(&db_dir.join("ip_blacklist.db"));

        let db = Db {
            users: Mutex::new(users),
            media: Mutex::new(media),
            apikeys: Mutex::new(apikeys),
            settings: Mutex::new(settings),
            moderation_tasks: Mutex::new(moderation_tasks),
            ip_blacklist: Mutex::new(ip_blacklist),
            media_generation: AtomicU64::new(0),
        };
        db.create_indexes();
        db
    }

    fn create_indexes(&self) {
        let media = self.media.lock().unwrap();
        media
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS media (
                    _id TEXT PRIMARY KEY,
                    uuid TEXT NOT NULL,
                    originalName TEXT NOT NULL DEFAULT '',
                    filename TEXT NOT NULL,
                    format TEXT NOT NULL,
                    mimeType TEXT NOT NULL DEFAULT '',
                    mediaType TEXT NOT NULL DEFAULT '',
                    size INTEGER NOT NULL DEFAULT 0,
                    width INTEGER NOT NULL DEFAULT 0,
                    height INTEGER NOT NULL DEFAULT 0,
                    duration REAL NOT NULL DEFAULT 0,
                    poster TEXT NOT NULL DEFAULT '',
                    coverUrl TEXT NOT NULL DEFAULT '',
                    isWebp INTEGER NOT NULL DEFAULT 0,
                    isDeleted INTEGER NOT NULL DEFAULT 0,
                    isNsfw INTEGER NOT NULL DEFAULT 0,
                    visibility TEXT NOT NULL DEFAULT 'private',
                    ownerId TEXT,
                    ownerName TEXT NOT NULL DEFAULT '匿名用户',
                    ownerRole TEXT NOT NULL DEFAULT 'anonymous',
                    uploadedBy TEXT NOT NULL DEFAULT '',
                    uploadedByType TEXT NOT NULL DEFAULT '',
                    apiKeyId TEXT,
                    sourceUrl TEXT NOT NULL DEFAULT '',
                    ip TEXT NOT NULL DEFAULT '',
                    uploadedAt TEXT NOT NULL,
                    updatedAt TEXT NOT NULL,
                    moderationStatus TEXT NOT NULL DEFAULT '',
                    moderationResult TEXT,
                    moderationError TEXT,
                    moderationChecked INTEGER NOT NULL DEFAULT 0,
                    moderationVersion INTEGER NOT NULL DEFAULT 0,
                    deletedAt TEXT,
                    deletedBy TEXT,
                    unmarkedAt TEXT,
                    unmarkedBy TEXT
                );
                CREATE UNIQUE INDEX IF NOT EXISTS idx_media_uuid ON media(uuid);
                CREATE INDEX IF NOT EXISTS idx_media_uploadedAt ON media(uploadedAt);
                CREATE INDEX IF NOT EXISTS idx_media_isDeleted ON media(isDeleted);
                CREATE INDEX IF NOT EXISTS idx_media_uploadedBy ON media(uploadedBy);
                CREATE INDEX IF NOT EXISTS idx_media_ownerId ON media(ownerId);
                CREATE INDEX IF NOT EXISTS idx_media_visibility ON media(visibility);
                CREATE INDEX IF NOT EXISTS idx_media_mediaType ON media(mediaType);
                CREATE INDEX IF NOT EXISTS idx_media_moderationStatus ON media(moderationStatus);
                CREATE INDEX IF NOT EXISTS idx_media_isNsfw ON media(isNsfw);
                CREATE INDEX IF NOT EXISTS ix_media_active_order
                    ON media(isDeleted, uploadedAt DESC, _id DESC, isNsfw)
                    WHERE isDeleted = 0 AND isNsfw != 1;
                CREATE INDEX IF NOT EXISTS ix_media_guest_visible
                    ON media(isDeleted, uploadedAt DESC, _id DESC, isNsfw, visibility, moderationStatus)
                    WHERE isDeleted = 0 AND isNsfw != 1
                      AND visibility != 'private'
                      AND moderationStatus NOT IN ('pending','failed');
                CREATE TABLE IF NOT EXISTS media_checksums (
                    mediaId TEXT PRIMARY KEY,
                    sha256 TEXT NOT NULL,
                    size INTEGER NOT NULL,
                    createdAt TEXT NOT NULL
                );",
            )
            .expect("初始化 media 表失败");
        // 若 sqlite_stat1 尚未包含访客可见部分索引统计，执行一次 ANALYZE 以启用无临时排序的索引扫描
        let has_stat: bool = media
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='sqlite_stat1'",
                [],
                |_| Ok(()),
            )
            .optional()
            .ok()
            .flatten()
            .is_some()
            && media
                .query_row(
                    "SELECT 1 FROM sqlite_stat1 WHERE idx = 'ix_media_guest_visible' LIMIT 1",
                    [],
                    |_| Ok(()),
                )
                .optional()
                .ok()
                .flatten()
                .is_some();
        if !has_stat {
            let _ = media.execute("ANALYZE media", []);
        }
        drop(media);

        self.users
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS users (
                _id TEXT PRIMARY KEY,
                username TEXT NOT NULL,
                password TEXT NOT NULL,
                role TEXT NOT NULL DEFAULT 'user',
                status TEXT NOT NULL DEFAULT 'active',
                requirePasswordChange INTEGER NOT NULL DEFAULT 0,
                tokenVersion INTEGER NOT NULL DEFAULT 1,
                createdAt TEXT NOT NULL,
                updatedAt TEXT NOT NULL,
                lastLoginAt TEXT
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_users_username ON users(username);",
            )
            .expect("初始化 users 表失败");

        self.apikeys
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS apikeys (
                _id TEXT PRIMARY KEY,
                key TEXT NOT NULL,
                keyPrefix TEXT,
                name TEXT NOT NULL DEFAULT '',
                isDefault INTEGER NOT NULL DEFAULT 0,
                enabled INTEGER NOT NULL DEFAULT 1,
                ownerUserId TEXT,
                ownerUsername TEXT,
                createdAt TEXT NOT NULL,
                updatedAt TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_apikeys_key ON apikeys(key);
            CREATE INDEX IF NOT EXISTS idx_apikeys_ownerUserId ON apikeys(ownerUserId);",
            )
            .expect("初始化 apikeys 表失败");

        self.settings
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS settings (
                _id TEXT PRIMARY KEY,
                key TEXT NOT NULL,
                value TEXT NOT NULL,
                createdAt TEXT NOT NULL,
                updatedAt TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_settings_key ON settings(key);",
            )
            .expect("初始化 settings 表失败");

        self.moderation_tasks
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS moderation_tasks (
                _id TEXT PRIMARY KEY,
                imageId TEXT NOT NULL,
                imageUuid TEXT NOT NULL,
                filename TEXT NOT NULL,
                version INTEGER,
                status TEXT NOT NULL,
                claimToken TEXT,
                retryCount INTEGER NOT NULL DEFAULT 0,
                result TEXT,
                error TEXT,
                createdAt TEXT NOT NULL,
                updatedAt TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_tasks_imageId ON moderation_tasks(imageId);
            CREATE INDEX IF NOT EXISTS idx_tasks_status ON moderation_tasks(status);
            CREATE INDEX IF NOT EXISTS idx_tasks_createdAt ON moderation_tasks(createdAt);",
            )
            .expect("初始化 moderation_tasks 表失败");

        self.ip_blacklist
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS ip_blacklist (
                _id TEXT PRIMARY KEY,
                ip TEXT NOT NULL,
                reason TEXT NOT NULL DEFAULT '',
                createdAt TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_blacklist_ip ON ip_blacklist(ip);
            CREATE INDEX IF NOT EXISTS idx_blacklist_createdAt ON ip_blacklist(createdAt);",
            )
            .expect("初始化 ip_blacklist 表失败");

        crate::log_info!("[Database] 数据库索引已创建");
    }

    pub fn media_generation(&self) -> u64 {
        self.media_generation.load(Ordering::SeqCst)
    }

    fn bump_generation(&self) {
        self.media_generation.fetch_add(1, Ordering::SeqCst);
    }

    /// 每日维护：按空闲页比例决定是否 VACUUM，并更新统计信息与 WAL 检查点。
    pub fn maintain_databases(&self) -> Result<(), String> {
        let dbs: [(&str, &Mutex<Connection>); 6] = [
            ("users.db", &self.users),
            ("media.db", &self.media),
            ("apikeys.db", &self.apikeys),
            ("settings.db", &self.settings),
            ("moderation_tasks.db", &self.moderation_tasks),
            ("ip_blacklist.db", &self.ip_blacklist),
        ];
        let mut errors = Vec::new();
        for (name, mutex) in dbs {
            let conn = mutex.lock().unwrap();
            let page_count: i64 = conn
                .query_row("PRAGMA page_count", [], |r| r.get(0))
                .unwrap_or(0);
            let freelist_count: i64 = conn
                .query_row("PRAGMA freelist_count", [], |r| r.get(0))
                .unwrap_or(0);
            let should_vacuum =
                freelist_count >= 16 || (page_count > 0 && freelist_count * 10 >= page_count);
            if should_vacuum {
                let started = std::time::Instant::now();
                match conn.execute("VACUUM", []) {
                    Ok(_) => {
                        crate::log_info!(
                            "[Database] {} VACUUM 完成（释放 {} 空闲页 / 共 {} 页，耗时 {}ms）",
                            name,
                            freelist_count,
                            page_count,
                            started.elapsed().as_millis()
                        );
                    }
                    Err(e) => {
                        crate::log_error!("[Database] {} VACUUM 失败: {}", name, e);
                        errors.push(format!("{} VACUUM 失败: {}", name, e));
                    }
                }
            }
            if let Err(e) = conn.execute("ANALYZE", []) {
                crate::log_warn!("[Database] {} ANALYZE 失败: {}", name, e);
            }
            let _ = conn.execute_batch("PRAGMA optimize;");
            match conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            }) {
                Ok((busy, log, ckpt)) if busy != 0 => {
                    crate::log_warn!(
                        "[Database] {} 维护检查点未完全完成 (busy={}, log={}, checkpointed={})",
                        name,
                        busy,
                        log,
                        ckpt
                    );
                }
                Err(e) => {
                    crate::log_error!("[Database] {} 维护检查点失败: {}", name, e);
                    errors.push(format!("{} checkpoint 失败: {}", name, e));
                }
                _ => {}
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// 停机路径：WAL 回写主库文件（TRUNCATE），使用 query_row 读取结果并记录状态。
    pub fn checkpoint_all(&self) {
        let dbs: [(&str, &Mutex<Connection>); 6] = [
            ("users.db", &self.users),
            ("media.db", &self.media),
            ("apikeys.db", &self.apikeys),
            ("settings.db", &self.settings),
            ("moderation_tasks.db", &self.moderation_tasks),
            ("ip_blacklist.db", &self.ip_blacklist),
        ];
        for (name, mutex) in dbs {
            let conn = mutex.lock().unwrap();
            match conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            }) {
                Ok((busy, log, ckpt)) => {
                    if busy != 0 || log != ckpt {
                        crate::log_warn!(
                            "[Database] {} wal_checkpoint(TRUNCATE) 未完全完成 (busy={}, log={}, checkpointed={})",
                            name, busy, log, ckpt
                        );
                    }
                }
                Err(e) => {
                    crate::log_error!("[Database] {} wal_checkpoint(TRUNCATE) 失败: {}", name, e);
                }
            }
        }
    }

    // ============ settings KV ============

    pub fn try_get_setting(&self, key: &str) -> rusqlite::Result<Option<Value>> {
        let conn = self.settings.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        match raw {
            None => Ok(None),
            Some(s) => serde_json::from_str(&s)
                .map(Some)
                .map_err(|_| rusqlite::Error::InvalidQuery),
        }
    }

    pub fn get_setting(&self, key: &str) -> Option<Value> {
        self.try_get_setting(key).ok().flatten()
    }

    /// 返回 (value, created_at)（bootstrap 与 uploadPolicy 乐观并发需要）
    pub fn try_get_setting_doc(&self, key: &str) -> rusqlite::Result<Option<(Value, String)>> {
        let conn = self.settings.lock().unwrap();
        let raw: Option<(String, String)> = conn
            .query_row(
                "SELECT value, createdAt FROM settings WHERE key = ?1",
                params![key],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        match raw {
            None => Ok(None),
            Some((s, c)) => serde_json::from_str(&s)
                .map(|v| Some((v, c)))
                .map_err(|_| rusqlite::Error::InvalidQuery),
        }
    }

    pub fn get_setting_doc(&self, key: &str) -> Option<(Value, String)> {
        self.try_get_setting_doc(key).ok().flatten()
    }

    pub fn insert_setting(&self, key: &str, value: &Value) -> rusqlite::Result<()> {
        let now = iso_now();
        let conn = self.settings.lock().unwrap();
        conn.execute(
            "INSERT INTO settings (_id, key, value, createdAt, updatedAt) VALUES (?1, ?2, ?3, ?4, ?4)",
            params![uuid_v4(), key, serde_json::to_string(value).unwrap_or_default(), now],
        )?;
        Ok(())
    }

    /// upsert（对应 NeDB update upsert:true）
    pub fn upsert_setting(&self, key: &str, value: &Value) -> rusqlite::Result<()> {
        let now = iso_now();
        let json = serde_json::to_string(value).unwrap_or_default();
        let conn = self.settings.lock().unwrap();
        conn.execute(
            "INSERT INTO settings (_id, key, value, createdAt, updatedAt)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(key) DO UPDATE SET value = ?3, updatedAt = ?4",
            params![uuid_v4(), key, json, now],
        )?;
        Ok(())
    }

    // ============ users ============

    pub(crate) fn row_to_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<User> {
        Ok(User {
            id: row.get("_id")?,
            username: row.get("username")?,
            password: row.get("password")?,
            role: row.get("role")?,
            status: row.get("status")?,
            require_password_change: row.get::<_, i64>("requirePasswordChange")? != 0,
            token_version: row.get("tokenVersion")?,
            created_at: row.get("createdAt")?,
            updated_at: row.get("updatedAt")?,
            last_login_at: row.get("lastLoginAt")?,
        })
    }

    pub fn insert_user(&self, user: &User) -> rusqlite::Result<()> {
        let conn = self.users.lock().unwrap();
        conn.execute(
            "INSERT INTO users (_id, username, password, role, status, requirePasswordChange, tokenVersion, createdAt, updatedAt, lastLoginAt)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                user.id,
                user.username,
                user.password,
                user.role,
                user.status,
                user.require_password_change as i64,
                user.token_version,
                user.created_at,
                user.updated_at,
                user.last_login_at
            ],
        )?;
        Ok(())
    }

    pub fn find_user_by_username(&self, username: &str) -> Option<User> {
        let conn = self.users.lock().unwrap();
        conn.query_row(
            "SELECT * FROM users WHERE username = ?1",
            params![username],
            Self::row_to_user,
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn find_user_by_id(&self, id: &str) -> Option<User> {
        let conn = self.users.lock().unwrap();
        conn.query_row(
            "SELECT * FROM users WHERE _id = ?1",
            params![id],
            Self::row_to_user,
        )
        .optional()
        .ok()
        .flatten()
    }

    /// status != 'disabled' 的用户
    pub fn find_user_by_id_active(&self, id: &str) -> Option<User> {
        let conn = self.users.lock().unwrap();
        conn.query_row(
            "SELECT * FROM users WHERE _id = ?1 AND status != 'disabled'",
            params![id],
            Self::row_to_user,
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn find_admin_not_disabled(&self) -> Option<User> {
        let conn = self.users.lock().unwrap();
        conn.query_row(
            "SELECT * FROM users WHERE role = 'admin' AND status != 'disabled' LIMIT 1",
            [],
            Self::row_to_user,
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn list_users(&self) -> Vec<User> {
        let conn = self.users.lock().unwrap();
        let mut stmt = match conn.prepare("SELECT * FROM users") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map([], Self::row_to_user);
        match rows {
            Ok(iter) => iter.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn count_active_admins(&self) -> i64 {
        let conn = self.users.lock().unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM users WHERE role = 'admin' AND status != 'disabled'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_user_set(
        &self,
        id: &str,
        username: Option<&str>,
        password: Option<&str>,
        role: Option<&str>,
        status: Option<&str>,
        require_password_change: Option<bool>,
        token_version: Option<i64>,
        last_login_at: Option<&str>,
    ) -> rusqlite::Result<()> {
        let now = iso_now();
        let conn = self.users.lock().unwrap();
        conn.execute(
            "UPDATE users SET
                updatedAt = ?2,
                username = CASE WHEN ?3 = 1 THEN ?4 ELSE username END,
                password = CASE WHEN ?5 = 1 THEN ?6 ELSE password END,
                role = CASE WHEN ?7 = 1 THEN ?8 ELSE role END,
                status = CASE WHEN ?9 = 1 THEN ?10 ELSE status END,
                requirePasswordChange = CASE WHEN ?11 = 1 THEN ?12 ELSE requirePasswordChange END,
                tokenVersion = CASE WHEN ?13 = 1 THEN ?14 ELSE tokenVersion END,
                lastLoginAt = CASE WHEN ?15 = 1 THEN ?16 ELSE lastLoginAt END
             WHERE _id = ?1",
            params![
                id,
                now,
                username.is_some() as i64,
                username.unwrap_or(""),
                password.is_some() as i64,
                password.unwrap_or(""),
                role.is_some() as i64,
                role.unwrap_or(""),
                status.is_some() as i64,
                status.unwrap_or(""),
                require_password_change.is_some() as i64,
                require_password_change.unwrap_or(false) as i64,
                token_version.is_some() as i64,
                token_version.unwrap_or(1),
                last_login_at.is_some() as i64,
                last_login_at.unwrap_or(""),
            ],
        )?;
        Ok(())
    }

    // ============ media ============

    pub(crate) fn row_to_media(row: &rusqlite::Row<'_>) -> rusqlite::Result<Media> {
        Ok(Media {
            id: row.get("_id")?,
            uuid: row.get("uuid")?,
            original_name: row.get("originalName")?,
            filename: row.get("filename")?,
            format: row.get("format")?,
            mime_type: row.get("mimeType")?,
            media_type: row.get("mediaType")?,
            size: row.get("size")?,
            width: row.get("width")?,
            height: row.get("height")?,
            duration: row.get("duration")?,
            poster: row.get("poster")?,
            cover_url: row.get("coverUrl")?,
            is_webp: row.get::<_, i64>("isWebp")? != 0,
            is_deleted: row.get::<_, i64>("isDeleted")? != 0,
            is_nsfw: row.get::<_, i64>("isNsfw")? != 0,
            visibility: row.get("visibility")?,
            owner_id: row.get("ownerId")?,
            owner_name: row.get("ownerName")?,
            owner_role: row.get("ownerRole")?,
            uploaded_by: row.get("uploadedBy")?,
            uploaded_by_type: row.get("uploadedByType")?,
            api_key_id: row.get("apiKeyId")?,
            source_url: row.get("sourceUrl")?,
            ip: row.get("ip")?,
            uploaded_at: row.get("uploadedAt")?,
            updated_at: row.get("updatedAt")?,
            moderation_status: row.get("moderationStatus")?,
            moderation_result: row
                .get::<_, Option<String>>("moderationResult")?
                .and_then(|s| serde_json::from_str(&s).ok()),
            moderation_error: row.get("moderationError")?,
            moderation_checked: row.get::<_, i64>("moderationChecked")? != 0,
            moderation_version: row.get("moderationVersion")?,
            deleted_at: row.get("deletedAt")?,
            deleted_by: row.get("deletedBy")?,
            unmarked_at: row.get("unmarkedAt")?,
            unmarked_by: row.get("unmarkedBy")?,
        })
    }

    pub fn insert_media(&self, media: &Media) -> rusqlite::Result<()> {
        let conn = self.media.lock().unwrap();
        let result = conn.execute(
            "INSERT INTO media (
                _id, uuid, originalName, filename, format, mimeType, mediaType, size, width, height,
                duration, poster, coverUrl, isWebp, isDeleted, isNsfw, visibility, ownerId, ownerName,
                ownerRole, uploadedBy, uploadedByType, apiKeyId, sourceUrl, ip, uploadedAt, updatedAt,
                moderationStatus, moderationResult, moderationChecked, moderationVersion
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31)",
            params![
                media.id, media.uuid, media.original_name, media.filename, media.format,
                media.mime_type, media.media_type, media.size, media.width, media.height,
                media.duration, media.poster, media.cover_url, media.is_webp as i64,
                media.is_deleted as i64, media.is_nsfw as i64, media.visibility,
                media.owner_id, media.owner_name, media.owner_role, media.uploaded_by,
                media.uploaded_by_type, media.api_key_id, media.source_url, media.ip,
                media.uploaded_at, media.updated_at, media.moderation_status,
                media.moderation_result.as_ref().map(|v| serde_json::to_string(v).unwrap_or_default()),
                media.moderation_checked as i64, media.moderation_version,
            ],
        );
        self.bump_generation();
        result?;
        Ok(())
    }

    /// 单事务写入 media + media_checksums（记录入库时的最终文件 SHA-256，供后续静态损坏校验）。
    pub fn insert_media_with_checksum(&self, media: &Media, sha256: &str) -> rusqlite::Result<()> {
        let mut conn = self.media.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO media (
                _id, uuid, originalName, filename, format, mimeType, mediaType, size, width, height,
                duration, poster, coverUrl, isWebp, isDeleted, isNsfw, visibility, ownerId, ownerName,
                ownerRole, uploadedBy, uploadedByType, apiKeyId, sourceUrl, ip, uploadedAt, updatedAt,
                moderationStatus, moderationResult, moderationChecked, moderationVersion
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31)",
            params![
                media.id, media.uuid, media.original_name, media.filename, media.format,
                media.mime_type, media.media_type, media.size, media.width, media.height,
                media.duration, media.poster, media.cover_url, media.is_webp as i64,
                media.is_deleted as i64, media.is_nsfw as i64, media.visibility,
                media.owner_id, media.owner_name, media.owner_role, media.uploaded_by,
                media.uploaded_by_type, media.api_key_id, media.source_url, media.ip,
                media.uploaded_at, media.updated_at, media.moderation_status,
                media.moderation_result.as_ref().map(|v| serde_json::to_string(v).unwrap_or_default()),
                media.moderation_checked as i64, media.moderation_version,
            ],
        )?;
        if !sha256.is_empty() {
            tx.execute(
                "INSERT OR REPLACE INTO media_checksums (mediaId, sha256, size, createdAt) VALUES (?1, ?2, ?3, ?4)",
                params![media.id, sha256, media.size, media.uploaded_at],
            )?;
        }
        tx.commit()?;
        self.bump_generation();
        Ok(())
    }

    pub fn get_media_checksum(&self, media_id: &str) -> Option<String> {
        let conn = self.media.lock().unwrap();
        conn.query_row(
            "SELECT sha256 FROM media_checksums WHERE mediaId = ?1",
            params![media_id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn upsert_media_checksum(&self, media_id: &str, sha256: &str, size: i64, created_at: &str) {
        let conn = self.media.lock().unwrap();
        let _ = conn.execute(
            "INSERT OR REPLACE INTO media_checksums (mediaId, sha256, size, createdAt) VALUES (?1, ?2, ?3, ?4)",
            params![media_id, sha256, size, created_at],
        );
    }

    pub fn delete_media_checksum(&self, media_id: &str) {
        let conn = self.media.lock().unwrap();
        let _ = conn.execute(
            "DELETE FROM media_checksums WHERE mediaId = ?1",
            params![media_id],
        );
    }

    pub fn find_media_by_uuid(&self, uuid: &str) -> Option<Media> {
        let conn = self.media.lock().unwrap();
        match conn
            .query_row(
                "SELECT * FROM media WHERE uuid = ?1",
                params![uuid],
                Self::row_to_media,
            )
            .optional()
        {
            Ok(v) => v,
            Err(e) => {
                crate::log_error!("[Database] 读取 media(uuid={}) 行解析失败: {}", uuid, e);
                None
            }
        }
    }

    pub fn find_media_by_id(&self, id: &str) -> Option<Media> {
        let conn = self.media.lock().unwrap();
        match conn
            .query_row(
                "SELECT * FROM media WHERE _id = ?1",
                params![id],
                Self::row_to_media,
            )
            .optional()
        {
            Ok(v) => v,
            Err(e) => {
                crate::log_error!("[Database] 读取 media(_id={}) 行解析失败: {}", id, e);
                None
            }
        }
    }

    pub fn find_media_by_ids_not_deleted(&self, ids: &[String]) -> Vec<Media> {
        if ids.is_empty() {
            return Vec::new();
        }
        let conn = self.media.lock().unwrap();
        let mut placeholders = Vec::new();
        for (i, _) in ids.iter().enumerate() {
            if i > 0 {
                placeholders.push(',');
            }
            placeholders.push('?');
        }
        let sql = format!(
            "SELECT * FROM media WHERE _id IN ({}) AND isDeleted = 0",
            placeholders.iter().collect::<String>()
        );
        let mut stmt = match conn.prepare(&sql) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let params_vec: Vec<&dyn rusqlite::ToSql> =
            ids.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
        let rows = stmt.query_map(params_vec.as_slice(), Self::row_to_media);
        match rows {
            Ok(iter) => iter.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// 条件更新受影响行数（区分 SQL 错误与 0 行未命中）
    pub fn try_execute_media(
        &self,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> rusqlite::Result<i64> {
        let conn = self.media.lock().unwrap();
        let n = conn.execute(sql, params)?;
        self.bump_generation();
        Ok(n as i64)
    }

    /// 条件更新受影响行数（后台容错调用，失败时记录日志）
    pub fn execute_media(&self, sql: &str, params: &[&dyn rusqlite::ToSql]) -> i64 {
        match self.try_execute_media(sql, params) {
            Ok(n) => n,
            Err(e) => {
                crate::log_error!("[Database] media 写入失败: {}", e);
                0
            }
        }
    }

    /// 只读查询（不 bump generation）
    pub fn query_media(&self, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Vec<Media> {
        let conn = self.media.lock().unwrap();
        let mut stmt = match conn.prepare(sql) {
            Ok(s) => s,
            Err(e) => {
                crate::log_error!("[Database] media 查询准备失败: {}", e);
                return Vec::new();
            }
        };
        let rows = stmt.query_map(params, Self::row_to_media);
        match rows {
            Ok(iter) => {
                let mut out = Vec::new();
                for item in iter {
                    match item {
                        Ok(m) => out.push(m),
                        Err(e) => {
                            crate::log_error!(
                                "[Database] media 列表行解析失败（已跳过损坏行）: {}",
                                e
                            );
                        }
                    }
                }
                out
            }
            Err(e) => {
                crate::log_error!("[Database] media 查询失败: {}", e);
                Vec::new()
            }
        }
    }

    pub fn count_media_where(&self, where_sql: &str, params: &[&dyn rusqlite::ToSql]) -> i64 {
        let conn = self.media.lock().unwrap();
        let sql = format!("SELECT COUNT(*) FROM media WHERE {}", where_sql);
        let mut stmt = match conn.prepare(&sql) {
            Ok(s) => s,
            Err(_) => return 0,
        };
        stmt.query_row(params, |r| r.get::<_, i64>(0)).unwrap_or(0)
    }

    pub fn try_count_deleted(&self) -> rusqlite::Result<i64> {
        let conn = self.media.lock().unwrap();
        conn.query_row("SELECT COUNT(*) FROM media WHERE isDeleted = 1", [], |r| {
            r.get::<_, i64>(0)
        })
    }

    /// 单次聚合查询全部媒体统计（替代 8 次全表扫描，同时修复 deletedSize 缺少 SUM 的问题）。
    pub fn try_media_stats_agg(&self) -> rusqlite::Result<MediaStatsAgg> {
        let conn = self.media.lock().unwrap();
        conn.query_row(
            "SELECT
                COALESCE(SUM(size), 0),
                COALESCE(SUM(CASE WHEN isDeleted = 1 THEN size ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN isDeleted = 1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN isDeleted = 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN isDeleted = 0 AND visibility = 'public' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN isDeleted = 0 AND visibility = 'private' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN isDeleted = 0 AND mediaType != 'video' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN isDeleted = 0 AND mediaType = 'video' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN moderationStatus = 'completed' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN isNsfw = 1 THEN 1 ELSE 0 END), 0)
             FROM media",
            [],
            |r| {
                Ok(MediaStatsAgg {
                    total_size: r.get(0)?,
                    deleted_size: r.get(1)?,
                    deleted_media: r.get(2)?,
                    total_images: r.get(3)?,
                    public_images: r.get(4)?,
                    private_images: r.get(5)?,
                    image_count: r.get(6)?,
                    video_count: r.get(7)?,
                    moderated: r.get(8)?,
                    nsfw: r.get(9)?,
                })
            },
        )
    }

    pub fn find_purge_items(&self, kind: &str) -> Vec<Media> {
        let sql = if kind == "trash" {
            "SELECT * FROM media WHERE isDeleted = 1 ORDER BY _id ASC"
        } else {
            "SELECT * FROM media WHERE isNsfw = 1 ORDER BY _id ASC"
        };
        self.query_media(sql, &[])
    }

    /// 回插（文件删除失败时恢复记录）
    pub fn reinsert_media(&self, media: &Media) {
        let _ = self.insert_media(media);
    }

    pub fn find_failed_media_not_deleted(&self) -> Vec<Media> {
        self.query_media(
            "SELECT * FROM media WHERE isDeleted = 0 AND moderationStatus = 'failed' ORDER BY _id ASC",
            &[],
        )
    }

    pub fn find_soft_deleted_expired(&self, cutoff: &str) -> Vec<Media> {
        self.query_media(
            "SELECT * FROM media WHERE isDeleted = 1 AND deletedAt < ?1 ORDER BY _id ASC",
            &[&cutoff],
        )
    }

    // ============ apikeys ============

    pub(crate) fn row_to_apikey(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApiKey> {
        Ok(ApiKey {
            id: row.get("_id")?,
            key: row.get("key")?,
            key_prefix: row.get("keyPrefix")?,
            name: row.get("name")?,
            is_default: row.get::<_, i64>("isDefault")? != 0,
            enabled: row.get::<_, i64>("enabled")? != 0,
            owner_user_id: row.get("ownerUserId")?,
            owner_username: row.get("ownerUsername")?,
            created_at: row.get("createdAt")?,
            updated_at: row.get("updatedAt")?,
        })
    }

    pub fn insert_apikey(&self, key: &ApiKey) -> rusqlite::Result<()> {
        let conn = self.apikeys.lock().unwrap();
        conn.execute(
            "INSERT INTO apikeys (_id, key, keyPrefix, name, isDefault, enabled, ownerUserId, ownerUsername, createdAt, updatedAt)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                key.id, key.key, key.key_prefix, key.name, key.is_default as i64,
                key.enabled as i64, key.owner_user_id, key.owner_username, key.created_at, key.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn find_apikey_by_id(&self, id: &str) -> Option<ApiKey> {
        let conn = self.apikeys.lock().unwrap();
        conn.query_row(
            "SELECT * FROM apikeys WHERE _id = ?1",
            params![id],
            Self::row_to_apikey,
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn find_apikey_by_hash_enabled(&self, hash: &str) -> Option<ApiKey> {
        let conn = self.apikeys.lock().unwrap();
        conn.query_row(
            "SELECT * FROM apikeys WHERE key = ?1 AND enabled = 1",
            params![hash],
            Self::row_to_apikey,
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn find_default_apikey(&self) -> Option<ApiKey> {
        let conn = self.apikeys.lock().unwrap();
        conn.query_row(
            "SELECT * FROM apikeys WHERE isDefault = 1 LIMIT 1",
            [],
            Self::row_to_apikey,
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn list_apikeys(&self) -> Vec<ApiKey> {
        let conn = self.apikeys.lock().unwrap();
        let mut stmt = match conn.prepare("SELECT * FROM apikeys") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map([], Self::row_to_apikey);
        match rows {
            Ok(iter) => iter.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_apikey_set(
        &self,
        id: &str,
        name: Option<&str>,
        key: Option<&str>,
        key_prefix: Option<&str>,
        enabled: Option<bool>,
        owner_user_id: Option<Option<&str>>,
        owner_username: Option<Option<&str>>,
    ) -> rusqlite::Result<()> {
        use rusqlite::types::Value as SqlValue;
        let now = iso_now();
        // Some(None) 解绑 → SQL NULL；None → 保持不变（CASE 守卫为 0）
        let owner_val = match owner_user_id {
            None => SqlValue::Integer(0), // 守卫位不触发，占位
            Some(None) => SqlValue::Null,
            Some(Some(s)) => SqlValue::Text(s.to_string()),
        };
        let owner_name_val = match owner_username {
            None => SqlValue::Integer(0),
            Some(None) => SqlValue::Null,
            Some(Some(s)) => SqlValue::Text(s.to_string()),
        };
        let conn = self.apikeys.lock().unwrap();
        conn.execute(
            "UPDATE apikeys SET
                updatedAt = ?2,
                name = CASE WHEN ?3 = 1 THEN ?4 ELSE name END,
                key = CASE WHEN ?5 = 1 THEN ?6 ELSE key END,
                keyPrefix = CASE WHEN ?7 = 1 THEN ?8 ELSE keyPrefix END,
                enabled = CASE WHEN ?9 = 1 THEN ?10 ELSE enabled END,
                ownerUserId = CASE WHEN ?11 = 1 THEN ?12 ELSE ownerUserId END,
                ownerUsername = CASE WHEN ?13 = 1 THEN ?14 ELSE ownerUsername END
             WHERE _id = ?1",
            params![
                id,
                now,
                name.is_some() as i64,
                name.unwrap_or(""),
                key.is_some() as i64,
                key.unwrap_or(""),
                key_prefix.is_some() as i64,
                key_prefix.unwrap_or(""),
                enabled.is_some() as i64,
                enabled.unwrap_or(false) as i64,
                owner_user_id.is_some() as i64,
                owner_val,
                owner_username.is_some() as i64,
                owner_name_val,
            ],
        )?;
        Ok(())
    }

    pub fn delete_apikey(&self, id: &str) -> rusqlite::Result<usize> {
        let conn = self.apikeys.lock().unwrap();
        let n = conn.execute("DELETE FROM apikeys WHERE _id = ?1", params![id])?;
        Ok(n)
    }

    /// 用户改名级联：apikeys.ownerUsername
    pub fn cascade_rename_apikeys(&self, owner_id: &str, username: &str) {
        let conn = self.apikeys.lock().unwrap();
        let _ = conn.execute(
            "UPDATE apikeys SET ownerUsername = ?2 WHERE ownerUserId = ?1",
            params![owner_id, username],
        );
    }

    // ============ moderation_tasks ============

    pub(crate) fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<ModerationTask> {
        Ok(ModerationTask {
            id: row.get("_id")?,
            image_id: row.get("imageId")?,
            image_uuid: row.get("imageUuid")?,
            filename: row.get("filename")?,
            version: row.get("version")?,
            status: row.get("status")?,
            claim_token: row.get("claimToken")?,
            retry_count: row.get("retryCount")?,
            result: row
                .get::<_, Option<String>>("result")?
                .and_then(|s| serde_json::from_str(&s).ok()),
            error: row.get("error")?,
            created_at: row.get("createdAt")?,
            updated_at: row.get("updatedAt")?,
        })
    }

    pub fn insert_task(&self, task: &ModerationTask) -> rusqlite::Result<()> {
        let conn = self.moderation_tasks.lock().unwrap();
        conn.execute(
            "INSERT INTO moderation_tasks (_id, imageId, imageUuid, filename, version, status, claimToken, retryCount, result, error, createdAt, updatedAt)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![
                task.id, task.image_id, task.image_uuid, task.filename, task.version,
                task.status, task.claim_token, task.retry_count,
                task.result.as_ref().map(|v| serde_json::to_string(v).unwrap_or_default()),
                task.error, task.created_at, task.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn try_execute_tasks(
        &self,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> rusqlite::Result<i64> {
        let conn = self.moderation_tasks.lock().unwrap();
        Ok(conn.execute(sql, params)? as i64)
    }

    pub fn execute_tasks(&self, sql: &str, params: &[&dyn rusqlite::ToSql]) -> i64 {
        match self.try_execute_tasks(sql, params) {
            Ok(n) => n,
            Err(e) => {
                crate::log_error!("[Database] moderation_tasks 写入失败: {}", e);
                0
            }
        }
    }

    pub fn query_tasks(&self, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Vec<ModerationTask> {
        let conn = self.moderation_tasks.lock().unwrap();
        let mut stmt = match conn.prepare(sql) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map(params, Self::row_to_task);
        match rows {
            Ok(iter) => iter.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn find_next_claimable_task(&self) -> Option<ModerationTask> {
        self.query_tasks(
            "SELECT * FROM moderation_tasks WHERE status IN ('pending','failed') ORDER BY createdAt ASC LIMIT 1",
            &[],
        )
        .into_iter()
        .next()
    }

    pub fn find_active_task_by_image(&self, image_id: &str) -> Option<ModerationTask> {
        self.query_tasks(
            "SELECT * FROM moderation_tasks WHERE imageId = ?1 AND status IN ('pending','processing','failed') LIMIT 1",
            &[&image_id],
        )
        .into_iter()
        .next()
    }

    pub fn count_tasks_by_status(&self, status: &str) -> i64 {
        let conn = self.moderation_tasks.lock().unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM moderation_tasks WHERE status = ?1",
            params![status],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
    }

    // ============ ip_blacklist ============

    pub(crate) fn row_to_blacklist(row: &rusqlite::Row<'_>) -> rusqlite::Result<BlacklistRecord> {
        Ok(BlacklistRecord {
            id: row.get("_id")?,
            ip: row.get("ip")?,
            reason: row.get("reason")?,
            created_at: row.get("createdAt")?,
        })
    }

    pub fn is_blacklisted(&self, ip: &str) -> bool {
        let conn = self.ip_blacklist.lock().unwrap();
        conn.query_row(
            "SELECT 1 FROM ip_blacklist WHERE ip = ?1",
            params![ip],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten()
        .is_some()
    }

    pub fn find_blacklist_by_ip(&self, ip: &str) -> Option<BlacklistRecord> {
        let conn = self.ip_blacklist.lock().unwrap();
        conn.query_row(
            "SELECT * FROM ip_blacklist WHERE ip = ?1",
            params![ip],
            Self::row_to_blacklist,
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn insert_blacklist(&self, record: &BlacklistRecord) -> rusqlite::Result<()> {
        let conn = self.ip_blacklist.lock().unwrap();
        conn.execute(
            "INSERT INTO ip_blacklist (_id, ip, reason, createdAt) VALUES (?1,?2,?3,?4)",
            params![record.id, record.ip, record.reason, record.created_at],
        )?;
        Ok(())
    }

    pub fn delete_blacklist_by_id(&self, id: &str) -> rusqlite::Result<Option<BlacklistRecord>> {
        let conn = self.ip_blacklist.lock().unwrap();
        let record = conn
            .query_row(
                "SELECT * FROM ip_blacklist WHERE _id = ?1",
                params![id],
                Self::row_to_blacklist,
            )
            .optional()?;
        if record.is_some() {
            conn.execute("DELETE FROM ip_blacklist WHERE _id = ?1", params![id])?;
        }
        Ok(record)
    }

    pub fn blacklist_page(&self, page: i64, limit: i64) -> (i64, Vec<BlacklistRecord>) {
        let conn = self.ip_blacklist.lock().unwrap();
        let total = conn
            .query_row("SELECT COUNT(*) FROM ip_blacklist", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_or(0);
        let mut stmt = match conn
            .prepare("SELECT * FROM ip_blacklist ORDER BY createdAt DESC LIMIT ?1 OFFSET ?2")
        {
            Ok(s) => s,
            Err(_) => return (total, Vec::new()),
        };
        let rows = stmt.query_map(params![limit, (page - 1) * limit], Self::row_to_blacklist);
        let items = match rows {
            Ok(iter) => iter.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        };
        (total, items)
    }

    // ============ purge 快照 ============

    pub fn purge_snapshot(&self, kind: &str) -> (String, Vec<Media>) {
        let items = self.find_purge_items(kind);
        let purge_items: Vec<PurgeItem> = items
            .iter()
            .map(|m| PurgeItem {
                id: m.id.clone(),
                updated_at: if m.updated_at.is_empty() {
                    None
                } else {
                    Some(m.updated_at.clone())
                },
                deleted_at: m.deleted_at.clone(),
                filename: m.filename.clone(),
                size: m.size,
            })
            .collect();
        let revision = PurgeItem::revision_hash(kind, &purge_items);
        (revision, items)
    }
}
