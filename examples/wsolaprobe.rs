use nanofish::dsp;
fn main() {
    let sr = 48_000u32;
    let f0 = 300.0f32;
    let n = (sr as f32 * 0.5) as usize;
    let input: Vec<f32> = (0..n).map(|i| (std::f32::consts::TAU * f0 * i as f32 / sr as f32).sin()).collect();
    for ratio in [1.0f32, 1.2, 1.5, 2.0, 3.0] {
        let out = dsp::wsola_time_stretch(&input, ratio, sr);
        // 峰值/过零率估计频率 + 包络波动
        let skip = 4000.min(out.len() / 4);
        let body = &out[skip..out.len() - skip];
        let mut zc = 0;
        for w in body.windows(2) { if (w[0] < 0.0) != (w[1] < 0.0) { zc += 1; } }
        let freq = zc as f32 / 2.0 / (body.len() as f32 / sr as f32);
        let mut peak = 0f32;
        let mut minv = 1f32;
        for chunk in body.chunks(2400) {
            let p = chunk.iter().fold(0f32, |m, x| m.max(x.abs()));
            peak = peak.max(p);
            minv = minv.min(p);
        }
        println!("ratio={ratio} len={} freq~{freq:.0}Hz 峰值={peak:.2} 最弱段峰值={minv:.2}", out.len());
    }
}
