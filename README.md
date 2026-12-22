# oneimg-rs

面向个人自托管场景的轻量级 **Rust 统一媒体床**（[wwx0wwx/oneimg-new](https://github.com/wwx0wwx/oneimg-new) v2.4.0 的 1:1 协议对等 Rust 实现，已内置完整前端源码 [`web/`](web/) 与静态产物 [`frontend/`](frontend/)，单仓库可复现构建）。

> **数据说明**：本仓库使用 SQLite（WAL）替代原 Node 版的 NeDB 文本存储，目前面向全新部署，暂不内置从 NeDB 到 SQLite 的自动迁移脚本。

## 核心特性

- **轻量高性能**：axum + tokio 单二进制服务；万级媒体记录实测常驻内存 ~15 MiB、访客第 250 页 P95 ~4.7 ms（覆盖部分索引免回表）。
- **可靠存储**：SQLite（`rusqlite` bundled + WAL）6 库分离：`users.db / media.db / apikeys.db / settings.db / moderation_tasks.db / ip_blacklist.db`，上传落盘调用 `sync_data()`，停机 `SIGTERM`/`SIGINT` 自动执行 WAL checkpoint。
- **15 种媒体格式**：图片 `jpeg/jpg/png/gif/webp/avif/svg/bmp/ico/apng/tiff/tif` + 视频 `mp4/webm/mov`；魔数嗅探、解压缩炸弹预检（`32768×32768` / 256 MiB 上限）、JPEG/WebP 有损质量控制（`libwebp`）、自动跳过多帧 WebP / APNG / 多页 TIFF / 序列 AVIF 防止丢帧丢页、视频 Range 206/416 流式播放、SVG 强制 `attachment` + 沙箱 CSP。
- **安全与权限**：bcrypt-10 + JWT（`tokenVersion` 即时撤销）、首次登录强制改密（覆盖全部受保护接口与 Bearer 上传）、登录/上传限流与 RAII 并发槽位保护、IP 黑名单、SSRF `netGuard`（私网 CIDR 全表 + DNS 钉死连接 + 拒 3xx）、公告 HTML 消毒、通知密钥 AES-256-GCM 静态加密（`enc:v1:`）。
- **运维与备份**：每日维护（回收站 >30 天清理 / 已完结审核任务 >7 天清理 / 孤儿预览缓存 / 条件 `VACUUM` + `ANALYZE` + `lastMaintenanceAt` 启动逾期补偿）、每小时审核失败重试；备份脚本通过 `oneimg-rs snapshot-db`（SQLite Online Backup API）物化 WAL、经 `rsync --checksum --link-dest` 增量防静默损坏污染，并用 `oneimg-rs check-data --strict` 做 6 库 `PRAGMA quick_check` 与全表严格行校验。

## 快速开始

### Docker Compose（推荐，支持 GHCR 预构建镜像）

```bash
mkdir -p db uploads cache && chown -R 1000:1000 db uploads cache
cat > .env <<EOF
JWT_SECRET=$(openssl rand -hex 32)
ONEIMG_SECRET_KEY=$(openssl rand -hex 32)
EOF
docker compose up -d
```

如需从本仓库源码本地构建镜像，执行 `docker compose up -d --build`。

服务默认监听 `127.0.0.1:8888`（配合反代接入且反代覆盖式传递 `X-Forwarded-For` 时可设 `TRUST_PROXY=1`）。首次启动日志会打印一次性管理员临时密码：

```text
[Database] 已初始化 OneImg 管理员账户，请立即登录后修改密码 (用户名: oneimg-admin, 临时密码: OneImg@xxxxxxxx)
```

浏览器打开站点 → 用临时密码登录 → 按提示完成首次改密。

### 从源码构建（服务端 + 前端）

要求本机安装 Rust 工具链、`ffmpeg` 与 `convert`（ImageMagick，含 `libwebp`）；如需修改或重新构建前端，需 Node 22 + pnpm 9。

```bash
# 1. 可选：从 web/ 重新构建静态前端并同步到 frontend/
bash scripts/build-frontend.sh

# 2. 编译并启动 Rust 服务
cargo build --release
ONEIMG_DATA_DIR=/path/to/data PORT=8888 ./target/release/oneimg-rs
```

也可直接从 [GitHub Releases](https://github.com/wwx0wwx/one-img/releases) 下载对应版本的 `oneimg-rs-*-linux-x86_64.tar.gz` 预编译压缩包（内置 `oneimg-rs` 二进制、`frontend/` 与运维脚本）。

### 运行测试

```bash
# Rust 单元、契约与并发/存储回归测试（71 项）
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test -- --test-threads=1

# 13 项专项存储完整性、多帧保留、质量控制、WAL 备份与损库拒收回归
cargo build --release
python3 tests/storage_regression.py --repo . --binary ./target/release/oneimg-rs

# 前端 ESLint 与静态生成校验
cd web && pnpm install --frozen-lockfile && pnpm lint && pnpm generate
```

## 环境变量（与原版同名）

| 变量 | 说明 |
|---|---|
| `JWT_SECRET` | JWT 签名密钥（未设则首次启动自动生成并持久化到 `settings.db`） |
| `ONEIMG_SECRET_KEY` | 通知密钥静态加密的外置主密钥（未设时从 `jwtSecret` 派生；更换会导致旧密文不可读） |
| `ONEIMG_DATA_DIR` | 数据根目录（`NODE_ENV=production` 默认 `/app`，否则当前目录），内含 `db/ uploads/ cache/` |
| `ONEIMG_FRONTEND_DIR` | 前端静态产物目录（未设时自动查找可执行文件同级 `frontend/` → `./frontend`） |
| `ONEIMG_SQLITE_SYNCHRONOUS` | SQLite 同步级别，默认 `NORMAL`；对单机断电持久性要求极高时可设为 `FULL` |
| `TRUST_PROXY` | 设为 `1` 时取 `X-Forwarded-For` 首段作为客户端 IP |
| `NSFWDET_API_KEY` / `NSFW_DETECTOR_API_KEY` | 内容审核检测器密钥 |
| `TELEGRAM_API_URL` | Telegram Bot API 反代地址（默认 `https://api.telegram.org`） |
| `HOST` / `PORT`（或 `NITRO_HOST`/`NITRO_PORT`） | 监听地址与端口，默认 `0.0.0.0:8888` |
| `NODE_ENV=production` | 启用生产默认数据目录 `/app`（Docker 镜像内已预设） |

## 备份 / 恢复 / 重置密码

```bash
# 1. 停写备份（WAL 在线快照 + 内容校验增量 + 6 库严格检查 + 7 天轮换）
ONEIMG_DATA_DIR=/path/to/data BACKUP_ROOT=/root/oneimg-backups bash scripts/backup.sh

# 2. 恢复到尚不存在的新目录（先校验 .oneimg-verified 与 SHA256SUMS，再跑 check-data --strict）
bash scripts/restore.sh /root/oneimg-backups/20260101_000000 /path/to/restored

# 3. 重置管理员密码（停机后运行；密码从 stdin 读取，8-128 位单行）
echo 'new-password-123' | ./target/release/oneimg-rs reset-password oneimg-admin

# 4. 离线一致性数据库导出（SQLite Online Backup API 原子暂存替换 + PRAGMA quick_check）
./target/release/oneimg-rs snapshot-db /path/to/src/db /path/to/dst/db

# 5. 数据一致性检查（6 库 quick_check + 运行时全字段校验 + 入库 SHA-256 核对）
./target/release/oneimg-rs check-data /path/to/data --strict

# 6. 为历史旧库补建入库 SHA-256 基线（仅补齐缺失条目，绝不覆盖已有摘要）
./target/release/oneimg-rs backfill-sha256 /path/to/data
```

## 项目结构

```text
src/                     Rust 服务端源码（axum + tokio + rusqlite）
  main.rs                启动序 + 子命令分发（reset-password / check-data / snapshot-db）+ SIGTERM 优雅退出
  db.rs                  SQLite 6 库（WAL）+ 覆盖部分索引 + 单 SQL 统计聚合 + 条件 VACUUM/checkpoint
  imageproc.rs           独占落盘（sync_data）/ 解压缩炸弹预检 / 多帧多页保护 / JPEG & WebP 质量 / TIFF 预览
  media_service.rs       媒体生命周期、访问控制、spawn_blocking 处理隔离
  moderation.rs          内容审核队列（原子 worker 守卫 / Notify 即时唤醒 / 版本门控 / fail-close）
  notify.rs channels.rs secretbox.rs   四通道通知 + AES-256-GCM 静态加密
  netguard.rs url_import.rs            SSRF 防护（非阻塞 DNS 钉死）+ URL 批量导入 SSE
  scheduler.rs           每日维护（RAII 防重入 + 启动 60s 逾期补偿）/ 每小时重试
  spa.rs                 前端静态托管（每请求 CSP nonce / no-store HTML 壳 / /_nuxt immutable）
  routes/                全部 API 路由
  regression_tests.rs    并发槽位、锁库 500、WAL 快照、覆盖索引、边界条件回归测试
web/                     纯 Nuxt 4 前端源码（可独立 lint & generate，无需后端 Node 依赖）
frontend/                由 scripts/build-frontend.sh 生成的内置静态产物
scripts/                 backup.sh / restore.sh / build-frontend.sh
tests/                   storage_regression.py（13 项存储完整性与异常恢复回归脚本）
docker/                  imagemagick-policy.xml（容器内 ImageMagick 安全与资源策略）
.github/workflows/       ci.yml（Rust + 前端 + Docker 实测）& release.yml（预编译包 + GHCR 镜像）
Dockerfile / docker-compose.yml
```

## 与上游 Node 版（`oneimg-new`）的行为差异

1. **存储引擎**：SQLite（WAL）替代 NeDB 追加日志；对外 JSON 契约、字段名、错误文案与 `enc:v1:` 密文格式保持一致。
2. **HTTP 原因短语**：hyper 输出标准 HTTP reason phrase；错误 JSON 体（`statusCode`/`statusMessage`/`message`）与响应头保持一致。
3. **图像处理与压缩**：JPEG 通过 `JpegEncoder` 透传质量参数；WebP 有损压缩经 ImageMagick `libwebp` 执行并施加内存/像素/时长上限及同格式防膨胀保护；多帧 WebP、APNG、多页 TIFF、多帧 AVIF 自动跳过重编码保留原件。
4. **版本检查**：`GET /api/version/check` 返回当前 Rust 版本（`CARGO_PKG_VERSION`），并检查本仓库 `wwx0wwx/one-img` 的 `Cargo.toml`（失败回退 GitHub Releases API）。
5. **邮件服务商预设**：内置常见 12 家邮箱服务商配置，其余可通过自定义 SMTP 主机/端口配置。
6. **内置前端**：[`web/`](web/) 源自上游 `v2.4.0` 前端，已修复 TIFF 预览误下、转码扩展名错配与上传收尾取消同步问题，并固定版本化静态资源目录避免 CDN 缓存混用。

## License

本项目遵循 [Apache License 2.0](LICENSE) 开源协议（与上游 `wwx0wwx/oneimg-new` 保持一致）。
