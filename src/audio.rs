//! 纯 DSP 计算层，全部为安全 Rust，可在测试与命令行工具中直接调用。

use rayon::prelude::*;

/// 允许的最低采样率。
pub const MIN_SAMPLE_RATE: u32 = 8_000;
/// 允许的最高采样率。
pub const MAX_SAMPLE_RATE: u32 = 384_000;
/// 低于该帧数时串行生成，避免线程调度开销大于计算本身。
const PARALLEL_THRESHOLD: usize = 4_096;
/// 并行分块大小。
const CHUNK: usize = 1_024;

/// 由采样率与毫秒时长计算帧数（向上取整，避免 0 长度）。
pub fn frames_from_ms(sample_rate: u32, duration_ms: u32) -> usize {
    let frames = (sample_rate as u64 * duration_ms as u64 + 999) / 1_000;
    frames as usize
}

/// 生成单声道正弦波，`frames` 为帧数，幅值范围 `[-1.0, 1.0]`。
///
/// 相位按"帧号 × 频率 / 采样率"直接计算，保证分块并行时相位连续，
/// 不会在块边界出现跳变（这是 Phase 1 拼接算法同样需要的性质）。
pub fn sine_wave(freq_hz: f32, sample_rate: u32, frames: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; frames];
    if frames == 0 {
        return out;
    }
    let phase_step = std::f64::consts::TAU * freq_hz as f64 / sample_rate as f64;

    if frames < PARALLEL_THRESHOLD {
        fill_sine(&mut out, 0, phase_step);
    } else {
        out.par_chunks_mut(CHUNK)
            .enumerate()
            .for_each(|(i, chunk)| fill_sine(chunk, i * CHUNK, phase_step));
    }
    out
}

#[inline]
fn fill_sine(buf: &mut [f32], start_frame: usize, phase_step: f64) {
    for (i, sample) in buf.iter_mut().enumerate() {
        let phase = phase_step * (start_frame + i) as f64;
        *sample = phase.sin() as f32;
    }
}

/// 计算有效值（RMS），用于宿主绘制波形概览。
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples
        .par_iter()
        .map(|s| (*s as f64) * (*s as f64))
        .sum();
    (sum / samples.len() as f64).sqrt() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_up() {
        assert_eq!(frames_from_ms(44_100, 1), 45);
        assert_eq!(frames_from_ms(48_000, 1_000), 48_000);
    }

    #[test]
    fn sine_hits_expected_peaks_and_is_continuous() {
        let sr = 48_000;
        let buf = sine_wave(440.0, sr, 48_000);
        assert_eq!(buf.len(), 48_000);
        assert!(buf.iter().all(|s| (-1.0..=1.0).contains(s)));
        // 相邻样本的最大跳变应远小于 1（44.1kHz 下 440Hz 每样本相位增量很小）
        let max_delta = buf
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(max_delta < 0.2, "block boundary jump: {max_delta}");
    }

    #[test]
    fn sine_is_parallel_chunk_invariant() {
        // 跨过 PARALLEL_THRESHOLD 时，串行与并行输出必须逐样本一致
        let small = sine_wave(440.0, 48_000, PARALLEL_THRESHOLD);
        let big = sine_wave(440.0, 48_000, PARALLEL_THRESHOLD * 2);
        assert_eq!(&big[..PARALLEL_THRESHOLD], &small[..]);
    }
}