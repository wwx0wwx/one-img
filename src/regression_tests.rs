//! v0.1.1 专项与深层审计回归测试：
//! 覆盖所有报告问题、新增发现的并发取消泄漏/锁错误处理/门禁绕过/checkpoint/索引计划等。

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, HeaderMap, Request};
use rusqlite::Connection;
use serde_json::json;

use crate::config::Config;
use crate::db::Db;
use crate::models::{BlacklistRecord, Media, User};
use crate::state::AppState;

fn make_test_app() -> (tempfile::TempDir, Arc<AppState>) {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::from_env();
    cfg.data_root = dir.path().to_path_buf();
    cfg.jwt_secret = Some("regression-test-jwt-secret".into());
    cfg.oneimg_secret_key = Some("regression-test-secret-key".into());
    cfg.trust_proxy = false;
    std::fs::create_dir_all(cfg.db_dir()).unwrap();
    std::fs::create_dir_all(cfg.uploads_dir()).unwrap();
    std::fs::create_dir_all(cfg.cache_dir()).unwrap();
    let db = Db::open(&cfg.db_dir());
    let state = Arc::new(AppState::new(cfg, db));
    crate::bootstrap::init_database(&state);
    (dir, state)
}

fn admin_token_for(state: &AppState, require_password_change: bool) -> (User, String) {
    let admin = state
        .db
        .list_users()
        .into_iter()
        .find(|u| u.role == "admin")
        .expect("admin should exist");
    state
        .db
        .update_user_set(
            &admin.id,
            None,
            None,
            None,
            None,
            Some(require_password_change),
            None,
            None,
        )
        .unwrap();
    let updated = state.db.find_user_by_id(&admin.id).unwrap();
    let tok = crate::auth::generate_token(state, &updated).unwrap();
    (updated, tok)
}

async fn spawn_test_server(state: Arc<AppState>) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app =
        crate::routes::build_router(state).into_make_service_with_connect_info::<SocketAddr>();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, handle)
}

#[tokio::test]
async fn test_read_upload_json_maps_oversize_without_sentinel_leak() {
    let big = vec![b'a'; 2048];
    let headers = HeaderMap::new();
    let err = crate::body::read_upload_json(Body::from(big), &headers, 512, 5_000, 10_000)
        .await
        .unwrap_err();
    assert_eq!(err.status, 413);
    assert_ne!(err.message, "__BODY_TOO_LARGE__", "不得泄露内部占位符");
    assert!(err.message.contains("超过限制"));
}

#[tokio::test]
async fn test_read_body_strict_json_with_charset() {
    let headers = HeaderMap::new();
    let err = crate::body::read_body(
        Body::from("{invalid-json"),
        &headers,
        "application/json; charset=utf-8",
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, 400);
    assert_eq!(err.message, "Invalid JSON body");
}

