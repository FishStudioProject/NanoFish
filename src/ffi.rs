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
/// 文件读取或解析失败。
pub const NF_ERR_IO: i32 = 3;
/// 引擎内部状态不可用（如全局锁中毒）。
pub const NF_ERR_INTERNAL: i32 = 4;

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

/// 创建原生播放器（交错 f32）。返回 NULL 表示没有可用音频后端。
///
/// # Safety
/// 指针由 [`nanofish_player_destroy`] 释放。
#[cfg(feature = "audio")]
#[no_mangle]
pub extern "C" fn nanofish_player_create(sample_rate: u32, channels: u16) -> *mut crate::player::Player {
    match crate::player::Player::new(sample_rate, channels, 500) {
        Some(p) => Box::into_raw(Box::new(p)),
        None => std::ptr::null_mut(),
    }
}

/// 推入交错样本，返回写入帧数。
///
/// # Safety
/// `player` 必须来自 `nanofish_player_create`；`data` 至少 `frames * channels` 个 f32。
#[cfg(feature = "audio")]
#[no_mangle]
pub unsafe extern "C" fn nanofish_player_push(
    player: *mut crate::player::Player,
    data: *const f32,
    frames: u32,
) -> u32 {
    if player.is_null() || data.is_null() || frames == 0 {
        return 0;
    }
    let p = &mut *player;
    let len = frames as usize * (*player).channels().max(1) as usize;
    let slice = std::slice::from_raw_parts(data, len);
    p.push(slice) as u32
}

/// # Safety
/// `player` 必须来自 `nanofish_player_create`。
#[cfg(feature = "audio")]
#[no_mangle]
pub unsafe extern "C" fn nanofish_player_start(player: *mut crate::player::Player) -> i32 {
    if player.is_null() {
        return NF_ERR_NULL_POINTER;
    }
    if (*player).start() { NF_OK } else { -1 }
}

/// # Safety
/// `player` 必须来自 `nanofish_player_create`。
#[cfg(feature = "audio")]
#[no_mangle]
pub unsafe extern "C" fn nanofish_player_stop(player: *mut crate::player::Player) {
    if !player.is_null() {
        (*player).stop();
    }
}

/// # Safety
/// `player` 必须来自 `nanofish_player_create`，且只能调用一次。
#[cfg(feature = "audio")]
#[no_mangle]
pub unsafe extern "C" fn nanofish_player_destroy(player: *mut crate::player::Player) {
    if !player.is_null() {
        drop(Box::from_raw(player));
    }
}

/// 已播放帧数。
///
/// # Safety
/// `player` 必须来自 `nanofish_player_create`。
#[cfg(feature = "audio")]
#[no_mangle]
pub unsafe extern "C" fn nanofish_player_position(player: *const crate::player::Player) -> u64 {
    if player.is_null() {
        return 0;
    }
    (*player).position_frames()
}

/// 尚未播出的帧数。
///
/// # Safety
/// `player` 必须来自 `nanofish_player_create`。
#[cfg(feature = "audio")]
#[no_mangle]
pub unsafe extern "C" fn nanofish_player_queued(player: *const crate::player::Player) -> u32 {
    if player.is_null() {
        return 0;
    }
    (*player).queued_frames() as u32
}

/// 1 = 无可用声卡（null 后端），0 = 真实后端，-1 = 无效句柄。
///
/// # Safety
/// `player` 必须来自 `nanofish_player_create`。
#[cfg(feature = "audio")]
#[no_mangle]
pub unsafe extern "C" fn nanofish_player_is_null(player: *const crate::player::Player) -> i32 {
    if player.is_null() {
        return -1;
    }
    i32::from((*player).is_null_backend())
}

