# NanoFish

ColorfulVoice 的纯 Rust 计算引擎：UST / oto.ini 解析、WSOLA 变调与时间拉伸、音源（CV/VCV/CVVC 音素器）、
多轨混音、颤音/呼吸/力度、ONNX 共振峰推理、miniaudio 播放。对外只暴露 C ABI，宿主为
**ColorfulVoice**（Avalonia/C#，同工作区的兄弟目录）。

> 交接说明：见 [docs/HANDOVER.md](docs/HANDOVER.md)。

## 许可证

**LGPL-3.0-or-later**，见 [LICENSE](LICENSE)；LGPL-3.0 以 GPL-3.0 为基础，完整条款见 [COPYING](COPYING)。

### 与宿主（ColorfulVoice）的链接方式

NanoFish 以 `cdylib` 构建，**宿主通过 P/Invoke 动态加载** `libnanofish.so` / `libnanofish.dll` / `libnanofish.dylib`，
不把引擎静态链接进宿主程序集。因此最终用户可以用自己编译的 `libnanofish` 替换该动态库来满足 LGPL-3.0 的「可替换库」要求：

- 桌面：`scripts/build.sh` 把 `cargo build --release` 的产物复制到宿主输出目录；
  也可用环境变量 `NANOFISH_LIB=/path/to/libnanofish.so` 指定任意一份引擎库。
- Android：`src/ColorfulVoice.Android/lib/arm64-v8a/libnanofish.so` 随 APK 打包，替换该文件后重新打包即可。
- 宿主源码与引擎源码均为公开仓库，可直接重建同 ABI 的替代库。

如果下游以静态链接（把 `rlib` 编进别的二进制）方式使用，则需自行按 LGPL-3.0 提供可重链接的目标文件。

## 构建

```bash
cargo build --release                      # 桌面（含 miniaudio 播放）
cargo test --lib                           # 68 项单元测试
cargo build --release --features ai        # 启用 ONNX（tract，模型内嵌）
```

## Android（arm64）

```bash
scripts/build-android-engine.sh --audio    # 手机试听必需
scripts/build-android-engine.sh --audio --ai
```

依赖宿主侧的 `aarch64-linux-android-clang/-ar/-ranlib` 包装（见脚本头部说明），
产物会直接放进 `../ColorfulVoice/src/ColorfulVoice.Android/lib/arm64-v8a/`。

## 目录

| 路径 | 说明 |
| :-- | :-- |
| `src/ffi.rs` | C ABI（`nanofish_*`） |
| `src/render.rs` | 渲染管线、CVVC 切分、呼吸、波形路径解析 |
| `src/voicebank.rs` | 音素器（注音、假名/罗马音互转、presamp REPLACE） |
| `src/dsp.rs` | WSOLA、重采样、颤音、淡化 |
| `src/song.rs` | 多轨混音、表情声源 |
| `src/tempo.rs` | 变速映射 |
| `src/model.rs` | ONNX 推理（feature = ai） |
| `models/` | 模型与训练脚本 |
| `include/nanofish.h` | C 头文件 |
