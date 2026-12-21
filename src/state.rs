//! 进程级共享状态：限流窗口、播放授权、上传并发槽位、首页缓存、统计缓存、TIFF 预览并发。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicUsize;
use std::sync::Mutex;
use std::time::Instant;

use serde_json::Value;

use crate::config::Config;
use crate::db::Db;

/// 固定 60s 窗口限流（rateLimit.js 对等）。
pub struct RateLimiter {
    /// key = `${type}:${identifier}` → (count, start_ms)
    entries: Mutex<HashMap<String, (u64, u64)>>,
}

#[derive(Debug, Clone)]
pub struct RateResult {
    pub allowed: bool,
    pub remaining: u64,
    pub retry_after: Option<u64>,
}

const MAX_RATE_LIMIT_ENTRIES: usize = 10000;

impl RateLimiter {
    fn new() -> Self {
        RateLimiter { entries: Mutex::new(HashMap::new()) }
    }

    pub fn check(&self, typ: &str, identifier: &str, limit: u64) -> RateResult {
        let key = format!("{}:{}", typ, identifier);
        let now = js_now();
        let mut entries = self.entries.lock().unwrap();

        let entry = entries.get_mut(&key);
        match entry {
            None => {
                // evictIfNeeded：超帽时先清理过期条目，仍超则任意逐出
                if entries.len() >= MAX_RATE_LIMIT_ENTRIES {
                    entries.retain(|_, (_, start)| now - *start <= 60000);
                    while entries.len() >= MAX_RATE_LIMIT_ENTRIES {
                        if let Some(k) = entries.keys().next().cloned() {
                            entries.remove(&k);
                        } else {
                            break;
                        }
                    }
                }
                entries.insert(key, (1, now));
                RateResult { allowed: true, remaining: limit.saturating_sub(1), retry_after: None }
            }
            Some((count, start)) => {
                if now - *start > 60000 {
                    *count = 1;
                    *start = now;
                    return RateResult { allowed: true, remaining: limit.saturating_sub(1), retry_after: None };
                }
                if *count >= limit {
                    return RateResult {
                        allowed: false,
                        remaining: 0,
                        retry_after: Some(((( *start + 60000) - now) as f64 / 1000.0).ceil().max(1.0) as u64),
                    };
                }
                *count += 1;
                RateResult { allowed: true, remaining: limit.saturating_sub(*count), retry_after: None }
            }
        }
    }
}

/// JS Date.now()（Unix 毫秒）。
pub fn js_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 播放授权（playback.js）：cookie `oneimg-play` → {token, videos, until}。
pub struct PlaybackGrant {
    pub token: String,
    /// 保序去重（JS Set 插入序 + 逐出最旧）
    pub videos: Vec<String>,
    pub until: u64,
}

#[derive(Default)]
pub struct UploadCaps {
    pub public: u32,
    pub authenticated: u32,
    pub url_import: u32,
}

pub struct AppState {
    pub config: Config,
    pub db: Db,
    pub rate_limiter: RateLimiter,
    /// markUploadStart/End 每类型每 IP 引用计数
    pub uploading_clients: Mutex<HashMap<String, u64>>,
    /// upload-cap 中间件的三通道并发槽位（各 2）
    pub upload_caps: Mutex<UploadCaps>,
    /// listVisibleMedia 第一页缓存（page===1 && limit===20，LRU 32，按媒体代数失效）
    pub first_pages: Mutex<Vec<(String, u64, Value)>>,
    /// getMediaStats 缓存（60s，按媒体代数）
    pub stats_cache: Mutex<(i64, Option<(u64, Value, Instant)>)>,
    /// 播放授权表（保序：Vec<(id, Grant)>）
    pub playback_grants: Mutex<Vec<(String, PlaybackGrant)>>,
    /// TIFF 预览：in-flight 文件名集合
    pub preview_inflight: Mutex<HashSet<String>>,
    /// TIFF 预览：活跃构建数（上限 2）
    pub preview_active: AtomicUsize,
    /// 普通出站 HTTP 客户端（版本检查 / Telegram / Server酱）
    pub http: reqwest::Client,
    /// 进程启动时间（ISO）
    pub started_at: String,
}

