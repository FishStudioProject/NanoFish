//! C ABI 边界层。
//!
//! 约定（**宿主必须遵守**）：
//! 1. [`NfAudioBuffer`] 里的 `data` 由 Rust 端分配，宿主**只能读**；
//! 2. 用完必须回调 [`nanofish_free_audio`] 交还所有权，否则内存泄漏；
//! 3. 同一个 buffer 只能 free 一次；free 之后指针立即失效。
//!
//! 宿主侧（C#）用 `fixed`/`Span<float>` 映射 `data + len`，不产生拷贝；
//! 可选调用 `GC.AddMemoryPressure(len * 4)` 让 GC 感知这段非托管内存。

use std::cell::RefCell;
use std::ffi::{c_char, CStr, CString};

use crate::audio;

/// 返回码，与 C# 侧 `enum NfStatus` 保持一致。
pub const NF_OK: i32 = 0;
/// 参数非法（非法频率 / 采样率 / 时长）。
pub const NF_ERR_INVALID_ARGUMENT: i32 = 1;
/// 必填指针为 NULL。
pub const NF_ERR_NULL_POINTER: i32 = 2;

/// 跨语言音频缓冲区（POD，字段顺序冻结，改动需同步 C# 结构体）。
#[repr(C)]
#[derive(Debug)]
pub struct NfAudioBuffer {
    /// 单声道 f32 PCM 起始地址，由 Rust 分配。
    pub data: *mut f32,
    /// 有效样本数。
    pub len: usize,
    /// 分配容量（free 时使用）。
    pub capacity: usize,
    pub sample_rate: u32,
}

impl NfAudioBuffer {
    const fn empty() -> Self {
        Self {
            data: std::ptr::null_mut(),
            len: 0,
            capacity: 0,
            sample_rate: 0,
        }
    }
}

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::default());
}

fn set_last_error(msg: &str) {
    LAST_ERROR.with(|slot| {
        *slot.borrow_mut() = CString::new(msg).unwrap_or_default();
    });
}

/// 返回当前线程最近一次错误描述（空字符串表示无错误）。
///
/// 指针指向线程局部存储，下一次 FFI 调用可能使其失效，宿主应立即复制。
#[no_mangle]
pub extern "C" fn nanofish_last_error() -> *const c_char {
    LAST_ERROR.with(|slot| slot.borrow().as_ptr())
}

/// 引擎版本号（形如 `0.1.0`），静态存储，进程生命周期内有效。
#[no_mangle]
pub extern "C" fn nanofish_version() -> *const c_char {
    static VERSION: std::sync::OnceLock<CString> = std::sync::OnceLock::new();
    VERSION
        .get_or_init(|| CString::new(crate::VERSION).unwrap_or_default())
        .as_ptr()
}

/// 生成单声道正弦波并写入 `out`，所有权转移给宿主。
///
/// # Safety
/// `out` 必须指向可写的、至少 `size_of::<NfAudioBuffer>()` 字节的对齐内存。
///
/// 返回 `NF_OK` 时 `out.data` 非空，宿主用完后必须调用 [`nanofish_free_audio`]。
#[no_mangle]
pub unsafe extern "C" fn nanofish_generate_sine(
    freq_hz: f32,
    sample_rate: u32,
    duration_ms: u32,
    out: *mut NfAudioBuffer,
) -> i32 {
    if out.is_null() {
        set_last_error("nanofish_generate_sine: out is null");
        return NF_ERR_NULL_POINTER;
    }
    if !freq_hz.is_finite() || freq_hz <= 0.0 {
        set_last_error("nanofish_generate_sine: freq_hz must be finite and > 0");
        return NF_ERR_INVALID_ARGUMENT;
    }
    if !(audio::MIN_SAMPLE_RATE..=audio::MAX_SAMPLE_RATE).contains(&sample_rate) {
        set_last_error("nanofish_generate_sine: sample_rate must be 8000..=384000");
        return NF_ERR_INVALID_ARGUMENT;
    }
    if duration_ms == 0 {
        set_last_error("nanofish_generate_sine: duration_ms must be > 0");
        return NF_ERR_INVALID_ARGUMENT;
    }
    // 高于奈奎斯特频率时正弦波会混叠，直接拒绝，避免宿主拿到"听起来不对"的数据。
    if freq_hz >= sample_rate as f32 / 2.0 {
        set_last_error("nanofish_generate_sine: freq_hz must be below Nyquist");
        return NF_ERR_INVALID_ARGUMENT;
    }

    let frames = audio::frames_from_ms(sample_rate, duration_ms);
    let samples = audio::sine_wave(freq_hz, sample_rate, frames);

    // 零拷贝交棒: 把 Vec 拆成 (ptr, len, capacity) 后 forget，
    // 数据仍留在同一块堆内存上，宿主直接读这块内存即可。
    let mut samples = samples;
    let buffer = NfAudioBuffer {
        data: samples.as_mut_ptr(),
        len: samples.len(),
        capacity: samples.capacity(),
        sample_rate,
    };
    std::mem::forget(samples);
    *out = buffer;

    set_last_error("");
    NF_OK
}

