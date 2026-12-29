use nanofish::oto::OtoBank;
use nanofish::ust::UstProject;
use nanofish::voicebank::Voicebank;
use std::path::Path;

fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let ust = std::env::args().nth(2).unwrap();
    let vb = Voicebank::open(&dir).unwrap();
    let p = UstProject::load(&ust).unwrap();
    let mut prev: Option<String> = None;
    for n in p.notes.iter().take(8) {
        if n.is_rest() { prev = None; continue; }
        let alias = vb.resolve_pitched(prev.as_deref(), n.lyric.trim(), n.note_num);
        let prefix = vb.prefix_for(n.note_num).map(|(a,b)| format!("{a}|{b}"));
        let has_wav = alias.as_deref().map(|a| vb.find(a).map(|e| Path::new(&dir).join(&e.wav).exists())).unwrap_or(None);
        println!("lyric={} num={} prefix={:?} alias={:?} wav={:?}", n.lyric, n.note_num, prefix, alias, has_wav);
        prev = Some(n.lyric.trim().to_string());
    }
    let _ = OtoBank::load(Path::new(&dir).join("oto.ini"));
}
