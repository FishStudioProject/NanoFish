use nanofish::oto::OtoBank;
use nanofish::render::{render_from_dir_with_voicebank, RenderOptions};
use nanofish::ust::UstProject;
use nanofish::voicebank::Voicebank;
use std::path::Path;

fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let ust = std::env::args().nth(2).unwrap();
    let bank = OtoBank::load(Path::new(&dir).join("oto.ini")).unwrap();
    let vb = Voicebank::open(&dir).unwrap();
    let p = UstProject::load(&ust).unwrap();
    let out = render_from_dir_with_voicebank(&p, &bank, &vb, &dir, &RenderOptions::default());
    let rms = (out.samples.iter().map(|x| x * x).sum::<f32>() / out.samples.len().max(1) as f32).sqrt();
    let peak = out.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    println!(
        "notes={} rendered={} skipped={} warn={} dur={:.1}s peak={:.3} rms={:.3} kind={:?}",
        p.notes.len(), out.rendered_notes, out.skipped_notes, out.warnings.len(),
        out.duration_seconds, peak, rms, vb.kind
    );
    for w in out.warnings.iter().take(6) { println!("  ! {w}"); }
}
