use nanofish::dsp;
fn main() {
    for dir in ["/tmp/teto2/bank/cv", "/tmp/teto2/bank/vcv"] {
        println!("== {dir}");
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok())
            .map(|e| e.path()).filter(|p| p.extension().map(|x| x == "wav").unwrap_or(false)).collect();
        files.sort();
        for p in files.iter().take(6) {
            if let Ok(w) = nanofish::wav::Wav::load(p) {
                let frames = dsp::sample_f0_frames(&w.samples, w.sample_rate);
                let mut sorted = frames.clone(); sorted.sort_by(|a,b| a.partial_cmp(b).unwrap());
                let med = if sorted.is_empty() { 0.0 } else { sorted[sorted.len()/2] };
                println!("  {} frames={} median={:.1}Hz", p.file_name().unwrap().to_string_lossy(), frames.len(), med);
            }
        }
    }
}
