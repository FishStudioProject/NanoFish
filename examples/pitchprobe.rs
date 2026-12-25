use nanofish::render::{render_with_voicebank, RenderOptions};
use nanofish::oto::OtoBank;
use nanofish::ust::UstProject;
use nanofish::dsp;
use nanofish::voicebank::Voicebank;
use std::path::Path;

fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let bank = OtoBank::load(Path::new(&dir).join("oto.ini")).unwrap();
    let vb = Voicebank::open(&dir).unwrap();
    println!("kind={:?} aliases={}", vb.kind, vb.alias_count());
    for note in [60, 72, 78, 84, 88, 92, 96] {
        let text = format!("[#SETTING]\nTempo=120\n[#0000]\nLength=480\nLyric=う\nNoteNum={note}\n[#0001]\nLength=480\nLyric=あ\nNoteNum={note}\n");
        let p = UstProject::parse(&text).unwrap();
        let out = render_with_voicebank(&p, &bank, &vb, &RenderOptions::default(), |name| {
            let path = Path::new(&dir).join(name);
            nanofish::wav::Wav::load(&path).ok().map(|w| (w.samples, w.sample_rate))
        });
        let mid = out.samples.len() / 2;
        let seg = &out.samples[mid..mid + 4096.min(out.samples.len() - mid)];
        let f0 = dsp::estimate_f0(seg, 48_000).unwrap_or(0.0);
        let midi = 69.0 + 12.0 * (f0 / 440.0).log2();
        println!("note={note} f0={f0:.1} midi={midi:.2} diff={:+.2} warn={:?}", midi - note as f32, out.warnings);
    }
}
