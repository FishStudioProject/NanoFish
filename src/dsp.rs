//! Phase 1.2：TD-PSOLA 变调 / 时间拉伸 + 汉宁窗交叉淡化。
//!
//! 设计取舍：
//! * 不用 C++ 库，纯 Rust，方便 `cargo-ndk` 交叉编译到 Android；
//! * 用自相关做基频估计，浊音按周期取 2 个周期的汉宁窗颗粒；
//! * 合成颗粒按 `period / pitch_ratio` 的间隔叠加，`weight` 归一化保证
//!   不同重叠量下音量一致（50% 重叠时汉宁窗平方和本来就接近常数）。

/// 变调 + 时间拉伸参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResampleParams {
    /// 频率倍率：2.0 = 升八度，0.5 = 降八度。
    pub pitch_ratio: f32,
    /// 时长倍率：2.0 = 拉长一倍。
    pub time_ratio: f32,
    pub sample_rate: u32,
}

impl Default for ResampleParams {
    fn default() -> Self {
        Self {
            pitch_ratio: 1.0,
            time_ratio: 1.0,
            sample_rate: 48_000,
        }
    }
}

const MIN_F0: f32 = 70.0;
const MAX_F0: f32 = 2_000.0;
const FRAME_SECONDS: f32 = 0.04;
const HOP_SECONDS: f32 = 0.01;
/// 相关系数低于该值视为清音/静音，用固定 5ms 周期。
const VOICED_THRESHOLD: f32 = 0.35;
const UNVOICED_PERIOD_SECONDS: f32 = 0.005;

/// 一个分析标记：采样点位置 + 该处周期（采样点）。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Mark {
    pos: usize,
    period: f32,
}

/// TD-PSOLA 主体。
///
/// * `pitch_ratio` 只改音高；
/// * `time_ratio` 只改时长；
/// * 两者同时生效时按比例各自独立。
pub fn psola(input: &[f32], params: ResampleParams) -> Vec<f32> {
    if input.is_empty() {
        return Vec::new();
    }
    let sr = params.sample_rate.max(8_000);
    let pitch_ratio = sanitize_ratio(params.pitch_ratio);
    let time_ratio = sanitize_ratio(params.time_ratio);

    // 恒等变换走快路径，避免无谓的颗粒处理（也保证逐样本一致）。
    if (pitch_ratio - 1.0).abs() < 1e-4 && (time_ratio - 1.0).abs() < 1e-4 {
        return input.to_vec();
    }

    // 先把时长拉到 time*pitch，再重采样 pitch 倍：重采样同时把时长压回去、
    // 把音高乘上 pitch。时间缩放用 WSOLA（带相似度对齐），大倍率压缩时比
    // 固定周期的 TD-PSOLA 稳定得多。
    let stretched = wsola_time_stretch(input, time_ratio * pitch_ratio, sr);
    if (pitch_ratio - 1.0).abs() < 1e-4 {
        stretched
    } else {
        resample_sinc(&stretched, pitch_ratio)
    }
}

/// WSOLA：固定帧长 + 相似度对齐的 overlap-add，只改时长不动音高。
///
/// 每次在"理论上的下一个分析帧"附近 ±5ms 搜索与上一帧最相似的波形，
/// 这样即使大倍率压缩、音源有颤音，相邻帧的相位也能对齐。
pub fn wsola_time_stretch(input: &[f32], ratio: f32, sr: u32) -> Vec<f32> {
    if input.is_empty() {
        return Vec::new();
    }
    let sr = sr.max(8_000);
    let ratio = sanitize_ratio(ratio);
    let out_len = ((input.len() as f64 * ratio as f64).round() as usize).max(1);

    let frame = ((sr as f32 * 0.03) as usize).min(input.len()).max(64);
    let hop_out = (frame / 2).max(1);
    let search = ((sr as f32 * 0.005) as usize).max(8);
    let sim = (frame / 2).max(16);

    // 周期汉宁窗，50% 重叠时窗和恒为 1
    let window: Vec<f32> = (0..frame)
        .map(|k| 0.5 - 0.5 * (std::f32::consts::TAU * k as f32 / frame as f32).cos())
        .collect();

    let mut out = vec![0.0f32; out_len];
    let mut weight = vec![0.0f32; out_len];
    let mut prev_in = 0usize;
    let mut out_pos = 0usize;

    while out_pos < out_len {
        // 目标输入位置按「输出位置 / 拉伸比」算，而不是 prev_in + hop_in：
        // 相似度对齐会把每帧的落点挪到最近的基音周期上（误差最多半个周期），
        // 若按 prev_in 累加，这些误差会一直累积，实际拉伸比偏离设定值，
        // 高倍率时尾部还会整段空掉（内容提前用尽）。按输出位置算就把误差
        // 限制在单帧内、不累积。
        let target = ((out_pos as f64 / ratio as f64).round() as usize).min(input.len());
        let natural = prev_in + hop_out;
        // 分析帧必须完整落在输入里，否则尾部会写出静音（长倍率拉伸时的“掉音”）
        let best = best_match(input, target, natural, search, sim)
            .min(input.len().saturating_sub(frame));

        for k in 0..frame {
            let dst = out_pos + k;
            if dst >= out_len {
                break;
            }
            let src = best + k;
            if src >= input.len() {
                break;
            }
            let w = window[k];
            out[dst] += input[src] * w;
            weight[dst] += w;
        }

        prev_in = best;
        out_pos += hop_out;
    }

    for (o, w) in out.iter_mut().zip(weight.iter()) {
        if *w > 1e-4 {
            *o /= *w;
        }
    }
    out
}

