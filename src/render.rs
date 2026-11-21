//! 把 UST + oto.ini + 音源采样渲染成单声道 PCM。
//!
//! 这是 Phase 1 的"命令行出歌"链路：
//!
//! ```text
//! UST 音符 → oto.ini 定位 → 切片 → TD-PSOLA(音高/时长) → 按 tick 摆放 → 加窗混合
//! ```
//!
//! 当前是骨架实现，刻意保持可读、可测：
//! * 只支持单音源、每个音符一个别名（CV/VCV 的拼接在 Phase 1.3）；
//! * 包络/颤音暂未作用到音频；
//! * 音符交界用 `overlap` 毫秒的汉宁窗淡入淡出近似交叉淡化。

use std::path::{Path, PathBuf};

use crate::dsp::{self, ResampleParams};
use crate::oto::OtoBank;
use crate::ust::UstProject;

/// 渲染参数。
#[derive(Debug, Clone)]
pub struct RenderOptions {
    pub sample_rate: u32,
    /// UTAU 固定 480 tick / 拍。
    pub ticks_per_beat: u32,
    /// 音源采样的原始音高（MIDI），决定变调基准，默认 60 (C4)。
    pub origin_note: i32,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            ticks_per_beat: 480,
            origin_note: 60,
        }
    }
}

#[derive(Debug, Default)]
pub struct RenderOutput {
    pub samples: Vec<f32>,
    pub warnings: Vec<String>,
    pub rendered_notes: usize,
    pub skipped_notes: usize,
    pub duration_seconds: f32,
}

/// 音源加载回调：给定 oto.ini 里的波形文件名，返回 (单声道样本, 采样率)。
pub type LoadSample<'a> = dyn FnMut(&str) -> Option<(Vec<f32>, u32)> + 'a;

/// 渲染整首歌。
pub fn render<F>(project: &UstProject, bank: &OtoBank, opts: &RenderOptions, mut load: F) -> RenderOutput
where
    F: FnMut(&str) -> Option<(Vec<f32>, u32)>,
{
    let sr = opts.sample_rate.max(8_000);
    let tempo = project.settings.tempo.max(1.0) as f64;
    let samples_per_tick = sr as f64 * (60.0 / tempo) / opts.ticks_per_beat as f64;
    let total_len = (project.duration_ticks() as f64 * samples_per_tick).ceil() as usize;

    let mut out = RenderOutput {
        samples: vec![0.0; total_len],
        duration_seconds: total_len as f32 / sr as f32,
        ..Default::default()
    };

    let mut cache: std::collections::HashMap<String, (Vec<f32>, u32)> =
        std::collections::HashMap::new();

    for note in &project.notes {
        if note.is_rest() {
            continue;
        }

        let Some(entry) = bank.find(note.lyric.trim()) else {
            out.warnings
                .push(format!("音符 #{}: 找不到别名 `{}`，已跳过", note.index, note.lyric));
            out.skipped_notes += 1;
            continue;
        };

        let source = match cache.get(&entry.wav) {
            Some(s) => s.clone(),
            None => match load(&entry.wav) {
                Some(s) => {
                    cache.insert(entry.wav.clone(), s.clone());
                    s
                }
                None => {
                    out.warnings
                        .push(format!("音符 #{}: 读不到波形 `{}`", note.index, entry.wav));
                    out.skipped_notes += 1;
                    continue;
                }
            },
        };
        let (mut source, source_sr) = source;

        // 采样率不一致时先线性重采样到工程采样率
        if source_sr != sr {
            let ratio = source_sr as f32 / sr as f32;
            source = dsp::resample_linear(&source, ratio);
        }

        let ms = |v: f32| (v * sr as f32 / 1000.0).round() as isize;

        let start = ms(entry.offset_ms).max(0) as usize;
        let end = if entry.cutoff_ms < 0.0 {
            (source.len() as isize + ms(entry.cutoff_ms)).max(0) as usize
        } else if entry.cutoff_ms > 0.0 {
            ms(entry.cutoff_ms).max(0) as usize
        } else {
            source.len()
        };
        let end = end.min(source.len());
        if start >= end {
            out.warnings.push(format!(
                "音符 #{}: oto 区间为空 (offset={} cutoff={})",
                note.index, entry.offset_ms, entry.cutoff_ms
            ));
            out.skipped_notes += 1;
            continue;
        }
        let segment = &source[start..end];

        let target_len = (note.length_ticks as f64 * samples_per_tick).round().max(1.0) as usize;
        let pitch_ratio = 2f32.powf((note.note_num - opts.origin_note) as f32 / 12.0);
        let time_ratio = target_len as f32 / segment.len() as f32;

        let mut rendered = dsp::psola(
            segment,
            ResampleParams {
                pitch_ratio,
                time_ratio,
                sample_rate: sr,
            },
        );
        rendered.resize(target_len, 0.0);
        rendered.truncate(target_len);

        // UST 的音量包络（Envelope）
        if let Some(env) = &note.envelope {
            apply_envelope(&mut rendered, env);
        }

        // 交界处按 oto overlap 做汉宁淡入淡出，近似 UTAU 的交叉淡化
        let fade = (ms(entry.overlap_ms).max(0) as usize).min(rendered.len() / 2);
        apply_edges(&mut rendered, fade);

        // 元音起点对齐音符位置：声音从 preutterance 之前开始
        let pre = ms(note.pre_utterance.unwrap_or(entry.preutterance_ms)).max(0) as usize;
        let insert_at = (note.start_tick as f64 * samples_per_tick).round() as usize;
        let insert_at = insert_at.saturating_sub(pre);

        for (i, s) in rendered.iter().enumerate() {
            if let Some(dst) = out.samples.get_mut(insert_at + i) {
                *dst += *s;
            }
        }
        out.rendered_notes += 1;
    }

    // 叠加后若超过满刻度，整体缩放而不是硬削波（避免失真）
    let peak = out.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak > 0.99 {
        let gain = 0.99 / peak;
        for s in &mut out.samples {
            *s *= gain;
        }
    }
    out
}

