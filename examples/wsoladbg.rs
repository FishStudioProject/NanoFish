fn norm_corr(input: &[f32], i: usize, j: usize, n: usize) -> f64 {
    let (mut num, mut e1, mut e2) = (0.0f64, 0.0f64, 0.0f64);
    for k in 0..n {
        let a = input[i + k] as f64;
        let b = input[j + k] as f64;
        num += a * b; e1 += a * a; e2 += b * b;
    }
    let d = (e1 * e2).sqrt();
    if d < 1e-9 { 0.0 } else { num / d }
}
fn best_match(input: &[f32], target: usize, natural: usize, search: usize, sim: usize) -> usize {
    let lo = target.saturating_sub(search);
    let hi = (target + search).min(input.len().saturating_sub(sim));
    let mut best = target.min(hi).max(lo);
    let mut best_corr = norm_corr(input, natural, best, sim);
    let mut cand = lo;
    while cand <= hi {
        let corr = norm_corr(input, natural, cand, sim);
        let tie = (corr - best_corr).abs() <= 1e-4;
        if corr > best_corr + 1e-4 || (tie && cand.abs_diff(target) < best.abs_diff(target)) {
            best_corr = corr; best = cand;
        }
        cand += 1;
    }
    best
}
fn main() {
    let sr = 48_000usize;
    let f0 = 300.0f32;
    let n = sr / 2;
    let input: Vec<f32> = (0..n).map(|i| (std::f32::consts::TAU * f0 * i as f32 / sr as f32).sin()).collect();
    let ratio = 2.0f64;
    let frame = (sr as f32 * 0.03) as usize;
    let hop_out = frame / 2;
    let hop_in = ((hop_out as f64 / ratio).round() as usize).max(1);
    let search = (sr as f32 * 0.005) as usize;
    let sim = frame / 2;
    let mut prev_in = 0usize;
    for f in 0..6 {
        let target = prev_in + hop_in;
        let natural = prev_in + hop_out;
        let best = best_match(&input, target, natural, search, sim);
        println!("frame{f} prev_in={prev_in} target={target} natural={natural} best={best} adv={} corr={:.6}",
            best - prev_in, norm_corr(&input, natural, best, sim));
        prev_in = best;
    }
}
