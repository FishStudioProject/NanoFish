//! 原生音频输出（miniaudio 封装）。
//!
//! 设备回调按真实时钟从环形缓冲取数据；没有声卡时自动回退 null 后端，
//! 位置/队列语义保持不变，因此播放头逻辑在任何机器上都能被测试。

use std::os::raw::{c_float, c_int, c_uint};

#[repr(C)]
struct MfPlayer {
    _private: [u8; 0],
}

extern "C" {
    fn mf_player_create(sample_rate: c_uint, channels: c_uint, buffer_ms: c_uint) -> *mut MfPlayer;
    fn mf_player_start(p: *mut MfPlayer) -> c_int;
    fn mf_player_stop(p: *mut MfPlayer);
    fn mf_player_destroy(p: *mut MfPlayer);
    fn mf_player_push(p: *mut MfPlayer, data: *const c_float, frames: c_uint) -> c_uint;
    fn mf_player_queued_frames(p: *mut MfPlayer) -> c_uint;
    fn mf_player_position_frames(p: *mut MfPlayer) -> u64;
    fn mf_player_is_null(p: *mut MfPlayer) -> c_int;
}

/// 播放器句柄。`push` 线程安全（环形缓冲是 SPSC）。
pub struct Player {
    raw: *mut MfPlayer,
    channels: u32,
    sample_rate: u32,
}

// 设备回调在另一线程，但只访问 C 侧环形缓冲；Rust 侧不共享可变状态。
unsafe impl Send for Player {}

impl Player {
    pub fn new(sample_rate: u32, channels: u16, buffer_ms: u32) -> Option<Self> {
        let raw = unsafe { mf_player_create(sample_rate, channels as u32, buffer_ms) };
        if raw.is_null() {
            return None;
        }
        Some(Self {
            raw,
            channels: channels as u32,
            sample_rate,
        })
    }

    /// 推入交错样本（`samples.len()` 必须是声道数的整数倍），返回写入的帧数。
    pub fn push(&mut self, samples: &[f32]) -> usize {
        if self.channels == 0 {
            return 0;
        }
        let frames = samples.len() / self.channels as usize;
        if frames == 0 {
            return 0;
        }
        unsafe {
            mf_player_push(self.raw, samples.as_ptr(), frames.min(u32::MAX as usize) as u32) as usize
        }
    }

    pub fn start(&mut self) -> bool {
        unsafe { mf_player_start(self.raw) == 0 }
    }

    pub fn stop(&mut self) {
        unsafe { mf_player_stop(self.raw) }
    }

    /// 已经播放过的帧数（设备时钟）。
    pub fn position_frames(&self) -> u64 {
        unsafe { mf_player_position_frames(self.raw) }
    }

    /// 还没播出去的帧数。
    pub fn queued_frames(&self) -> usize {
        unsafe { mf_player_queued_frames(self.raw) as usize }
    }

    /// 是否跑在 null 后端（说明这台机器没有可用声卡）。
    pub fn is_null_backend(&self) -> bool {
        unsafe { mf_player_is_null(self.raw) == 1 }
    }

    pub fn channels(&self) -> u32 {
        self.channels
    }

    pub fn seconds(&self) -> f64 {
        self.position_frames() as f64 / self.sample_rate as f64
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe { mf_player_destroy(self.raw) };
        self.raw = std::ptr::null_mut();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn null_backend_advances_with_clock() {
        let mut player = Player::new(48_000, 1, 100).expect("create player");
        // 1 秒的正弦，只是为了有数据可推
        let samples: Vec<f32> = (0..48_000)
            .map(|i| (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin() * 0.5)
            .collect();
        let written = player.push(&samples);
        assert!(written > 0, "环形缓冲没有接受任何数据");
        assert!(player.start(), "设备启动失败");

        std::thread::sleep(Duration::from_millis(150));
        let pos = player.position_frames();
        player.stop();

        // 150ms 真实时间应消耗约 7200 帧；给足容差（调度抖动 / null 后端粒度）
        assert!(pos > 2_000, "位置没有推进: {pos}");
        assert!(pos < 24_000, "推进过快: {pos}");
    }

    #[test]
    fn push_respects_ring_buffer_capacity() {
        let mut player = Player::new(48_000, 1, 100).expect("create player");
        let samples = vec![0.0f32; 48_000 * 2];
        let written = player.push(&samples);
        // 缓冲只有 100ms，写不下 2 秒
        assert!(written < samples.len());
        assert!(written > 0);
    }
}
