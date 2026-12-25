use nanofish::render::{render_from_dir_with_voicebank, RenderOptions};
use nanofish::oto::OtoBank;
use nanofish::ust::UstProject;
use nanofish::voicebank::Voicebank;
use nanofish::wav::Wav;
use std::path::Path;

fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let ust = std::env::args().nth(2).unwrap();
    let bank = OtoBank::load(Path::new(&dir).join("oto.ini")).unwrap();
    let vb = Voicebank::open(&dir).unwrap();
    let p = UstProject::load(&ust).unwrap();
    let out = render_from_dir_with_voicebank(&p, &bank, &vb, &dir, &RenderOptions::default());
    let sr = 48_000u32;
    // 每个音符的边界处 RMS（边界前后各 10ms）与音符中段对比
    let bpm = 183.0f64;
    let mut dips = 0;
    let mut checked = 0;
    for n in p.notes.iter().take(200) {
        if n.is_rest() { continue; }
        let end = (n.end_tick() as f64 * 60.0 / bpm / 480.0 * sr as f64) as usize;
        if end + 2400 >= out.samples.len() { continue; }
        let rms = |a: usize, b: usize| -> f32 {
            let s = &out.samples[a..b];
            (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt()
        };
        let at_edge = rms(end.saturating_sub(480), end + 480);
        let inside = rms(end.saturating_sub(4800), end.saturating_sub(3840));
        checked += 1;
        if inside > 0.02 && at_edge < inside * 0.4 { dips += 1; }
    }
    println!("checked={checked} dips_at_note_boundary={dips}");
    let w = Wav { samples: out.samples.clone(), sample_rate: sr };
    w.save("/tmp/main-render.wav").unwrap();
    println!("wrote /tmp/main-render.wav");
}
