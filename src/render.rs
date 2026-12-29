//! 把 UST + oto.ini + 音源采样渲染成单声道 PCM。
//!
//! 这是 Phase 1 的"命令行出歌"链路：
//!
//! ```text
//! UST 音符 → oto.ini 定位 → 切片 → TD-PSOLA(音高/时长) → 按 tick 摆放 → 加窗混合
//! ```
//!
//! 支持：音素器（CV / VCV / CVVC + 注音 + presamp [REPLACE]）、音高曲线
//! （含跨音符的负起点段）、五点包络（含 `%` 模式）、颤音、呼吸音、
//! TempoMap 变速、overlap 交叉淡化。

use std::path::{Path, PathBuf};

use crate::dsp::{self, ResampleParams};
use crate::oto::OtoBank;
use crate::ust::UstProject;

/// 渲染参数。
/// 含进度回调（闭包），所以不派生 Debug / Clone，改为手写实现。
pub struct RenderOptions {
    pub sample_rate: u32,
    /// UTAU 固定 480 tick / 拍。
    pub ticks_per_beat: u32,
    /// 音源采样的原始音高（MIDI），决定变调基准。
    ///
    /// `None`（默认）= 从音源采样自动检测：真实音源很少恰好录在 C4 上
    /// （例如重音テト 录在 D#4 / MIDI 63），写死 60 会让整首歌偏高约 3 个半音。
    pub origin_note: Option<i32>,
    /// 休止处插入的呼吸音别名（如 `br` / `息`），None 表示不插。
    pub breath_alias: Option<String>,
    /// 进度回调：已处理音符数 / 总音符数。宿主用它画进度条。
    pub progress: Option<ProgressFn>,
}

/// 进度回调类型：`(已处理, 总数)`。
pub type ProgressFn = Box<dyn Fn(usize, usize) + Send + Sync>;

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            ticks_per_beat: 480,
            origin_note: None,
            breath_alias: None,
            progress: None,
        }
    }
}

impl std::fmt::Debug for RenderOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderOptions")
            .field("sample_rate", &self.sample_rate)
            .field("ticks_per_beat", &self.ticks_per_beat)
            .field("origin_note", &self.origin_note)
            .field("breath_alias", &self.breath_alias)
            .field("progress", &self.progress.as_ref().map(|_| "<callback>"))
            .finish()
    }
}

