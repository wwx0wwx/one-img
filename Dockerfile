# 阶段 1：从 web/ 纯源码构建静态 SPA（无黑盒产物依赖）
FROM node:22-bookworm-slim AS frontend-builder

ARG APP_VERSION=0.1.2
ENV NUXT_TELEMETRY_DISABLED=1
ENV CI=1

WORKDIR /web
RUN corepack enable && corepack prepare pnpm@9.15.9 --activate
COPY web/package.json web/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY web ./
RUN ver="${APP_VERSION#v}"; NUXT_APP_BUILD_ASSETS_DIR="/_nuxt/v${ver}/" pnpm generate

# 阶段 2：编译 Rust 服务（rusqlite bundled，免系统 SQLite 依赖）
FROM rust:1-bookworm AS rust-builder

WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release

# 阶段 3：最小生产运行时镜像
FROM debian:bookworm-slim

# ffmpeg（视频探测）+ imagemagick（libwebp 有损压缩 / TIFF 预览）+ ca-certificates + curl + rsync
RUN apt-get update \
    && apt-get install -y --no-install-recommends ffmpeg imagemagick ca-certificates curl rsync \
    && rm -rf /var/lib/apt/lists/*

# 安装加固后的 ImageMagick 策略（封禁危险 coder/外联，同时允许 256MP / 512MiB 保障大图 WebP 压缩与 TIFF 预览）
COPY docker/imagemagick-policy.xml /tmp/imagemagick-policy.xml
RUN for dir in /etc/ImageMagick-6 /etc/ImageMagick-7; do \
      if [ -d "$dir" ]; then cp /tmp/imagemagick-policy.xml "$dir/policy.xml"; fi; \
    done \
    && rm -f /tmp/imagemagick-policy.xml

WORKDIR /app

COPY --from=rust-builder /build/target/release/oneimg-rs /app/oneimg-rs
COPY --from=frontend-builder /web/.output/public /app/frontend
COPY scripts/backup.sh scripts/restore.sh /app/scripts/

RUN chmod 0755 /app/oneimg-rs /app/scripts/backup.sh /app/scripts/restore.sh \
    && chmod -R a+rX /app/frontend \
    && mkdir -p /app/db /app/uploads /app/cache \
    && useradd --uid 1000 --system --no-create-home oneimg \
    && chown -R oneimg:oneimg /app/db /app/uploads /app/cache

ENV NODE_ENV=production
ENV HOST=0.0.0.0
ENV PORT=8888
ENV ONEIMG_DATA_DIR=/app
ENV ONEIMG_FRONTEND_DIR=/app/frontend

EXPOSE 8888

HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
  CMD curl -fsS http://127.0.0.1:8888/api/settings/public || exit 1

USER oneimg

CMD ["/app/oneimg-rs"]
