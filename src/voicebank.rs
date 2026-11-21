//! UTAU 音源（voicebank）直接导入与音素器。
//!
//! 音源目录约定：
//! * `oto.ini`：别名表（必需）
//! * `character.txt`：`name=` / `image=` 等元信息（可选）
//! * 若干 wav 采样
//!
//! 音素器按别名形态猜测音源类型：
//! * 存在 `- a` 这类别名 → VCV
//! * 存在 `a k` 这类别名 → CVVC
//! * 否则按 CV 处理
//!
//! `resolve` 给定"前一个音符的歌词"和"当前歌词"，返回最合适的别名。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::oto::{OtoBank, OtoEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BankKind {
    Cv,
    Vcv,
    Cvvc,
    Unknown,
}

impl BankKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BankKind::Cv => "CV",
            BankKind::Vcv => "VCV",
            BankKind::Cvvc => "CVVC",
            BankKind::Unknown => "UNKNOWN",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CharacterInfo {
    pub name: String,
    pub image: Option<String>,
    pub author: Option<String>,
    pub web: Option<String>,
}

impl Default for CharacterInfo {
    fn default() -> Self {
        Self {
            name: String::new(),
            image: None,
            author: None,
            web: None,
        }
    }
}

pub struct Voicebank {
    pub dir: PathBuf,
    pub oto_path: PathBuf,
    pub character: CharacterInfo,
    pub kind: BankKind,
    pub encoding: &'static str,
    bank: OtoBank,
}

impl Voicebank {
    pub fn open(dir: impl AsRef<Path>) -> std::io::Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        let oto_path = dir.join("oto.ini");
        if !oto_path.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{} 里没有 oto.ini", dir.display()),
            ));
        }

        let bank = OtoBank::load(&oto_path)?;
        let character = load_character(&dir.join("character.txt"));
        let kind = detect_kind(&bank);

        Ok(Self {
            dir,
            oto_path,
            character,
            kind,
            encoding: bank.encoding,
            bank,
        })
    }

    pub fn alias_count(&self) -> usize {
        self.bank.len()
    }

    pub fn find(&self, alias: &str) -> Option<&OtoEntry> {
        self.bank.find(alias)
    }

    /// 给当前音符挑别名：优先精确匹配，其次按音源类型组合。
    pub fn resolve(&self, prev_lyric: Option<&str>, lyric: &str) -> Option<String> {
        let lyric = lyric.trim();
        if lyric.is_empty() || lyric.eq_ignore_ascii_case("r") {
            return None;
        }

        let candidates = self.candidates(prev_lyric, lyric);
        candidates
            .into_iter()
            .find(|alias| self.bank.find(alias).is_some())
    }

    /// 按优先级列出候选别名（供 UI 展示"为什么选这个"）。
    pub fn candidates(&self, prev_lyric: Option<&str>, lyric: &str) -> Vec<String> {
        let lyric = lyric.trim();
        let mut out = Vec::new();
        let prev_vowel = prev_lyric.and_then(vowel_of);

        match self.kind {
            BankKind::Vcv => {
                if let Some(v) = prev_vowel.as_deref() {
                    out.push(format!("{v} {lyric}"));
                    if let Some(cur_v) = vowel_of(lyric) {
                        out.push(format!("{v} {cur_v}"));
                    }
                }
                if let Some(v) = vowel_of(lyric) {
                    out.push(format!("- {v}"));
                }
                out.push(format!("- {lyric}"));
                out.push(lyric.to_string());
            }
            BankKind::Cvvc => {
                if let Some(v) = prev_vowel.as_deref() {
                    out.push(format!("{v} {lyric}"));
                }
                out.push(format!("- {lyric}"));
                out.push(lyric.to_string());
            }
            _ => {
                out.push(lyric.to_string());
                // 少数 CV 音源把元音单独存为 "a" 之类的别名，歌词却是 "か"
                if let Some(v) = vowel_of(lyric) {
                    out.push(v);
                }
            }
        }
        out.dedup();
        out
    }
}

fn detect_kind(bank: &OtoBank) -> BankKind {
    let mut vcv = 0usize;
    let mut cvvc = 0usize;
    for e in &bank.entries {
        let a = e.alias.trim();
        if a.starts_with("- ") || a.starts_with("－") {
            vcv += 1;
        } else if a.contains(' ') && !a.starts_with('-') {
            cvvc += 1;
        }
    }
    if vcv > 0 {
        BankKind::Vcv
    } else if cvvc > 0 {
        BankKind::Cvvc
    } else if bank.len() > 0 {
        BankKind::Cv
    } else {
        BankKind::Unknown
    }
}

