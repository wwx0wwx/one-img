# 构建阶段：编译 Rust 服务（rusqlite bundled，无需系统 SQLite）
FROM rust:1-bookworm AS builder

WORKDIR /build

# 依赖层缓存
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release

# 生产阶段
FROM debian:bookworm-slim

# ffmpeg（视频探测/TIFF 预览回退需 ImageMagick）+ ca-certificates（出站 HTTPS）+ curl（healthcheck）
RUN apt-get update \
    && apt-get install -y --no-install-recommends ffmpeg imagemagick ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# 服务二进制 + 前端静态产物（pnpm generate 输出）
COPY --from=builder /build/target/release/oneimg-rs /app/oneimg-rs
COPY frontend /app/frontend

# 数据目录（compose 挂载 ./db ./uploads ./cache）
RUN mkdir -p /app/db /app/uploads /app/cache \
    && useradd --uid 1000 --system --no-create-home oneimg \
    && chown -R oneimg:oneimg /app

ENV NODE_ENV=production
ENV HOST=0.0.0.0
ENV PORT=8888
ENV ONEIMG_FRONTEND_DIR=/app/frontend

EXPOSE 8888

# 健康检查（与 docker-compose.yml 的 PORT 保持一致）
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
  CMD curl -fsS http://127.0.0.1:8888/api/settings/public || exit 1

# 非特权用户运行（与原版容器 node 用户同 UID 1000，便于挂载目录授权）
USER oneimg

# 启动应用
CMD ["/app/oneimg-rs"]