/// 渲染 UST 工程为 PCM（单声道 f32），返回的缓冲区由宿主 free。
///
/// # Safety
/// 三个路径都必须是合法的 NUL 结尾 UTF-8 字符串；`out` 必须可写。
#[no_mangle]
pub unsafe extern "C" fn nanofish_render_ust(
    ust_path: *const c_char,
    oto_path: *const c_char,
    voice_dir: *const c_char,
    sample_rate: u32,
    out: *mut NfAudioBuffer,
) -> i32 {
    if ust_path.is_null() || oto_path.is_null() || voice_dir.is_null() || out.is_null() {
        set_last_error("nanofish_render_ust: null pointer");
        return NF_ERR_NULL_POINTER;
    }
    if !(audio::MIN_SAMPLE_RATE..=audio::MAX_SAMPLE_RATE).contains(&sample_rate) {
        set_last_error(&format!(
            "nanofish_render_ust: sample_rate {sample_rate} 超出范围 {}..={}",
            audio::MIN_SAMPLE_RATE,
            audio::MAX_SAMPLE_RATE
        ));
        return NF_ERR_INVALID_ARGUMENT;
    }
    let ust_path = CStr::from_ptr(ust_path).to_string_lossy().into_owned();
    let oto_path = CStr::from_ptr(oto_path).to_string_lossy().into_owned();
    let voice_dir = CStr::from_ptr(voice_dir).to_string_lossy().into_owned();

    let project = match crate::ust::UstProject::load(&ust_path) {
        Ok(p) => p,
        Err(e) => {
            set_last_error(&format!("nanofish_render_ust: {e}"));
            return NF_ERR_IO;
        }
    };
    let bank = match crate::oto::OtoBank::load(&oto_path) {
        Ok(b) => b,
        Err(e) => {
            set_last_error(&format!("nanofish_render_ust: {e}"));
            return NF_ERR_IO;
        }
    };

    let opts = crate::render::RenderOptions {
        sample_rate,
        ..Default::default()
    };
    // 有音源目录时走音素器（VCV/CVVC 组合别名），失败则退回精确匹配
    let mut opts = opts;
    opts.breath_alias = BREATH_ALIAS.lock().ok().and_then(|g| g.clone());
    opts.progress = progress_from_global();
    let result = match crate::voicebank::Voicebank::open(&voice_dir) {
        Ok(vb) => crate::render::render_from_dir_with_voicebank(&project, &bank, &vb, &voice_dir, &opts),
        Err(_) => crate::render::render_from_dir(&project, &bank, &voice_dir, &opts),
    };

    // 记录统计与警告，宿主可展示（手机上没有日志，只能靠这个）
    finish_render(result, sample_rate, out)
}

/// 渲染内存中的音符（宿主编辑后的状态，不经过磁盘 UST）。
///
/// 与 [`nanofish_render_ust`] 的唯一区别是音符来源：这里直接吃宿主传入的
/// 音符数组 + extras blob，因此画好的音高曲线、改过的歌词能立刻听到。
///
/// # Safety
/// `notes` 指向 `count` 个 [`NfNote`]；`extras` 指向 `extras_len` 字节的 blob；
/// 两者在调用期间必须有效。
#[no_mangle]
pub unsafe extern "C" fn nanofish_render_notes(
    oto_path: *const c_char,
    voice_dir: *const c_char,
    sample_rate: u32,
    tempo: f32,
    notes: *const NfNote,
    count: usize,
    extras: *const u8,
    extras_len: usize,
    out: *mut NfAudioBuffer,
) -> i32 {
    if oto_path.is_null() || voice_dir.is_null() || out.is_null() {
        set_last_error("nanofish_render_notes: null pointer");
        return NF_ERR_NULL_POINTER;
    }
    if notes.is_null() && count > 0 {
        set_last_error("nanofish_render_notes: null notes with non-zero count");
        return NF_ERR_NULL_POINTER;
    }
    if !(audio::MIN_SAMPLE_RATE..=audio::MAX_SAMPLE_RATE).contains(&sample_rate) {
        set_last_error(&format!(
            "nanofish_render_notes: sample_rate {sample_rate} 超出范围 {}..={}",
            audio::MIN_SAMPLE_RATE,
            audio::MAX_SAMPLE_RATE
        ));
        return NF_ERR_INVALID_ARGUMENT;
    }
    let oto_path = CStr::from_ptr(oto_path).to_string_lossy().into_owned();
    let voice_dir = CStr::from_ptr(voice_dir).to_string_lossy().into_owned();

    let project = match decode_project(tempo, notes, count, extras, extras_len) {
        Ok(p) => p,
        Err(e) => {
            set_last_error(&format!("nanofish_render_notes: {e}"));
            return NF_ERR_INVALID_ARGUMENT;
        }
    };
    let bank = match crate::oto::OtoBank::load(&oto_path) {
        Ok(b) => b,
        Err(e) => {
            set_last_error(&format!("nanofish_render_notes: {e}"));
            return NF_ERR_IO;
        }
    };

    let mut opts = crate::render::RenderOptions {
        sample_rate,
        ..Default::default()
    };
    opts.breath_alias = BREATH_ALIAS.lock().ok().and_then(|g| g.clone());
    opts.progress = progress_from_global();
    let result = match crate::voicebank::Voicebank::open(&voice_dir) {
        Ok(vb) => crate::render::render_from_dir_with_voicebank(&project, &bank, &vb, &voice_dir, &opts),
        Err(_) => crate::render::render_from_dir(&project, &bank, &voice_dir, &opts),
    };

    finish_render(result, sample_rate, out)
}