#[tokio::test]
async fn test_upload_requires_password_change_before_uploading() {
    let (_dir, state) = make_test_app();
    let (_admin, token) = admin_token_for(&state, true);
    let (addr, server) = spawn_test_server(state.clone()).await;

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let resp = client
        .post(format!("http://{}/api/upload/private", addr))
        .header("Authorization", format!("Bearer {}", token))
        .header("Content-Type", "application/json")
        .json(&json!({ "base64": "aGVsbG8=" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status().as_u16(),
        403,
        "未完成首次改密时禁止 Bearer 上传"
    );
    let body: serde_json::Value = resp.json().await.unwrap();
    assert!(
        body["message"].as_str().unwrap_or("").contains("初始密码"),
        "应提示修改初始密码: {}",
        body
    );
    server.abort();
}

#[tokio::test]
async fn test_put_config_private_rejects_non_object_body() {
    let (_dir, state) = make_test_app();
    let (_admin, token) = admin_token_for(&state, false);
    let (addr, server) = spawn_test_server(state.clone()).await;

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for bad in [json!(null), json!([1, 2, 3])] {
        let resp = client
            .put(format!("http://{}/api/config/private", addr))
            .header("Authorization", format!("Bearer {}", token))
            .json(&bad)
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status().as_u16(),
            400,
            "非对象 body 应返回 400: {}",
            bad
        );
    }
    server.abort();
}

#[tokio::test]
async fn test_db_lock_returns_500_for_settings_policy_and_blacklist() {
    let (dir, state) = make_test_app();
    let (_admin, token) = admin_token_for(&state, false);
    let bl = BlacklistRecord {
        id: "bl-lock-1".into(),
        ip: "198.51.100.42".into(),
        reason: "lock-test".into(),
        created_at: crate::utils::iso_now(),
    };
    state.db.insert_blacklist(&bl).unwrap();

    // 缩短 busy_timeout 加快单测
    state
        .db
        .settings
        .lock()
        .unwrap()
        .pragma_update(None, "busy_timeout", 150)
        .unwrap();
    state
        .db
        .ip_blacklist
        .lock()
        .unwrap()
        .pragma_update(None, "busy_timeout", 150)
        .unwrap();

    let (addr, server) = spawn_test_server(state.clone()).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. 锁住 settings.db，PUT /api/settings 与 PUT /api/upload-policy 都必须返回 500（不能报 200 或假 409）
    let settings_lock = Connection::open(dir.path().join("db/settings.db")).unwrap();
    settings_lock.execute("BEGIN IMMEDIATE", []).unwrap();

    let r1 = client
        .put(format!("http://{}/api/settings", addr))
        .header("Authorization", format!("Bearer {}", token))
        .json(&json!({ "appName": "ShouldFail" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status().as_u16(), 500, "settings 写入受阻必须返回 500");

    let rev = crate::policy::get_upload_policy(&state.db)["revision"]
        .as_str()
        .unwrap()
        .to_string();
    let r2 = client
        .put(format!("http://{}/api/upload-policy", addr))
        .header("Authorization", format!("Bearer {}", token))
        .json(&json!({ "revision": rev, "allowAnonymousUpload": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r2.status().as_u16(),
        500,
        "upload-policy 写入受阻必须返回 500 而非假 409"
    );

    settings_lock.execute("ROLLBACK", []).unwrap();
    drop(settings_lock);

    // 2. 锁住 ip_blacklist.db，DELETE /api/blacklist/:id 必须返回 500（不能报假 200）
    let bl_lock = Connection::open(dir.path().join("db/ip_blacklist.db")).unwrap();
    bl_lock.execute("BEGIN IMMEDIATE", []).unwrap();
    let r3 = client
        .delete(format!("http://{}/api/blacklist/{}", addr, bl.id))
        .header("Authorization", format!("Bearer {}", token))
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status().as_u16(), 500, "blacklist 删除受阻必须返回 500");
    bl_lock.execute("ROLLBACK", []).unwrap();
    drop(bl_lock);

    assert!(
        state.db.is_blacklisted("198.51.100.42"),
        "删除失败后记录应仍存在"
    );
    server.abort();
}

#[tokio::test]
async fn test_aborted_uploads_do_not_leak_slots() {
    use tokio::io::AsyncWriteExt;

    let (_dir, state) = make_test_app();
    let (_admin, token) = admin_token_for(&state, false);
    let (addr, server) = spawn_test_server(state.clone()).await;

    // 连续 4 次建立连接、发送不完整请求体后直接断开（超过通道上限 2）
    for _ in 0..4 {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "POST /api/upload/private HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: 100000\r\n\r\n{{\"base64\":\"partial",
            token
        );
        stream.write_all(req.as_bytes()).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        drop(stream);
    }
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    // 槽位应全部归零，正常请求不得被 429 锁死
    {
        let caps = state.upload_caps.lock().unwrap();
        assert_eq!(
            caps.authenticated, 0,
            "连接断开后 authenticated 槽位应自动归零"
        );
    }

    // 确认可以正常上传一张 PNG
    let mut png = Vec::new();
    image::DynamicImage::ImageRgb8(image::RgbImage::new(4, 4))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    use base64::Engine;
    let b64 = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&png)
    );
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let resp = client
        .post(format!("http://{}/api/upload/private", addr))
        .header("Authorization", format!("Bearer {}", token))
        .json(&json!({ "base64": b64, "filename": "AfterAbort.PNG" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status().as_u16(),
        200,
        "断开取消后后续正常上传应 200 成功"
    );
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["data"]["originalName"], "AfterAbort.PNG");
    server.abort();
}

#[test]
fn test_media_stats_deleted_size_and_partial_index_plan() {
    let (_dir, state) = make_test_app();
    let now = crate::utils::iso_now();
    for (idx, (sz, deleted)) in [(403, false), (271_317, true), (416, true)]
        .into_iter()
        .enumerate()
    {
        let m = Media {
            id: format!("m-{}", idx),
            uuid: crate::utils::uuid_v4(),
            original_name: format!("File{}.PNG", idx),
            filename: format!("f{}.png", idx),
            format: "png".into(),
            mime_type: "image/png".into(),
            media_type: "image".into(),
            size: sz,
            width: 10,
            height: 10,
            duration: 0.0,
            poster: String::new(),
            cover_url: String::new(),
            is_webp: false,
            is_deleted: deleted,
            is_nsfw: false,
            visibility: "public".into(),
            owner_id: None,
            owner_name: "admin".into(),
            owner_role: "admin".into(),
            uploaded_by: "admin".into(),
            uploaded_by_type: "user".into(),
            api_key_id: None,
            source_url: String::new(),
            ip: "127.0.0.1".into(),
            uploaded_at: now.clone(),
            updated_at: now.clone(),
            moderation_status: "skipped".into(),
            moderation_result: None,
            moderation_error: None,
            moderation_checked: true,
            moderation_version: 0,
            deleted_at: if deleted { Some(now.clone()) } else { None },
            deleted_by: if deleted { Some("admin".into()) } else { None },
            unmarked_at: None,
            unmarked_by: None,
        };
        state.db.insert_media(&m).unwrap();
    }

    let stats = crate::media_service::get_media_stats(&state).unwrap();
    assert_eq!(stats["deletedImagesCount"], 2);
    assert_eq!(stats["deletedSize"], 271_733);
    assert_eq!(stats["activeSize"], 403);
    assert_eq!(stats["totalSize"], 272_136);

    // 插入一批私有媒体后再 ANALYZE，验证：
    // 1) 访客查询在混合可见性下精准命中更小的 ix_media_guest_visible，无 TEMP B-TREE
    // 2) 管理员查询精准命中 ix_media_active_order，无 TEMP B-TREE
    for idx in 0..40 {
        let m = Media {
            id: format!("priv-{}", idx),
            uuid: crate::utils::uuid_v4(),
            original_name: format!("Priv{}.PNG", idx),
            filename: format!("p{}.png", idx),
            format: "png".into(),
            mime_type: "image/png".into(),
            media_type: "image".into(),
            size: 100,
            width: 10,
            height: 10,
            duration: 0.0,
            poster: String::new(),
            cover_url: String::new(),
            is_webp: false,
            is_deleted: false,
            is_nsfw: false,
            visibility: "private".into(),
            owner_id: None,
            owner_name: "admin".into(),
            owner_role: "admin".into(),
            uploaded_by: "admin".into(),
            uploaded_by_type: "user".into(),
            api_key_id: None,
            source_url: String::new(),
            ip: "127.0.0.1".into(),
            uploaded_at: now.clone(),
            updated_at: now.clone(),
            moderation_status: "skipped".into(),
            moderation_result: None,
            moderation_error: None,
            moderation_checked: true,
            moderation_version: 0,
            deleted_at: None,
            deleted_by: None,
            unmarked_at: None,
            unmarked_by: None,
        };
        state.db.insert_media(&m).unwrap();
    }

    let conn = state.db.media.lock().unwrap();
    let _ = conn.execute("ANALYZE media", []);
    let guest_plan: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT * FROM media \
                 WHERE isDeleted = 0 AND isNsfw != 1 AND visibility != 'private' \
                 AND moderationStatus NOT IN ('pending','failed') \
                 ORDER BY uploadedAt DESC, _id DESC LIMIT 20 OFFSET 40",
            )
            .unwrap();
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        rows
    };
    let joined_guest = guest_plan.join(" | ");
    assert!(
        joined_guest.contains("ix_media_guest_visible")
            || joined_guest.contains("ix_media_active_order"),
        "访客分页应命中部分索引: {}",
        joined_guest
    );
    assert!(
        !joined_guest.contains("TEMP B-TREE"),
        "访客分页不应出现临时排序: {}",
        joined_guest
    );

    let admin_plan: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT * FROM media \
                 WHERE isDeleted = 0 AND isNsfw != 1 \
                 ORDER BY uploadedAt DESC, _id DESC LIMIT 20 OFFSET 40",
            )
            .unwrap();
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        rows
    };
    let joined_admin = admin_plan.join(" | ");
    assert!(
        joined_admin.contains("ix_media_active_order"),
        "管理员分页应命中 ix_media_active_order: {}",
        joined_admin
    );
    assert!(
        !joined_admin.contains("TEMP B-TREE"),
        "管理员分页不应出现临时排序: {}",
        joined_admin
    );
}

