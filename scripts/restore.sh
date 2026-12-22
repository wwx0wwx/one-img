#!/usr/bin/env bash
# 快照恢复（scripts/restore.sh 对等，SQLite 适配）。
# 用法：scripts/restore.sh <快照目录> <尚不存在的恢复目录>
set -euo pipefail
umask 077
self_dir=$(cd "$(dirname "$0")" && pwd)
bin=${ONEIMG_BIN:-}
[[ -n "$bin" && -x "$bin" ]] || bin="$self_dir/../oneimg-rs"
[[ -x "$bin" ]] || bin="$self_dir/../target/release/oneimg-rs"
[[ -x "$bin" ]] || bin=$(command -v oneimg-rs || true)
[[ -x "$bin" ]] || { echo "找不到 oneimg-rs 可执行文件（可用 ONEIMG_BIN 指定）" >&2; exit 1; }

snapshot=$(realpath -e "${1:?请指定快照}")
dest=$(realpath -m "${2:?请指定尚不存在的恢复目录}")
[[ ! -e "$dest" && ! -L "$dest" && -f "$snapshot/.oneimg-verified" && -f "$snapshot/SHA256SUMS" ]] || exit 1
stage=$(mktemp -d "$(dirname "$dest")/.restore.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
cp -a "$snapshot/db" "$snapshot/uploads" "$stage/"
(
  cd "$stage"
  sha256sum --quiet -c "$snapshot/SHA256SUMS"
)
# 确认恢复目录不存在未列入 SHA256SUMS 的额外文件
stage_files=$(cd "$stage" && { find db -type f -print0; find uploads -type f -print0; } | sort -z | tr '\0' '\n')
manifest_files=$(sed -E 's/^[0-9a-f]{64}  //' "$snapshot/SHA256SUMS" | sort)
if [[ "$stage_files" != "$manifest_files" ]]; then
  echo "恢复校验失败：文件集合与 SHA256SUMS 不一致" >&2
  exit 1
fi
"$bin" check-data "$stage" --strict
mv -Tn "$stage" "$dest"
[[ ! -e "$stage" ]]
trap - EXIT
echo "已恢复到 $dest，请检查服务账号的目录权限并单独配置外置密钥"