/// 把 `NfNote` 数组还原成 [`UstProject`]（保存与渲染共用）。
unsafe fn decode_project(
    tempo: f32,
    notes: *const NfNote,
    count: usize,
    extras: *const u8,
    extras_len: usize,
) -> Result<crate::ust::UstProject, String> {
    let blob: &[u8] = if extras.is_null() || extras_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(extras, extras_len)
    };
    let note_slice: &[NfNote] = if count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(notes, count)
    };

    let mut lyrics: Vec<String> = Vec::with_capacity(count);
    let mut texts: Vec<String> = Vec::with_capacity(count);
    let mut geometry: Vec<(u64, u64, i32)> = Vec::with_capacity(count);
    for n in note_slice {
        let lyric = lyric_from_fixed(&n.lyric);
        let off = n.extras_off as usize;
        let len = n.extras_len as usize;
        let text = blob
            .get(off..off.saturating_add(len))
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        let is_rest = note_is_rest(n, &lyric);
        lyrics.push(if is_rest { "R".to_string() } else { lyric });
        texts.push(text);
        geometry.push((n.start_tick as u64, n.length_ticks as u64, n.note_num));
    }

    let out: Vec<crate::ust::UstNoteOut> = geometry
        .iter()
        .enumerate()
        .map(|(i, (start, len, note_num))| crate::ust::UstNoteOut {
            start_tick: *start,
            length_ticks: *len,
            note_num: *note_num,
            lyric: &lyrics[i],
            extras: &texts[i],
        })
        .collect();
    let text = crate::ust::write_ust(&out, tempo, "");
    crate::ust::UstProject::parse(&text).map_err(|e| e.to_string())
}


