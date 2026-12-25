use nanofish::dsp::{self, ResampleParams};
fn main() {
    let sr = 48_000u32;
    let f0 = 300.0f32;
    let n = (sr as f32 * 0.5) as usize;
    let input: Vec<f32> = (0..n).map(|i| (std::f32::consts::TAU * f0 * i as f32 / sr as f32).sin()).collect();
    for ratio in [1.5f32, 2.0, 2.5, 3.0, 4.0, 5.0] {
        let out = dsp::psola(&input, ResampleParams { pitch_ratio: ratio, time_ratio: 1.0, sample_rate: sr });
        let skip = 3000.min(out.len() / 4);
        let body = &out[skip..out.len() - skip];
        // 过零测频
        let mut zc = 0;
        for w in body.windows(2) { if (w[0] < 0.0) != (w[1] < 0.0) { zc += 1; } }
        let freq = zc as f32 / 2.0 / (body.len() as f32 / sr as f32);
        let rms = (body.iter().map(|x| x * x).sum::<f32>() / body.len() as f32).sqrt();
        println!("ratio={ratio} 期望={:.0}Hz 实测={freq:.1}Hz 期望RMS=0.707 实测={rms:.3}", f0 * ratio);
    }
}