impl AppState {
    pub fn new(config: Config, db: Db) -> AppState {
        let http = reqwest::Client::builder()
            .build()
            .expect("构建 HTTP 客户端失败");
        AppState {
            config,
            db,
            rate_limiter: RateLimiter::new(),
            uploading_clients: Mutex::new(HashMap::new()),
            upload_caps: Mutex::new(UploadCaps::default()),
            first_pages: Mutex::new(Vec::new()),
            stats_cache: Mutex::new((-1, None)),
            playback_grants: Mutex::new(Vec::new()),
            preview_inflight: Mutex::new(HashSet::new()),
            preview_active: AtomicUsize::new(0),
            http,
            started_at: crate::utils::iso_now(),
        }
    }

    pub fn check_rate_limit(&self, typ: &str, identifier: &str, limit: u64) -> RateResult {
        self.rate_limiter.check(typ, identifier, limit)
    }

    // ---- 公共上传串行门（allowConcurrent=false 时同 IP 一次一个）----

    pub fn check_public_concurrency(&self, identifier: &str) -> bool {
        let key = format!("public:{}", identifier);
        !self.uploading_clients.lock().unwrap().contains_key(&key)
    }

    pub fn mark_upload_start(&self, typ: &str, identifier: &str) {
        let key = format!("{}:{}", typ, identifier);
        let mut map = self.uploading_clients.lock().unwrap();
        *map.entry(key).or_insert(0) += 1;
    }

    pub fn mark_upload_end(&self, typ: &str, identifier: &str) {
        let key = format!("{}:{}", typ, identifier);
        let mut map = self.uploading_clients.lock().unwrap();
        match map.get_mut(&key) {
            Some(v) if *v <= 1 => {
                map.remove(&key);
            }
            Some(v) => *v -= 1,
            None => {}
        }
    }

    // ---- upload-cap 槽位（POST 通道并发 2/2/2）----

    /// 尝试占用；返回 false = 已满（429）
    pub fn acquire_upload_slot(&self, bucket: &str) -> bool {
        let mut caps = self.upload_caps.lock().unwrap();
        let active = match bucket {
            "public" => &mut caps.public,
            "authenticated" => &mut caps.authenticated,
            _ => &mut caps.url_import,
        };
        if *active >= 2 {
            return false;
        }
        *active += 1;
        true
    }

    pub fn release_upload_slot(&self, bucket: &str) {
        let mut caps = self.upload_caps.lock().unwrap();
        let active = match bucket {
            "public" => &mut caps.public,
            "authenticated" => &mut caps.authenticated,
            _ => &mut caps.url_import,
        };
        *active = active.saturating_sub(1);
    }

    // ---- 首页缓存（listVisibleMedia 仅 page=1&limit=20 缓存，LRU 32）----

    pub fn first_page_cache_get(&self, key: &str, generation: u64) -> Option<Value> {
        let cache = self.first_pages.lock().unwrap();
        for (k, gen, data) in cache.iter() {
            if k == key && *gen == generation {
                return Some(data.clone());
            }
        }
        None
    }

    pub fn first_page_cache_put(&self, key: &str, generation: u64, data: Value) {
        let mut cache = self.first_pages.lock().unwrap();
        if cache.len() >= 32 {
            cache.remove(0);
        }
        cache.push((key.to_string(), generation, data));
    }

    pub fn clear_first_page_cache(&self) {
        self.first_pages.lock().unwrap().clear();
    }

    // ---- 播放授权 ----

    pub fn grant_playback(&self, cookie_id: Option<&str>, token: &str, uuid: &str) -> String {
        let now = js_now();
        let mut grants = self.playback_grants.lock().unwrap();
        // clean()：过期清理
        grants.retain(|(_, g)| g.until >= now);

        let mut id = cookie_id.unwrap_or("").to_string();
        let existing = grants.iter().position(|(gid, g)| gid == &id && g.token == token);
        let idx = match existing {
            Some(i) => i,
            None => {
                id = crate::utils::uuid_v4();
                if grants.len() >= 1024 {
                    grants.remove(0);
                }
                grants.push((
                    id.clone(),
                    PlaybackGrant { token: token.to_string(), videos: Vec::new(), until: now },
                ));
                grants.len() - 1
            }
        };

        let grant = &mut grants[idx].1;
        grant.until = now + 3600000;
        if !grant.videos.contains(&uuid.to_string()) {
            if grant.videos.len() >= 512 {
                grant.videos.remove(0);
            }
            grant.videos.push(uuid.to_string());
        }
        id
    }