/// 应用 UST 的 `Envelope`：`p1,p2,p3,v1,v2,v3,v4`。
///
/// 采用常见的 ADSR 解读：从 (0, v1) 保持到 p1，在 p2 到达 v2，
/// 保持到 p3 的 v3，再在结尾衰减到 v4；p/v 都是 0..100 的百分比。
/// UTAU 对这个字段的实现有多个流派，这里选择最常见的一种并保持可预测。
fn apply_envelope(buf: &mut [f32], env: &crate::ust::Envelope) {
    if buf.is_empty() {
        return;
    }
    let len = buf.len() as f32;
    let clamp_pct = |v: f32| (v / 100.0).clamp(0.0, 1.0);
    let p1 = clamp_pct(env.p1);
    let p2 = clamp_pct(env.p2).max(p1);
    let p3 = clamp_pct(env.p3).max(p2);
    let v = |x: f32| (x / 100.0).clamp(0.0, 4.0);

    for (i, sample) in buf.iter_mut().enumerate() {
        let t = i as f32 / len;
        let gain = if t <= p1 {
            v(env.v1)
        } else if t <= p2 {
            lerp(v(env.v1), v(env.v2), (t - p1) / (p2 - p1).max(1e-6))
        } else if t <= p3 {
            lerp(v(env.v2), v(env.v3), (t - p2) / (p3 - p2).max(1e-6))
        } else {
            lerp(v(env.v3), v(env.v4), (t - p3) / (1.0 - p3).max(1e-6))
        };
        *sample *= gain;
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

/// 汉宁窗淡入淡出（`fade = 0` 时不做处理）。
fn apply_edges(buf: &mut [f32], fade: usize) {
    if fade == 0 || buf.len() < 2 {
        return;
    }
    let n = fade as f32;
    for i in 0..fade {
        let w = 0.5 - 0.5 * (std::f32::consts::PI * i as f32 / n).cos();
        buf[i] *= w;
        let j = buf.len() - 1 - i;
        buf[j] *= w;
    }
}

/// 便捷入口：从目录加载音源文件（`oto.ini` 里的文件名相对该目录）。
pub fn render_from_dir(
    project: &UstProject,
    bank: &OtoBank,
    voice_dir: impl AsRef<Path>,
    opts: &RenderOptions,
) -> RenderOutput {
    let dir: PathBuf = voice_dir.as_ref().to_path_buf();
    render(project, bank, opts, |name| {
        let path = dir.join(name);
        match crate::wav::Wav::load(&path) {
            Ok(w) => Some((w.samples, w.sample_rate)),
            Err(_) => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const UST: &str = "\
[#SETTING]
Tempo=120
[#0000]
Length=480
Lyric=a
NoteNum=60
[#0001]
Length=480
Lyric=a
NoteNum=72
";

    const OTO: &str = "vowel.wav=a,0,0,0,0,10\n";

    fn tone(freq: f32, sr: u32, seconds: f32) -> (Vec<f32>, u32) {
        let n = (sr as f32 * seconds) as usize;
        let samples = (0..n)
            .map(|i| 0.8 * (std::f32::consts::TAU * freq * i as f32 / sr as f32).sin())
            .collect();
        (samples, sr)
    }

    #[test]
    fn renders_two_notes_with_pitch_shift() {
        let project = UstProject::parse(UST).unwrap();
        let bank = OtoBank::parse(OTO);
        let opts = RenderOptions::default();

        let out = render(&project, &bank, &opts, |_| Some(tone(220.0, 48_000, 1.0)));
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        assert_eq!(out.rendered_notes, 2);
        // 120 BPM、480 tick/拍 → 每音符 0.5s，两个共 1.0s
        assert_eq!(out.samples.len(), 48_000);

        // 第一个音符 C4：音源 220Hz、基准 C4 → 不升不降
        let f0_first = dsp::estimate_f0(&out.samples[4_000..20_000], 48_000).expect("voiced");
        assert!((f0_first - 220.0).abs() < 12.0, "first f0 = {f0_first}");

        // 第二个音符 C5（+12 半音）：220 → 440
        let f0_second = dsp::estimate_f0(&out.samples[28_000..44_000], 48_000).expect("voiced");
        assert!((f0_second - 440.0).abs() < 25.0, "second f0 = {f0_second}");
    }

    #[test]
    fn missing_alias_is_reported_not_fatal() {
        let project = UstProject::parse(UST).unwrap();
        let bank = OtoBank::parse("other.wav=x,0,0,0,0,10\n");
        let out = render(&project, &bank, &RenderOptions::default(), |_| {
            Some(tone(220.0, 48_000, 0.5))
        });
        assert_eq!(out.rendered_notes, 0);
        assert_eq!(out.skipped_notes, 2);
        assert_eq!(out.warnings.len(), 2);
        assert!(out.samples.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn envelope_shapes_amplitude() {
        let ust = "\
[#0000]
Length=480
Lyric=a
NoteNum=60
Envelope=0,5,35,0,100,100,0
";
        let project = UstProject::parse(ust).unwrap();
        let bank = OtoBank::parse(OTO);
        let out = render(&project, &bank, &RenderOptions::default(), |_| {
            Some(tone(220.0, 48_000, 1.0))
        });
        assert_eq!(out.rendered_notes, 1);
        let n = out.samples.len();
        // 起音处 v1 = 0
        assert!(out.samples[0].abs() < 0.02, "head = {}", out.samples[0]);
        // 中段（5%~35% 之后）保持 100%
        let mid = &out.samples[n / 4..n / 2];
        let rms = (mid.iter().map(|s| s * s).sum::<f32>() / mid.len() as f32).sqrt();
        assert!(rms > 0.1, "mid rms = {rms}");
        // 结尾 v4 = 0
        assert!(out.samples[n - 1].abs() < 0.02, "tail = {}", out.samples[n - 1]);
    }

    #[test]
    fn rest_only_advances_time() {
        let ust = "[#0000]\nLength=480\nLyric=R\nNoteNum=60\n";
        let project = UstProject::parse(ust).unwrap();
        let bank = OtoBank::parse(OTO);
        let out = render(&project, &bank, &RenderOptions::default(), |_| {
            Some(tone(220.0, 48_000, 0.5))
        });
        assert_eq!(out.rendered_notes, 0);
        assert_eq!(out.samples.len(), 24_000);
        assert!(out.samples.iter().all(|s| *s == 0.0));
    }
}