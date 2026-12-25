use nanofish::render::{render_with_voicebank, RenderOptions};
use nanofish::oto::OtoBank;
use nanofish::ust::UstProject;
use nanofish::voicebank::Voicebank;
use nanofish::dsp;
use std::path::Path;

fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let ust = std::env::args().nth(2).unwrap();
    let bank = OtoBank::load(Path::new(&dir).join("oto.ini")).unwrap();
    let vb = Voicebank::open(&dir).unwrap();
    let p = UstProject::load(&ust).unwrap();
    let out = render_with_voicebank(&p, &bank, &vb, &RenderOptions::default(), |name| {
        nanofish::wav::Wav::load(Path::new(&dir).join(name)).ok().map(|w| (w.samples, w.sample_rate))
    });
    println!("notes={} rendered={} skipped={} warns={}", p.notes.len(), out.rendered_notes, out.skipped_notes, out.warnings.len());
    let sr = 48000usize;
    let mut by_band = [(0usize, 0usize); 3]; // low/mid/high note counts with sound
    for n in &p.notes {
        if n.is_rest() { continue; }
        let a = (n.start_tick as f64 * 60.0 / 183.0 / 480.0 * sr as f64) as usize;
        let b = a + 3000;
        if b > out.samples.len() { continue; }
        let rms = (out.samples[a..b].iter().map(|x| x * x).sum::<f32>() / 3000.0).sqrt();
        let idx = if n.note_num < 60 { 0 } else if n.note_num < 84 { 1 } else { 2 };
        by_band[idx].0 += 1;
        if rms > 0.005 { by_band[idx].1 += 1; }
    }
    println!("low(<60) {}/{}  mid(60-83) {}/{}  high(>=84) {}/{}", by_band[0].1, by_band[0].0, by_band[1].1, by_band[1].0, by_band[2].1, by_band[2].0);
    // 高音区逐音检查
    let mut shown = 0;
    for n in p.notes.iter().filter(|n| !n.is_rest() && n.note_num >= 84) {
        let a = (n.start_tick as f64 * 60.0 / 183.0 / 480.0 * sr as f64) as usize;
        if a + 6000 > out.samples.len() { continue; }
        let seg = &out.samples[a + 1000..a + 5000];
        let rms = (seg.iter().map(|x| x * x).sum::<f32>() / seg.len() as f32).sqrt();
        let f0 = dsp::estimate_f0(seg, sr as u32).unwrap_or(0.0);
        println!("  note#{} num={} rms={rms:.3} f0={f0:.1}", n.index, n.note_num);
        shown += 1;
        if shown > 8 { break; }
    }
}
