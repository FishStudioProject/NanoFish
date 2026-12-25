use nanofish::dsp;
fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "wav").unwrap_or(false)).collect();
    files.sort();
    let mut buckets = std::collections::BTreeMap::<i32, usize>::new();
    let mut high = Vec::new();
    for p in &files {
        if let Ok(w) = nanofish::wav::Wav::load(p) {
            let frames = dsp::sample_f0_frames(&w.samples, w.sample_rate);
            if frames.is_empty() { continue; }
            let mut s = frames.clone(); s.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let med = s[s.len() / 2];
            let midi = (69.0 + 12.0 * (med / 440.0).log2()).round() as i32;
            *buckets.entry(midi).or_insert(0) += 1;
            if midi >= 72 { high.push((p.file_name().unwrap().to_string_lossy().to_string(), midi)); }
        }
    }
    println!("{:?}", buckets);
    println!("high samples: {:?}", &high[..high.len().min(10)]);
}