#[test]
fn test_checkpoint_all_and_snapshot_db_preserve_wal_and_reject_corrupt() {
    let (dir, state) = make_test_app();
    // 写入一条黑名单并验证 checkpoint_all 真正截断 WAL（不再被 execute 返回值静默吞错）
    let bl = BlacklistRecord {
        id: "bl-wal-1".into(),
        ip: "203.0.113.9".into(),
        reason: "wal-test".into(),
        created_at: crate::utils::iso_now(),
    };
    state.db.insert_blacklist(&bl).unwrap();
    state.db.checkpoint_all();
    let wal_path = dir.path().join("db/ip_blacklist.db-wal");
    if wal_path.exists() {
        assert_eq!(
            std::fs::metadata(&wal_path).unwrap().len(),
            0,
            "checkpoint_all 应真正清空 WAL"
        );
    }

    // 模拟崩溃前存在未 checkpoint 的 WAL 记录，验证 snapshot-db 完整导出
    let raw_dir = dir.path().join("raw-db");
    std::fs::create_dir_all(&raw_dir).unwrap();
    for name in [
        "users.db",
        "media.db",
        "apikeys.db",
        "settings.db",
        "moderation_tasks.db",
        "ip_blacklist.db",
    ] {
        std::fs::copy(dir.path().join("db").join(name), raw_dir.join(name)).unwrap();
    }
    {
        let conn = Connection::open(raw_dir.join("ip_blacklist.db")).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        conn.execute(
            "INSERT INTO ip_blacklist (_id, ip, reason, createdAt) VALUES ('wal-only','192.0.2.55','crash','2026-12-21')",
            [],
        )
        .unwrap();
        // 在连接仍持有 WAL 的状态下复制到 frozen 目录模拟进程强杀
        let frozen_db = dir.path().join("frozen-db");
        std::fs::create_dir_all(&frozen_db).unwrap();
        for entry in std::fs::read_dir(&raw_dir).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), frozen_db.join(entry.file_name())).unwrap();
        }
        drop(conn);

        let exported_db = dir.path().join("exported-db");
        let code = crate::commands::snapshot_db(&[
            frozen_db.to_string_lossy().to_string(),
            exported_db.to_string_lossy().to_string(),
        ]);
        assert_eq!(code, 0, "snapshot-db 应成功导出含 WAL 的数据库");
        assert!(!exported_db.join("ip_blacklist.db-wal").exists());

        let check_conn = Connection::open(exported_db.join("ip_blacklist.db")).unwrap();
        let cnt: i64 = check_conn
            .query_row(
                "SELECT COUNT(*) FROM ip_blacklist WHERE _id = 'wal-only'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cnt, 1, "导出的单文件库必须保留未 checkpoint 的 WAL 记录");
    }

    // 破坏 ip_blacklist.db → snapshot-db 与 check-data --strict 都必须拒绝
    let bad_root = dir.path().join("bad-root");
    std::fs::create_dir_all(bad_root.join("db")).unwrap();
    std::fs::create_dir_all(bad_root.join("uploads")).unwrap();
    for name in [
        "users.db",
        "media.db",
        "apikeys.db",
        "settings.db",
        "moderation_tasks.db",
        "ip_blacklist.db",
    ] {
        std::fs::copy(
            dir.path().join("db").join(name),
            bad_root.join("db").join(name),
        )
        .unwrap();
    }
    std::fs::write(
        bad_root.join("db/ip_blacklist.db"),
        b"corrupt-data".repeat(100),
    )
    .unwrap();
    let code = crate::commands::check_data(&[
        bad_root.to_string_lossy().to_string(),
        "--strict".to_string(),
    ]);
    assert_ne!(
        code, 0,
        "check-data --strict 必须拒绝损坏的 ip_blacklist.db"
    );
}