/// 从定长 `[u8; 64]` 里取歌词：截到第一个 NUL（或整个 64 字节），绝不越界。
fn lyric_from_fixed(bytes: &[u8; 64]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// 宿主传入的音符是否休止：`flags` bit0 或歌词为 `R`/`r`（空歌词也算休止）。
fn note_is_rest(n: &NfNote, lyric: &str) -> bool {
    n.flags & 1 == 1 || lyric.trim().is_empty() || lyric.trim().eq_ignore_ascii_case("r")
}

/// 把渲染结果转成 C 缓冲区并记录诊断摘要。
fn finish_render(
    result: crate::render::RenderOutput,
    sample_rate: u32,
    out: *mut NfAudioBuffer,
) -> i32 {
    let summary = format!(
        "渲染 {} 个音符，跳过 {} 个{}",
        result.rendered_notes,
        result.skipped_notes,
        if result.warnings.is_empty() {
            String::new()
        } else {
            format!("；警告 {} 条：{}", result.warnings.len(), result.warnings.join(" | "))
        }
    );
    if let Ok(mut guard) = LAST_WARNINGS.lock() {
        // 保留最近若干条而不是直接替换：宿主可能在 await 之后才读上一次渲染的
        // 警告（`LastRenderWarnings`），期间若又触发渲染，旧指针会悬垂。
        if let Ok(cstr) = std::ffi::CString::new(summary) {
            guard.push_back(cstr);
            while guard.len() > WARNINGS_KEEP {
                guard.pop_front();
            }
        }
    }

    let mut samples = result.samples;
    // 入口已校验过范围；这里再夹一次，保证回写的采样率与内部实际使用的一致
    let reported_sr = sample_rate.clamp(audio::MIN_SAMPLE_RATE, audio::MAX_SAMPLE_RATE);
    let buffer = NfAudioBuffer {
        data: samples.as_mut_ptr(),
        len: samples.len(),
        capacity: samples.capacity(),
        sample_rate: reported_sr,
    };
    std::mem::forget(samples);
    unsafe {
        *out = buffer;
    }
    set_last_error("");
    NF_OK
}

/// 音源摘要（供宿主展示）。
#[repr(C)]
#[derive(Debug)]
pub struct NfVoicebankInfo {
    pub name: [u8; 64],
    pub image: [u8; 128],
    pub alias_count: u32,
    /// 0=CV 1=VCV 2=CVVC 3=UNKNOWN
    pub kind: u32,
}

impl NfVoicebankInfo {
    const fn empty() -> Self {
        Self { name: [0; 64], image: [0; 128], alias_count: 0, kind: 3 }
    }
}

/// 打开音源目录（含 oto.ini）；失败返回 NULL。
#[no_mangle]
pub unsafe extern "C" fn nanofish_voicebank_open(dir: *const c_char) -> *mut crate::voicebank::Voicebank {
    if dir.is_null() {
        return std::ptr::null_mut();
    }
    let dir = CStr::from_ptr(dir).to_string_lossy().into_owned();
    match crate::voicebank::Voicebank::open(&dir) {
        Ok(vb) => Box::into_raw(Box::new(vb)),
        Err(e) => {
            set_last_error(&format!("nanofish_voicebank_open: {e}"));
            std::ptr::null_mut()
        }
    }
}

/// 取音源摘要。
#[no_mangle]
pub unsafe extern "C" fn nanofish_voicebank_info(
    vb: *const crate::voicebank::Voicebank,
    out: *mut NfVoicebankInfo,
) -> i32 {
    if vb.is_null() || out.is_null() {
        return NF_ERR_NULL_POINTER;
    }
    let vb = &*vb;
    *out = NfVoicebankInfo {
        name: copy_fixed(&vb.character.name),
        image: copy_fixed(vb.character.image.as_deref().unwrap_or("")),
        alias_count: vb.alias_count() as u32,
        kind: match vb.kind {
            crate::voicebank::BankKind::Cv => 0,
            crate::voicebank::BankKind::Vcv => 1,
            crate::voicebank::BankKind::Cvvc => 2,
            crate::voicebank::BankKind::Unknown => 3,
        },
    };
    NF_OK
}

/// 解析歌词对应的别名，写入 out（NUL 结尾）。0 成功，1 未匹配，2 缓冲不足，3 空指针。
#[no_mangle]
pub unsafe extern "C" fn nanofish_voicebank_resolve(
    vb: *const crate::voicebank::Voicebank,
    prev: *const c_char,
    cur: *const c_char,
    out: *mut c_char,
    cap: usize,
) -> i32 {
    if vb.is_null() || cur.is_null() || out.is_null() || cap == 0 {
        return 3;
    }
    let cur = CStr::from_ptr(cur).to_string_lossy();
    let prev = if prev.is_null() {
        None
    } else {
        Some(CStr::from_ptr(prev).to_string_lossy().into_owned())
    };
    match (*vb).resolve(prev.as_deref(), &cur) {
        Some(alias) => {
            let bytes = alias.as_bytes();
            if bytes.len() + 1 > cap {
                return 2;
            }
            let dst = std::slice::from_raw_parts_mut(out as *mut u8, cap);
            dst[..bytes.len()].copy_from_slice(bytes);
            dst[bytes.len()] = 0;
            0
        }
        None => 1,
    }
}

#[no_mangle]
pub unsafe extern "C" fn nanofish_voicebank_free(vb: *mut crate::voicebank::Voicebank) {
    if !vb.is_null() {
        drop(Box::from_raw(vb));
    }
}

/// 最近几次渲染的警告（宿主可读来展示）。
///
/// 用环形队列而不是单个 `CString`：宿主拿到指针后可能在下一轮渲染之后才读，
/// 只留一条会让旧指针悬垂。
static LAST_WARNINGS: std::sync::Mutex<std::collections::VecDeque<std::ffi::CString>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

/// 环形队列保留的条数。
const WARNINGS_KEEP: usize = 8;

/// 返回最近一次渲染的警告文本（UTF-8，空字符串表示没有警告）。
///
/// 指针归引擎所有，在后续 `WARNINGS_KEEP` 次渲染内保持有效。
#[no_mangle]
pub extern "C" fn nanofish_last_warnings() -> *const std::ffi::c_char {
    match LAST_WARNINGS.lock() {
        Ok(guard) => guard
            .back()
            .map(|s| s.as_ptr())
            .unwrap_or(std::ptr::null()),
        Err(_) => std::ptr::null(),
    }
}

/// 全局呼吸音别名（None = 不插呼吸）。
static BREATH_ALIAS: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// 全局渲染进度回调：`extern "C" fn(done: usize, total: usize)`。
/// 宿主注册后，每次渲染都会按音符进度回调，用于画进度条。
type ProgressCb = unsafe extern "C" fn(usize, usize);

static PROGRESS_CB: std::sync::Mutex<Option<ProgressCb>> = std::sync::Mutex::new(None);

/// 注册渲染进度回调；传 NULL 关闭。
/// 回调在渲染线程里同步调用，宿主不要在里面做耗时操作。
#[no_mangle]
pub unsafe extern "C" fn nanofish_set_progress_callback(cb: Option<ProgressCb>) -> i32 {
    match PROGRESS_CB.lock() {
        Ok(mut guard) => {
            *guard = cb;
            NF_OK
        }
        Err(_) => {
            set_last_error("nanofish_set_progress_callback: 内部锁中毒");
            NF_ERR_INTERNAL
        }
    }
}

/// 把全局进度回调包装成 `RenderOptions::progress`。
fn progress_from_global() -> Option<crate::render::ProgressFn> {
    let cb = (*PROGRESS_CB.lock().ok()?)?;
    Some(Box::new(move |done, total| unsafe {
        cb(done, total);
    }))
}

/// 设置呼吸音别名（如 `br`）；传 NULL 关闭。返回 0 成功。
#[no_mangle]
pub unsafe extern "C" fn nanofish_set_breath_alias(alias: *const std::ffi::c_char) -> i32 {
    let value = if alias.is_null() {
        None
    } else {
        match std::ffi::CStr::from_ptr(alias).to_str() {
            Ok(s) if !s.is_empty() => Some(s.to_string()),
            _ => None,
        }
    };
    match BREATH_ALIAS.lock() {
        Ok(mut guard) => {
            *guard = value;
            NF_OK
        }
        Err(_) => {
            set_last_error("nanofish_set_breath_alias: 内部锁中毒");
            NF_ERR_INTERNAL
        }
    }
}

/// ONNX 共振峰偏移推理：`features` 读 8 个 f32，结果写 `out[0..2]`（Hz）。
///
/// # Safety
/// 两个指针都必须非空；`features` 至少 8 个 f32，`out` 至少 2 个。
#[cfg(feature = "ai")]
#[no_mangle]
pub unsafe extern "C" fn nanofish_formant_offsets(features: *const f32, out: *mut f32) -> i32 {
    if features.is_null() || out.is_null() {
        return NF_ERR_NULL_POINTER;
    }
    let mut input = [0f32; 8];
    input.copy_from_slice(std::slice::from_raw_parts(features, 8));
    let model = match crate::model::embedded() {
        Ok(m) => m,
        Err(_) => return NF_ERR_IO,
    };
    match model.predict(input) {
        Ok([f1, f2]) => {
            out.write(f1);
            out.add(1).write(f2);
            NF_OK
        }
        Err(e) => {
            set_last_error(&format!("nanofish_formant_offsets: {e}"));
            NF_ERR_IO
        }
    }
}

/// 保存 UST（保留 extras 里的原始字段）。
///
/// # Safety
/// `path` 为 NUL 结尾 UTF-8；`notes` 指向 `count` 个 NfNote；
/// `extras` 指向 `extras_len` 字节的 UTF-8 blob。
#[no_mangle]
pub unsafe extern "C" fn nanofish_save_ust(
    path: *const c_char,
    tempo: f32,
    notes: *const NfNote,
    count: usize,
    extras: *const u8,
    extras_len: usize,
) -> i32 {
    if path.is_null() {
        set_last_error("nanofish_save_ust: null pointer");
        return NF_ERR_NULL_POINTER;
    }
    // 空工程（0 音符）时宿主 `fixed` 拿到的是 null 指针，不能因此报错。
    if notes.is_null() && count > 0 {
        set_last_error("nanofish_save_ust: null notes with non-zero count");
        return NF_ERR_NULL_POINTER;
    }
    let path = CStr::from_ptr(path).to_string_lossy().into_owned();
    let note_slice: &[NfNote] = if count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(notes, count)
    };
    let blob: &[u8] = if extras.is_null() || extras_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(extras, extras_len)
    };

    let mut lyric_bufs: Vec<String> = Vec::with_capacity(count);
    let mut extra_bufs: Vec<String> = Vec::with_capacity(count);
    for n in note_slice {
        let lyric = lyric_from_fixed(&n.lyric);
        // 休止位优先看 flags，其次看歌词；统一写成 Lyric=R，与 UST 约定一致
        lyric_bufs.push(if note_is_rest(n, &lyric) { "R".to_string() } else { lyric });
        let off = n.extras_off as usize;
        let len = n.extras_len as usize;
        let text = blob
            .get(off..off.saturating_add(len))
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        extra_bufs.push(text);
    }

    let outs: Vec<crate::ust::UstNoteOut> = note_slice
        .iter()
        .enumerate()
        .map(|(i, n)| crate::ust::UstNoteOut {
            start_tick: n.start_tick as u64,
            length_ticks: n.length_ticks as u64,
            note_num: n.note_num,
            lyric: &lyric_bufs[i],
            extras: &extra_bufs[i],
        })
        .collect();

    let text = crate::ust::write_ust(&outs, tempo, "");
    match std::fs::write(&path, text.as_bytes()) {
        Ok(()) => {
            set_last_error("");
            NF_OK
        }
        Err(e) => {
            set_last_error(&format!("nanofish_save_ust: {e}"));
            NF_ERR_IO
        }
    }
}

