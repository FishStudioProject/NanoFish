//! NanoFish —— ColorfulVoice 的纯计算引擎。
//!
//! 设计约束（见项目计划书 Phase 0）：
//! * 本 crate 不依赖任何 UI 框架，只做 DSP 计算；
//! * 对外只暴露 C ABI（[`ffi`]），内存"谁分配谁释放"；
//! * 返回给宿主的音频数据是**裸指针 + 长度**，宿主通过 `Span<T>` 直接映射，
//!   全程不复制。

pub mod audio;
pub mod dsp;
pub mod render;
pub mod song;
pub mod tempo;
pub mod ffi;
#[cfg(feature = "ai")]
pub mod model;
pub mod library;
pub mod lyrics;
pub mod oto;
#[cfg(feature = "audio")]
pub mod player;
pub mod text;
pub mod wav;
pub mod ust;
pub mod voicebank;

/// 引擎语义版本号。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use oto::{OtoBank, OtoEntry};
pub use ust::{PitchBend, UstNote, UstProject, UstSettings};