    /// playbackUser：授权存在、未过期、视频在集合中 → 校验绑定 JWT。
    pub fn playback_user(&self, cookie_id: Option<&str>, uuid: &str) -> Option<crate::auth::AuthUser> {
        let now = js_now();
        let grants = self.playback_grants.lock().unwrap();
        let (gid, grant) = grants.iter().find(|(gid, _)| Some(gid.as_str()) == cookie_id)?;
        let _ = gid;
        if grant.until < now || !grant.videos.iter().any(|v| v == uuid) {
            return None;
        }
        crate::auth::verify_token(self, &grant.token)
    }

    pub fn revoke_playback(&self, cookie_id: Option<&str>) {
        if let Some(id) = cookie_id {
            let mut grants = self.playback_grants.lock().unwrap();
            grants.retain(|(gid, _)| gid != id);
        }
    }

    /// 请求是否 HTTPS（cookie secure 判定）：直连 TLS 或 TRUST_PROXY 且 x-forwarded-proto: https
    pub fn is_secure_request(&self, headers: &axum::http::HeaderMap, tls: bool) -> bool {
        if tls {
            return true;
        }
        if self.config.trust_proxy {
            return headers
                .get("x-forwarded-proto")
                .and_then(|v| v.to_str().ok())
                .map(|v| v == "https")
                .unwrap_or(false);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rate_limit_window() {
        let limiter = RateLimiter::new();
        for i in 0..5 {
            let r = limiter.check("login", "login:1.2.3.4", 5);
            assert!(r.allowed, "第 {} 次应放行", i + 1);
        }
        let blocked = limiter.check("login", "login:1.2.3.4", 5);
        assert!(!blocked.allowed);
        assert!(blocked.retry_after.unwrap() >= 1);
        // 其他标识符不受影响
        assert!(limiter.check("login", "login:5.6.7.8", 5).allowed);
        // 独立窗口键
        let limiter2 = RateLimiter::new();
        for _ in 0..3 {
            assert!(limiter2.check("login-user", "bob", 10).allowed);
        }
    }

    #[test]
    fn test_concurrency_marks() {
        let state = test_state();
        assert!(state.check_public_concurrency("1.1.1.1"));
        state.mark_upload_start("public", "1.1.1.1");
        assert!(!state.check_public_concurrency("1.1.1.1"));
        assert!(state.check_public_concurrency("2.2.2.2"));
        // 引用计数：嵌套标记后需要两次释放
        state.mark_upload_start("public", "1.1.1.1");
        state.mark_upload_end("public", "1.1.1.1");
        assert!(!state.check_public_concurrency("1.1.1.1"));
        state.mark_upload_end("public", "1.1.1.1");
        assert!(state.check_public_concurrency("1.1.1.1"));
    }

    #[test]
    fn test_upload_slots() {
        let state = test_state();
        assert!(state.acquire_upload_slot("public"));
        assert!(state.acquire_upload_slot("public"));
        assert!(!state.acquire_upload_slot("public"), "第三个应 429");
        assert!(state.acquire_upload_slot("authenticated"), "通道隔离");
        state.release_upload_slot("public");
        assert!(state.acquire_upload_slot("public"));
    }

    #[test]
    fn test_playback_grants() {
        let state = test_state();
        // cookie 对应授权不存在 → 生成新 id（JS: grants.get(id)?.token !== token）
        let id = state.grant_playback(Some("cookie-1"), "tokenA", "uuid-1");
        assert_ne!(id, "cookie-1");
        // 同 cookie 同 token → 复用授权
        let id_again = state.grant_playback(Some(&id), "tokenA", "uuid-2");
        assert_eq!(id, id_again);
        // token 变化 → 新授权 id
        let id2 = state.grant_playback(Some(&id), "tokenB", "uuid-3");
        assert_ne!(id, id2);
        // 未授权视频
        assert!(state.playback_user(Some(&id2), "uuid-99").is_none());
        // 无效 token 绑定
        assert!(state.playback_user(Some(&id2), "uuid-3").is_none());
        state.revoke_playback(Some(&id2));
        assert!(state.playback_user(Some(&id2), "uuid-3").is_none());
    }

    fn test_state() -> AppState {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Db::open(dir.path());
        let mut config = crate::config::Config::from_env();
        config.data_root = dir.path().to_path_buf();
        config.jwt_secret = Some("test-secret".into());
        config.trust_proxy = false;
        AppState::new(config, db)
    }
}
