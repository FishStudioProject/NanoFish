use nanofish::render::{render_with_voicebank, RenderOptions};
use nanofish::oto::OtoBank;
use nanofish::ust::UstProject;
use nanofish::voicebank::Voicebank;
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
    let sr = 48000f64;
    let bpm = 183.0f64;
    for n in p.notes.iter().filter(|n| n.note_num >= 84) {
        let a = (n.start_tick as f64 * 60.0 / bpm / 480.0 * sr) as usize;
        let len = (n.length_ticks as f64 * 60.0 / bpm / 480.0 * sr) as usize;
        let pre = 0.26 * sr;
        let w0 = a.saturating_sub(pre as usize);
        let rms = |x: usize, y: usize| {
            let y = y.min(out.samples.len());
            if y <= x { return 0.0; }
            (out.samples[x..y].iter().map(|v| v * v).sum::<f32>() / (y - x) as f32).sqrt()
        };
        println!("#{} num={} lyric={} len={}ms rms_at_start={:.3} rms_prev260={:.3} rms_note={:.3}",
            n.index, n.note_num, n.lyric, len * 1000 / 48000,
            rms(a, (a + 2000).min(out.samples.len())),
            rms(w0, a), rms(a, (a + len).min(out.samples.len())));
    }
}
