#!/usr/bin/env bash
# 从 web/ 源码构建静态前端并同步到仓库根目录 frontend/（用于本地开发与版本发布）。
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/.." && pwd)
version_tag=${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo_root/Cargo.toml" | head -n 1)}
assets_dir=${NUXT_APP_BUILD_ASSETS_DIR:-/_nuxt/v${version_tag}/}

cd "$repo_root/web"
if [[ -f pnpm-lock.yaml ]]; then
  pnpm install --frozen-lockfile
else
  pnpm install
fi
pnpm lint
NUXT_TELEMETRY_DISABLED=1 CI=1 NUXT_APP_BUILD_ASSETS_DIR="$assets_dir" pnpm generate

rm -rf "$repo_root/frontend"
cp -a "$repo_root/web/.output/public" "$repo_root/frontend"
chmod -R a+rX "$repo_root/frontend"
echo "前端构建完成 -> $repo_root/frontend (资源前缀: $assets_dir)"