/// 在 `target ± search` 里找与 `natural` 处波形最相似的位置。
fn best_match(input: &[f32], target: usize, natural: usize, search: usize, sim: usize) -> usize {
    if natural + sim > input.len() {
        return target.min(input.len().saturating_sub(1));
    }
    let lo = target.saturating_sub(search);
    let hi = (target + search).min(input.len().saturating_sub(sim));
    if lo >= hi {
        return lo;
    }

    // 先以理论位置 target 作为基准候选：静音段里所有候选的相关度都是 0，
    // 若用 `f64::MIN` 起手，循环会把 best 定成最左边的 lo（= target - search），
    // 于是 prev_in 每帧只前进 hop_in - search，时间映射越漂越偏，
    // 前导静音长的采样（例如 TETO エクストラ `_xか.wav`，声音在 1650ms 才开始）
    // 会整段被丢掉。以 target 为默认值后，相关度全 0 时位置保持理论前进量。
    let mut best = target.min(hi).max(lo);
    let mut best_corr = norm_corr(input, natural, best, sim);
    let step = 1;
    let mut cand = lo;
    while cand <= hi {
        let corr = norm_corr(input, natural, cand, sim);
        // 周期信号里「差一个基音周期」的候选相关度几乎相同，随便挑一个会让
        // 时间映射漂移（hop 变成 2 倍周期之类），拉伸比失准 → 变调后音高偏、
        // 高音区尤其明显。相关度打平时取离理论位置 target 最近的那个。
        let tie = (corr - best_corr).abs() <= 1e-4;
        if corr > best_corr + 1e-4 || (tie && cand.abs_diff(target) < best.abs_diff(target)) {
            best_corr = corr;
            best = cand;
        }
        cand += step;
    }
    best
}

/// 只用 TD-PSOLA 改时长、不动音高（保留作对比与近 1.0 倍率的场景）。
pub fn time_stretch(input: &[f32], ratio: f32, sr: u32) -> Vec<f32> {
    if input.is_empty() {
        return Vec::new();
    }
    let sr = sr.max(8_000);
    let ratio = sanitize_ratio(ratio);
    let out_len = ((input.len() as f64 * ratio as f64).round() as usize).max(1);
    let track = f0_track(input, sr);
    let marks = analysis_marks(input, &track, sr);
    if marks.is_empty() {
        return vec![0.0; out_len];
    }

    let time_map = out_len as f64 / input.len() as f64;
    let mut out = vec![0.0f32; out_len];
    let mut weight = vec![0.0f32; out_len];

    let mut t_out = 0.0f64;
    let mut guard = 0usize;
    let max_grains = out_len * 4 + 16;
    // 上一个合成颗粒的源位置：用它做相位对齐，避免颗粒之间相位漂移
    let mut prev_src: Option<usize> = None;

    while t_out < out_len as f64 && guard < max_grains {
        guard += 1;
        let t_in = (t_out / time_map) as f32;
        let mark = nearest_mark(&marks, t_in);
        let period = mark.period.max(2.0);
        let half = period;

        // 在 ±半周期内找与上一颗粒波形相关度最高的位置（波形相似度对齐）。
        let center = match prev_src {
            None => mark.pos,
            Some(prev) => align_to_previous(input, prev, mark.pos, period),
        };
        prev_src = Some(center);

        // 颗粒以源位置 mark.pos 为中心读取，放到输出位置 t_out。
        let grain_len = (half * 2.0).round() as usize;
        if grain_len >= 4 {
            let src_start = center as f64 - half as f64;
            let out_start = t_out - half as f64;
            add_grain(
                &mut out,
                &mut weight,
                input,
                src_start,
                out_start,
                grain_len,
            );
        }
        let step = period as f64;
        t_out += step.max(1.0);
    }

    for (o, w) in out.iter_mut().zip(weight.iter()) {
        if *w > 1e-4 {
            *o /= *w;
        }
    }
    out
}

/// 迭代式基 2 FFT（inverse=true 时做 IFFT 并归一化）。
fn fft(re: &mut [f32], im: &mut [f32], inverse: bool) {
    let n = re.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let ang = 2.0 * std::f32::consts::PI / len as f32 * if inverse { 1.0 } else { -1.0 };
        let (wr, wi) = (ang.cos(), ang.sin());
        let mut i = 0usize;
        while i < n {
            let (mut cr, mut ci) = (1.0f32, 0.0f32);
            for k in 0..len / 2 {
                let (ur, ui) = (re[i + k], im[i + k]);
                let (xr, xi) = (re[i + k + len / 2], im[i + k + len / 2]);
                let vr = xr * cr - xi * ci;
                let vi = xr * ci + xi * cr;
                re[i + k] = ur + vr;
                im[i + k] = ui + vi;
                re[i + k + len / 2] = ur - vr;
                im[i + k + len / 2] = ui - vi;
                let nr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = nr;
            }
            i += len;
        }
        len <<= 1;
    }
    if inverse {
        for i in 0..n {
            re[i] /= n as f32;
            im[i] /= n as f32;
        }
    }
}

fn smooth_bins(mag: &[f32], width: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; mag.len()];
    let w = width.max(1) as f32;
    for (i, slot) in out.iter_mut().enumerate() {
        let lo = i.saturating_sub(width / 2);
        let hi = (i + width / 2 + 1).min(mag.len());
        let sum: f32 = mag[lo..hi].iter().sum();
        *slot = sum / w.min((hi - lo) as f32);
    }
    out
}