/// 跨语言 oto 条目（定长字符串，方便宿主直接映射）。
#[repr(C)]
#[derive(Debug)]
pub struct NfOtoEntry {
    pub alias: [u8; 64],
    pub wav: [u8; 128],
    pub offset_ms: f32,
    pub consonant_ms: f32,
    pub cutoff_ms: f32,
    pub preutterance_ms: f32,
    pub overlap_ms: f32,
}

#[repr(C)]
#[derive(Debug)]
pub struct NfOtoBank {
    pub entries: *mut NfOtoEntry,
    pub count: usize,
    pub capacity: usize,
}

impl NfOtoBank {
    const fn empty() -> Self {
        Self {
            entries: std::ptr::null_mut(),
            count: 0,
            capacity: 0,
        }
    }
}

fn copy_fixed<const N: usize>(text: &str) -> [u8; N] {
    let mut buf = [0u8; N];
    let bytes = text.as_bytes();
    let len = bytes.len().min(N - 1);
    buf[..len].copy_from_slice(&bytes[..len]);
    buf
}

/// 读取 oto.ini，把条目扁平化交给宿主；成功后必须调用 [`nanofish_free_oto`]。
///
/// # Safety
/// `path` 必须是 NUL 结尾 UTF-8；`out` 必须可写。
#[no_mangle]
pub unsafe extern "C" fn nanofish_load_oto(
    path: *const c_char,
    out: *mut NfOtoBank,
) -> i32 {
    if path.is_null() || out.is_null() {
        set_last_error("nanofish_load_oto: null pointer");
        return NF_ERR_NULL_POINTER;
    }
    let path = CStr::from_ptr(path).to_string_lossy().into_owned();
    match crate::oto::OtoBank::load(&path) {
        Ok(bank) => {
            let mut entries: Vec<NfOtoEntry> = bank
                .entries
                .iter()
                .map(|e| NfOtoEntry {
                    alias: copy_fixed(&e.alias),
                    wav: copy_fixed(&e.wav),
                    offset_ms: e.offset_ms,
                    consonant_ms: e.consonant_ms,
                    cutoff_ms: e.cutoff_ms,
                    preutterance_ms: e.preutterance_ms,
                    overlap_ms: e.overlap_ms,
                })
                .collect();
            let data = NfOtoBank {
                entries: entries.as_mut_ptr(),
                count: entries.len(),
                capacity: entries.capacity(),
            };
            std::mem::forget(entries);
            *out = data;
            set_last_error("");
            NF_OK
        }
        Err(e) => {
            set_last_error(&format!("nanofish_load_oto: {e}"));
            NF_ERR_IO
        }
    }
}

