use nanofish::render::{render_with_voicebank, RenderOptions};
use nanofish::oto::OtoBank;
use nanofish::ust::UstProject;
use nanofish::voicebank::Voicebank;
use std::path::Path;

fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let bank = OtoBank::load(Path::new(&dir).join("oto.ini")).unwrap();
    let vb = Voicebank::open(&dir).unwrap();
    for note in [60, 84, 90, 96] {
        let text = format!("[#SETTING]\nTempo=120\n[#0000]\nLength=480\nLyric=う\nNoteNum={note}\n[#0001]\nLength=480\nLyric=あ\nNoteNum={note}\n");
        let p = UstProject::parse(&text).unwrap();
        let out = render_with_voicebank(&p, &bank, &vb, &RenderOptions::default(), |name| {
            nanofish::wav::Wav::load(Path::new(&dir).join(name)).ok().map(|w| (w.samples, w.sample_rate))
        });
        // 统计每个 50ms 窗口的 RMS，找最长静音
        let sr = 48000usize;
        let win = sr / 20;
        let mut longest = 0usize;
        let mut run = 0usize;
        for chunk in out.samples.chunks(win) {
            let r: f32 = (chunk.iter().map(|x| x * x).sum::<f32>() / chunk.len() as f32).sqrt();
            if r < 0.005 { run += 1; longest = longest.max(run); } else { run = 0; }
        }
        println!("note={note} len={} longest_silence={}ms warns={}", out.samples.len(), longest * 50, out.warnings.len());
    }
}
