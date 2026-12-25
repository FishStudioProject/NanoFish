use nanofish::voicebank::{Voicebank, vowel_of};
fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let ust = std::env::args().nth(2).unwrap();
    let vb = Voicebank::open(&dir).unwrap();
    let p = nanofish::ust::UstProject::load(&ust).unwrap();
    let mut prev: Option<String> = None;
    let mut fails = 0;
    let mut total = 0;
    let mut fail_notes = Vec::new();
    for n in &p.notes {
        if n.is_rest() { prev = None; continue; }
        let lyric = n.lyric.trim().to_string();
        total += 1;
        let r = vb.resolve(prev.as_deref(), &lyric);
        if r.is_none() {
            fails += 1;
            if fail_notes.len() < 20 { fail_notes.push((n.note_num, lyric.clone(), prev.clone(), vowel_of(&lyric))); }
        }
        prev = Some(lyric);
    }
    println!("total={total} fails={fails}");
    for f in &fail_notes { println!("  {:?}", f); }
}