fn load_character(path: &Path) -> CharacterInfo {
    let mut info = CharacterInfo::default();
    let Ok(bytes) = std::fs::read(path) else {
        return info;
    };
    let decoded = crate::text::decode(&bytes);
    for line in decoded.text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim().to_string();
        match k.trim() {
            "name" => info.name = v,
            "image" => info.image = Some(v),
            "author" => info.author = Some(v),
            "web" => info.web = Some(v),
            _ => {}
        }
    }
    info
}

/// 从歌词里取元音（支持平假名与罗马音）。
pub fn vowel_of(lyric: &str) -> Option<String> {
    let s = lyric.trim();
    if s.is_empty() {
        return None;
    }

    // 罗马音：取最后一个元音字母
    if s.chars().all(|c| c.is_ascii_alphabetic()) {
        let lower = s.to_ascii_lowercase();
        return lower
            .chars()
            .rev()
            .find(|c| matches!(c, 'a' | 'i' | 'u' | 'e' | 'o'))
            .map(|c| c.to_string());
    }

    // 平假名 / 片假名：按行归并到五元音
    let first = s.chars().next()?;
    KANA_VOWEL
        .iter()
        .find(|(k, _)| k.contains(first))
        .map(|(_, v)| (*v).to_string())
}

/// 五十音 → 元音（只收常用清音/浊音/半浊音）。
const KANA_VOWEL: &[(&str, &str)] = &[
    ("あかさたなはまやらわがざだばぱぁゃ", "a"),
    ("いきしちにひみりぎじぢびぴぃ", "i"),
    ("うくすつぬふむゆるぐずづぶぷぅゅゔ", "u"),
    ("えけせてねへめれげぜでべぺぇ", "e"),
    ("おこそとのほもよろをごぞどぼぽぉょ", "o"),
    ("ん", "n"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vowels_from_kana_and_romaji() {
        assert_eq!(vowel_of("か").as_deref(), Some("a"));
        assert_eq!(vowel_of("し").as_deref(), Some("i"));
        assert_eq!(vowel_of("ふ").as_deref(), Some("u"));
        assert_eq!(vowel_of("ね").as_deref(), Some("e"));
        assert_eq!(vowel_of("よ").as_deref(), Some("o"));
        assert_eq!(vowel_of("ka").as_deref(), Some("a"));
        assert_eq!(vowel_of("shi").as_deref(), Some("i"));
        assert_eq!(vowel_of("").as_deref(), None);
    }

    #[test]
    fn detects_bank_kind() {
        let bank = OtoBank::parse("a.wav=- a,0,0,0,0,0\na.wav=a ka,0,0,0,0,0\n");
        assert_eq!(detect_kind(&bank), BankKind::Vcv);

        let bank = OtoBank::parse("a.wav=a,0,0,0,0,0\na.wav=ka,0,0,0,0,0\n");
        assert_eq!(detect_kind(&bank), BankKind::Cv);

        let bank = OtoBank::parse("a.wav=a,0,0,0,0,0\na.wav=a k,0,0,0,0,0\n");
        assert_eq!(detect_kind(&bank), BankKind::Cvvc);
    }

    #[test]
    fn resolves_vcv_alias() {
        let dir = std::env::temp_dir().join("nanofish-vb-test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("oto.ini"),
            "a.wav=- a,0,0,0,0,0\na.wav=a ka,0,0,0,0,0\na.wav=a ki,0,0,0,0,0\n",
        )
        .unwrap();
        std::fs::write(dir.join("character.txt"), "name=テスト\n").unwrap();

        let vb = Voicebank::open(&dir).unwrap();
        assert_eq!(vb.kind, BankKind::Vcv);
        assert_eq!(vb.character.name, "テスト");
        assert_eq!(vb.alias_count(), 3);
        assert_eq!(vb.resolve(None, "ka").as_deref(), Some("- a"));
        assert_eq!(vb.resolve(Some("ka"), "ki").as_deref(), Some("a ki"));
    }

    #[test]
    fn resolves_cv_alias() {
        let dir = std::env::temp_dir().join("nanofish-vb-cv");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("oto.ini"), "a.wav=a,0,0,0,0,0\na.wav=ka,0,0,0,0,0\n").unwrap();
        let vb = Voicebank::open(&dir).unwrap();
        assert_eq!(vb.kind, BankKind::Cv);
        assert_eq!(vb.resolve(None, "ka").as_deref(), Some("ka"));
        // 没有 ka 时退回元音 a
        assert_eq!(vb.resolve(None, "ga").as_deref(), Some("a"));
    }
}