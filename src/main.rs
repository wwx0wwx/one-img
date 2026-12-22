//! oneimg-rs：oneimg-new v2.4.0 服务端的 Rust 1:1 对等实现。
//!
//! 启动序（main.rs）：配置 → DB init+建表 → bootstrap（默认管理员/Key/设置）→ 调度器 → bind。

mod announce;
mod auth;
mod body;
mod bootstrap;
mod channels;
mod commands;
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
#[cfg(test)]
mod regression_tests;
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
    // 管理子命令（离线工具：不启动服务）
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("reset-password") => {
            std::process::exit(commands::reset_password(args.get(2).map(|s| s.as_str())))
        }
        Some("check-data") => std::process::exit(commands::check_data(&args[2..])),
        Some("snapshot-db") => std::process::exit(commands::snapshot_db(&args[2..])),
        Some("backfill-sha256") => std::process::exit(commands::backfill_sha256(&args[2..])),
        Some("--help") | Some("-h") | Some("help") => {
            commands::usage();
            std::process::exit(0);
        }
        Some(other) if other != "serve" => {
            eprintln!("未知命令: {}", other);
            commands::usage();
            std::process::exit(2);
        }
        _ => {}
    }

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
    // 启动前清理上次异常中断残留的 uploads/.tmp.* 暂存文件（绝不动已发布文件）
    let cleaned_staging = imageproc::cleanup_upload_staging(&uploads_dir, 0);
    if cleaned_staging > 0 {
        log_warn!(
            "[Startup] 已清理 {} 个上次异常中断残留的上传暂存文件",
            cleaned_staging
        );
    }

    let db = db::Db::open(&db_dir);
    let state = Arc::new(state::AppState::new(config, db));

    // Nitro 00-db-ready 语义：bind 前完成初始化
    bootstrap::init_database(&state);

    // 定时任务插件（审核处理器 + 每日维护 + 每小时重试 + 逾期检查）
    scheduler::start(&state);

    let addr: SocketAddr = format!("{}:{}", state.config.host, state.config.port)
        .parse()
        .unwrap_or_else(|_| "0.0.0.0:8888".parse().unwrap());

    let app =
        routes::build_router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .unwrap_or_else(|e| {
            log_error!("[Server] 端口绑定失败 {}: {}", addr, e);
            std::process::exit(1);
        });
    log_info!(
        "[Server] oneimg-rs v{} 监听 http://{}",
        env!("CARGO_PKG_VERSION"),
        addr
    );

    // 优雅停机：接收 SIGTERM/SIGINT 后停止接新连接、等待在途请求完成（最多 10 秒），
    // 再执行 SQLite WAL checkpoint(TRUNCATE) 并干净退出。
    let shutdown_state = state.clone();
    let serve_fut = axum::serve(listener, app).with_graceful_shutdown(async move {
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                log_info!("[Server] 收到 SIGTERM，正在等待在途请求完成...");
            }
            _ = tokio::signal::ctrl_c() => {
                log_info!("[Server] 收到 SIGINT，正在等待在途请求完成...");
            }
        }
        // 防止长连接（如 SSE）无限期阻塞停机，10 秒后强制完成检查点并退出
        let force_state = shutdown_state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            log_warn!("[Server] 优雅停机超时，正在执行数据库检查点并退出...");
            force_state.db.checkpoint_all();
            std::process::exit(0);
        });
    });

    if let Err(e) = serve_fut.await {
        log_error!("[Server] 服务异常退出: {}", e);
        state.db.checkpoint_all();
        std::process::exit(1);
    }

    log_info!("[Server] 正在检查点数据库...");
    state.db.checkpoint_all();
    log_info!("[Server] 已退出");
}