/// # Safety
/// `bank` 必须来自一次成功的 `nanofish_load_oto`，且不能重复释放。
#[no_mangle]
pub unsafe extern "C" fn nanofish_free_oto(bank: *mut NfOtoBank) {
    if bank.is_null() {
        return;
    }
    let entries = (*bank).entries;
    if !entries.is_null() {
        drop(Vec::from_raw_parts(entries, (*bank).count, (*bank).capacity));
    }
    *bank = NfOtoBank::empty();
}

/// 跨语言音符（定长歌词，避免字符串生命周期问题）。
#[repr(C)]
#[derive(Debug)]
pub struct NfNote {
    pub start_tick: u32,
    pub length_ticks: u32,
    pub note_num: i32,
    /// bit0 = 休止符
    pub flags: u32,
    /// 附加字段（原始 `key=value` 行）在 extras blob 中的偏移
    pub extras_off: u32,
    pub extras_len: u32,
    /// UTF-8，NUL 结尾；超长会截断
    pub lyric: [u8; 64],
}

/// UST 加载结果：音符数组由 Rust 分配，宿主读取后调用 [`nanofish_free_ust`]。
#[repr(C)]
#[derive(Debug)]
pub struct NfUstData {
    pub notes: *mut NfNote,
    pub note_count: usize,
    pub capacity: usize,
    pub tempo: f32,
    /// 所有音符的附加行拼接在一起（UTF-8）
    pub extras: *mut u8,
    pub extras_len: usize,
    pub extras_capacity: usize,
}

impl NfUstData {
    const fn empty() -> Self {
        Self {
            notes: std::ptr::null_mut(),
            note_count: 0,
            capacity: 0,
            tempo: 120.0,
            extras: std::ptr::null_mut(),
            extras_len: 0,
            extras_capacity: 0,
        }
    }
}

/// 读取并解析 UST，把音符扁平化交给宿主。
///
/// # Safety
/// `path` 必须是合法的 NUL 结尾 UTF-8 字符串；`out` 必须可写。
/// 成功后宿主必须调用 [`nanofish_free_ust`]。
#[no_mangle]
pub unsafe extern "C" fn nanofish_load_ust(path: *const c_char, out: *mut NfUstData) -> i32 {
    if path.is_null() || out.is_null() {
        set_last_error("nanofish_load_ust: null pointer");
        return NF_ERR_NULL_POINTER;
    }
    let path = CStr::from_ptr(path).to_string_lossy().into_owned();
    match crate::ust::UstProject::load(&path) {
        Ok(project) => {
            let mut extras_blob: Vec<u8> = Vec::new();
            let mut notes: Vec<NfNote> = project
                .notes
                .iter()
                .map(|n| {
                    let mut lyric = [0u8; 64];
                    let bytes = n.lyric.as_bytes();
                    let len = bytes.len().min(lyric.len() - 1);
                    lyric[..len].copy_from_slice(&bytes[..len]);

                    // 保留除"由写出行生成"之外的所有原始字段
                    let mut extras = String::new();
                    for line in &n.raw_lines {
                        let key = line.split('=').next().unwrap_or("").trim();
                        // 只跳过由几何字段生成的 Length/Delta/Duration/Lyric/NoteNum；
                        // Tempo 是曲中变速，必须原样保留，否则存一次盘速度变化就没了。
                        if matches!(
                            key,
                            "Length" | "Delta" | "Duration" | "Lyric" | "NoteNum"
                        ) {
                            continue;
                        }
                        extras.push_str(line);
                        extras.push('\n');
                    }
                    let off = extras_blob.len() as u32;
                    extras_blob.extend_from_slice(extras.as_bytes());

                    NfNote {
                        start_tick: n.start_tick as u32,
                        length_ticks: n.length_ticks as u32,
                        note_num: n.note_num,
                        flags: u32::from(n.is_rest()),
                        extras_off: off,
                        extras_len: extras.len() as u32,
                        lyric,
                    }
                })
                .collect();

            let mut extras_blob = extras_blob;
            let data = NfUstData {
                notes: notes.as_mut_ptr(),
                note_count: notes.len(),
                capacity: notes.capacity(),
                tempo: project.settings.tempo,
                extras: extras_blob.as_mut_ptr(),
                extras_len: extras_blob.len(),
                extras_capacity: extras_blob.capacity(),
            };
            std::mem::forget(notes);
            std::mem::forget(extras_blob);
            *out = data;
            set_last_error("");
            NF_OK
        }
        Err(e) => {
            set_last_error(&format!("nanofish_load_ust: {e}"));
            NF_ERR_IO
        }
    }
}