/// 释放 [`nanofish_generate_sine`] 等接口返回的缓冲区，并把 `out` 清零。
///
/// # Safety
/// `out` 必须是 [`nanofish_generate_sine`] 成功写出过的结构体，且尚未释放。
/// 传入 NULL 是安全的空操作；重复释放是未定义行为。
#[no_mangle]
pub unsafe extern "C" fn nanofish_free_audio(out: *mut NfAudioBuffer) {
    if out.is_null() {
        return;
    }
    let data = (*out).data;
    if !data.is_null() {
        drop(Vec::from_raw_parts(data, (*out).len, (*out).capacity));
    }
    *out = NfAudioBuffer::empty();
}

/// 计算样本有效值（RMS）；宿主可借此验证 `Span` 映射的内容与 Rust 端一致。
///
/// # Safety
/// `data` 必须指向至少 `len` 个连续 `f32`。
#[no_mangle]
pub unsafe extern "C" fn nanofish_rms(data: *const f32, len: usize) -> f32 {
    if data.is_null() || len == 0 {
        return 0.0;
    }
    audio::rms(std::slice::from_raw_parts(data, len))
}

/// 把 `data` 当作 UTF-8 字符串读回，仅供 C 冒烟测试验证 ABI，不用于生产。
///
/// # Safety
/// `s` 必须是以 NUL 结尾的合法 C 字符串。
#[no_mangle]
pub unsafe extern "C" fn nanofish_echo_len(s: *const c_char) -> usize {
    if s.is_null() {
        return 0;
    }
    CStr::from_ptr(s).to_bytes().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_sine_and_free() {
        let mut buf = NfAudioBuffer::empty();
        let rc = unsafe { nanofish_generate_sine(440.0, 48_000, 100, &mut buf) };
        assert_eq!(rc, NF_OK);
        assert_eq!(buf.len, 4_800);
        assert_eq!(buf.sample_rate, 48_000);
        assert!(!buf.data.is_null());
        let slice = unsafe { std::slice::from_raw_parts(buf.data, buf.len) };
        assert!(slice.iter().any(|s| s.abs() > 0.9));
        // RMS 接口与直接读取一致
        let direct = audio::rms(slice);
        let via_ffi = unsafe { nanofish_rms(buf.data, buf.len) };
        assert!((direct - via_ffi).abs() < 1e-6);
        unsafe { nanofish_free_audio(&mut buf) };
        assert!(buf.data.is_null() && buf.len == 0 && buf.capacity == 0);
    }

    #[test]
    fn rejects_bad_arguments() {
        let mut buf = NfAudioBuffer::empty();
        assert_eq!(
            unsafe { nanofish_generate_sine(440.0, 48_000, 10, std::ptr::null_mut()) },
            NF_ERR_NULL_POINTER
        );
        assert_eq!(
            unsafe { nanofish_generate_sine(f32::NAN, 48_000, 10, &mut buf) },
            NF_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            unsafe { nanofish_generate_sine(30_000.0, 48_000, 10, &mut buf) },
            NF_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            unsafe { nanofish_generate_sine(440.0, 1_000, 10, &mut buf) },
            NF_ERR_INVALID_ARGUMENT
        );
        assert!(buf.data.is_null());
    }

    #[test]
    fn version_is_c_string() {
        let p = nanofish_version();
        let v = unsafe { CStr::from_ptr(p) }.to_str().unwrap();
        assert_eq!(v, crate::VERSION);
    }

    #[test]
    fn null_free_is_noop() {
        unsafe { nanofish_free_audio(std::ptr::null_mut()) };
    }
}