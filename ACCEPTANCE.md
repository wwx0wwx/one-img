# oneimg-rs `v0.1.3` 验收与压测报告

对 [wwx0wwx/oneimg-new](https://github.com/wwx0wwx/oneimg-new) v2.4.0 的 Rust 1:1 协议对等实现，并在 `v0.1.1` / `v0.1.2` / `v0.1.3` 完成了数据完整性修复、EXIF 全方向归一、入库 SHA-256 静默损坏校验、原子上传暂存、发布包开箱路径自发现、原子 `snapshot-db`、前端源码并入（[`web/`](web/)）、CI/Docker 自动化以及模拟长期浸泡与故障注入验收。

## 一、自动化测试矩阵（全部通过）

| 套件 | 结果 | 覆盖重点 |
|---|---|---|
| `cargo fmt --all -- --check` & `cargo clippy --all-targets -- -D warnings` | **0 错误 / 0 警告** | 代码格式与全部 Clippy 静态检查通过 |
| `cargo test --release -- --test-threads=1` | **74/74 通过** | 15 格式魔数与解压缩炸弹预检、多帧/多页检测、1–8 全 EXIF 方向像素与尺寸归一、JPEG/WebP 质量、multipart 大小写与 RFC 5987、原子上传暂存与清理、netGuard CIDR、secretbox 加解密与 Unicode 掩码、RAII 上传/预览槽位回收、锁库 500 透传、WAL 原子 `snapshot-db`/`checkpoint_all`、全字段 `check-data` 与入库 SHA-256 位翻转检测、`backfill-sha256`、覆盖部分索引执行计划、强制改密拦截、调度器每日维护、SPA nonce 与路径安全 |
| `python3 tests/storage_regression.py` | **13/13 通过** | 文件名大小写保留、回收站容量统计、3 帧 WebP / 3 页 TIFF 保留、JPEG/WebP 质量生效、设置锁库返 500、正常备份恢复、强杀后 WAL 黑名单保留、损库（`corrupt`）与损坏行（`badrow`）严格检查与备份双拒收 |
| `python3 tests/recovery_regression.py` | **8/8 通过** | EXIF=6 竖图在 `none`/`webp`/`png` 三种压缩策略下正确保持 320×480、正常备份恢复、`poster` 列改 BLOB 被 `check-data --strict` 与 `backup.sh` 双拒收、`snapshot-db` 失败时零污染已有导出目录 |
| 原仓库 API 回归（`pnpm test:e2e`，指向 Rust 二进制） | **34/34 通过** | 回收站两段式快照/409、上传策略乐观并发、API Key 掩码与权限、SSRF 全向量、SVG attachment+CSP、公告净化、操作符注入 400、通知加密脱敏、越权矩阵、tokenVersion 撤销、四格式链接 |
| Playwright 浏览器全流程（`test/browser.mjs` + 3 项前端专项） | **全 PASS（0 页面错误）** | 首登改密、公告、用户/密钥/策略、重试、多选批量、回收站、移动端、删除即失效；私有 2400×744 TIFF 灯箱与 `/view` 原件下载、WebP `.webp` 扩展名下载、上传收尾取消自动刷新 |
| 前端 `web/` 源码独立构建（`scripts/build-frontend.sh`） | **PASS（0 lint 错误）** | 无外部 `/shared` 软链依赖、无死 Node 后端依赖，纯源码复现生成 `frontend/_nuxt/v0.1.3/` |

## 二、模拟长期运行、并发混合浸泡与故障注入实测

以下实验在 2 vCPU / 5.4 GiB VPS 上使用独立临时目录运行（不触碰线上数据）：

| 阶段 | 测试内容 | 实测结果 |
|---|---|---|
| **Stage 1：万级数据高并发混合浸泡** | 10,000 条预置媒体 + 8 线程持续混合负载：上传（6 格式 + 并发切换 WebP/原格式）、282 次强制 TCP RST 中途断连、深翻页（1/2/50/250 页，访客/用户/管理员）、视频 Range 206、TIFF `?preview=1`、删/恢复、并发策略改写（触发 150 次 409）、黑名单、强制统计刷新 | **5,251 次混合操作 0 异常 5xx**；读延迟 P50 **5.82 ms** / P95 **15.65 ms** / P99 **21.33 ms**；RSS 14.55 → 峰值 32.90 → 结束 32.38 MiB；FD 29 → 30（0 泄漏）；断连风暴后立即上传全部 200；停机后 `check-data --strict` 校验 **10,705 文件 0 缺失/0 孤儿/0 额外** |
| **Stage 2：模拟 60 天维护 + 位翻转防污染 + 7 天轮换** | 构造 31–60 天过期软删（30 条）、20–29 天未过期软删（10 条）、8–45 天已完结审核任务（30 条）、1–6 天任务（5 条）、15 个孤儿预览缓存与过期 `.tmp`；触发真实启动 60s 逾期维护并持续发起 126 次并发读；再连续执行备份轮换并在旧快照制造同大小同 mtime 1 字节位翻转 | 过期 30 条文件与任务、孤儿缓存与过期 `.tmp` 全部精准清除；29 天内软删、近期任务与新 `.tmp` 全部保留；126 次并发读全 200；旧快照位翻转未经 `--link-dest` 污染新快照（恢复文件与健康源 SHA-256 一致）；超 7 天快照自动轮换并保留最新与上一恢复点 |
| **Stage 3：5 轮写入中途 `SIGKILL` 断电恢复** | 3 并发写线程持续上传唯一载荷 PNG 并写入 IP 黑名单，运行中途直接 `kill -9` 强杀进程，立即停写执行 `scripts/backup.sh`（WAL 在线快照）与 `scripts/restore.sh` 到全新目录并启动核验，循环 5 轮 | **5/5 轮 100% 恢复**：累计 **300 个 HTTP-200 确认上传文件** + **239 条 WAL 黑名单 IP** 全部存活且下载 SHA-256 逐字节一致 |
| **Stage 4：真实 2 MiB `tmpfs` 磁盘写满（`ENOSPC`）** | 在独立 `uploads/` 挂载 2 MiB `tmpfs` 并写满至 0 可用空间，连续发起 3 次上传，校验服务与数据库状态后释放空间立即重传 | 满盘期间 3/3 优雅返回 HTTP `500`、进程不崩溃、数据库 **0 孤儿记录**；释放空间后首笔上传立即 HTTP `200`（无槽位泄漏）且 `check-data --strict` 通过 |

## 三、万级数据查询与压缩性能对比（同一台 2 核 VPS）

| 指标 | Node `v2.4.0` | Rust `v0.1.0` | **Rust `v0.1.2`** |
|---|---:|---:|---:|
| 进程常驻内存 RSS | 146.4 MB | 19.4 MB | **~15.6 MiB** |
| 访客第 1 页 P95 | 9.85 ms | 4.26 ms | **2.55 ms** |
| 访客第 250 页 P95 | 64.81 ms | 58.69 ms | **4.66 ms** |
| 管理员第 250 页 P95 | — | — | **5.22 ms** |
| 强制刷新统计中位耗时 | 32.23 ms | 18.11 ms | **10.28 ms** |
| 4000×3000 JPEG → WebP (q=80) | — | 1.5 MB → 12.4 MB | **1.50 MB → 601 KB（0.39×）** |

## 四、容器与 CI 交付验证

- 本仓库已配置 `.github/workflows/ci.yml` 与 `.github/workflows/release.yml`：每次推送与 PR 自动运行 Rust `fmt/clippy/test/storage_regression`、前端 `web/` `lint/generate`，并在 GitHub Runner 上真实执行 `docker build` 与容器内 4000×3000 WebP 压缩 + 多页 TIFF 预览冒烟测试（配合 `docker/imagemagick-policy.xml`）。
- 每次打 `v*.*.*` 标签自动发布 Linux `x86_64` 预编译压缩包（含 SHA-256）至 GitHub Releases，并推送容器镜像至 `ghcr.io/wwx0wwx/one-img`。
