#!/usr/bin/env bash
# 把 NanoFish 交叉编译成 Android arm64 的 libnanofish.so，并放进 Android 工程。
# 说明：Android 构建默认关掉 audio feature（miniaudio 需要 NDK 头文件）。
# 传 --ai 会启用 ONNX 推理（libnanofish.so 从 ~0.6MB 涨到 ~11MB，按需开启）。
# 依赖宿主侧的 clang 包装：aarch64-linux-android-clang / -ar / -ranlib
#   clang --target=aarch64-linux-android21 --sysroot=<NDK>/.../sysroot
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
COLORFUL="$(cd "$ROOT/../ColorfulVoice" && pwd)"
NDK="${ANDROID_NDK_HOME:-/opt/ndk/android-ndk-r26d}"
SYSROOT="$NDK/toolchains/llvm/prebuilt/linux-x86_64/sysroot"
UNWIND_DIR="$(dirname "$(find "$NDK" -path '*linux/aarch64/libunwind.a' | head -1)")"

export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=rust-lld
export RUSTFLAGS="-C link-arg=--sysroot=$SYSROOT \
  -C link-arg=-L$SYSROOT/usr/lib/aarch64-linux-android/21 \
  -C link-arg=-L$UNWIND_DIR"

FEATURES=()
for arg in "$@"; do
  case "$arg" in
    --ai) FEATURES+=(ai) ;;
    --audio) FEATURES+=(audio) ;;
  esac
done

FEATURE_ARGS=()
if [[ ${#FEATURES[@]} -gt 0 ]]; then
  FEATURE_ARGS=(--features "$(IFS=,; echo "${FEATURES[*]}")")
fi

cargo build --release --lib --target aarch64-linux-android --no-default-features \
  "${FEATURE_ARGS[@]}" --manifest-path "$ROOT/Cargo.toml"

DEST="$COLORFUL/src/ColorfulVoice.Android/lib/arm64-v8a"
mkdir -p "$DEST"
cp "$ROOT/NanoFish/target/aarch64-linux-android/release/libnanofish.so" "$DEST/"
echo "已生成 $DEST/libnanofish.so（$(du -h "$DEST/libnanofish.so" | cut -f1)）"
