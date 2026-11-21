//! 歌词解析与批量设置。
//!
//! 支持按空白 / 常见分隔符切分，再依次填进非休止音符；多余音符保留原歌词。

/// 把一段歌词文本切成音节。
///
/// * 以空白、逗号、句点、斜杠、竖线分隔；
/// * 去掉包裹的引号与首尾空白；
/// * 空文本返回空列表。
pub fn split(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || matches!(c, ',' | '，' | '。' | '.' | '/' | '|' | '、'))
        .map(|s| s.trim().trim_matches('"').trim_matches('\''))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// 把音节依次写到音符上（跳过休止符），返回实际写入的条数。
pub fn assign(notes: &mut [crate::ust::UstNote], syllables: &[String]) -> usize {
    let mut written = 0;
    for note in notes.iter_mut().filter(|n| !n.is_rest()) {
        if written >= syllables.len() {
            break;
        }
        note.lyric = syllables[written].clone();
        written += 1;
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ust::UstProject;

    #[test]
    fn splits_mixed_separators() {
        assert_eq!(split("ka ki, ku。ke/ko|ha"), vec!["ka", "ki", "ku", "ke", "ko", "ha"]);
        assert_eq!(split("  あ　い  "), vec!["あ", "い"]);
        assert_eq!(split("\"ka\" 'ki'"), vec!["ka", "ki"]);
        assert!(split("   ").is_empty());
    }

    #[test]
    fn assigns_skipping_rests() {
        let mut p = UstProject::parse(
            "[#0000]\nLength=480\nLyric=ka\nNoteNum=60\n[#0001]\nLength=480\nLyric=R\nNoteNum=60\n[#0002]\nLength=480\nLyric=ki\nNoteNum=62\n",
        )
        .unwrap();
        let words = split("na ni nu");
        assert_eq!(assign(&mut p.notes, &words), 2);
        assert_eq!(p.notes[0].lyric, "na");
        assert!(p.notes[1].is_rest());
        assert_eq!(p.notes[2].lyric, "ni");
    }
}