/// 共振峰位移（UTAU Flags `g`）：STFT 上把频谱包络按 `ratio` 缩放，音高不变。
///
/// ratio < 1 让共振峰下移（声音更粗、更男声），> 1 上移（更细、更童声）。
pub fn formant_shift(input: &[f32], sr: u32, ratio: f32) -> Vec<f32> {
    let ratio = ratio.clamp(0.5, 2.0);
    if (ratio - 1.0).abs() < 1e-4 || input.is_empty() {
        return input.to_vec();
    }
    let _ = sr;
    let n = 1024usize;
    let hop = n / 4;
    let window: Vec<f32> = (0..n)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
        .collect();
    let total = input.len() + n;
    let mut out = vec![0.0f32; total];
    let mut norm = vec![0.0f32; total];
    let mut pos = 0usize;
    while pos + n <= input.len() {
        let mut re = vec![0.0f32; n];
        let mut im = vec![0.0f32; n];
        for i in 0..n {
            re[i] = input[pos + i] * window[i];
        }
        fft(&mut re, &mut im, false);
        let mag: Vec<f32> = (0..n / 2).map(|k| (re[k] * re[k] + im[k] * im[k]).sqrt()).collect();
        let env = smooth_bins(&mag, 8);
        for k in 0..n / 2 {
            // 目标包络：把原包络的峰按 ratio 搬到新位置（ratio<1 峰下移）
            let src = (k as f32 / ratio).round() as usize;
            let target = if src < env.len() {
                env[src]
            } else {
                env[env.len() - 1]
            };
            let gain = if env[k] > 1e-6 {
                (target / env[k]).clamp(0.05, 8.0)
            } else {
                1.0
            };
            re[k] *= gain;
            im[k] *= gain;
            if k > 0 {
                re[n - k] *= gain;
                im[n - k] *= gain;
            }
        }
        fft(&mut re, &mut im, true);
        for i in 0..n {
            out[pos + i] += re[i] * window[i];
            norm[pos + i] += window[i] * window[i];
        }
        pos += hop;
    }
    for (o, w) in out.iter_mut().zip(norm.iter()) {
        if *w > 1e-6 {
            *o /= *w;
        }
    }
    out.truncate(input.len());
    out
}

/// 线性插值重采样：`ratio = 2.0` 时长减半、音高翻倍。
///
/// TODO(Phase 1.3)：降采样现在没有抗混叠滤波，后续换成窗口化 sinc。
pub fn resample_linear(input: &[f32], ratio: f32) -> Vec<f32> {
    let ratio = sanitize_ratio(ratio);
    if (ratio - 1.0).abs() < 1e-6 {
        return input.to_vec();
    }
    if input.is_empty() {
        return Vec::new();
    }
    let out_len = ((input.len() as f64 / ratio as f64).round() as usize).max(1);
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        out.push(sample_at(input, i as f64 * ratio as f64));
    }
    out
}

/// Kaiser 窗 sinc 重采样：比线性插值少很多高频镜像，变调时音色更干净。
pub fn resample_sinc(input: &[f32], ratio: f32) -> Vec<f32> {
    let ratio = sanitize_ratio(ratio);
    if (ratio - 1.0).abs() < 1e-6 {
        return input.to_vec();
    }
    if input.is_empty() {
        return Vec::new();
    }
    let out_len = ((input.len() as f64 / ratio as f64).round() as usize).max(1);
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        out.push(sinc_sample(input, i as f64 * ratio as f64, ratio as f64));
    }
    out
}

