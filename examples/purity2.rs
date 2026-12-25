use nanofish::dsp::{self, ResampleParams};

fn residual(input: &[f32], sr: u32, freq: f64) -> f64 {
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
    let f0 = 300.0f32;
    let n = (sr as f32 * 0.5) as usize;
    let input: Vec<f32> = (0..n).map(|i| (std::f32::consts::TAU * f0 * i as f32 / sr as f32).sin()).collect();
    for ratio in [1.2f32, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 8.0] {
        let out = dsp::psola(&input, ResampleParams { pitch_ratio: ratio, time_ratio: 1.0, sample_rate: sr });
        let skip = 3000.min(out.len() / 4);
        let body = &out[skip..out.len() - skip];
        let psola_db = residual(body, sr, (f0 * ratio) as f64);
        let rs = dsp::resample_sinc(&input, ratio);
        let skip2 = 3000.min(rs.len() / 4);
        let body2 = &rs[skip2..rs.len() - skip2];
        let rs_db = residual(body2, sr, (f0 * ratio) as f64);
        println!("ratio={ratio} psola残差={psola_db:.1}dB  仅sinc残差={rs_db:.1}dB");
    }
}
