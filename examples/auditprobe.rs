use nanofish::dsp;
fn main() {
    // 1) resample_linear 降采样混叠：96k 输入 30kHz 正弦 → 降到 48k（ratio 2）
    let sr = 96_000u32;
    let n = 96_000;
    let input: Vec<f32> = (0..n).map(|i| (std::f32::consts::TAU * 30_000.0 * i as f32 / sr as f32).sin()).collect();
    let out = dsp::resample_linear(&input, 2.0);
    // 48k 下 30kHz 折叠到 18kHz
    let sr2 = 48_000.0f64;
    let mut e18 = 0.0f64; let mut e = 0.0f64;
    for (i, x) in out.iter().enumerate() {
        let t = i as f64 / sr2;
        let a = (std::f64::consts::TAU * 18_000.0 * t).sin();
        let b = (std::f64::consts::TAU * 18_000.0 * t).cos();
        e18 += (*x as f64 * a).powi(2) + (*x as f64 * b).powi(2);
        e += (*x as f64).powi(2);
    }
    let rms = (out.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / out.len() as f64).sqrt();
    println!("linear 降采样：rms={rms:.3} 混叠占比 = {:.1} dB", 10.0 * (e18 * 2.0 / e.max(1e-12)).log10());
    // 对比 sinc 版本
    let out2 = dsp::resample_sinc(&input, 2.0);
    let mut e18 = 0.0f64; let mut e = 0.0f64;
    for (i, x) in out2.iter().enumerate() {
        let t = i as f64 / sr2;
        let a = (std::f64::consts::TAU * 18_000.0 * t).sin();
        let b = (std::f64::consts::TAU * 18_000.0 * t).cos();
        e18 += (*x as f64 * a).powi(2) + (*x as f64 * b).powi(2);
        e += (*x as f64).powi(2);
    }
    let rms = (out2.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / out2.len() as f64).sqrt();
    println!("sinc   降采样：rms={rms:.3} 混叠占比 = {:.1} dB", 10.0 * (e18 * 2.0 / e.max(1e-12)).log10());
}
