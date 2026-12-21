//! oneimg-rs：oneimg-new v2.4.0 服务端的 Rust 1:1 对等实现。
//!
//! 启动序（main.rs）：配置 → DB init+建表 → bootstrap（默认管理员/Key/设置）→ 调度器 → bind。

mod announce;
mod auth;
mod body;
mod bootstrap;
mod channels;
mod config;
mod db;
mod error;
mod formats;
mod imageproc;
mod media_service;
mod models;
mod moderation;
mod multipart;
mod netguard;
mod notify;
mod policy;
mod routes;
mod scheduler;
mod secretbox;
mod sniff;
mod spa;
mod state;
mod url_import;
mod utils;

use std::net::SocketAddr;
use std::sync::Arc;

#[tokio::main]
async fn main() {
    let config = config::Config::from_env();

    // 数据目录（db/uploads/cache）
    let db_dir = config.db_dir();
    let uploads_dir = config.uploads_dir();
    let cache_dir = config.cache_dir();
    for dir in [&db_dir, &uploads_dir, &cache_dir] {
        if let Err(e) = std::fs::create_dir_all(dir) {
            log_error!("[Database] 创建数据目录失败: {}", e);
            std::process::exit(1);
        }
    }
    log_info!("[Database] 数据目录: {}", db_dir.display());

    let db = db::Db::open(&db_dir);
    let state = Arc::new(state::AppState::new(config, db));

    // Nitro 00-db-ready 语义：bind 前完成初始化
    bootstrap::init_database(&state);

    // 定时任务插件（审核处理器 + 每日维护 + 每小时重试 + 逾期检查）
    scheduler::start(&state);

    let addr: SocketAddr = format!("{}:{}", state.config.host, state.config.port)
        .parse()
        .unwrap_or_else(|_| "0.0.0.0:8888".parse().unwrap());

    let app = routes::build_router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .unwrap_or_else(|e| {
            log_error!("[Server] 端口绑定失败 {}: {}", addr, e);
            std::process::exit(1);
        });
    log_info!("[Server] oneimg-rs v{} 监听 http://{}", env!("CARGO_PKG_VERSION"), addr);

    axum::serve(listener, app)
        .await
        .unwrap_or_else(|e| {
            log_error!("[Server] 服务异常退出: {}", e);
            std::process::exit(1);
        });
}
