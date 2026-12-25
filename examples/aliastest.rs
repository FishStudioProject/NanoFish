use nanofish::dsp;
fn main() {
    let sr = 48000.0f64;
    let input: Vec<f32> = (0..9600).map(|i| (std::f64::consts::TAU * 8000.0 * i as f64 / sr).sin() as f32).collect();
    for ratio in [5.0f32, 8.0] {
        let out = dsp::resample_sinc(&input, ratio);
        let peak = out.iter().fold(0f32, |m, x| m.max(x.abs()));
        let rms = (out.iter().map(|x| (x * x) as f64).sum::<f64>() / out.len() as f64).sqrt();
        println!("ratio={ratio} len={} peak={peak:.4} rms={rms:.4}", out.len());
        // 8kHz 分量
        let mut alias = 0.0f64;
        for (i, x) in out.iter().enumerate() {
            let t = i as f64 / sr;
            alias += (*x as f64 * (std::f64::consts::TAU * 8000.0 * t).sin()).powi(2);
        }
        println!("   8kHz amp ~ {:.4}", (alias * 2.0 / out.len() as f64).sqrt());
    }
}