/// Kaiser(β=6) 窗 sinc 单点取值，抽头数随读取速率放大。
///
/// `rate` 是读取速率（>1 = 快读 = 升调），降采样时按 `1/rate` 压带宽避免混叠。
///
/// 抽头数不能写死 16：升调 5~8 倍（高音区）时截止频率只有 1/rate，
/// 16 抽头的过渡带太宽，2×截止处只压到 -40dB（rate=8 时仅 -18dB），
/// 镜像/混叠漏进可听频段，听感就是高音区发毛、失真。
/// 半宽取 `8*rate` 后 2×截止处降到 -60dB 以下；而输出点数同时少 rate 倍，
/// 总计算量基本不变。
fn sinc_sample(input: &[f32], pos: f64, rate: f64) -> f32 {
    // cutoff 的单位是「周/样本」（0.5 = Nyquist）。按 rate 倍快读时输入里
    // 超过 `0.5/rate` 的成分会折叠成假音，所以抗混叠截止必须取 0.5/rate；
    // 早期写成 1/rate（正好高了一倍），升调 5~8 倍的高音区会漏出混叠。
    let cutoff = (0.5 / rate).min(0.5);
    let half = ((8.0 * rate).ceil() as i32).clamp(8, 512);
    let base = pos.floor() as isize;
    let frac = pos - base as f64;
    let mut acc = 0.0f64;
    let mut wsum = 0.0f64;
    for k in -half + 1..=half {
        let idx = base + k as isize;
        if idx < 0 || idx >= input.len() as isize {
            continue;
        }
        let t = k as f64 - frac;
        let x = t * cutoff;
        let sinc = if x.abs() < 1e-9 {
            1.0
        } else {
            (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
        };
        let w = kaiser_window(t / half as f64, 6.0);
        let coeff = sinc * w * cutoff;
        acc += input[idx as usize] as f64 * coeff;
        wsum += coeff;
    }
    if wsum.abs() > 1e-9 {
        (acc / wsum) as f32
    } else {
        0.0
    }
}

/// 按随时间变化的音高曲线重采样（UST 的 PBS/PBW/PBY）。
///
/// `semitone_at_ms(t)` 给出「距输入起点 t 毫秒」处的半音偏移；读取速率随它变化，
/// 因此输出长度会随累计速率伸缩（升调变短），由调用方再做时长归一。
pub fn apply_pitch_curve<F>(input: &[f32], sr: u32, semitone_at_ms: F) -> Vec<f32>
where
    F: Fn(f32) -> f32,
{
    if input.is_empty() {
        return Vec::new();
    }
    let sr = sr.max(8_000);
    let ms_per_sample = 1000.0 / sr as f32;
    let len = input.len() as f64;

    let mut out = Vec::with_capacity(input.len());
    let mut pos = 0.0f64;
    while pos < len {
        let semis = semitone_at_ms(pos as f32 * ms_per_sample);
        let rate = if semis.is_finite() {
            (2f64.powf(semis as f64 / 12.0)).clamp(0.25, 4.0)
        } else {
            1.0
        };
        out.push(sinc_sample(input, pos, rate));
        pos += rate;
    }
    out
}

fn kaiser_window(x: f64, beta: f64) -> f64 {
    let r = x.abs();
    if r >= 1.0 {
        return 0.0;
    }
    let arg = beta * (1.0 - r * r).sqrt();
    bessel_i0(arg) / bessel_i0(beta)
}

fn bessel_i0(x: f64) -> f64 {
    let y = x * x / 4.0;
    let mut term = 1.0f64;
    let mut sum = 1.0f64;
    for k in 1..32 {
        term *= y / (k as f64 * k as f64);
        sum += term;
    }
    sum
}

fn sanitize_ratio(r: f32) -> f32 {
    if r.is_finite() && r > 0.0 {
        r.clamp(0.04, 32.0)
    } else {
        1.0
    }
}

/// 在 `[base - period/2, base + period/2]` 内找与 `prev` 处波形最相似的位置。
///
/// 纯 PSOLA 依赖"颗粒都以基音标记为中心"来保证相位一致；真实嗓音有颤音、
/// 标记检测有抖动，累加几次后相位就散了。这里用一段波形的归一化互相关把
/// 每个新颗粒"钉"到上一颗粒的相位上。
fn align_to_previous(input: &[f32], prev: usize, base: usize, period: f32) -> usize {
    let win = ((period as usize) / 2).clamp(32, 512);
    if prev + win >= input.len() {
        return base;
    }
    let search = (period / 2.0) as isize;
    let base_i = base as isize;
    let mut best_pos = base;
    let mut best_corr = -1.0f64;

    for d in -search..=search {
        let cand = base_i + d;
        if cand < 0 || cand as usize + win >= input.len() {
            continue;
        }
        let corr = norm_corr(input, prev, cand as usize, win);
        if corr > best_corr {
            best_corr = corr;
            best_pos = cand as usize;
        }
    }
    best_pos
}

fn norm_corr(input: &[f32], i: usize, j: usize, n: usize) -> f64 {
    if i + n > input.len() || j + n > input.len() {
        return -1.0;
    }
    let (mut num, mut e1, mut e2) = (0.0f64, 0.0f64, 0.0f64);
    for k in 0..n {
        let a = input[i + k] as f64;
        let b = input[j + k] as f64;
        num += a * b;
        e1 += a * a;
        e2 += b * b;
    }
    let denom = (e1 * e2).sqrt();
    if denom < 1e-9 { 0.0 } else { num / denom }
}

/// 把源区间 `[src_center - half, src_center + half)` 乘汉宁窗，叠加到
/// 输出 `[out_center - half, out_center + half)`，同时累加窗权重。
#[allow(clippy::too_many_arguments)]
fn add_grain(
    out: &mut [f32],
    weight: &mut [f32],
    input: &[f32],
    src_center: f64,
    out_center: f64,
    grain_len: usize,
) {
    let half = grain_len as f64 / 2.0;
    let src_start = src_center - half;
    let out_start = out_center - half;
    let n = grain_len as f64;

    for k in 0..grain_len {
        let src = src_start + k as f64;
        if src < 0.0 || src >= input.len() as f64 {
            continue;
        }
        let dst_f = out_start + k as f64;
        if dst_f < 0.0 {
            continue;
        }
        let dst = dst_f as usize;
        if dst >= out.len() {
            continue;
        }
        // 周期汉宁窗
        let w = 0.5 - 0.5 * (std::f64::consts::TAU * k as f64 / n).cos();
        let s = sample_at(input, src) as f64;
        out[dst] += (s * w) as f32;
        weight[dst] += w as f32;
    }
}

/// 线性插值读取（源可能是分数位置）。
fn sample_at(input: &[f32], pos: f64) -> f32 {
    let i = pos.floor() as isize;
    let frac = (pos - i as f64) as f32;
    let a = input.get(i.max(0) as usize).copied().unwrap_or(0.0);
    let b = input.get((i + 1).max(0) as usize).copied().unwrap_or(0.0);
    a + (b - a) * frac
}

fn f0_track(input: &[f32], sr: u32) -> Vec<f32> {
    let frame = ((sr as f32 * FRAME_SECONDS) as usize).max(64);
    let hop = ((sr as f32 * HOP_SECONDS) as usize).max(1);
    let min_lag = (sr as f32 / MAX_F0).max(2.0) as usize;
    let max_lag = (sr as f32 / MIN_F0) as usize;

    let mut track = Vec::new();
    let mut start = 0usize;
    while start < input.len() {
        let end = (start + frame).min(input.len());
        let f0 = estimate_f0_in(&input[start..end], sr, min_lag, max_lag)
            .unwrap_or(1.0 / UNVOICED_PERIOD_SECONDS);
        track.push(f0);
        if end == input.len() {
            break;
        }
        start += hop;
    }
    if track.is_empty() {
        track.push(1.0 / UNVOICED_PERIOD_SECONDS);
    }

    // 5 点中值滤波，去掉八度跳变与颤音造成的毛刺（代价是起音处略钝）。
    let mut smoothed = track.clone();
    let n = track.len();
    if n >= 5 {
        for i in 2..n - 2 {
            let mut w = [track[i - 2], track[i - 1], track[i], track[i + 1], track[i + 2]];
            w.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            smoothed[i] = w[2];
        }
    } else if n >= 3 {
        for i in 1..n - 1 {
            let mut w = [track[i - 1], track[i], track[i + 1]];
            w.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            smoothed[i] = w[1];
        }
    }
    smoothed
}

fn analysis_marks(input: &[f32], track: &[f32], sr: u32) -> Vec<Mark> {
    let mut marks = Vec::new();
    let hop = ((sr as f32 * HOP_SECONDS) as usize).max(1);
    let min_period = (sr as f32 / MAX_F0).max(2.0);
    let max_period = sr as f32 / MIN_F0;

    let mut pos = 0.0f64;
    while (pos as usize) < input.len() {
        let idx = ((pos as usize) / hop).min(track.len() - 1);
        let period = (sr as f32 / track[idx]).clamp(min_period, max_period);

        // 把标记吸附到最近的波形峰值（±1/4 周期内）：颤音会让"按周期累加"的
        // 标记逐渐偏离真实声门脉冲，颗粒相位一乱，叠加出来就成了噪声。
        let search = (period * 0.25) as isize;
        let base = pos as isize;
        let mut best_pos = base;
        let mut best_amp = f32::MIN;
        for d in -search..=search {
            let i = base + d;
            if i < 0 || i as usize >= input.len() {
                continue;
            }
            let amp = input[i as usize].abs();
            if amp > best_amp {
                best_amp = amp;
                best_pos = i;
            }
        }

        marks.push(Mark {
            pos: best_pos.max(0) as usize,
            period,
        });
        pos = best_pos as f64 + period as f64;
    }
    marks
}

fn nearest_mark(marks: &[Mark], pos: f32) -> Mark {
    let target = pos.max(0.0) as usize;
    match marks.binary_search_by_key(&target, |m| m.pos) {
        Ok(i) => marks[i],
        Err(i) => {
            if i == 0 {
                marks[0]
            } else if i >= marks.len() {
                marks[marks.len() - 1]
            } else if target - marks[i - 1].pos <= marks[i].pos - target {
                marks[i - 1]
            } else {
                marks[i]
            }
        }
    }
}

/// 对单帧做归一化自相关，返回基频估计（Hz）。
fn estimate_f0_in(frame: &[f32], sr: u32, min_lag: usize, max_lag: usize) -> Option<f32> {
    let n = frame.len();
    if n < max_lag + min_lag || n < 32 {
        return None;
    }
    let energy: f64 = frame.iter().map(|s| (*s as f64) * (*s as f64)).sum();
    if energy < 1e-6 {
        return None; // 静音
    }

    let upper = max_lag.min(n / 2);
    if upper <= min_lag {
        return None;
    }

    let mut corr = vec![0.0f64; upper + 2];
    for lag in min_lag..=upper {
        let mut num = 0.0f64;
        let mut e1 = 0.0f64;
        let mut e2 = 0.0f64;
        for i in 0..(n - lag) {
            let a = frame[i] as f64;
            let b = frame[i + lag] as f64;
            num += a * b;
            e1 += a * a;
            e2 += b * b;
        }
        let denom = (e1 * e2).sqrt();
        corr[lag] = if denom < 1e-9 { 0.0 } else { num / denom };
    }

    let best = corr[min_lag..=upper].iter().fold(0.0f64, |m, c| m.max(*c));
    if best < VOICED_THRESHOLD as f64 {
        return None;
    }

    // 纯周期信号在 2/3/4 倍周期处相关度同样接近 1，直接取全局最大值会把
    // 基频判低（220Hz 会被读成 73Hz）。取第一个达到 85% 峰值的局部极大值。
    let threshold = best * 0.85;
    for lag in (min_lag + 1)..upper {
        if corr[lag] >= threshold && corr[lag] >= corr[lag - 1] && corr[lag] >= corr[lag + 1] {
            return Some(sr as f32 / lag as f32);
        }
    }
    Some(sr as f32 / min_lag as f32)
}

/// 逐帧估计一段录音的基频（Hz），丢弃清音/静音帧。
///
/// 与 [`estimate_f0`] 的区别：后者只看开头 0.1 秒（单音正弦测试够用），
/// 真实采样开头常是辅音/静音，所以要逐帧扫一遍再汇总。
/// 用来检测音源的录音基准音高（UTAU 里对应 `frq` 的平均频率）。
pub fn sample_f0_frames(input: &[f32], sr: u32) -> Vec<f32> {
    let sr = sr.max(8_000);
    let win = ((sr as f32 * 0.04) as usize).max(64);
    let hop = ((sr as f32 * 0.02) as usize).max(1);
    let min_lag = (sr as f32 / MAX_F0).max(2.0) as usize;
    let max_lag = (sr as f32 / MIN_F0) as usize;
    let mut frames: Vec<f32> = Vec::new();
    if input.len() < win {
        return frames;
    }
    let mut start = 0usize;
    while start + win <= input.len() && frames.len() < 128 {
        if let Some(f) = estimate_f0_in(&input[start..start + win], sr, min_lag, max_lag) {
            if f.is_finite() && f > 0.0 {
                frames.push(f);
            }
        }
        start += hop;
    }
    frames
}

/// 公开的基频估计，供测试与调试使用（取整段的自相关峰值）。
pub fn estimate_f0(input: &[f32], sr: u32) -> Option<f32> {
    let min_lag = (sr as f32 / MAX_F0).max(2.0) as usize;
    let max_lag = (sr as f32 / MIN_F0) as usize;
    // 用最长 0.1s 的窗口，避免长信号计算过慢
    let n = input.len().min((sr as f32 * 0.1) as usize);
    estimate_f0_in(&input[..n], sr, min_lag, max_lag)
}

/// 颤音参数（由 UST `VBR=length,period,depth,in,out,shift,drift` 映射而来）。
///
/// 单位按 UTAU 约定：`length` 是音符长度的百分比（从末尾往前算），
/// `in`/`out` 是「颤音长度」的百分比，`period` 是毫秒，`depth` 是音分。
#[derive(Debug, Clone, Copy)]
pub struct VibratoParams {
    /// 颤动周期（毫秒）
    pub period_ms: f32,
    /// 深度（音分）
    pub depth_cents: f32,
    /// 颤音占音符长度的百分比（0~100），从音符末尾往前算
    pub length_pct: f32,
    /// 淡入占颤音长度的百分比（0~100）
    pub fade_in_pct: f32,
    /// 淡出占颤音长度的百分比（0~100）
    pub fade_out_pct: f32,
    /// 起始相位（0..1）
    pub phase: f32,
    /// 整体上下漂移（音分，由 `depth * drift / 100` 换算）
    pub drift_cents: f32,
}

/// 对已渲染的音频施加颤音：按调制后的速率重采样，输出长度不变。
///
/// 时间轴按 UTAU 语义归一化到音符长度：
/// * 颤音只占末尾 `length`% 的音符长度（`length = 0` 即无颤音）；
/// * 淡入/淡出按「颤音长度」的百分比计算；
/// * 相位 `phase` 是周期长度的百分比。
pub fn apply_vibrato(input: &[f32], sr: u32, p: &VibratoParams) -> Vec<f32> {
    let n = input.len();
    if n == 0 || p.depth_cents <= 0.0 || p.period_ms <= 0.0 {
        return input.to_vec();
    }
    let sr = sr.max(8_000) as f64;
    let n_f = n as f64;
    let dur_ms = (n_f / sr * 1000.0).max(1e-6);
    let length = (p.length_pct.clamp(0.0, 100.0) / 100.0) as f64;
    if length <= 0.0 {
        return input.to_vec();
    }
    let n_start = 1.0 - length;
    let n_in = length * (p.fade_in_pct.clamp(0.0, 100.0) / 100.0) as f64;
    let n_out = length * (p.fade_out_pct.clamp(0.0, 100.0) / 100.0) as f64;
    let n_in_pos = n_start + n_in;
    let n_out_pos = 1.0 - n_out;
    let n_period = (p.period_ms as f64 / dur_ms).max(1e-9);
    let shift = p.phase as f64;

    let mut out = Vec::with_capacity(n);
    let mut pos = 0.0f64;
    for i in 0..n {
        let n_pos = i as f64 / n_f;
        let mut cents = 0.0f64;
        if n_pos >= n_start {
            let t = (n_pos - n_start) / n_period + shift;
            let mut y = (std::f64::consts::TAU * t).sin() * p.depth_cents as f64
                + p.drift_cents as f64;
            if n_in > 0.0 && n_pos < n_in_pos {
                y *= (n_pos - n_start) / n_in;
            } else if n_out > 0.0 && n_pos > n_out_pos {
                y *= (1.0 - n_pos) / n_out;
            }
            cents = y;
        }
        let rate = 2f64.powf(cents / 1200.0);
        out.push(sample_at(input, pos.min((n - 1) as f64)));
        pos += rate;
    }
    out
}

/// 首尾各 `fade` 个采样做汉宁淡入淡出（用于呼吸等短片段）。
pub fn apply_edge_fade(buf: &mut [f32], fade: usize) {
    let fade = fade.min(buf.len() / 2);
    if fade == 0 {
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

/// 两段音频在重叠区做等功率汉宁交叉淡化。
///
/// 输出长度 = `a.len() + b.len() - fade`；`fade = 0` 时直接拼接。
pub fn crossfade(a: &[f32], b: &[f32], fade: usize) -> Vec<f32> {
    let fade = fade.min(a.len()).min(b.len());
    let mut out = Vec::with_capacity(a.len() + b.len() - fade);
    out.extend_from_slice(&a[..a.len() - fade]);

    for i in 0..fade {
        // 汉宁斜坡：0 → 1，等功率版本用 sqrt 更接近人耳，这里用线性保证不削顶。
        let w = 0.5 - 0.5 * (std::f32::consts::PI * (i as f32) / fade as f32).cos();
        let s = a[a.len() - fade + i] * (1.0 - w) + b[i] * w;
        out.push(s);
    }

    out.extend_from_slice(&b[fade..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, sr: u32, seconds: f32) -> Vec<f32> {
        let n = (sr as f32 * seconds) as usize;
        (0..n)
            .map(|i| (std::f32::consts::TAU * freq * i as f32 / sr as f32).sin())
            .collect()
    }

    /// 高音区（升调 5~8 倍）的混叠：输入 8kHz 正弦按 5 倍快读，输出应是 40kHz，
    /// 超过 24kHz 会折叠回 8kHz 的假音。抽头数固定 16 时滤波器压不住（-39dB），
    /// 高音区听起来发毛/失真；抽头随 rate 放大后应压到 -70dB 以下。
    #[test]
    fn sinc_suppresses_aliasing_when_shifting_far_up() {
        let sr = 48_000;
        // 8kHz 按 5 倍快读会变成 40kHz，超过 Nyquist 折叠回 8kHz 的假音。
        // 抗混叠截止应为 0.5/rate（旧代码写成 1/rate，高了一倍，高音区发毛）。
        let input = sine(8_000.0, sr, 0.2);
        for ratio in [5.0f32, 8.0] {
            let out = resample_sinc(&input, ratio);
            let skip = 64.min(out.len() / 4);
            let body = &out[skip..out.len() - skip];
            let rms = (body.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / body.len() as f64).sqrt();
            assert!(rms < 0.05, "ratio={ratio} 混叠残留 rms={rms:.3}（输入幅度 1.0）");
        }
        // 截止以下的成分要保留：1kHz 按 5 倍 → 5kHz
        let low = sine(1_000.0, sr, 0.2);
        let out = resample_sinc(&low, 5.0);
        let skip = 64.min(out.len() / 4);
        let body = &out[skip..out.len() - skip];
        let rms = (body.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / body.len() as f64).sqrt();
        assert!(rms > 0.6, "截止以下不该被削掉 rms={rms:.3}");
    }

    /// 高倍率拉伸的时间映射：每帧的相似度对齐会把落点挪到最近的基音周期上，
    /// 按 prev_in 累加会让拉伸比越走越偏，ratio=4 时尾部整段空掉（高音区掉音）。

    #[test]
    fn formant_shift_moves_spectral_centroid() {
        // 200Hz 谐波，包络峰在 1000Hz 附近
        let sr = 48_000u32;
        let n = 24_000usize;
        let mut input = vec![0.0f32; n];
        for h in 1..=40 {
            let f = 200.0 * h as f32;
            let amp = (-((f - 1000.0) / 400.0).powi(2)).exp();
            for (i, s) in input.iter_mut().enumerate() {
                *s += amp * (std::f32::consts::TAU * f * i as f32 / sr as f32).sin();
            }
        }
        let centroid = |x: &[f32]| -> f32 {
            // 用 Goertzel 粗扫 200..4000Hz 的能量重心
            let mut num = 0.0f32;
            let mut den = 0.0f32;
            for f in (200..=4000).step_by(100) {
                let mut acc = 0.0f32;
                for (i, v) in x.iter().enumerate() {
                    acc += v * (std::f32::consts::TAU * f as f32 * i as f32 / sr as f32).sin();
                }
                let e = acc * acc / x.len() as f32;
                num += e * f as f32;
                den += e;
            }
            num / den.max(1e-9)
        };
        let before = centroid(&input);
        let shifted = formant_shift(&input, sr, 0.8);
        let after = centroid(&shifted);
        assert!(
            after < before - 50.0,
            "共振峰应下移: before={before} after={after}"
        );
        // 音高（基频）不变：200Hz 分量仍应存在
        let mut f0 = 0.0f32;
        for (i, v) in shifted.iter().enumerate() {
            f0 += v * (std::f32::consts::TAU * 200.0 * i as f32 / sr as f32).sin();
        }
        assert!(f0.abs() > 1.0, "基频分量不应消失");
    }

    #[test]
    fn wsola_time_stretch_keeps_ratio_and_tail_at_high_stretch() {
        let sr = 48_000;
        let input = sine(300.0, sr, 0.5);
        for ratio in [2.0f32, 4.0, 6.0] {
            let out = wsola_time_stretch(&input, ratio, sr);
            assert_eq!(out.len(), (input.len() as f64 * ratio as f64).round() as usize);
            let tail = &out[out.len() * 9 / 10..];
            let rms = (tail.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / tail.len() as f64).sqrt();
            assert!(rms > 0.5, "ratio={ratio} 尾部 rms={rms:.3}（应为 0.707，掉音了）");
            let body = &out[4000..out.len() - 4000];
            let rms_body = (body.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / body.len() as f64).sqrt();
            assert!(rms_body > 0.6 && rms_body < 0.8, "ratio={ratio} 主体 rms={rms_body:.3}");
        }
    }

    #[test]
    fn identity_is_exact() {
        let input = sine(220.0, 48_000, 0.2);
        let out = psola(&input, ResampleParams::default());
        assert_eq!(out, input);
    }

    #[test]
    fn pitch_up_octave_doubles_frequency() {
        let sr = 48_000;
        let input = sine(220.0, sr, 0.5);
        let out = psola(
            &input,
            ResampleParams {
                pitch_ratio: 2.0,
                time_ratio: 1.0,
                sample_rate: sr,
            },
        );
        assert!((out.len() as i64 - input.len() as i64).abs() <= 2);
        let f0 = estimate_f0(&out[2_000..], sr).expect("voiced");
        assert!((f0 - 440.0).abs() < 25.0, "f0 = {f0}");
    }

    #[test]
    fn time_stretch_keeps_pitch() {
        let sr = 48_000;
        let input = sine(220.0, sr, 0.3);
        let out = psola(
            &input,
            ResampleParams {
                pitch_ratio: 1.0,
                time_ratio: 2.0,
                sample_rate: sr,
            },
        );
        assert!((out.len() as f64 - input.len() as f64 * 2.0).abs() <= 2.0);
        let f0 = estimate_f0(&out[2_000..], sr).expect("voiced");
        assert!((f0 - 220.0).abs() < 15.0, "f0 = {f0}");
    }

    #[test]
    fn output_is_finite_and_bounded() {
        let sr = 48_000;
        let input = sine(180.0, sr, 0.2);
        let out = psola(
            &input,
            ResampleParams {
                pitch_ratio: 1.5,
                time_ratio: 0.7,
                sample_rate: sr,
            },
        );
        assert!(out.iter().all(|s| s.is_finite()));
        let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak < 2.0, "peak = {peak}");
    }

    #[test]
    fn crossfade_removes_boundary_jump() {
        // 直流 +0.8 接 -0.8：硬拼接跳变 1.6，交叉淡化后应被摊平到极小。
        let a = vec![0.8f32; 2_000];
        let b = vec![-0.8f32; 2_000];

        let hard = [a.clone(), b.clone()].concat();
        let max_jump_hard = hard
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);

        let smooth = crossfade(&a, &b, 512);
        assert_eq!(smooth.len(), a.len() + b.len() - 512);
        let max_jump_smooth = smooth
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);

        assert!(
            max_jump_smooth < max_jump_hard * 0.05,
            "hard={max_jump_hard} smooth={max_jump_smooth}"
        );
    }

    #[test]
    fn vibrato_keeps_length_and_is_finite() {
        let sr = 48_000;
        let input = sine(220.0, sr, 0.5);
        let params = VibratoParams {
            period_ms: 200.0,
            depth_cents: 80.0,
            length_pct: 100.0,
            fade_in_pct: 25.0,
            fade_out_pct: 25.0,
            phase: 0.0,
            drift_cents: 0.0,
        };
        let out = apply_vibrato(&input, sr, &params);
        assert_eq!(out.len(), input.len());
        assert!(out.iter().all(|s| s.is_finite()));
        let diff: f32 = out.iter().zip(input.iter()).map(|(a, b)| (a - b).abs()).sum();
        assert!(diff > 1.0, "颤音没有改变波形: diff={diff}");
    }

    #[test]
    fn vibrato_length_limits_vibrato_to_tail() {
        // length=50% → 前半段完全不变，后半段才颤
        let sr = 48_000;
        let input = sine(220.0, sr, 0.5);
        let params = VibratoParams {
            period_ms: 200.0,
            depth_cents: 80.0,
            length_pct: 50.0,
            fade_in_pct: 0.0,
            fade_out_pct: 0.0,
            phase: 0.0,
            drift_cents: 0.0,
        };
        let out = apply_vibrato(&input, sr, &params);
        let half = input.len() / 2;
        let head_diff: f32 = out[..half - 10]
            .iter()
            .zip(input[..half - 10].iter())
            .map(|(a, b)| (a - b).abs())
            .sum();
        let tail_diff: f32 = out[half + 100..]
            .iter()
            .zip(input[half + 100..].iter())
            .map(|(a, b)| (a - b).abs())
            .sum();
        assert!(head_diff < 1e-3, "length=50 时前半段不该颤: {head_diff}");
        assert!(tail_diff > 1.0, "后半段应颤动: {tail_diff}");
    }

    #[test]
    fn vibrato_in_out_are_percent_of_vibrato_length() {
        // in=100% 时颤音段开头振幅为 0（渐变到满），in=0 时开头就满幅
        let sr = 48_000;
        let input = sine(220.0, sr, 0.4);
        let base = VibratoParams {
            period_ms: 200.0,
            depth_cents: 120.0,
            length_pct: 50.0,
            fade_in_pct: 0.0,
            fade_out_pct: 0.0,
            phase: 0.0,
            drift_cents: 0.0,
        };
        let hard = apply_vibrato(&input, sr, &base);
        let soft = apply_vibrato(
            &input,
            sr,
            &VibratoParams { fade_in_pct: 100.0, ..base },
        );
        let start = input.len() / 2 + 2;
        let window = 200;
        let hard_diff: f32 = hard[start..start + window]
            .iter()
            .zip(input[start..start + window].iter())
            .map(|(a, b)| (a - b).abs())
            .sum();
        let soft_diff: f32 = soft[start..start + window]
            .iter()
            .zip(input[start..start + window].iter())
            .map(|(a, b)| (a - b).abs())
            .sum();
        assert!(hard_diff > soft_diff * 2.0, "in=100% 应在颤音起点渐入: hard={hard_diff} soft={soft_diff}");
    }

    #[test]
    fn vibrato_length_zero_is_identity() {
        let input = sine(220.0, 48_000, 0.2);
        let params = VibratoParams {
            period_ms: 200.0,
            depth_cents: 80.0,
            length_pct: 0.0,
            fade_in_pct: 50.0,
            fade_out_pct: 50.0,
            phase: 0.0,
            drift_cents: 0.0,
        };
        assert_eq!(apply_vibrato(&input, 48_000, &params), input);
    }

    #[test]
    fn vibrato_zero_depth_is_identity() {
        let input = sine(220.0, 48_000, 0.2);
        let out = apply_vibrato(
            &input,
            48_000,
            &VibratoParams {
                period_ms: 200.0,
                depth_cents: 0.0,
                length_pct: 100.0,
                fade_in_pct: 0.0,
                fade_out_pct: 0.0,
                phase: 0.0,
                drift_cents: 0.0,
            },
        );
        assert_eq!(out, input);
    }

    #[test]
    fn crossfade_zero_fade_is_concat() {
        let a = vec![1.0, 2.0];
        let b = vec![3.0, 4.0];
        assert_eq!(crossfade(&a, &b, 0), vec![1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn sinc_shift_keeps_pitch_and_length() {
        let sr = 48_000u32;
        let tone: Vec<f32> = (0..sr / 2)
            .map(|i| (std::f32::consts::TAU * 220.0 * i as f32 / sr as f32).sin())
            .collect();
        let up = resample_sinc(&tone, 2.0);
        assert!((up.len() as i64 - (sr / 4) as i64).abs() <= 1, "len {}", up.len());
        let f0 = estimate_f0(&up[2_000..8_000], sr).expect("voiced");
        assert!((f0 - 440.0).abs() < 6.0, "f0 = {f0}");
    }

    #[test]
    fn stretch_keeps_level_uniform() {
        let sr = 48_000u32;
        let tone: Vec<f32> = (0..sr)
            .map(|i| (std::f32::consts::TAU * 220.0 * i as f32 / sr as f32).sin())
            .collect();

        for ratio in [0.5f32, 2.0f32] {
            let out = wsola_time_stretch(&tone, ratio, sr);
            // 每 50ms 窗口 RMS，起伏应有限（没有明显的颗粒起伏）
            let win = (sr / 20) as usize;
            let rms: Vec<f32> = out
                .chunks(win)
                .map(|c| (c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32).sqrt())
                .collect();
            let mid = &rms[1..rms.len() - 1];
            let max = mid.iter().cloned().fold(0.0f32, f32::max);
            let min = mid.iter().cloned().fold(f32::MAX, f32::min);
            assert!(min > 0.1, "ratio {ratio}: 音量塌陷 {min}");
            assert!(max / min < 1.6, "ratio {ratio}: 颗粒起伏过大 max={max} min={min}");
        }
    }
}