impl Clone for RenderOptions {
    fn clone(&self) -> Self {
        Self {
            sample_rate: self.sample_rate,
            ticks_per_beat: self.ticks_per_beat,
            origin_note: self.origin_note,
            breath_alias: self.breath_alias.clone(),
            // 闭包无法 Clone：克隆出的副本不带进度回调
            progress: None,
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

/// 渲染整首歌（别名按歌词精确匹配）。
pub fn render<F>(project: &UstProject, bank: &OtoBank, opts: &RenderOptions, load: F) -> RenderOutput
where
    F: FnMut(&str) -> Option<(Vec<f32>, u32)>,
{
    render_inner(project, bank, None, opts, load)
}

/// 渲染整首歌，别名交给音素器解析（支持 CV / VCV / CVVC）。
pub fn render_with_voicebank<F>(
    project: &UstProject,
    bank: &OtoBank,
    voicebank: &crate::voicebank::Voicebank,
    opts: &RenderOptions,
    load: F,
) -> RenderOutput
where
    F: FnMut(&str) -> Option<(Vec<f32>, u32)>,
{
    render_inner(project, bank, Some(voicebank), opts, load)
}

fn render_inner<F>(
    project: &UstProject,
    bank: &OtoBank,
    voicebank: Option<&crate::voicebank::Voicebank>,
    opts: &RenderOptions,
    mut load: F,
) -> RenderOutput
where
    F: FnMut(&str) -> Option<(Vec<f32>, u32)>,
{
    let sr = opts.sample_rate.max(8_000);
    let tempo_map = crate::tempo::TempoMap::from_project(project, opts.ticks_per_beat);
    let total_len = tempo_map.samples_at(project.duration_ticks(), sr).ceil() as usize;

    let mut out = RenderOutput {
        samples: vec![0.0; total_len],
        duration_seconds: total_len as f32 / sr as f32,
        ..Default::default()
    };

    let mut cache: std::collections::HashMap<String, (Vec<f32>, u32)> =
        std::collections::HashMap::new();

    let mut prev_lyric: Option<String> = None;
    let notes = expand_cvvc(project, voicebank, &tempo_map, opts.ticks_per_beat);
    // 按起点排序。重叠的音符保持原长：UTAU 同轨重叠时两个音符都会发声
    // （早期会把前一个截短，连时长一起压缩，听感是被加速演唱）。
    let notes = sort_notes(&notes);

    // 变调基准：显式给了就用，否则从音源采样检测（见 RenderOptions::origin_note）
    let origin_note = opts
        .origin_note
        .unwrap_or_else(|| detect_origin_note(&notes, bank, voicebank, &mut cache, &mut load));

    let total_notes = notes.len();
    let mut done_notes = 0usize;

    // 各音符起点在歌曲时间轴上的毫秒位置：跨音符音高曲线要用
    // （下一个音符的 PBS 起点为负时，那段过渡落在本音符的尾巴上）。
    let note_start_ms: Vec<f32> = notes
        .iter()
        .map(|n| (tempo_map.samples_at(n.start_tick, sr) as f64 / sr as f64 * 1000.0) as f32)
        .collect();

    for (note_idx, note) in notes.iter().enumerate() {
        // 进度：每处理完一个音符报一次（宿主据此画进度条）
        if let Some(cb) = &opts.progress {
            cb(done_notes, total_notes);
        }
        done_notes += 1;

        if note.is_rest() {
            // 呼吸：休止段前 80% 放一段呼吸音（有对应别名才做）
            if let Some(alias) = &opts.breath_alias {
                let entry = bank
                    .find(alias)
                    .or_else(|| voicebank.and_then(|vb| vb.find(alias)));
                if let Some(entry) = entry {
                    let ms = |v: f32| (v * sr as f32 / 1000.0).round() as isize;
                    let start = ms(entry.offset_ms).max(0) as usize;
                    if let Some((source, _)) = load(&entry.wav) {
                        let end = if entry.cutoff_ms < 0.0 {
                            (start as isize + ms(-entry.cutoff_ms)).max(0) as usize
                        } else {
                            (source.len() as isize - ms(entry.cutoff_ms)).max(0) as usize
                        };
                        let end = end.min(source.len()).max(start);
                        if start < end {
                            let seg = &source[start..end];
                            let rest_len = tempo_map
                                .samples_between(note.start_tick, note.end_tick(), sr)
                                .max(1.0) as usize;
                            let target = (rest_len as f32 * 0.8) as usize;
                            let mut breath = crate::dsp::psola(
                                seg,
                                crate::dsp::ResampleParams {
                                    pitch_ratio: 1.0,
                                    time_ratio: target.max(1) as f32 / seg.len() as f32,
                                    sample_rate: sr,
                                },
                            );
                            breath.resize(target.max(1), 0.0);
                            breath.truncate(target.max(1));
                            let fade = (breath.len() / 4).max(1);
                            crate::dsp::apply_edge_fade(&mut breath, fade);
                            let at = tempo_map.samples_at(note.start_tick, sr).round() as usize;
                            for (i, sample) in breath.iter().enumerate() {
                                if let Some(dst) = out.samples.get_mut(at + i) {
                                    *dst += *sample * 0.7;
                                }
                            }
                        }
                    }
                }
            }
            // 休止符打断连音链：UTAU/OpenUtau 里休止符算「邻接音符」，但歌词 `R`
            // 没有尾元音，VCV 音素器会退回 `- か` 这类开头别名。这里不清空的话，
            // 休止之后的第一个音符会错误沿用休止前的元音（`あ か`）。
            prev_lyric = None;
            continue;
        }

        // `+` 表示延续上一个音符的歌词（OpenUtau DEFAULT 习惯）
        let lyric = if note.lyric.trim() == "+" {
            prev_lyric.clone().unwrap_or_default()
        } else {
            note.lyric.trim().to_string()
        };
        let lyric = lyric.as_str();
        // 有音源时先过音素器（VCV/CVVC 会组合前一元音），否则退回精确匹配
        let resolved = match voicebank {
            Some(vb) => vb.resolve_pitched(prev_lyric.as_deref(), lyric, note.note_num),
            None => Some(lyric.to_string()),
        };
        let mut entry = resolved.as_deref().and_then(|alias| {
            voicebank
                .and_then(|vb| vb.find(alias))
                .or_else(|| bank.find(alias))
        });
        // 促音没有专门别名时，退回 "cl"
        let is_sokuon = lyric.starts_with('っ') || lyric.starts_with('ッ');
        if entry.is_none() && is_sokuon {
            entry = bank.find("cl").or_else(|| bank.find("っ"));
        }

        // 音源压根没录促音（很多 CV 音源如此）时静默跳过。
        // UTAU 的做法是把促音视为「无声的休止」，不该当成错误——
        // 否则整首歌会刷几十条"找不到别名"，掩盖真正的失败。
        if entry.is_none() && is_sokuon {
            out.skipped_notes += 1;
            prev_lyric = Some(lyric.to_string());
            continue;
        }

        let Some(entry) = entry else {
            let hint = if lyric.chars().any(|c| !c.is_ascii() && !is_kana(c)) {
                "；汉字请写成 `汉字(かんじ)` 形式"
            } else {
                ""
            };
            out.warnings.push(format!(
                "音符 #{}: 找不到别名 `{}`（音素器未命中）{hint}，已跳过",
                note.index, note.lyric
            ));
            out.skipped_notes += 1;
            // 没出声也要把歌词记进连音链：否则下一个音符的 VCV 前接元音丢了，
            // 后面整段都会连锁失配（一个缺别名把余下所有音符拖成静音）。
            prev_lyric = Some(lyric.to_string());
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
                    prev_lyric = Some(lyric.to_string());
                    continue;
                }
            },
        };
        let (mut source, source_sr) = source;

        // 采样率不一致时重采样到工程采样率。降采样必须带抗混叠：
        // 线性插值会把高于新 Nyquist 的频率折回来（96k 音源的 30kHz 会变成 18kHz 假音）。
        if source_sr != sr {
            let ratio = source_sr as f32 / sr as f32;
            source = dsp::resample_sinc(&source, ratio);
        }

        let ms = |v: f32| (v * sr as f32 / 1000.0).round() as isize;

        // oto.ini 的 cutoff 是「右端留白」（end blank）：
        //   正数 = 从文件末尾往前裁掉多少毫秒（TETO 单音都是这种）
        //   负数 = 从 offset 起保留多少毫秒
        // 早期实现把正数当成「从起点算的绝对终点」，于是 TETO `_あ.wav`（652ms，
        // oto 写 24,56,73,5,20）只切出 24..73ms 的 49ms 片段再拉伸到整个音符时长，
        // 结果整首歌断断续续、失真。
        let start = ms(entry.offset_ms).max(0) as usize;
        let end = if entry.cutoff_ms < 0.0 {
            (start as isize + ms(-entry.cutoff_ms)).max(0) as usize
        } else if entry.cutoff_ms > 0.0 {
            (source.len() as isize - ms(entry.cutoff_ms)).max(0) as usize
        } else {
            source.len()
        };
        let end = end.min(source.len()).max(start);
        if start >= end {
            out.warnings.push(format!(
                "音符 #{}: oto 区间为空 (offset={} cutoff={})",
                note.index, entry.offset_ms, entry.cutoff_ms
            ));
            out.skipped_notes += 1;
            prev_lyric = Some(lyric.to_string());
            continue;
        }
        let segment = &source[start..end];

        let target_len = tempo_map
            .samples_between(note.start_tick, note.end_tick(), sr)
            .round()
            .max(1.0) as usize;
        let pitch_ratio = 2f32.powf((note.note_num - origin_note) as f32 / 12.0);

        // preutterance（预发音）：采样的「元音起点」必须落在音符起点上。
        // 所以只把「元音起点之后」的部分拉成音符长度，前面的 preutterance
        // 按同一比例跟着伸缩（lead），音频从 音符起点 - lead 开始。
        // 早期把整个采样压成「音符长度」再往前挪 preutterance：連続音音源
        // preutterance 260ms、音符只有 163ms 时，元音会跑到音符起点前 200ms，
        // 听感就是每个音符各唱各的、整首不连贯。
        let pre_ms = note.pre_utterance.unwrap_or(entry.preutterance_ms).max(0.0);
        let pre_samples = (ms(pre_ms) as usize).min(segment.len().saturating_sub(1));
        // oto 的「固定部分」（consonant）：这段 1:1 播放，不跟着音符长度拉伸。
        // 否则长音符会把辅音一起拉长（UTAU 的固定部分语义）。
        let cons_base = (ms(entry.consonant_ms).max(0) as usize)
            .min(segment.len().saturating_sub(1));
        // UTAU 的 Velocity 是「子音速度」（100 = 原速，200 = 两倍速 → 子音时长减半），
        // 不是音量；音量是 Intensity。早期把 Velocity 也当增益，等于调子音速度时
        // 顺带改了音量。
        let cons_speed = note
            .velocity
            .map(|v| (v as f32 / 100.0).clamp(0.0, 2.0))
            .unwrap_or(1.0);
        let cons_samples = if cons_speed > 0.01 {
            ((cons_base as f32) / cons_speed).round() as usize
        } else {
            cons_base
        }
        .min(segment.len().saturating_sub(1));
        // 伸缩比例与 lead 由「元音起点必须落在音符起点」定出来：
        //   consonant 在元音起点之前 → 固定前缀 + 过渡段按比例
        //   consonant 越过元音起点     → 固定前缀已含元音起点，lead 就是 preutterance
        let (stretch, lead) = if cons_samples <= pre_samples {
            let s = target_len as f32 / (segment.len() - pre_samples).max(1) as f32;
            (
                s,
                (cons_samples as f32 + (pre_samples - cons_samples) as f32 * s).round() as usize,
            )
        } else {
            let s = ((pre_samples + target_len) as f32 - cons_samples as f32).max(1.0)
                / (segment.len() - cons_samples).max(1) as f32;
            (s, pre_samples)
        };
        let rendered_len = target_len + lead;
        let lead_ms = lead as f32 / sr as f32 * 1000.0;

        let mut rendered = if cons_samples == 0 {
            dsp::psola(
                segment,
                ResampleParams {
                    pitch_ratio,
                    time_ratio: stretch,
                    sample_rate: sr,
                },
            )
        } else {
            let mut head = dsp::psola(
                &segment[..cons_samples],
                ResampleParams {
                    pitch_ratio,
                    time_ratio: 1.0,
                    sample_rate: sr,
                },
            );
            let tail = dsp::psola(
                &segment[cons_samples..],
                ResampleParams {
                    pitch_ratio,
                    time_ratio: stretch,
                    sample_rate: sr,
                },
            );
            head.extend(tail);
            head
        };
        rendered.resize(rendered_len, 0.0);
        rendered.truncate(rendered_len);

        // 音高曲线（PBS/PBW/PBY）：按半音偏移重采样，再把时长拉回音符长度。
        // 曲线坐标是「相对音符起点的毫秒」，而 rendered 的 0 点在音符起点之前
        // preutterance 毫秒处，所以要减去这个偏移。
        //
        // 跨音符：下一个音符的曲线起点若在它自己之前（PBS 的 x 为负，UTAU 的
        // 标准画法），那段过渡属于本音符的尾巴，必须在本音符上渲染；否则音符
        // 边界处音高硬跳，听感就是不连贯。这里取下一个会发声的音符做「接力」。
        let next_lead = notes
            .iter()
            .enumerate()
            .skip(note_idx + 1)
            .find(|(_, n)| !n.is_rest())
            .and_then(|(j, n)| {
                let pts = n.pitch.as_ref()?.points();
                if pts.len() < 2 || pts[0].x >= -0.01 {
                    return None;
                }
                if !pts.iter().any(|p| p.y.abs() > 1e-4) {
                    return None;
                }
                Some((note_start_ms[j], n.note_num, pts))
            });

        let own_points = note.pitch.as_ref().map(|b| b.points()).unwrap_or_default();
        // 全零曲线是「画了但没弯」，不触发重采样，省一次整段处理
        let own_bends = own_points.len() >= 2 && own_points.iter().any(|p| p.y.abs() > 1e-4);
        if own_bends || next_lead.is_some() {
            let own_start_ms = note_start_ms[note_idx];
            let base_num = note.note_num as f32;
            let bent = dsp::apply_pitch_curve(&rendered, sr, |t_ms| {
                // t_ms 相对 rendered 起点（= 音符起点 - lead）
                let abs = own_start_ms - lead_ms + t_ms;
                if let Some((next_start, next_num, ref npts)) = next_lead {
                    if abs >= next_start + npts[0].x && abs < next_start {
                        // 下一个音符的过渡段：用它的绝对音高，再折回本音符的基准
                        return (next_num as f32 + pitch_at(npts, abs - next_start)) - base_num;
                    }
                }
                if own_bends {
                    pitch_at(&own_points, abs - own_start_ms)
                } else {
                    0.0
                }
            });
            let ratio = rendered_len as f32 / bent.len().max(1) as f32;
            rendered = dsp::wsola_time_stretch(&bent, ratio, sr);
            rendered.resize(rendered_len, 0.0);
            rendered.truncate(rendered_len);
        }

        // 颤音：VBR 的 length / in / out 都是百分比，只有 period 是毫秒
        if let Some(v) = &note.vibrato {
            if v.depth > 0.0 && v.period > 0.0 && v.length > 0.0 {
                let modulation = note
                    .modulation
                    .map(|m| (m as f32 / 100.0).clamp(0.0, 2.0))
                    .unwrap_or(1.0);
                let depth = v.depth * modulation;
                let params = crate::dsp::VibratoParams {
                    period_ms: v.period,
                    depth_cents: depth,
                    length_pct: v.length,
                    fade_in_pct: v.fade_in,
                    fade_out_pct: v.fade_out,
                    phase: v.shift / 100.0,
                    // UTAU: 漂移是深度的百分比（drift 100 = 整体上移一个 depth）
                    drift_cents: depth * v.drift / 100.0,
                };
                // 只对音符本体（元音起点之后）加颤音：lead 段属于前一个元音
                let body = lead.min(rendered.len());
                let vibrated = crate::dsp::apply_vibrato(&rendered[body..], sr, &params);
                if vibrated.len() == rendered.len() - body {
                    rendered[body..].copy_from_slice(&vibrated);
                } else {
                    rendered = vibrated;
                }
            }
        }

        // UST 的音量包络（Envelope）：p1 从音符起点算，所以只作用于元音起点之后
        if let Some(env) = &note.envelope {
            let body = lead.min(rendered.len());
            apply_envelope(&mut rendered[body..], env, sr);
        }

        // 交界处按 oto overlap 做汉宁淡入淡出，近似 UTAU 的交叉淡化
        // 音符自己的 VoiceOverlap 覆盖 oto 的 overlap（UTAU 语义：负数 = 不留重叠）
        // 至少 4ms 淡入淡出，避免音符边缘出现咔哒声
        let overlap_ms = note.voice_overlap.unwrap_or(entry.overlap_ms);
        // 淡入只用很短的过渡：連続音音源的采样开头本来就是上一个元音
        // （重音テト連続音 overlap=122ms），若按 overlap 淡入，等于每个音符都
        // 在上一个音符的尾巴上重新起音，听感一段一段、不连贯。
        // 淡出仍按 overlap，与下一个音符的起始段交叉淡化。
        let fade_out_ms = if overlap_ms < 0.0 { 4.0 } else { overlap_ms.max(4.0) };
        let fade_out = (ms(fade_out_ms).max(1) as usize).min(rendered.len() / 2);
        let fade_in = (ms(5.0).max(1) as usize).min(rendered.len() / 2);
        apply_edge_fades(&mut rendered, fade_in, fade_out);

        // 元音起点对齐音符位置：声音从 音符起点 - lead 开始
        let insert_at = tempo_map.samples_at(note.start_tick, sr).round() as usize;
        let insert_at = insert_at.saturating_sub(lead);

        // UTAU 的 Flags（如 `g-5H30Y0`）：H 低通、B 息声
        if let Some(flags) = &note.flags {
            let f = crate::ust::parse_flags(flags);
            if let Some(h) = f.h {
                if h > 0.0 {
                    // H：低通，数值越大越闷（0..100 → 20kHz..~1kHz）
                    let fc = (20_000.0 * 2f32.powf(-h / 25.0)).clamp(300.0, 20_000.0);
                    low_pass(&mut rendered, sr, fc);
                }
            }
            if let Some(g) = f.g {
                if g.abs() > 0.01 {
                    // g+ = 更粗 / 更男声 → 共振峰下移；g- = 更细
                    let ratio = 2f32.powf(-g / 100.0);
                    rendered = dsp::formant_shift(&rendered, sr, ratio);
                }
            }
            if let Some(bre) = f.bre {
                let amount = ((bre - 50.0) / 100.0).clamp(0.0, 1.0);
                if amount > 0.0 {
                    add_breath_noise(&mut rendered, amount);
                }
            }
        }

        // 音量 = Intensity（UTAU 里 100 为原值，可到 200）；Velocity 只算子音速度
        let intensity = note.intensity.map(|v| (v as f32 / 100.0).clamp(0.3, 2.0)).unwrap_or(1.0);
        let gain = intensity;
        for (i, s) in rendered.iter().enumerate() {
            if let Some(dst) = out.samples.get_mut(insert_at + i) {
                *dst += *s * gain;
            }
        }
        out.rendered_notes += 1;
        // 插入的 CVVC「VC 段」不改变上一音符（否则下一音符的连音会算错）
        if !note.extras.contains_key("_vc") {
            prev_lyric = Some(lyric.to_string());
        }
    }

    if let Some(cb) = &opts.progress {
        cb(total_notes, total_notes);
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
/// 按起点稳定排序（起点相同保持原顺序）。
///
/// 不截短重叠的音符：UTAU 里同轨重叠的音符会同时发声，截短会把
/// 前一个音符的时值一起压掉（听感变成加速演唱）。
fn sort_notes(notes: &[crate::ust::UstNote]) -> Vec<crate::ust::UstNote> {
    let mut out: Vec<crate::ust::UstNote> = notes.to_vec();
    out.sort_by_key(|n| n.start_tick);
    out
}

/// CVVC：把音符拆成「VC 过渡 + CV 主体」两个片段。
fn expand_cvvc(
    project: &UstProject,
    voicebank: Option<&crate::voicebank::Voicebank>,
    tempo_map: &crate::tempo::TempoMap,
    _ticks_per_beat: u32,
) -> Vec<crate::ust::UstNote> {
    use crate::voicebank::BankKind;
    let Some(vb) = voicebank else {
        return project.notes.clone();
    };
    // 音源是 CVVC，或 presamp [PRIORITY] 指定了「这些辅音优先用 CVVC」时都做切分
    if vb.kind != BankKind::Cvvc && vb.presamp_priority.is_empty() {
        return project.notes.clone();
    }

    let mut out = Vec::with_capacity(project.notes.len());
    let mut prev_lyric: Option<String> = None;
    for note in &project.notes {
        if note.is_rest() {
            // 休止符同样打断 CVVC 的 VC 段：休止后的音符不该带前一个元音的 VC
            out.push(note.clone());
            prev_lyric = None;
            continue;
        }
        let lyric = note.lyric.trim();
        let prev_vowel = prev_lyric.as_deref().and_then(|p| vb.vowel_of_lyric(p));
        let cons = vb.consonant_of_lyric(lyric);
        // 非 CVVC 音源只在 [PRIORITY] 列出的辅音上做 CVVC 切分
        let allowed = vb.kind == BankKind::Cvvc
            || cons
                .as_ref()
                .map(|c| vb.presamp_priority.iter().any(|p| p == c))
                .unwrap_or(false);
        if allowed {
        if let (Some(pv), Some(cons)) = (prev_vowel, cons) {
            let vc_alias = format!("{pv} {cons}");
            if vb.find(&vc_alias).is_some() {
                let bpm = tempo_map.bpm_at(note.start_tick).max(1.0);
                let ms_per_tick = 60_000.0 / (bpm * 480.0);
                let note_ms = note.length_ticks as f32 * ms_per_tick;
                let cv_entry = vb
                    .resolve_pitched(prev_lyric.as_deref(), lyric, note.note_num)
                    .and_then(|a| vb.find(&a));
                let pre = cv_entry.map(|e| e.preutterance_ms).unwrap_or(30.0);
                let vc_ms = pre.clamp(10.0, (note_ms * 0.35).max(10.0));
                let vc_ticks = (vc_ms / ms_per_tick).round().max(1.0) as u64;
                if vc_ticks < note.length_ticks {
                    let mut vc = note.clone();
                    vc.lyric = vc_alias;
                    vc.length_ticks = vc_ticks;
                    vc.pitch = None;
                    vc.envelope = None;
                    vc.vibrato = None;
                    vc.velocity = note.velocity;
                    vc.extras.insert("_vc".to_string(), "1".to_string());
                    out.push(vc);

                    let mut main = note.clone();
                    main.start_tick = note.start_tick + vc_ticks;
                    main.length_ticks = note.length_ticks - vc_ticks;
                    out.push(main);
                    prev_lyric = Some(lyric.to_string());
                    continue;
                }
            }
        }
        }
        out.push(note.clone());
        prev_lyric = Some(lyric.to_string());
    }
    out
}

fn is_kana(c: char) -> bool {
    matches!(c as u32, 0x3041..=0x309F | 0x30A1..=0x30FF)
}

/// UTAU 对这个字段的实现有多个流派，这里选择最常见的一种并保持可预测。
fn apply_envelope(buf: &mut [f32], env: &crate::ust::Envelope, sample_rate: u32) {
    if buf.is_empty() {
        return;
    }
    // UTAU 语义：p1/p2/p3/p4/p5 都是**毫秒**，不是音符长度的百分比。
    //   p1 从音符起点算；p2 从 p1 算；p5 从 p2 算；p4 从音符终点算；p3 从 p4 算。
    //   v1..v5 是 0~200 的百分比（100 = 原音量）。
    // 旧实现把 p 当百分比，默认包络 0,5,35,0,100,100,0 会让音符 35% 之后全静音。
    let sr = sample_rate.max(1) as f32;
    let dur_ms = buf.len() as f32 / sr * 1000.0;
    let gain_of = |v: f32| (v / 100.0).clamp(0.0, 4.0);

    // Envelope 行尾的 `%` 表示 p1..p5 是音符长度的百分比（UTAU 的 % 模式）。
    // 不换算的话整条包络会被当成毫秒，位置全错。
    let scale = if env.percentage { dur_ms / 100.0 } else { 1.0 };

    let x1 = env.p1.max(0.0) * scale;
    let x2 = x1 + env.p2.max(0.0) * scale;
    let x4 = (dur_ms - env.p4.unwrap_or(0.0).max(0.0) * scale).max(0.0);
    let x3 = (x4 - env.p3.max(0.0) * scale).max(0.0);
    let x5 = x2 + env.p5.unwrap_or(0.0).max(0.0) * scale;

    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(5);
    pts.push((x1, gain_of(env.v1)));
    pts.push((x2.max(x1), gain_of(env.v2)));
    if env.p5.is_some() {
        let v5 = env.v5.unwrap_or(env.v3);
        pts.push((x5.max(x2).max(x1), gain_of(v5)));
    }
    let after = pts.last().map(|(x, _)| *x).unwrap_or(0.0);
    pts.push((x3.max(after), gain_of(env.v3)));
    let after = pts.last().map(|(x, _)| *x).unwrap_or(0.0);
    pts.push((x4.max(after), gain_of(env.v4)));

    for (i, sample) in buf.iter_mut().enumerate() {
        let t = i as f32 / sr * 1000.0;
        let gain = if t <= pts[0].0 {
            pts[0].1
        } else if t >= pts[pts.len() - 1].0 {
            pts[pts.len() - 1].1
        } else {
            let mut g = pts[pts.len() - 1].1;
            for w in pts.windows(2) {
                let (a, b) = (w[0], w[1]);
                if t <= b.0 {
                    let span = (b.0 - a.0).max(1e-6);
                    g = lerp(a.1, b.1, (t - a.0) / span);
                    break;
                }
            }
            g
        };
        *sample *= gain;
    }
}

/// 一阶低通（Flags `H`）：截止频率以下保留，以上按 6dB/oct 衰减。
fn low_pass(buf: &mut [f32], sr: u32, cutoff_hz: f32) {
    let a = 1.0 - (-2.0 * std::f32::consts::PI * cutoff_hz / sr.max(1) as f32).exp();
    let mut y = 0.0f32;
    for s in buf.iter_mut() {
        y += a * (*s - y);
        *s = y;
    }
}

/// 叠一点高通白噪声模拟「息声」（Flags `B`），幅度跟随原信号包络。
fn add_breath_noise(buf: &mut [f32], amount: f32) {
    let mut seed = 0x1234_5678u32;
    let mut prev_noise = 0.0f32;
    let mut env = 0.0f32;
    for s in buf.iter_mut() {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = ((seed >> 8) as f32 / 8_388_608.0) - 1.0;
        let hp = noise - prev_noise;
        prev_noise = noise;
        env += 0.01 * (s.abs() - env);
        *s += hp * amount * 0.3 * env.max(0.02);
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

/// 音高曲线在 `x` 毫秒处的半音偏移，按 PBM 形状插值。
///
/// * `s`：直线（`PitchShape::Linear`）；
/// * 省略 / 未知：S 形（余弦缓入缓出，UTAU 的「曲線」）；
/// * `r`：R 型（前陡后缓，`sin`）；
/// * `j`：J 型（前缓后陡，`1-cos`）。
///
/// 曲线之外保持端点值（不延伸到 ±∞），这样只有中间一段被弯。
pub fn pitch_at(points: &[crate::ust::PitchPoint], x: f32) -> f32 {
    use crate::ust::PitchShape;
    if points.is_empty() {
        return 0.0;
    }
    if x <= points[0].x {
        return points[0].y;
    }
    for i in 1..points.len() {
        let a = points[i - 1];
        let b = points[i];
        if x <= b.x {
            let span = b.x - a.x;
            if span <= 1e-6 {
                return b.y;
            }
            let t = ((x - a.x) / span).clamp(0.0, 1.0);
            // 段形状：`s` 直线；省略 = S 型（余弦缓入缓出）；`r` = R 型（前陡后缓）；
            // `j` = J 型（前缓后陡）。与 OpenUtau MusicMath.InterpolateShape 一致。
            let eased = match a.shape {
                PitchShape::Linear => t,
                PitchShape::S => 0.5 - 0.5 * (std::f32::consts::PI * t).cos(),
                PitchShape::R => (t * std::f32::consts::FRAC_PI_2).sin(),
                PitchShape::J => 1.0 - (t * std::f32::consts::FRAC_PI_2).cos(),
            };
            return lerp(a.y, b.y, eased);
        }
    }
    points[points.len() - 1].y
}

/// 汉宁窗淡入淡出（`fade = 0` 时不做处理）。
fn apply_edge_fades(buf: &mut [f32], fade_in: usize, fade_out: usize) {
    if buf.len() < 2 {
        return;
    }
    if fade_in > 0 {
        let n = fade_in as f32;
        for i in 0..fade_in.min(buf.len()) {
            let w = 0.5 - 0.5 * (std::f32::consts::PI * i as f32 / n).cos();
            buf[i] *= w;
        }
    }
    if fade_out > 0 {
        let n = fade_out as f32;
        for i in 0..fade_out.min(buf.len()) {
            let w = 0.5 - 0.5 * (std::f32::consts::PI * i as f32 / n).cos();
            let j = buf.len() - 1 - i;
            buf[j] *= w;
        }
    }
}

/// 解析 oto.ini 里的波形文件名：
/// * 兼容 Windows 反斜杠（`wav\a.wav`）
/// * 大小写不敏感（Windows 音源常见）
/// * 子目录逐级匹配
pub fn resolve_sample_path(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let normalized = name.trim().replace('\\', "/");
    let direct = dir.join(&normalized);
    if direct.is_file() {
        return direct;
    }
    find_ignore_case(dir, &normalized).unwrap_or(direct)
}

fn find_ignore_case(dir: &std::path::Path, relative: &str) -> Option<std::path::PathBuf> {
    let mut current = dir.to_path_buf();
    for part in relative.split('/').filter(|p| !p.is_empty() && *p != ".") {
        let mut hit = None;
        for entry in std::fs::read_dir(&current).ok()?.flatten() {
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if file_name == part || file_name.eq_ignore_ascii_case(part) {
                hit = Some(entry.path());
                break;
            }
        }
        current = hit?;
    }
    Some(current)
}

/// 便捷入口：从目录加载音源文件，并让音素器解析别名。
pub fn render_from_dir_with_voicebank(
    project: &UstProject,
    bank: &OtoBank,
    voicebank: &crate::voicebank::Voicebank,
    voice_dir: impl AsRef<Path>,
    opts: &RenderOptions,
) -> RenderOutput {
    let dir: PathBuf = voice_dir.as_ref().to_path_buf();
    render_with_voicebank(project, bank, voicebank, opts, |name| {
        let path = resolve_sample_path(&dir, name);
        match crate::wav::Wav::load(&path) {
            Ok(w) => Some((w.samples, w.sample_rate)),
            Err(_) => None,
        }
    })
}

/// 检测音源的录音基准音高（MIDI）。
///
/// 做法：沿歌曲里实际用到的别名取最多 6 个不重复波形，加载后逐帧估计基频，
/// 把每帧折算成「最近的 MIDI 半音」投票，得票最多的半音即基准。
/// 投票而不是取中位数：个别采样有音高漂移（重音テト `_い` 一半帧在 332Hz、
/// 一半在 311Hz），取中位数会被单个采样带偏；投票让多数采样决定结果。
/// 检测不到时退回 60 (C4)。
///
/// 为什么必须检测：UTAU 音源通常录在 C4 以外的音高上（重音テト 约 311 Hz = D#4），
/// 若把基准写死 60，输出会整体偏高/偏低若干半音。
fn detect_origin_note<F>(
    notes: &[crate::ust::UstNote],
    bank: &OtoBank,
    voicebank: Option<&crate::voicebank::Voicebank>,
    cache: &mut std::collections::HashMap<String, (Vec<f32>, u32)>,
    load: &mut F,
) -> i32
where
    F: FnMut(&str) -> Option<(Vec<f32>, u32)>,
{
    const FALLBACK: i32 = 60;
    const MAX_SAMPLES: usize = 6;

    let mut prev: Option<String> = None;
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut votes: std::collections::HashMap<i32, usize> = std::collections::HashMap::new();

    for note in notes {
        if note.is_rest() {
            prev = None;
            continue;
        }
        if note.extras.contains_key("_vc") {
            // CVVC 的 VC 段只有辅音，没有可测的基频
            continue;
        }
        let lyric = if note.lyric.trim() == "+" {
            prev.clone().unwrap_or_default()
        } else {
            note.lyric.trim().to_string()
        };
        if lyric.is_empty() {
            continue;
        }
        let resolved = match voicebank {
            Some(vb) => vb.resolve_pitched(prev.as_deref(), &lyric, note.note_num),
            None => Some(lyric.clone()),
        };
        let mut entry = resolved.as_deref().and_then(|alias| {
            voicebank.and_then(|vb| vb.find(alias)).or_else(|| bank.find(alias))
        });
        let is_sokuon = lyric.starts_with('っ') || lyric.starts_with('ッ');
        if entry.is_none() && is_sokuon {
            entry = bank.find("cl").or_else(|| bank.find("っ"));
        }
        prev = Some(lyric.clone());

        let Some(entry) = entry else { continue };
        if seen.len() >= MAX_SAMPLES || !seen.insert(entry.wav.clone()) {
            continue;
        }
        // 优先用音源自带的 .frq 周波数表（平均频率），比现算基频快也更准
        if let Some(freq) = voicebank.and_then(|vb| vb.frq_base_freq(&entry.wav)) {
            let midi = 69.0 + 12.0 * (freq / 440.0).log2();
            if midi.is_finite() {
                *votes.entry(midi.round() as i32).or_insert(0) += 1;
            }
            continue;
        }
        let sample = match cache.get(&entry.wav) {
            Some(s) => s.clone(),
            None => match load(&entry.wav) {
                Some(s) => {
                    cache.insert(entry.wav.clone(), s.clone());
                    s
                }
                None => continue,
            },
        };
        let (data, sample_sr) = sample;
        for f0 in dsp::sample_f0_frames(&data, sample_sr) {
            let midi = 69.0 + 12.0 * (f0 / 440.0).log2();
            if midi.is_finite() {
                *votes.entry(midi.round() as i32).or_insert(0) += 1;
            }
        }
    }

    // 得票最多的半音；票数相同时取更低的那个（宁可略低，不要偏尖）
    votes
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
        .map(|(note, _)| note.clamp(12, 108))
        .unwrap_or(FALLBACK)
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
        let path = resolve_sample_path(&dir, name);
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
        // 显式指定基准 C4：这个用例验证的是「按半音变调」，
        // 自动检测（默认）会把 220Hz 的测试音判成 A3，见下一个用例。
        let opts = RenderOptions {
            origin_note: Some(60),
            ..Default::default()
        };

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

    /// 自动检测音源录音音高：真实音源很少恰好录在 C4 上。
    ///
    /// 回归：重音テト 采样实测约 311Hz（D#4，与 .frq 一致），而引擎把基准写死 60 (C4)，
    /// 结果整首歌偏高约 3 个半音（「声音过尖」）。
    #[test]
    fn auto_detects_origin_pitch_from_sample() {
        // 采样录在 D#4（311.13Hz），音符写 D#4 → 输出应保持 311Hz（不变调）
        let ust = "[#0000]\nLength=480\nLyric=a\nNoteNum=63\n";
        let project = UstProject::parse(ust).unwrap();
        let bank = OtoBank::parse(OTO);

        let out = render(&project, &bank, &RenderOptions::default(), |_| {
            Some(tone(311.13, 48_000, 1.0))
        });
        assert_eq!(out.rendered_notes, 1);
        let f0 = dsp::estimate_f0(&out.samples[8_000..20_000], 48_000).expect("voiced");
        assert!(
            (f0 - 311.13).abs() < 10.0,
            "音源录在 D#4、音符也是 D#4，不应变调，实际 {f0}"
        );

        // 同样的采样唱 C4（低 3 个半音）→ 约 261.6Hz，而不是写死基准时的 220Hz
        let ust_c4 = "[#0000]\nLength=480\nLyric=a\nNoteNum=60\n";
        let project_c4 = UstProject::parse(ust_c4).unwrap();
        let out_c4 = render(&project_c4, &bank, &RenderOptions::default(), |_| {
            Some(tone(311.13, 48_000, 1.0))
        });
        let f0_c4 = dsp::estimate_f0(&out_c4.samples[8_000..20_000], 48_000).expect("voiced");
        assert!(
            (f0_c4 - 261.63).abs() < 12.0,
            "C4 应渲染为 261.6Hz，实际 {f0_c4}"
        );
    }

    /// oto.ini 的 cutoff 是「右端留白」（end blank）：正数 = 从文件末尾往前裁掉多少。
    ///
    /// 回归：早期把正数当「从起点算的绝对终点」，TETO `_あ.wav`（652ms，oto 写
    /// 24,56,73,5,20）只切出 24..73ms 的 49ms 片段，再拉伸到整个音符时长，
    /// 结果整首歌断断续续、失真。
    #[test]
    fn cutoff_positive_is_end_blank_not_absolute_end() {
        // 构造 1 秒采样：0..500ms 静音，500..1000ms 为 220Hz 正弦。
        // cutoff=400 按「末尾留白」语义保留 0..600ms（含 100ms 声音）；
        // 若按「绝对终点」语义保留 0..400ms，则全段静音。
        let sr = 48_000u32;
        let samples: Vec<f32> = (0..sr as usize)
            .map(|i| {
                let t = i as f32 / sr as f32;
                if t >= 0.5 {
                    0.8 * (std::f32::consts::TAU * 220.0 * t).sin()
                } else {
                    0.0
                }
            })
            .collect();

        // offset=0, cutoff=400 → 保留 0..600ms
        let bank = OtoBank::parse("a.wav=a,0,0,400,0,10\n");
        let project = UstProject::parse("[#0000]\nLength=480\nLyric=a\nNoteNum=60\n").unwrap();
        let out = render(&project, &bank, &RenderOptions::default(), |_| {
            Some((samples.clone(), sr))
        });
        assert_eq!(out.rendered_notes, 1);
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);

        // 音符 0.5s，保留的 0..600ms 里有 100ms 声音 → 拉伸后应能听到声音
        let energy: f32 = out.samples.iter().map(|s| s * s).sum();
        assert!(
            energy > 1.0,
            "cutoff 正数应按右端留白裁，audio energy={energy}"
        );
    }

    /// cutoff 负数 = 从 offset 起保留的长度（OpenUtau 语义）。
    #[test]
    fn cutoff_negative_is_length_to_keep() {
        let sr = 48_000u32;
        // 全程有声的 1 秒正弦
        let samples: Vec<f32> = (0..sr as usize)
            .map(|i| 0.8 * (std::f32::consts::TAU * 220.0 * i as f32 / sr as f32).sin())
            .collect();

        // offset=100, cutoff=-200 → 保留 100..300ms（200ms）
        let bank = OtoBank::parse("a.wav=a,100,0,-200,0,10\n");
        let project = UstProject::parse("[#0000]\nLength=480\nLyric=a\nNoteNum=60\n").unwrap();
        let out = render(&project, &bank, &RenderOptions::default(), |_| {
            Some((samples.clone(), sr))
        });
        assert_eq!(out.rendered_notes, 1);
        let energy: f32 = out.samples.iter().map(|s| s * s).sum();
        assert!(energy > 1.0, "cutoff 负数应保留 offset..offset+|cutoff|，energy={energy}");
    }

    #[test]
    fn uses_voicebank_phonemizer() {
        let dir = std::env::temp_dir().join("nanofish-render-vcv");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("oto.ini"),
            "a.wav=- a,0,0,0,0,0\nb.wav=a ki,0,0,0,0,0\n",
        )
        .unwrap();

        let project = UstProject::parse(
            "[#0000]\nLength=480\nLyric=ka\nNoteNum=60\n[#0001]\nLength=480\nLyric=ki\nNoteNum=62\n",
        )
        .unwrap();
        let bank = OtoBank::load(dir.join("oto.ini")).unwrap();
        let vb = crate::voicebank::Voicebank::open(&dir).unwrap();
        assert_eq!(vb.kind, crate::voicebank::BankKind::Vcv);

        let seen = std::cell::RefCell::new(Vec::new());
        let out = render_with_voicebank(&project, &bank, &vb, &RenderOptions::default(), |name| {
            seen.borrow_mut().push(name.to_string());
            Some((vec![0.05f32; 48_000], 48_000))
        });

        assert_eq!(out.rendered_notes, 2);
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        // 第一个音符 → "- a"（a.wav），第二个 → "a ki"（b.wav）
        assert_eq!(*seen.borrow(), vec!["a.wav".to_string(), "b.wav".to_string()]);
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
        // 中段保持 100%
        let mid = &out.samples[n / 4..n / 2];
        let rms = (mid.iter().map(|s| s * s).sum::<f32>() / mid.len() as f32).sqrt();
        assert!(rms > 0.1, "mid rms = {rms}");
        // p 是毫秒不是百分比：默认包络 0,5,35,0,100,100,0 只在最后 35ms 淡出，
        // 80%~90% 处必须还有声音（旧实现把 35% 之后整段静音）
        let late = &out.samples[n * 4 / 5..n * 9 / 10];
        let rms_late = (late.iter().map(|s| s * s).sum::<f32>() / late.len() as f32).sqrt();
        assert!(rms_late > 0.1, "80%~90% 处不该静音: rms = {rms_late}");
        // 结尾 v4 = 0
        assert!(out.samples[n - 1].abs() < 0.02, "tail = {}", out.samples[n - 1]);
    }

    #[test]
    fn tempo_change_shifts_note_positions() {
        let project = UstProject::parse(
            "[#SETTING]\nTempo=120\n[#0000]\nLength=480\nLyric=a\nNoteNum=60\n[#0001]\nLength=480\nLyric=a\nNoteNum=60\nTempo=240\n",
        )
        .unwrap();
        let bank = OtoBank::parse("v.wav=a,0,0,0,0,0\n");
        let out = render(&project, &bank, &RenderOptions::default(), |_| {
            Some(tone(220.0, 48_000, 0.25))
        });
        // 120BPM 的一拍 0.5s + 240BPM 的一拍 0.25s = 0.75s
        assert_eq!(out.samples.len(), 36_000);
    }

    #[test]
    fn resolves_case_and_subdir() {
        let dir = std::env::temp_dir().join("nanofish-path-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Wav")).unwrap();
        std::fs::write(dir.join("Wav/A.WAV"), b"x").unwrap();

        // 反斜杠 + 大小写都与实际文件不一致
        let p = resolve_sample_path(&dir, "wav\\a.wav");
        assert!(p.is_file(), "{} 未解析到", p.display());

        // 直接命中
        let exact = resolve_sample_path(&dir, "Wav/A.WAV");
        assert!(exact.is_file());
    }

    #[test]
    fn cvvc_splits_into_vc_and_cv() {
        let dir = std::env::temp_dir().join("nanofish-render-cvvc");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("oto.ini"), "vc.wav=a k,0,0,0,30,0\ncv.wav=ka,0,0,0,30,0\n").unwrap();
        let vb = crate::voicebank::Voicebank::open(&dir).unwrap();
        assert_eq!(vb.kind, crate::voicebank::BankKind::Cvvc);

        let project = UstProject::parse(
            "[#0000]\nLength=480\nLyric=ka\nNoteNum=60\n[#0001]\nLength=480\nLyric=ka\nNoteNum=60\n",
        )
        .unwrap();
        let bank = OtoBank::load(dir.join("oto.ini")).unwrap();
        let seen = std::cell::RefCell::new(Vec::new());
        let out = render_with_voicebank(&project, &bank, &vb, &RenderOptions::default(), |name| {
            seen.borrow_mut().push(name.to_string());
            Some((vec![0.4f32; 48_000], 48_000))
        });
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        // 第一音符 ka；第二音符拆成 VC(a k) + ka（CV 波形走缓存，不再重复加载）
        assert_eq!(out.rendered_notes, 3);
        assert_eq!(*seen.borrow(), vec!["cv.wav", "vc.wav"]);
    }

    #[test]
    fn sokuon_uses_cl_alias() {
        let project = UstProject::parse("[#0000]\nLength=240\nLyric=っ\nNoteNum=60\n").unwrap();
        let bank = OtoBank::parse("cl.wav=cl,0,0,0,0,0\n");
        let out = render(&project, &bank, &RenderOptions::default(), |_| {
            Some(tone(220.0, 48_000, 0.5))
        });
        assert_eq!(out.rendered_notes, 1);
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    }

    #[test]
    fn flags_h_low_passes() {
        // H=100 应把 6kHz 的高音明显压掉
        let mut buf: Vec<f32> = (0..4800)
            .map(|i| (std::f32::consts::TAU * 6_000.0 * i as f32 / 48_000.0).sin())
            .collect();
        let before: f32 = buf.iter().map(|x| x * x).sum::<f32>() / buf.len() as f32;
        low_pass(&mut buf, 48_000, 20_000.0 * 2f32.powf(-100.0 / 25.0));
        let after: f32 = buf.iter().map(|x| x * x).sum::<f32>() / buf.len() as f32;
        assert!(after < before * 0.5, "H 低通应衰减高频: {before} → {after}");
    }

    #[test]
    fn intensity_scales_amplitude() {
        // UTAU 里音量是 Intensity；Velocity 是子音速度（见 velocity_changes_consonant_length）
        let project = |intensity: i32| {
            UstProject::parse(&format!(
                "[#0000]\nLength=480\nLyric=a\nNoteNum=60\nIntensity={intensity}\n"
            ))
            .unwrap()
        };
        let bank = OtoBank::parse("v.wav=a,0,0,0,0,0\n");
        let peak = |v: i32| {
            let out = render(&project(v), &bank, &RenderOptions::default(), |_| {
                Some(tone(220.0, 48_000, 0.5))
            });
            out.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()))
        };
        let (loud, quiet) = (peak(100), peak(50));
        assert!((quiet / loud - 0.5).abs() < 0.05, "loud={loud} quiet={quiet}");
    }

    #[test]
    fn plus_lyric_extends_previous() {
        let project = UstProject::parse(
            "[#0000]\nLength=480\nLyric=ka\nNoteNum=60\n[#0001]\nLength=480\nLyric=+\nNoteNum=62\n",
        )
        .unwrap();
        let bank = OtoBank::parse("v.wav=ka,0,0,0,0,0\n");
        let out = render(&project, &bank, &RenderOptions::default(), |_| {
            Some(tone(220.0, 48_000, 1.0))
        });
        assert_eq!(out.rendered_notes, 2);
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    }

    #[test]
    fn breath_fills_rest() {
        let project = UstProject::parse("[#0000]\nLength=480\nLyric=R\nNoteNum=60\n").unwrap();
        let bank = OtoBank::parse("br.wav=br,0,0,0,0,0\n");
        let opts = RenderOptions {
            breath_alias: Some("br".to_string()),
            ..Default::default()
        };
        let out = render(&project, &bank, &opts, |_| Some(tone(220.0, 48_000, 0.5)));
        assert_eq!(out.samples.len(), 24_000);
        let peak = out.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.05, "休止处没有呼吸音: peak={peak}");
    }

    #[test]
    fn rest_breaks_vcv_chain() {
        // か → R → か：休止符应打断连音链，第二个 か 用开头别名 `- か`
        let ust = "\
[#SETTING]
Tempo=120
[#0000]
Length=480
Lyric=か
NoteNum=60
[#0001]
Length=480
Lyric=R
NoteNum=60
[#0002]
Length=480
Lyric=か
NoteNum=60
";
        let dir = std::env::temp_dir().join("nanofish-render-rest-chain");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("oto.ini"),
            "a.wav=- か,0,0,0,0,0\nb.wav=あ か,0,0,0,0,0\n",
        )
        .unwrap();
        let vb = crate::voicebank::Voicebank::open(&dir).unwrap();
        let bank = OtoBank::load(dir.join("oto.ini")).unwrap();
        let project = UstProject::parse(ust).unwrap();
        let seen = std::cell::RefCell::new(Vec::new());
        let out = render_with_voicebank(&project, &bank, &vb, &RenderOptions::default(), |name| {
            seen.borrow_mut().push(name.to_string());
            Some(tone(220.0, 48_000, 0.1))
        });
        assert_eq!(out.rendered_notes, 2);
        // 两个 か 都用开头别名 a.wav（同一采样只加载一次，b.wav 不该出现）
        assert_eq!(
            *seen.borrow(),
            vec!["a.wav".to_string()],
            "休止符后的音符应回到开头别名"
        );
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

    #[test]
    fn note_edges_are_faded() {
        let project = UstProject::parse(UST).unwrap();
        let bank = OtoBank::parse(OTO);
        let out = render(&project, &bank, &RenderOptions::default(), |_| {
            Some(tone(220.0, 48_000, 1.0))
        });
        let first = out.samples.first().copied().unwrap_or(1.0).abs();
        let last = out.samples.last().copied().unwrap_or(1.0).abs();
        assert!(first < 0.05, "首个样本未淡入: {first}");
        assert!(last < 0.05, "末个样本未淡出: {last}");
    }

    #[test]
    fn envelope_uses_tail_points() {
        // 1000 样本 @48k = 20.8ms。p1=0ms/v1=100，p2=0ms/v2=100，
        // p3=10ms 前开始淡出（v3=100），p4=0（终点）收到 v4=0。
        let mut buf = vec![1.0f32; 1_000];
        let env = crate::ust::Envelope {
            p1: 0.0,
            p2: 0.0,
            p3: 10.0,
            v1: 100.0,
            v2: 100.0,
            v3: 100.0,
            v4: 0.0,
            percentage: false,
            p4: Some(0.0),
            p5: None,
            v5: None,
        };
        apply_envelope(&mut buf, &env, 48_000);
        assert!(buf[0] > 0.99, "起始应保持音量: {}", buf[0]);
        assert!(buf[999].abs() < 0.05, "尾部应收到 0: {}", buf[999]);
        // 淡出段从 x3（距终点 10ms）开始，到终点 x4 收到 v4=0
        assert!(buf[750] < 0.7, "淡出段应已衰减: {}", buf[750]);
        assert!(buf[200] > 0.99, "淡出前应保持音量: {}", buf[200]);
    }

    #[test]
    fn envelope_percentage_mode_uses_note_length() {
        // `%` 模式：p3=10 表示「距终点 10% 音符长度」。1000 样本 = 20.8ms，
        // 10% 约 2.08ms（100 样本）；毫秒语义下会从 10ms（480 样本）才开始淡出。
        let mut buf = vec![1.0f32; 1_000];
        let env = crate::ust::Envelope {
            p1: 0.0,
            p2: 0.0,
            p3: 10.0,
            v1: 100.0,
            v2: 100.0,
            v3: 100.0,
            v4: 0.0,
            percentage: true,
            p4: Some(0.0),
            p5: None,
            v5: None,
        };
        apply_envelope(&mut buf, &env, 48_000);
        assert!(buf[950].abs() < 0.6, "% 模式应在末尾 10% 内衰减: {}", buf[950]);
        assert!(buf[600] > 0.99, "末尾 10% 之前应保持音量: {}", buf[600]);
    }

    /// 元音起点对齐音符起点：preutterance 只是「采样起点 → 元音起点」的距离，
    /// 元音必须落在音符起点上。早期把整个采样压成音符长度，preutterance 会被
    /// 一起压缩，元音跑到音符起点之前（連続音 pre 260ms、音符 163ms 时偏 200ms）。
    #[test]
    fn vowel_onset_aligns_with_note_start() {
        let sr = 48_000u32;
        // 采样：前 100ms 静音（preutterance 段），之后 400ms 的 300Hz 音
        let mut sample = vec![0.0f32; sr as usize / 10];
        sample.extend(tone(300.0, sr, 0.4).0);
        // 音符 240 tick @120BPM = 250ms，和采样长度（500ms）不同才会暴露压缩错位。
        // 前面放一个休止，让音符起点不在 0（否则 lead 被 saturating_sub 截掉）。
        let ust = "[#0000]\nLength=480\nLyric=R\nNoteNum=60\n[#0001]\nLength=240\nLyric=a\nNoteNum=60\n";
        let project = UstProject::parse(ust).unwrap();
        let bank = OtoBank::parse("vowel.wav=a,0,0,0,100,10\n");
        let opts = RenderOptions { origin_note: Some(60), ..Default::default() };
        let out = render(&project, &bank, &opts, |_| Some((sample.clone(), sr)));
        let rms = |a: usize, b: usize| -> f32 {
            let s = &out.samples[a..b];
            (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt()
        };
        // 音符起点在 0.5s = 24000 样本；起点前 30ms 应仍是静音（元音没提前）
        assert!(rms(22_560, 24_000) < 0.01, "元音提前了: {}", rms(22_560, 24_000));
        // 起点之后应立刻有声
        assert!(rms(24_100, 25_600) > 0.05, "元音没有落在音符起点: {}", rms(24_100, 25_600));
    }

    /// oto 的 consonant（固定部分）不随音符长度拉伸：长音只拉元音段。
    #[test]
    fn consonant_part_is_not_stretched() {
        let sr = 48_000u32;
        // 前 100ms 是「辅音」（150Hz），后 400ms 是「元音」（300Hz）
        let mut sample = tone(150.0, sr, 0.1).0;
        sample.extend(tone(300.0, sr, 0.4).0);
        // 休止 0.5s 后一个 250ms 的音符；consonant=preutterance=100ms
        let ust = "[#0000]\nLength=480\nLyric=R\nNoteNum=60\n[#0001]\nLength=240\nLyric=a\nNoteNum=60\n";
        let project = UstProject::parse(ust).unwrap();
        let bank = OtoBank::parse("vowel.wav=a,0,100,0,100,10\n");
        let opts = RenderOptions { origin_note: Some(60), ..Default::default() };
        let out = render(&project, &bank, &opts, |_| Some((sample.clone(), sr)));
        let rms = |a: usize, b: usize| -> f32 {
            let s = &out.samples[a..b];
            (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt()
        };
        // 音符起点 = 0.5s = 24000 样本；固定部分 100ms 不拉伸 → 起点前 90ms 应有声
        assert!(rms(19_200, 19_680) > 0.02, "辅音被压短了: {}", rms(19_200, 19_680));
    }

    /// Velocity 是子音速度（不是音量）：200 = 两倍速 → 子音时长减半。
    #[test]
    fn velocity_changes_consonant_length() {
        let sr = 48_000u32;
        let mut sample = tone(150.0, sr, 0.1).0;
        sample.extend(tone(300.0, sr, 0.4).0);
        let head = "[#0000]\nLength=480\nLyric=R\nNoteNum=60\n[#0001]\nLength=240\nLyric=a\nNoteNum=60\n";
        let bank = OtoBank::parse("vowel.wav=a,0,100,0,100,10\n");
        let opts = RenderOptions { origin_note: Some(60), ..Default::default() };
        let rms = |out: &RenderOutput, a: usize, b: usize| -> f32 {
            let s = &out.samples[a..b];
            (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt()
        };

        // Velocity=100（默认）：子音 100ms → 起点前 90ms 有声
        let project = UstProject::parse(head).unwrap();
        let out = render(&project, &bank, &opts, |_| Some((sample.clone(), sr)));
        assert!(rms(&out, 19_200, 19_680) > 0.02, "默认子音应在起点前 90ms 有声");

        // Velocity=200：两倍速 → 子音 50ms → 起点前 90ms 已无声
        let project = UstProject::parse(&format!("{head}Velocity=200\n")).unwrap();
        let out = render(&project, &bank, &opts, |_| Some((sample.clone(), sr)));
        assert!(rms(&out, 19_200, 19_680) < 0.01, "Velocity=200 应把子音压到 50ms");
    }

    /// 跨音符音高曲线：下一个音符的 PBS 起点在它自己之前（UTAU 的标准画法，
    /// x 为负），那段过渡落在上一个音符的尾巴上，必须在上一个音符里渲染，
    /// 否则音符边界音高硬跳、听感不连贯。
    #[test]
    fn next_note_lead_in_bends_previous_tail() {
        let head = "\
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
        let with_lead = format!("{head}PBS=-100;-120\nPBW=100\nPBY=0\n");
        let bank = OtoBank::parse(OTO);
        let opts = RenderOptions { origin_note: Some(60), ..Default::default() };

        // 过渡段 0.4..0.5s（第二个音符起点前 100ms），中点约 +6 半音 = 311Hz
        let project = UstProject::parse(&with_lead).unwrap();
        let out = render(&project, &bank, &opts, |_| Some(tone(220.0, 48_000, 2.0)));
        let mid = &out.samples[21_500..22_600];
        let f0 = dsp::estimate_f0(mid, 48_000).expect("voiced");
        assert!(
            (270.0..360.0).contains(&f0),
            "跨音符过渡中点应在 220~440Hz 之间，实际 {f0}"
        );

        // 对照组：没有曲线时，同一位置仍应停在第一个音符的 220Hz
        let project = UstProject::parse(head).unwrap();
        let out = render(&project, &bank, &opts, |_| Some(tone(220.0, 48_000, 2.0)));
        let mid = &out.samples[21_500..22_600];
        let f0 = dsp::estimate_f0(mid, 48_000).expect("voiced");
        assert!((f0 - 220.0).abs() < 20.0, "无曲线时应保持 220Hz，实际 {f0}");
    }

    #[test]
    fn pitch_curve_bends_rendered_audio() {
        // 一个音符，曲线从 0 半音线性升到 +12 半音：前半段约 220Hz，后半段约 440Hz。
        let ust = "\
[#0000]
Length=960
Lyric=a
NoteNum=60
PBS=0;0
PBW=500,500
PBY=120,120
";
        let project = UstProject::parse(ust).unwrap();
        let bank = OtoBank::parse(OTO);
        let out = render(&project, &bank, &RenderOptions::default(), |_| {
            Some(tone(220.0, 48_000, 2.0))
        });
        assert_eq!(out.rendered_notes, 1);
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);

        // 音符 960 tick @120BPM = 1.0s；末尾 100ms 应已接近 +12 半音（440Hz）
        let tail = &out.samples[out.samples.len() - 4_000..];
        let f0_tail = dsp::estimate_f0(tail, 48_000).expect("voiced");
        assert!(
            f0_tail > 380.0,
            "曲线末端应升到接近 440Hz，实际 {f0_tail}"
        );
        // 开头应仍在基准附近
        let head = &out.samples[1_000..9_000];
        let f0_head = dsp::estimate_f0(head, 48_000).expect("voiced");
        assert!(f0_head < 300.0, "曲线起点应接近 220Hz，实际 {f0_head}");
    }

    #[test]
    fn pitch_at_respects_shape_and_bounds() {
        use crate::ust::{PitchPoint, PitchShape};
        let pts = vec![
            PitchPoint { x: 0.0, y: 0.0, shape: PitchShape::Linear },
            PitchPoint { x: 100.0, y: 2.0, shape: PitchShape::Linear },
        ];
        assert!((pitch_at(&pts, -50.0) - 0.0).abs() < 1e-6, "左端点外应保持首点");
        assert!((pitch_at(&pts, 50.0) - 1.0).abs() < 1e-3, "线性中点应为 1");
        assert!((pitch_at(&pts, 500.0) - 2.0).abs() < 1e-6, "右端点外应保持末点");

        // S 形在中点与线性相同，但 1/4 处明显更低；R 形相反
        let s = vec![
            PitchPoint { x: 0.0, y: 0.0, shape: PitchShape::S },
            PitchPoint { x: 100.0, y: 2.0, shape: PitchShape::Linear },
        ];
        let r = vec![
            PitchPoint { x: 0.0, y: 0.0, shape: PitchShape::R },
            PitchPoint { x: 100.0, y: 2.0, shape: PitchShape::Linear },
        ];
        assert!(pitch_at(&s, 25.0) < 0.4, "S 形前段应更平缓");
        // 线性在 1/4 处是 0.5（y 满量程 2.0）：R 型（SinEasingOut）应高于它
        assert!(pitch_at(&r, 25.0) > 0.6, "R 形前段应更陡");

        // J 形（前缓后陡）：前段比线性低，末点等于终点
        let j = vec![
            PitchPoint { x: 0.0, y: 0.0, shape: PitchShape::J },
            PitchPoint { x: 100.0, y: 2.0, shape: PitchShape::Linear },
        ];
        assert!(pitch_at(&j, 25.0) < 0.6, "J 形前段应更缓");
        assert!((pitch_at(&j, 100.0) - 2.0).abs() < 1e-6);
    }

    #[test]
    fn sokuon_without_alias_is_skipped_silently() {
        // 很多 CV 音源没有录促音。UTAU 把它当无声休止，
        // 这里也不该刷"找不到别名"的警告——那会把真正的失败淹掉。
        let dir = std::env::temp_dir().join("nanofish-sokuon-test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("oto.ini"),
            "a.wav=a,0,0,0,0,0\na.wav=- あ,0,0,0,0,0\na.wav=あ か,0,0,0,0,0\n",
        )
        .unwrap();
        // 生成一段 1kHz 正弦作为采样
        let sr = 44_100u32;
        let mut samples = Vec::new();
        for i in 0..sr / 2 {
            let t = i as f32 / sr as f32;
            samples.push((t * 1000.0 * std::f32::consts::TAU).sin() * 0.5);
        }
        crate::wav::Wav { sample_rate: sr, samples }.save(dir.join("a.wav")).unwrap();

        let bank = OtoBank::load(dir.join("oto.ini")).unwrap();
        let vb = crate::voicebank::Voicebank::open(&dir).unwrap();
        let ust = "\n[#SETTING]\nTempo=120.00\nTracks=1\n[#0000]\nLength=480\nLyric=あ\nNoteNum=60\n[#0001]\nLength=240\nLyric=っ\nNoteNum=60\n[#0002]\nLength=480\nLyric=か\nNoteNum=60\n";
        let project = crate::ust::UstProject::parse(ust).unwrap();
        let out = render_from_dir_with_voicebank(
            &project, &bank, &vb, &dir, &RenderOptions::default());

        assert!(out.rendered_notes >= 2, "rendered={}", out.rendered_notes);
        assert!(
            !out.warnings.iter().any(|w| w.contains("找不到别名")),
            "促音不该报找不到别名: {:?}", out.warnings
        );
    }

    #[test]
    fn overlapping_notes_both_sing() {
        // UTAU 同轨重叠时两个音符都会发声；早期会截短前一个（连时长一起压缩）。
        let a = crate::ust::UstNote {
            index: 0, start_tick: 0, length_ticks: 960, lyric: "a".into(),
            note_num: 60, velocity: None, intensity: None, modulation: None,
            pre_utterance: None, voice_overlap: None, tempo: None, flags: None,
            pitch: None, envelope: None, vibrato: None,
            extras: Default::default(), raw_lines: Vec::new(),
        };
        let mut b = a.clone();
        b.index = 1;
        b.start_tick = 480;
        b.length_ticks = 480;
        b.lyric = "i".into();

        let sorted = sort_notes(&[b.clone(), a.clone()]);
        assert_eq!(sorted.len(), 2);
        assert_eq!(sorted[0].start_tick, 0);
        assert_eq!(sorted[0].length_ticks, 960, "重叠的音符不应被截短");
        assert_eq!(sorted[1].start_tick, 480);
        assert_eq!(sorted[1].length_ticks, 480);
    }
}
