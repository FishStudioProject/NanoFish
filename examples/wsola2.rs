use nanofish::dsp;
fn main() {
    let sr = 48_000u32;
    let f0 = 300.0f32;
    let n = (sr as f32 * 0.5) as usize;
    let input: Vec<f32> = (0..n).map(|i| (std::f32::consts::TAU * f0 * i as f32 / sr as f32).sin()).collect();
    for ratio in [2.0f32, 2.5, 4.0] {
        let out = dsp::wsola_time_stretch(&input, ratio, sr);
        let skip = 4000.min(out.len() / 4);
        let tail = 9000.min(out.len() / 3);
        let body = &out[skip..out.len() - tail];
        // 残差（相对 300Hz 正弦）
        let (mut a, mut b, mut e) = (0.0f64, 0.0f64, 0.0f64);
        for (i, x) in body.iter().enumerate() {
            let t = i as f64 / sr as f64;
            a += *x as f64 * (std::f64::consts::TAU * 300.0 * t).sin();
            b += *x as f64 * (std::f64::consts::TAU * 300.0 * t).cos();
            e += (*x as f64).powi(2);
        }
        let nn = body.len() as f64;
        let amp = 2.0 * (a * a + b * b).sqrt() / nn;
        let res = (e - nn * amp * amp / 2.0).max(0.0);
        println!("ratio={ratio} len={} 残差={:.1}dB 幅度={amp:.3}", out.len(), 10.0 * (res / e).log10());
    }
}
