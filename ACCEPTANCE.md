# oneimg-rs v0.1.0 验收报告

对 [wwx0wwx/oneimg-new](https://github.com/wwx0wwx/oneimg-new) v2.4.0 服务端的 Rust 1:1 对等重写。
验证日期：2026-12-21。验证环境：本机（2 vCPU / 3.8GB，Debian），`/root/oneimg-rs`
（交付仓库）与 `/root/oneimg-new`（原版源码 + 测试套件）。

## 一、自动化对等回归（全部通过）

| 套件 | 结果 | 说明 |
|---|---|---|
| `cargo test`（交付仓库） | **57/57 通过** | 嗅探（15 格式魔数/AVIF ispe/BMP/ICO/严格 SVG/ftyp+EBML）、netGuard CIDR 全表、secretbox 加解密往返/换钥失败/掩码判定、链接四格式、限流窗口、Range/416、调度器（回收站 30 天 GC/任务 7 天清理/孤儿缓存/maintenanceState）、SPA（nonce 注入/ETag 算法/`_nuxt` 404/壳路由）、通知（模板 reviver/form 转义/resolveWebhook/加密落库+脱敏往返）、幂等 JSON/掩码细节等 |
| `pnpm test`（unit，原仓库） | **9/9 通过** | shared/mediaFormats·mediaLinks·importEvents 纯 JS 单元测试，无需服务 |
| `pnpm test:e2e`（release/security/upload/uploadPolicy，原仓库，指向 Rust 服务） | **34/34 通过** | 经 run-e2e 编排：每套件独立实例/数据目录/端口；包含回收站两段式清除（快照 409 冲突）、策略 revision 乐观并发、API Key 新建/掩码/轮换/公开私有、越权矩阵、tokenVersion 撤销、SSRF 全向量、SVG attachment+CSP、公告消毒、NeDB 操作符注入 400、通知加密+脱敏+内网拒绝、角色限额 413、上传四格式链接等 |
| `pnpm test:all`（合跑） | **43/43 通过** | 上两行之和 |
| `pnpm test:browser`（Playwright chromium，指向 Rust 服务） | **全 PASS（0 页面错误）** | 首登改密→公告消毒预览、用户/API Key/上传策略 UI、失败重试、多选/批量链接/右键菜单、删除即时失效、移动端视口、普通用户权限、删除后不缓存、访客提示等 |
| `bash test/formats.sh`（15 格式矩阵 + 浏览器全流程） | **15/15（压缩关）+ 15/15（压缩开）通过** | 15 格式全部上传成功且元数据正确；视频 160x120/duration≥1.9；webm 私有 Range 206/416/登出后 403 |

> 指向方式：`/root/oneimg-new/.output/server/index.mjs` 替换为转发垫片（原入口备份于
> `index.mjs.node-orig`），以相同环境变量 spawn Rust release 二进制并透传日志/信号。
> `pnpm generate` 期临时 `ln -s /root/oneimg-new/shared /shared`（generate 脚本依赖），保留。

## 二、手动验收清单（全部通过）

| 项 | 结果 | 证据摘要 |
|---|---|---|
| 首登强制改密 | ✅ | 临时密码登录 → 仅放行改密/登出 → 改密 200 且签发新 token（tokenVersion 撤销旧 token） |
| 15 格式上传 | ✅ | formats.sh 两种压缩模式各 15/15；`test/formats.sh` 全绿 |
| 视频 Range 播放 | ✅ | `/i/*.webm` Range `bytes=0-19` → 206/20B；`bytes=9999999-` → 416；播放 cookie 授权后登出 → 403（formats.sh 断言） |
| SVG 直链行为 | ✅ | `Content-Disposition: attachment; filename="<uuid>.svg"` + CSP `default-src 'none'; style-src 'unsafe-inline'; sandbox` |
| TIFF 预览 | ✅ | `?preview=1` → 200 `image/png`（64x48）+ `no-store`；原图直链 `image/tiff` |
| URL 导入 SSE | ✅ | 真机实测：`start/progress(downloading→success|error)/complete` 全事件流；重复 URL 去重（total=2）；404 远端 → `无法下载媒体: HTTP 404`；netGuard 拒内网/拒 3xx/限体积在 security 套件覆盖 |
| 通知四通道 | ✅ | webhook：模板变量渲染+请求头透传+禁改头+SSRF 拒内网文案；telegram：test 文案/sendPhoto multipart（boundary 修复后含 Content-Type）/sendVideo/媒体失败→文本回退（含"查看媒体"链接）；email：校验+预设；serverchan：SendKey 白名单/`code===0`；敏感字段 AES-256-GCM 落库（Python 独立 scrypt+AES-GCM 交叉解密验证）、GET/PUT 掩码、掩码回存不覆盖、空串清除、换 URL 重填请求头 400 |
| 回收站两段式 | ✅ | cleanup 快照 → revision 不符 409 → 恢复后再按新快照清除 1 项；硬删后直链 404（e2e + 手动） |
| 匿名开关 + 并发 429 | ✅ | 开关即时生效（e2e）；3 路限速并发匿名上传 → 1 成功 + 2 个 429（`请等待上一项媒体上传完成` 与 `正在处理其他媒体，请稍后重试` 均按原版语义出现） |
| API Key 上传 | ✅ | 新建/列表掩码/轮换/默认私有 403/明确公开可直链（e2e）；仅认 `X-API-Key` 头（query 传参 401） |
| 备份/恢复 | ✅ | 停写探测、SHA-256 双重核对、WAL 物化、check-data --strict、损坏快照拒绝恢复；含 6 个上传件的快照恢复后逐字节一致、DB 行数一致 |
| 静态托管 | ✅ | 与原版 prod 并排实测：`/`、`/about`、`/view/x`、未知 API、错误方法均回 200 渲染壳；壳与原版逐字节等价（仅 buildId 属本构建产物）；`/_nuxt` ETag `"<hex(size)>-<sha1-b64[0:27]>"` 与原版完全一致（favicon 实测）；`/_nuxt` 未命中 404 JSON；CSP/nonce/nosniff/Referrer-Policy 逐头一致 |

## 三、偏差项（及原因）

1. **存储引擎**：SQLite(WAL) 替代 NeDB 追加日志。对外契约（JSON 字段名/错误文案/`_id` UUID/
   mediaGeneration 失效）一致；库文件为二进制（原版为文本行）。`enc:v1:` 密文格式与派生参数
   逐字节一致。
2. **HTTP 状态行原因短语**：Node 将 statusText 写入状态行（如 `404 Server Error`），hyper
   使用标准 reason phrase。`statusCode`/`statusMessage`/`message` JSON 体与响应头逐项一致，
   所有测试/浏览器不依赖原因短语。
3. **WebP 重编码**：image crate 仅支持无损 WebP——压缩开启时 WebP 保持无损（等效于原版该格式
   的行为上限）；上传/直链/预览不受影响。`convertToWebp` 由 ImageMagick 回退实现有损路径。
4. **TIFF/AVIF 解码**：sharp 依赖 libvips/libheif；Rust 侧 image crate 解码不了的 TIFF 变体与
   AVIF 在压缩/预览路径经 ImageMagick `convert` 等价处理（已含 15/15×2 全绿验证）。像素输出与
   libvips 可能存在可忽略差异。
5. **邮件服务商预设**：nodemailer services.json 全表 → 内置 12 家常见服务商；未收录服务名报
   `服务未找到: X`（原版报 nodemailer 自身文案）。
6. **静态壳 buildId**：属本仓库 `pnpm generate` 产物（与所附 `/_nuxt/v2.4.0-*` 资源自洽）；原版
   服务器每次构建随机。响应其余字节逐项一致。
7. **Docker 镜像构建**：本机无 docker 守护进程，镜像未实际构建；`Dockerfile`/`docker-compose.yml`
   按原版结构交付（多阶段构建、非特权 UID 1000、healthcheck `GET /api/settings/public`）。
8. **测试指向垫片**：`test:e2e`/`test:browser` 通过替换 `.output/server/index.mjs` 为 spawn 垫片
   指向 Rust 二进制（原入口已备份）；这是环境注记而非行为差异。

## 四、交付物

- `/root/oneimg-rs`：源码 + 57 项测试 + `frontend/`（原仓库 generate 产物零改动）+ `scripts/backup.sh`
  `restore.sh` + `Dockerfile` `docker-compose.yml` `.dockerignore` + `README.md` + 本报告。
- 子命令：`oneimg-rs reset-password <user>`（stdin 8–128 单行，tv+1，强制改密）、
  `oneimg-rs check-data [dir] [--strict]`（备份/恢复脚本调用）。
- 定时任务：每日维护（回收站>30d 物理删除/已完结任务>7d/孤儿缓存/VACUUM + lastMaintenanceAt
  持久化补偿）、每小时重试失败审核任务、审核处理器崩溃恢复。
- 标签：`v0.1.0`。
