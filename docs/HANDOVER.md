# 交接与启动说明（NanoFish）

> 更新：2026-11 ｜ 宿主：同工作区的 `../ColorfulVoice`

## 1. 这是什么

歌声合成器的计算引擎：UST / oto.ini 解析、WSOLA 变调与时间拉伸、音源与音素器（CV/VCV/CVVC）、
多轨混音、颤音/呼吸/力度、ONNX 共振峰推理、miniaudio 播放。只暴露 C ABI（`nanofish_*`）。

## 2. 快速开始

```bash
cargo build --release            # 桌面（含音频）
cargo test --lib                 # 68 项单元测试
cargo build --release --features ai   # 启用 ONNX（tract）
```

命令行工具：

```bash
cargo run --release --bin nanofish-cli -- render tests/data/demo.ust \
  tests/data/voicebank/oto.ini /tmp/demo.wav
```

## 3. Android（arm64）

```bash
scripts/build-android-engine.sh              # 无音频（体积小）
scripts/build-android-engine.sh --audio      # 手机试听
scripts/build-android-engine.sh --audio --ai # 再加 ONNX
```

产物自动放到 `../ColorfulVoice/src/ColorfulVoice.Android/lib/arm64-v8a/`。
依赖宿主的 clang/ar/ranlib 包装（见脚本头部）。

## 4. 关键模块

| 模块 | 作用 |
| :-- | :-- |
| `src/ffi.rs` | C ABI，含 `nanofish_last_warnings`（渲染统计/警告） |
| `src/render.rs` | 渲染管线、CVVC 切分、呼吸、波形路径解析（反斜杠/大小写/子目录） |
| `src/voicebank.rs` | 音素器：注音、假名↔罗马音、presamp REPLACE |
| `src/dsp.rs` | WSOLA、线性重采样、颤音、淡入淡出 |
| `src/song.rs` / `src/tempo.rs` | 多轨混音与表情声源 / 变速映射 |
| `src/model.rs` + `models/` | ONNX 推理与训练脚本 |
| `include/nanofish.h` | C 头文件（与 ffi.rs 同步） |

## 5. 已知问题

1. 试听音质：WSOLA 在极端变速下会有颗粒感，尚未做最终调参。
2. CVVC 切分按 preutterance 估算，未见真实 CVVC 音源验证。
3. `.frq` 周波数表未使用（每次重新估基频）。

## 6. 协作约定

- 新增导出函数需同步 `include/nanofish.h` 与宿主 `NanoFish.Interop`。
- `build.rs` 判断平台要用 `CARGO_CFG_TARGET_OS`；Android 不链 `pthread`（只有 `dl/m/log`）。
- 模型测试与权重无关，替换 `models/formant_offset.onnx` 后无需改测试。
