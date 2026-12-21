//! 环境变量与数据目录解析（与 oneimg-new v2.4.0 对齐）。
//!
//! 数据目录优先级（db.js / media.js）：
//! 1. ONEIMG_DATA_DIR（指向"数据根目录"，库文件位于其下 db/ 子目录）
//! 2. 生产环境默认 /app
//! 3. 开发环境默认 cwd()
//!
//! 环境变量与原版同名：JWT_SECRET / ONEIMG_SECRET_KEY / ONEIMG_DATA_DIR /
//! TRUST_PROXY / NSFWDET_API_KEY / NSFW_DETECTOR_API_KEY / TELEGRAM_API_URL /
//! ONEIMG_SPOOF_REFERER / HOST / PORT。

use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    /// 数据根目录（uploads/cache/db 均在其下）
    pub data_root: PathBuf,
    pub jwt_secret: Option<String>,
    pub oneimg_secret_key: Option<String>,
    pub trust_proxy: bool,
    pub spoof_referer: bool,
    pub nsfwdet_api_key: Option<String>,
    pub nsfw_detector_api_key: Option<String>,
    pub telegram_api_url: String,
    pub host: String,
    pub port: u16,
}

impl Config {
    pub fn from_env() -> Config {
        let data_root = match std::env::var("ONEIMG_DATA_DIR") {
            Ok(v) if !v.trim().is_empty() => PathBuf::from(v),
            _ => {
                if std::env::var("NODE_ENV").unwrap_or_default() == "production" {
                    PathBuf::from("/app")
                } else {
                    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                }
            }
        };

        let host = std::env::var("HOST").unwrap_or_else(|_| "0.0.0.0".to_string());
        let port: u16 = std::env::var("PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(8888);

        // 与 nuxt.config（runtimeConfig 无定义、Nitro 默认）对齐：无 NITRO_* 时回退 HOST/PORT
        let host = std::env::var("NITRO_HOST").unwrap_or(host);
        let port = std::env::var("NITRO_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(port);

        Config {
            data_root,
            jwt_secret: std::env::var("JWT_SECRET")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            oneimg_secret_key: std::env::var("ONEIMG_SECRET_KEY")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            trust_proxy: std::env::var("TRUST_PROXY").as_deref() == Ok("1"),
            spoof_referer: std::env::var("ONEIMG_SPOOF_REFERER").as_deref() == Ok("1"),
            nsfwdet_api_key: std::env::var("NSFWDET_API_KEY")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            nsfw_detector_api_key: std::env::var("NSFW_DETECTOR_API_KEY")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            telegram_api_url: std::env::var("TELEGRAM_API_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "https://api.telegram.org".to_string()),
            host,
            port,
        }
    }

    pub fn db_dir(&self) -> PathBuf {
        self.data_root.join("db")
    }
    pub fn uploads_dir(&self) -> PathBuf {
        self.data_root.join("uploads")
    }
    pub fn cache_dir(&self) -> PathBuf {
        self.data_root.join("cache")
    }
}
