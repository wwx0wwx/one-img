# oneimg-rs

[wwx0wwx/oneimg-new](https://github.com/wwx0wwx/oneimg-new)（v2.4.0，Nuxt 4 + Nitro + NeDB 个人媒体床）服务端的 **Rust 1:1 对等实现**。前端为原仓库 `pnpm generate` 静态产物原样托管（UI 零改动），数据从零开始。

- **Web**：axum + tokio（单进程多路由，Nitro 路由/错误体/中间件语义逐项对齐）
- **存储**：SQLite（rusqlite bundled + WAL），6 个库文件对应原版 6 个 NeDB 集合：
  `users.db / media.db / apikeys.db / settings.db / moderation_tasks.db / ip_blacklist.db`
- **媒体**：15 格式（图片 jpeg/jpg/png/gif/webp/avif/svg/bmp/ico/apng/tiff/tif + 视频 mp4/webm/mov）魔数嗅探、
  处理/预览（image crate + ImageMagick `libwebp`/TIFF 回退 + ffprobe；自动跳过 APNG/动画 WebP/多页 TIFF/序列 AVIF 防丢帧丢页）、Range 流式、
  ETag/304、播放授权 cookie（oneimg-play）、SVG 强制 attachment + 沙箱 CSP
- **安全**：bcrypt-10 + JWT(7 天, tokenVersion 撤销)、登录/上传限流、IP 黑名单、SSRF netGuard
  （全私网 CIDR 表 + DNS 钉死连接 + 拒 3xx + identity 编码）、公告 HTML 消毒、
  **通知密钥 AES-256-GCM 静态加密**（`enc:v1:` 前缀，scrypt 派生密钥）
- **业务面**：管理员/用户/API Key、上传策略乐观并发（revision 409）、内容审核队列
  （fail-close + 自动重试 + 自动拉黑）、回收站两段式清除、URL 批量导入（SSE 进度）、
  通知四通道（webhook/Telegram/Email/Server酱）、统计缓存、版本检查
- **运维**：每日 GC（回收站 30 天/已完结任务 7 天/孤儿缓存/VACUUM）、每小时失败任务重试、
  备份/恢复脚本（SHA256SUMS + 硬链接增量 + 7 天轮换）、`reset-password` 子命令、Docker 单容器

## 快速开始

### Docker Compose（推荐）

```bash
mkdir -p db uploads cache && chown -R 1000:1000 db uploads cache
echo "JWT_SECRET=$(openssl rand -hex 32)" > .env          # 建议再加 ONEIMG_SECRET_KEY=$(openssl rand -hex 32)
docker compose up -d
```

服务监听 `127.0.0.1:8888`（反代接入时如需信任 X-Forwarded-For 设 `TRUST_PROXY=1`）。
首次启动日志会打印管理员临时密码：

```
[Database] 已初始化 OneImg 管理员账户，请立即登录后修改密码 (用户名: oneimg-admin, 临时密码: OneImg@xxxxxxxx)
```

浏览器打开 `http://127.0.0.1:8888/` → 用临时密码登录 → 按提示修改密码。

### 二进制直接运行

```bash
cargo build --release
ONEIMG_DATA_DIR=/path/to/data PORT=8888 ./target/release/oneimg-rs
```

要求 PATH 中有 `ffmpeg` 与 `convert`（ImageMagick）。前端默认取仓库内 `frontend/` 目录，
可用 `ONEIMG_FRONTEND_DIR` 指定。

### 运行测试

```bash
cargo test          # 57 项单元/契约测试（嗅探/netguard/secretbox/链接格式/限流/Range/调度器/SPA…）
```

## 环境变量（与原版同名）

| 变量 | 说明 |
|---|---|
| `JWT_SECRET` | JWT 签名密钥（未设则自动生成并持久化到 settings） |
| `ONEIMG_SECRET_KEY` | 通知密钥静态加密的外置主密钥（未设时从 jwtSecret 派生；改密会导致旧密文不可读，库端报“无法读取已有通知配置，请核对外置密钥”） |
| `ONEIMG_DATA_DIR` | 数据根目录（默认：production `/app`，否则当前目录）；内含 `db/ uploads/ cache/` |
| `ONEIMG_FRONTEND_DIR` | 前端静态产物目录（默认仓库内 `frontend/`） |
| `TRUST_PROXY` | `1` 时取 X-Forwarded-For 首段作为客户端 IP |
| `NSFWDET_API_KEY` / `NSFW_DETECTOR_API_KEY` | 内容审核检测器密钥 |
| `TELEGRAM_API_URL` | Telegram Bot API 反代（默认 `https://api.telegram.org`） |
| `HOST` / `PORT`（或 `NITRO_HOST`/`NITRO_PORT`） | 监听地址，默认 `0.0.0.0:8888` |
| `NODE_ENV=production` | 数据目录默认 `/app`（Docker 内已设） |

## 备份 / 恢复 / 重置密码

```bash
# 备份（先停写；确认安全时 ALLOW_LIVE_BACKUP=1）
BACKUP_ROOT=/root/oneimg-backups scripts/backup.sh

# 恢复到尚不存在的目录（快照需 .oneimg-verified + SHA256SUMS）
scripts/restore.sh /root/oneimg-backups/20260101_000000 /path/to/restored

# 重置管理员密码（停机后运行；密码从 stdin 读取，8-128 位单行）
echo 'new-password-123' | ./target/release/oneimg-rs reset-password oneimg-admin
# 离线数据库导出（SQLite Online Backup API + PRAGMA quick_check）
./target/release/oneimg-rs snapshot-db /path/to/src/db /path/to/dst/db
```

备份脚本先在停写的健康源上独立生成 SHA-256 清单逐项核对，再通过 `oneimg-rs snapshot-db` 调用
SQLite Online Backup API 导出全部 6 个数据库（完整保留 WAL 已提交记录，不触碰源目录），
随后用 `oneimg-rs check-data --strict` 做 6 库 `PRAGMA quick_check`、全表严格行校验与媒体一致性检查
（至少一名 admin、无损坏行、无缺失/悬空/孤儿记录），硬链接增量（rsync `--checksum --link-dest`），
7 天轮换且至少保留上一恢复点。

## 项目结构

```
src/
  main.rs            启动序 + 子命令分发 + SIGTERM checkpoint
  config.rs          环境变量（与原版同名）
  db.rs              SQLite 6 库（WAL）+ CRUD + VACUUM/checkpoint
  bootstrap.rs       首次初始化（管理员 + 默认 API Key + 默认设置）
  error.rs           Nitro 生产错误体（{error,url,statusCode,statusMessage,message}）
  body.rs multipart.rs   h3 readBody / busboy 语义
  auth.rs models.rs  JWT/tokenVersion、数据模型（NeDB 字段名 1:1）
  formats.rs policy.rs   shared/mediaFormats.js、uploadPolicy（revision 乐观并发）
  sniff.rs           15 格式魔数嗅探（AVIF ispe/BMP/ICO/严格 SVG/视频 ftyp+EBML）
  imageproc.rs       保存/ffprobe/图片处理/TIFF 预览
  media_service.rs   记录生命周期 + 访问控制 + 统计
  moderation.rs      审核队列（claim/version-gate/fail-close/自动拉黑）
  notify.rs channels.rs secretbox.rs   通知编排/四通道/静态加密
  netguard.rs        SSRF 防护（私网 CIDR 全表 + DNS 钉死）
  url_import.rs      URL 导入核心（随机浏览器头/双重限额/进度 SSE 由 routes 层组装）
  scheduler.rs       每日维护/每小时重试/逾期补偿
  spa.rs             前端静态托管（每请求 CSP nonce、/_nuxt immutable 资产、200.html 兜底）
  routes/            全部 ~40 API 路由
frontend/            原仓库 pnpm generate 产物（零改动）
scripts/             backup.sh / restore.sh
Dockerfile docker-compose.yml
```

## 与原版的行为差异（有意为之，均已在验收报告记录）

1. **存储引擎**：SQLite（WAL）替代 NeDB 追加日志；对外 JSON 契约、字段名、错误文案一致。
   加密密文格式一致（`enc:v1:` + AES-256-GCM），但 SQLite 库文件为二进制。
2. **错误原因短语**：Node 会把 statusText 写入 HTTP 状态行（如 `404 Server Error`），
   hyper 使用标准 reason phrase；`statusCode`/`statusMessage`/`message` JSON 体完全一致。
3. **WebP 有损重编码与 JPEG 质量**：JPEG 透传质量参数给 `JpegEncoder`；WebP 优先经 ImageMagick
   （`libwebp`，`-define webp:lossless=false -quality N`）执行有损压缩，避免无损体积膨胀；
   同格式仅压缩时若产物更大则保留原件；多帧/多页图像（APNG / 动画 WebP / 多页 TIFF / 序列 AVIF）
   自动跳过重编码。
4. **TIFF 解码**：sharp→image crate；1-bit/调色板 TIFF 由手动 IFD 解析维度、预览经
   ImageMagick（仅取第 0 页 `[0]` 并限制内存/耗时）生成，像素级输出与 libvips 可能有可忽略差异。
5. **版本检查**：`GET /api/version/check` 返回当前 Rust 服务版本（`CARGO_PKG_VERSION`），并检查本仓库
   （`wwx0wwx/one-img`）的 `Cargo.toml`（失败时回退 GitHub Releases API）。
6. **邮件服务商预设**：nodemailer services.json 全表 → 内置常见 12 家；未收录服务名报
   `服务未找到: X`。
7. **前端静态产物**：由 `wwx0wwx/oneimg-new` v2.4.0 前端经 `pnpm generate` 生成并内嵌（含 TIFF 原件下载、
   转码后扩展名对齐与上传收尾取消同步修复），资源目录采用版本化前缀防止 CDN 混用缓存。

## License

与上游一致（MIT）。