/// 释放 [`nanofish_load_ust`] 返回的数组并把结构体清零。
///
/// # Safety
/// `data` 必须来自一次成功的 `nanofish_load_ust`，且不能重复释放。
#[no_mangle]
pub unsafe extern "C" fn nanofish_free_ust(data: *mut NfUstData) {
    if data.is_null() {
        return;
    }
    let notes = (*data).notes;
    if !notes.is_null() {
        drop(Vec::from_raw_parts(notes, (*data).note_count, (*data).capacity));
    }
    let extras = (*data).extras;
    if !extras.is_null() {
        drop(Vec::from_raw_parts(extras, (*data).extras_len, (*data).extras_capacity));
    }
    *data = NfUstData::empty();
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
    fn loads_ust_and_frees() {
        let path = std::ffi::CString::new("tests/data/handshake.ust").unwrap();
        let mut data = NfUstData::empty();
        let rc = unsafe { nanofish_load_ust(path.as_ptr(), &mut data) };
        assert_eq!(rc, NF_OK);
        assert_eq!(data.note_count, 4);
        assert!((data.tempo - 132.0).abs() < 0.01);
        let notes = unsafe { std::slice::from_raw_parts(data.notes, data.note_count) };
        assert_eq!(notes[0].start_tick, 0);
        assert_eq!(notes[0].length_ticks, 480);
        assert_eq!(notes[0].note_num, 60);
        assert_eq!(notes[1].flags & 1, 0);
        assert_eq!(notes[2].flags & 1, 1, "第三个音符是休止符");
        let lyric = unsafe { CStr::from_ptr(notes[0].lyric.as_ptr() as *const c_char) };
        assert_eq!(lyric.to_str().unwrap(), "か");
        unsafe { nanofish_free_ust(&mut data) };
        assert!(data.notes.is_null() && data.note_count == 0);
    }

    #[test]
    fn save_roundtrip_keeps_advanced_fields() {
        let src = CString::new("tests/data/handshake.ust").unwrap();
        let mut data = NfUstData::empty();
        assert_eq!(unsafe { nanofish_load_ust(src.as_ptr(), &mut data) }, NF_OK);

        let out = CString::new("/tmp/nanofish-roundtrip.ust").unwrap();
        let rc = unsafe {
            nanofish_save_ust(
                out.as_ptr(),
                data.tempo,
                data.notes,
                data.note_count,
                data.extras,
                data.extras_len,
            )
        };
        assert_eq!(rc, NF_OK);
        unsafe { nanofish_free_ust(&mut data) };

        let back = crate::ust::UstProject::load("/tmp/nanofish-roundtrip.ust").expect("reload");
        assert_eq!(back.notes.len(), 4);
        assert_eq!(back.notes[0].lyric, "か");
        assert!(back.notes[1].pitch.is_some(), "PBS 丢失");
        assert!(back.notes[3].envelope.is_some(), "Envelope 丢失");
        assert!(back.notes[3].vibrato.is_some(), "VBR 丢失");
    }

    #[test]
    fn loads_oto_entries() {
        let path = std::ffi::CString::new("tests/data/oto.ini").unwrap();
        let mut bank = NfOtoBank::empty();
        let rc = unsafe { nanofish_load_oto(path.as_ptr(), &mut bank) };
        assert_eq!(rc, NF_OK);
        assert_eq!(bank.count, 7);
        let entries = unsafe { std::slice::from_raw_parts(bank.entries, bank.count) };
        let alias = unsafe { CStr::from_ptr(entries[0].alias.as_ptr() as *const c_char) };
        assert_eq!(alias.to_str().unwrap(), "- か");
        assert!((entries[0].offset_ms - 700.0).abs() < 0.01);
        let wav = unsafe { CStr::from_ptr(entries[0].wav.as_ptr() as *const c_char) };
        assert_eq!(wav.to_str().unwrap(), "か.wav");
        unsafe { nanofish_free_oto(&mut bank) };
        assert!(bank.entries.is_null());
    }

    #[test]
    fn load_ust_reports_missing_file() {
        let path = std::ffi::CString::new("tests/data/nope.ust").unwrap();
        let mut data = NfUstData::empty();
        let rc = unsafe { nanofish_load_ust(path.as_ptr(), &mut data) };
        assert_eq!(rc, NF_ERR_IO);
        assert!(data.notes.is_null());
    }

    #[test]
    fn saves_empty_project() {
        // 空工程保存时 C# 的 fixed 会给出 null 指针，不能因此报错
        let out = CString::new("/tmp/nanofish-empty.ust").unwrap();
        let rc = unsafe {
            nanofish_save_ust(out.as_ptr(), 120.0, std::ptr::null(), 0, std::ptr::null(), 0)
        };
        assert_eq!(rc, NF_OK);
        let text = std::fs::read_to_string("/tmp/nanofish-empty.ust").unwrap();
        assert!(text.contains("[#SETTING]"));
        assert!(text.contains("[#TRACKEND]"));
    }

    #[test]
    fn warnings_ring_keeps_previous_entries_alive() {
        // 连续写入多于 KEEP 条，队列长度被限制，最新一条仍可取到
        {
            let mut guard = LAST_WARNINGS.lock().unwrap();
            guard.clear();
        }
        for i in 0..(WARNINGS_KEEP + 3) {
            if let Ok(mut guard) = LAST_WARNINGS.lock() {
                guard.push_back(std::ffi::CString::new(format!("w{i}")).unwrap());
                while guard.len() > WARNINGS_KEEP {
                    guard.pop_front();
                }
            }
        }
        let guard = LAST_WARNINGS.lock().unwrap();
        assert_eq!(guard.len(), WARNINGS_KEEP);
        let last = guard.back().unwrap().to_str().unwrap().to_string();
        assert_eq!(last, format!("w{}", WARNINGS_KEEP + 2));
        let first = guard.front().unwrap().to_str().unwrap().to_string();
        assert_eq!(first, "w3");
    }

    #[test]
    fn null_free_is_noop() {
        unsafe { nanofish_free_audio(std::ptr::null_mut()) };
    }

    #[test]
    fn render_rejects_out_of_range_sample_rate() {
        let ust = CString::new("tests/data/handshake.ust").unwrap();
        let oto = CString::new("tests/data/oto.ini").unwrap();
        let dir = CString::new("tests/data").unwrap();
        let mut buf = NfAudioBuffer::empty();
        let rc = unsafe {
            nanofish_render_ust(ust.as_ptr(), oto.as_ptr(), dir.as_ptr(), 1_000, &mut buf)
        };
        assert_eq!(rc, NF_ERR_INVALID_ARGUMENT);
        assert!(buf.data.is_null(), "拒绝后不能写出缓冲区");
        assert!(last_error_text().contains("sample_rate"));

        let mut notes = [NfNote {
            start_tick: 0,
            length_ticks: 480,
            note_num: 60,
            flags: 0,
            extras_off: 0,
            extras_len: 0,
            lyric: [0; 64],
        }];
        notes[0].lyric[0] = b'a';
        let rc = unsafe {
            nanofish_render_notes(
                oto.as_ptr(), dir.as_ptr(), 500_000, 120.0,
                notes.as_ptr(), 1, std::ptr::null(), 0, &mut buf,
            )
        };
        assert_eq!(rc, NF_ERR_INVALID_ARGUMENT);
        assert!(buf.data.is_null());
    }

    #[test]
    fn save_ust_respects_flags_rest_bit_and_fixed_lyric() {
        // flags bit0 = 休止符，即使 lyric 填了别的字也应写成 R
        let mut notes = [NfNote {
            start_tick: 0,
            length_ticks: 480,
            note_num: 60,
            flags: 1,
            extras_off: 0,
            extras_len: 0,
            lyric: [0; 64],
        }];
        notes[0].lyric[0] = b'a';
        let out = CString::new("/tmp/nanofish-rest.ust").unwrap();
        let rc = unsafe {
            nanofish_save_ust(out.as_ptr(), 120.0, notes.as_ptr(), 1, std::ptr::null(), 0)
        };
        assert_eq!(rc, NF_OK);
        let back = crate::ust::UstProject::load("/tmp/nanofish-rest.ust").expect("reload");
        assert_eq!(back.notes[0].lyric, "R");
        assert!(back.notes[0].is_rest());

        // lyric 填满 64 字节且没有 NUL：不能越界读，截到 64 字节内
        let mut full = [0u8; 64];
        full[..63].fill(b'x');
        full[63] = 0;
        assert_eq!(lyric_from_fixed(&full).len(), 63);
        let mut no_nul = [b'y'; 64];
        no_nul[0] = b'y';
        assert_eq!(lyric_from_fixed(&no_nul).len(), 64);
    }

    #[test]
    fn kana_vowel_covers_wo_wi_we() {
        use crate::voicebank::kana_vowel_for_test;
        assert_eq!(kana_vowel_for_test("を").as_deref(), Some("o"));
        assert_eq!(kana_vowel_for_test("ゐ").as_deref(), Some("u"));
        assert_eq!(kana_vowel_for_test("ゑ").as_deref(), Some("e"));
    }

    fn last_error_text() -> String {
        unsafe { CStr::from_ptr(nanofish_last_error()) }.to_string_lossy().into_owned()
    }
}