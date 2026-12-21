#!/usr/bin/env bash
# 对账 include/nanofish.h 与 src/ffi.rs 的导出集合：
# 任何 #[no_mangle] pub ... fn nanofish_* 都必须在头文件里有声明，否则非零退出。
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exported=$(grep -oE 'fn nanofish_[a-z0-9_]+' "$ROOT/src/ffi.rs" | sed 's/^fn //' | sort -u)
declared=$(grep -oE 'nanofish_[a-z0-9_]+' "$ROOT/include/nanofish.h" | sort -u)
missing=$(comm -23 <(echo "$exported") <(echo "$declared"))
if [[ -n "$missing" ]]; then
  echo "include/nanofish.h 缺少声明：" >&2
  echo "$missing" >&2
  exit 1
fi
echo "ABI 对账通过（$(echo "$exported" | wc -l) 个导出均有声明）"
