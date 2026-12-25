use nanofish::dsp::{self, ResampleParams};

fn purity(input: &[f32], sr: u32, freq: f64) -> f64 {
    // 去掉期望正弦后残差 / 总能量
    let (mut a, mut b, mut e) = (0.0f64, 0.0f64, 0.0f64);
    for (i, x) in input.iter().enumerate() {
        let t = i as f64 / sr as f64;
        a += *x as f64 * (std::f64::consts::TAU * freq * t).sin();
        b += *x as f64 * (std::f64::consts::TAU * freq * t).cos();
        e += (*x as f64).powi(2);
    }
    let n = input.len() as f64;
    let amp = 2.0 * (a * a + b * b).sqrt() / n;
    let res = (e - n * amp * amp / 2.0).max(0.0);
    10.0 * (res / e).log10()
}

fn main() {
    let sr = 48_000u32;
    for ratio in [1.5f32, 2.0, 3.0, 5.0, 8.0] {
        let f0 = 300.0f32;
        let n = (sr as f32 * 0.5) as usize;
        let input: Vec<f32> = (0..n)
            .map(|i| (std::f32::consts::TAU * f0 * i as f32 / sr as f32).sin())
            .collect();
        let out = dsp::psola(&input, ResampleParams { pitch_ratio: ratio, time_ratio: 1.0, sample_rate: sr });
        let skip = 2000.min(out.len() / 4);
        let body = &out[skip..out.len() - skip];
        let db = purity(body, sr, (f0 * ratio) as f64);
        println!("ratio={ratio} 目标={:.0}Hz 残差={db:.1}dB", f0 * ratio);
    }
}