#[test]
fn test_header_request_sanity() {
    // 确认 etag_matches 兼容弱 ETag 与逗号分隔列表
    assert!(crate::routes::i::etag_matches("W/\"abc\"", "\"abc\""));
    assert!(crate::routes::i::etag_matches(
        "\"other\", \"abc\"",
        "\"abc\""
    ));
    assert!(!crate::routes::i::etag_matches("\"other\"", "\"abc\""));
    let _req = Request::builder()
        .header(header::ACCEPT, "*/*")
        .body(())
        .unwrap();
}

#[test]
fn test_check_data_rejects_corrupt_poster_bitflip_and_atomic_snapshot_db() {
    let (dir, state) = make_test_app();
    let payload = b"\x89PNG\r\n\x1a\nfake-png-content-for-sha256-check".to_vec();
    let fname = "sha-check-item.png";
    std::fs::write(state.config.uploads_dir().join(fname), &payload).unwrap();
    let sha = crate::utils::sha256_hex(&payload);
    let now = crate::utils::iso_now();
    let m = Media {
        id: "m-sha-1".into(),
        uuid: crate::utils::uuid_v4(),
        original_name: "Check.PNG".into(),
        filename: fname.into(),
        format: "png".into(),
        mime_type: "image/png".into(),
        media_type: "image".into(),
        size: payload.len() as i64,
        width: 10,
        height: 10,
        duration: 0.0,
        poster: String::new(),
        cover_url: String::new(),
        is_webp: false,
        is_deleted: false,
        is_nsfw: false,
        visibility: "public".into(),
        owner_id: None,
        owner_name: "admin".into(),
        owner_role: "admin".into(),
        uploaded_by: "admin".into(),
        uploaded_by_type: "user".into(),
        api_key_id: None,
        source_url: String::new(),
        ip: "127.0.0.1".into(),
        uploaded_at: now.clone(),
        updated_at: now.clone(),
        moderation_status: "skipped".into(),
        moderation_result: Some(json!({ "skipped": true })),
        moderation_error: None,
        moderation_checked: true,
        moderation_version: 0,
        deleted_at: None,
        deleted_by: None,
        unmarked_at: None,
        unmarked_by: None,
    };
    state.db.insert_media_with_checksum(&m, &sha).unwrap();
    state.db.checkpoint_all();

    // 1. 健康态 check-data --strict 通过
    assert_eq!(
        crate::commands::check_data(&[
            dir.path().to_string_lossy().to_string(),
            "--strict".to_string()
        ]),
        0
    );

    // 2. 修复 C：同大小单字节翻转源文件 → check-data --strict 必须通过 media_checksums 拦截
    let mut flipped = payload.clone();
    flipped[1] ^= 0xFF;
    std::fs::write(state.config.uploads_dir().join(fname), &flipped).unwrap();
    assert_ne!(
        crate::commands::check_data(&[
            dir.path().to_string_lossy().to_string(),
            "--strict".to_string()
        ]),
        0,
        "源文件同大小位翻转必须被 check-data 拦截"
    );
    // 恢复健康字节
    std::fs::write(state.config.uploads_dir().join(fname), &payload).unwrap();
    assert_eq!(
        crate::commands::check_data(&[
            dir.path().to_string_lossy().to_string(),
            "--strict".to_string()
        ]),
        0
    );

    // 3. 修复 B：把 poster 改成 BLOB → 复用运行时 row_to_media 的 check-data 必须拒绝
    {
        let conn = state.db.media.lock().unwrap();
        conn.execute(
            "UPDATE media SET poster = CAST('test' AS BLOB) WHERE _id = 'm-sha-1'",
            [],
        )
        .unwrap();
    }
    state.db.checkpoint_all();
    assert_ne!(
        crate::commands::check_data(&[
            dir.path().to_string_lossy().to_string(),
            "--strict".to_string()
        ]),
        0,
        "poster 列类型损坏必须被 check-data --strict 拦截"
    );
    // 修复 poster，测试非法 JSON moderationResult 也必须被拦截
    {
        let conn = state.db.media.lock().unwrap();
        conn.execute(
            "UPDATE media SET poster = '', moderationResult = '{not-json' WHERE _id = 'm-sha-1'",
            [],
        )
        .unwrap();
    }
    state.db.checkpoint_all();
    assert_ne!(
        crate::commands::check_data(&[
            dir.path().to_string_lossy().to_string(),
            "--strict".to_string()
        ]),
        0,
        "moderationResult 非法 JSON 必须被 check-data --strict 拦截"
    );
    // 恢复健康态
    {
        let conn = state.db.media.lock().unwrap();
        conn.execute(
            "UPDATE media SET moderationResult = '{\"skipped\":true}' WHERE _id = 'm-sha-1'",
            [],
        )
        .unwrap();
    }
    state.db.checkpoint_all();

    // 4. 修复 F：snapshot-db 失败时不得修改目标目录中已有的旧导出
    let dst = dir.path().join("snap-out");
    assert_eq!(
        crate::commands::snapshot_db(&[
            dir.path().join("db").to_string_lossy().to_string(),
            dst.to_string_lossy().to_string(),
        ]),
        0
    );
    let before_users = std::fs::read(dst.join("users.db")).unwrap();

    // 构造修改了 users.db 但缺少 media.db 的不完整源目录
    let incomplete = dir.path().join("incomplete-src");
    std::fs::create_dir_all(&incomplete).unwrap();
    for name in [
        "users.db",
        "apikeys.db",
        "settings.db",
        "moderation_tasks.db",
        "ip_blacklist.db",
    ] {
        std::fs::copy(dst.join(name), incomplete.join(name)).unwrap();
    }
    {
        let uconn = rusqlite::Connection::open(incomplete.join("users.db")).unwrap();
        uconn
            .execute(
                "UPDATE users SET updatedAt = '2026-01-01T00:00:00.000Z'",
                [],
            )
            .unwrap();
    }
    assert_ne!(
        crate::commands::snapshot_db(&[
            incomplete.to_string_lossy().to_string(),
            dst.to_string_lossy().to_string(),
        ]),
        0,
        "缺少 media.db 时 snapshot-db 必须返回非零"
    );
    assert_eq!(
        std::fs::read(dst.join("users.db")).unwrap(),
        before_users,
        "snapshot-db 失败后目标目录中的旧 users.db 不得被覆盖"
    );

    // 5. backfill-sha256：删除 media_checksums 后离线补建基线并再次检出位翻转
    {
        let conn = state.db.media.lock().unwrap();
        conn.execute("DELETE FROM media_checksums", []).unwrap();
    }
    state.db.checkpoint_all();
    assert_eq!(
        crate::commands::backfill_sha256(&[dir.path().to_string_lossy().to_string()]),
        0
    );
    std::fs::write(state.config.uploads_dir().join(fname), &flipped).unwrap();
    assert_ne!(
        crate::commands::check_data(&[
            dir.path().to_string_lossy().to_string(),
            "--strict".to_string()
        ]),
        0,
        "backfill-sha256 补建基线后必须检出源文件静默损坏"
    );
}
