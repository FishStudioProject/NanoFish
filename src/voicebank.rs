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
    /// presamp.ini 的 [REPLACE] 替换表（罗马音 → 假名等）
    pub replacements: Vec<(String, String)>,
    /// prefix.map：音名（MIDI）→ (前, 后)，按音高挑音区采样
    pub prefix_map: Vec<(i32, String, String)>,
    /// prefix.map 的 `_` 默认行
    pub prefix_default: Option<(String, String)>,
    /// presamp [PRIORITY]：这些辅音优先用 CVVC（即使音源是 VCV）
    pub presamp_priority: Vec<String>,
    /// presamp [VOWEL]：元音字母 → 假名列表
    pub presamp_vowels: Vec<(String, Vec<String>)>,
    /// presamp [CONSONANT]：辅音 → 假名列表
    pub presamp_consonants: Vec<(String, Vec<String>)>,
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
        let replacements = load_presamp_replace(&dir).unwrap_or_default();
        let (prefix_map, prefix_default) = load_prefix_map(&dir);
        let sections = load_presamp_sections(&dir);
        let section_lines = |name: &str| -> Vec<String> {
            sections
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, l)| l.clone())
                .unwrap_or_default()
        };
        let presamp_priority: Vec<String> = section_lines("PRIORITY")
            .iter()
            .flat_map(|l| l.split(',').map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect();
        let mut presamp_vowels = Vec::new();
        for line in section_lines("VOWEL") {
            let parts: Vec<&str> = line.split('=').collect();
            if parts.len() >= 3 {
                let mut list: Vec<String> = parts[2]
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                list.push(parts[1].trim().to_string());
                presamp_vowels.push((parts[0].trim().to_string(), list));
            }
        }
        let mut presamp_consonants = Vec::new();
        for line in section_lines("CONSONANT") {
            let parts: Vec<&str> = line.split('=').collect();
            if parts.len() >= 2 {
                let list: Vec<String> = parts[1]
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                presamp_consonants.push((parts[0].trim().to_string(), list));
            }
        }

        Ok(Self {
            dir,
            oto_path,
            character,
            kind,
            replacements,
            prefix_map,
            prefix_default,
            presamp_priority,
            presamp_vowels,
            presamp_consonants,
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

    /// 带音高的别名解析：先按 prefix.map 给歌词加前后缀试一次，找不到再退回原歌词。
    ///
    /// UTAU 的顺序：歌词 → prefix.map 变换 → 找别名 → 找不到再试原歌词（保证不丢音）。
    pub fn resolve_pitched(&self, prev_lyric: Option<&str>, lyric: &str, note_num: i32) -> Option<String> {
        if let Some((pre, suf)) = self.prefix_for(note_num) {
            if !pre.is_empty() || !suf.is_empty() {
                let mapped = format!("{pre}{lyric}{suf}");
                if let Some(alias) = self.resolve(prev_lyric, &mapped) {
                    return Some(alias);
                }
            }
        }
        self.resolve(prev_lyric, lyric)
    }

    /// 某个音高该用的 (前, 后) 前后缀：先精确音名，再最近音名，最后默认行。
    pub fn prefix_for(&self, note_num: i32) -> Option<(&str, &str)> {
        if self.prefix_map.is_empty() && self.prefix_default.is_none() {
            return None;
        }
        if let Some((_, pre, suf)) = self.prefix_map.iter().find(|(m, _, _)| *m == note_num) {
            return Some((pre.as_str(), suf.as_str()));
        }
        if let Some((_, pre, suf)) = self
            .prefix_map
            .iter()
            .min_by_key(|(m, _, _)| (*m - note_num).abs())
        {
            return Some((pre.as_str(), suf.as_str()));
        }
        self.prefix_default
            .as_ref()
            .map(|(pre, suf)| (pre.as_str(), suf.as_str()))
    }

    /// 元音：优先 presamp `[VOWEL]` 的自定义表，退回内置假名表。
    pub fn vowel_of_lyric(&self, lyric: &str) -> Option<String> {
        let trimmed = lyric.trim();
        for (vowel, list) in &self.presamp_vowels {
            if list.iter().any(|k| trimmed.ends_with(k.as_str())) {
                return Some(vowel.clone());
            }
        }
        vowel_of(trimmed)
    }

    /// 辅音：优先 presamp `[CONSONANT]` 的自定义表，退回内置提取。
    pub fn consonant_of_lyric(&self, lyric: &str) -> Option<String> {
        let trimmed = lyric.trim();
        for (cons, list) in &self.presamp_consonants {
            if list.iter().any(|k| k == trimmed) {
                return Some(cons.clone());
            }
        }
        consonant_of(trimmed)
    }

    /// 读 `.frq` 的平均频率（Hz）。UTAU 用周波数表存采样基准音高，比现算快也准。
    pub fn frq_base_freq(&self, wav: &str) -> Option<f32> {
        frq_base_freq(&self.dir.join(wav))
    }

    /// 按优先级列出候选别名（供 UI 展示"为什么选这个"）。
    pub fn candidates(&self, prev_lyric: Option<&str>, lyric: &str) -> Vec<String> {
        let raw = normalize_alias(lyric);
        // presamp [REPLACE]：整词精确替换（罗马音 → 假名）。这张表一直被读进
        // `replacements` 却从未参与候选生成，导致 `ji`/`tu` 这类非常规拼写全灭。
        let replaced = apply_replacements(&raw, &self.replacements);
        let raw = replaced.as_ref();
        let lyric = reading_of(raw);
        let mut out = Vec::new();
        if lyric != raw {
            // 音源若直接以汉字为别名，优先精确命中
            out.push(raw.to_string());
        }
        // 促音：先试独立的「cl / っ」别名
        if lyric.starts_with('っ') || lyric.starts_with('ッ') {
            out.push("cl".to_string());
            out.push("っ".to_string());
        }
        let prev_vowel = prev_lyric.and_then(vowel_of);
        // 依次尝试原文/假名/罗马音三种写法，覆盖 VCV、CVVC 与 CV 音源
        for form in reading_forms(lyric) {
            let cur_vowel = vowel_of(&form);
            if let Some(pv) = prev_vowel.as_deref() {
                // 前接部分有两种写法：罗马音元音（a か）与假名元音（あ か）。
                // 真实 VCV 音源两种都有，只试罗马音会让纯假名音源整首未命中。
                for prev_form in prev_forms(pv) {
                    out.push(format!("{prev_form} {form}"));
                    if let Some(cur) = cur_vowel.as_deref() {
                        out.push(format!("{prev_form} {cur}"));
                    }
                }
            }
            if let Some(cur) = cur_vowel.as_deref() {
                out.push(format!("- {cur}"));
            }
            out.push(format!("- {form}"));
            // 連続音音源常常只录了「前接元音」的 VCV 别名，没录 `- あ` 这类开头别名
            // （重音テト連続音 887 条里只有一条 `- う`）。乐句开头没有前接元音时
            // 退而用「同元音前接」的别名（`a あ`），否则整句第一音静音。
            if prev_vowel.is_none() && self.kind == BankKind::Vcv {
                if let Some(cur) = cur_vowel.as_deref() {
                    for pf in prev_forms(cur) {
                        out.push(format!("{pf} {form}"));
                    }
                }
            }
            out.push(form.clone());
            if let Some(cur) = cur_vowel {
                out.push(cur);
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
        } else if let Some((head, tail)) = a.split_once(' ') {
            // `a ka`（前接元音 + 假名/音节）= VCV；`a k`（前接元音 + 纯辅音）= CVVC。
            // 不能只看「有没有空格」：連続音音源可能一条 `- あ` 都没有（重音テト連続音
            // 887 条里只有 `- う`），那种音源会被误判成 CVVC 而拿不到 VCV 的首音回退。
            let is_vowel_head = head.len() == 1 && "aiueon".contains(head.to_ascii_lowercase().as_str());
            let tail_has_vowel = tail.chars().any(|c| matches!(c, 'a' | 'i' | 'u' | 'e' | 'o'));
            if is_vowel_head && tail_has_vowel {
                vcv += 1;
            } else if !a.starts_with('-') {
                cvvc += 1;
            }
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

/// 取歌词的"读音"：
/// * `漢字(かんじ)` / `漢字[かんじ]` / `漢字（かんじ）` / `漢字［かんじ］` → 括号内容
/// * 没有注音时返回原歌词
pub fn reading_of(lyric: &str) -> &str {
    let s = lyric.trim();
    for (open, close) in [('(', ')'), ('[', ']'), ('（', '）'), ('［', '］')] {
        if let Some(start) = s.rfind(open) {
            if s.ends_with(close) && start + open.len_utf8() < s.len() - close.len_utf8() {
                let inner = &s[start + open.len_utf8()..s.len() - close.len_utf8()];
                if !inner.trim().is_empty() {
                    return inner.trim();
                }
            }
        }
    }
    s
}

/// 应用音源自带的 presamp `[REPLACE]` 替换表（罗马音 → 假名，如 `ji,じ`）。
///
/// 整词精确匹配：表里的键是完整音节（`ra`、`ji`），不是子串。
/// 之前按子串替换并且每轮都 `to_lowercase()` 整个字符串，既会把已经换进去的
/// 假名/大小写弄坏，也会让 `ra` 误伤 `kura`、`a` 误伤所有带 a 的音节。
pub fn apply_replacements<'a>(lyric: &'a str, replacements: &[(String, String)]) -> std::borrow::Cow<'a, str> {
    let key = lyric.trim();
    for (from, to) in replacements {
        if key.eq_ignore_ascii_case(from) {
            return std::borrow::Cow::Owned(to.clone());
        }
    }
    std::borrow::Cow::Borrowed(lyric)
}

/// 罗马音 → 平假名（覆盖五十音、浊音、拗音；长音按 `-` 处理）。
const ROMAJI_KANA: &[(&str, &str)] = &[
    ("kya","きゃ"),("kyu","きゅ"),("kyo","きょ"),("gya","ぎゃ"),("gyu","ぎゅ"),("gyo","ぎょ"),
    ("sha","しゃ"),("shu","しゅ"),("sho","しょ"),("sya","しゃ"),("syu","しゅ"),("syo","しょ"),
    ("ja","じゃ"),("ju","じゅ"),("jo","じょ"),("jya","じゃ"),("jyu","じゅ"),("jyo","じょ"),
    ("cha","ちゃ"),("chu","ちゅ"),("cho","ちょ"),("cya","ちゃ"),("cyu","ちゅ"),("cyo","ちょ"),
    ("nya","にゃ"),("nyu","にゅ"),("nyo","にょ"),("hya","ひゃ"),("hyu","ひゅ"),("hyo","ひょ"),
    ("bya","びゃ"),("byu","びゅ"),("byo","びょ"),("pya","ぴゃ"),("pyu","ぴゅ"),("pyo","ぴょ"),
    ("mya","みゃ"),("myu","みゅ"),("myo","みょ"),("rya","りゃ"),("ryu","りゅ"),("ryo","りょ"),
    ("shi","し"),("chi","ち"),("tsu","つ"),("thi","てぃ"),("dhi","でぃ"),
    // ヘボン式の「ji」が抜けていて、presamp.ini の無い音源で「じ」が引けなかった
    ("ji","じ"),
    ("ka","か"),("ki","き"),("ku","く"),("ke","け"),("ko","こ"),
    ("ga","が"),("gi","ぎ"),("gu","ぐ"),("ge","げ"),("go","ご"),
    ("sa","さ"),("su","す"),("se","せ"),("so","そ"),
    ("za","ざ"),("zu","ず"),("ze","ぜ"),("zo","ぞ"),
    ("ta","た"),("te","て"),("to","と"),("da","だ"),("de","で"),("do","ど"),
    ("na","な"),("ni","に"),("nu","ぬ"),("ne","ね"),("no","の"),
    ("ha","は"),("hi","ひ"),("fu","ふ"),("he","へ"),("ho","ほ"),
    ("ba","ば"),("bi","び"),("bu","ぶ"),("be","べ"),("bo","ぼ"),
    ("pa","ぱ"),("pi","ぴ"),("pu","ぷ"),("pe","ぺ"),("po","ぽ"),
    ("ma","ま"),("mi","み"),("mu","む"),("me","め"),("mo","も"),
    ("ya","や"),("yu","ゆ"),("yo","よ"),
    ("ra","ら"),("ri","り"),("ru","る"),("re","れ"),("ro","ろ"),
    ("wa","わ"),("wo","を"),("nn","ん"),("n","ん"),
    ("a","あ"),("i","い"),("u","う"),("e","え"),("o","お"),
];

fn romaji_to_hiragana(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = text.to_ascii_lowercase();
    while !rest.is_empty() {
        if let Some(rest2) = rest.strip_prefix('-') {
            out.push('ー');
            rest = rest2.to_string();
            continue;
        }
        let mut matched = false;
        for (ro, kana) in ROMAJI_KANA {
            if rest.starts_with(ro) {
                out.push_str(kana);
                rest = rest[ro.len()..].to_string();
                matched = true;
                break;
            }
        }
        if !matched {
            return None;
        }
    }
    Some(out)
}

fn hiragana_to_romaji(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest: String = text.chars().map(to_hiragana_char).collect();
    'outer: while !rest.is_empty() {
        if rest.starts_with('ー') {
            out.push('-');
            rest = rest['ー'.len_utf8()..].to_string();
            continue;
        }
        for (ro, kana) in ROMAJI_KANA.iter().rev() {
            if *kana != "ん" && rest.starts_with(kana) {
                out.push_str(ro);
                rest = rest[kana.len()..].to_string();
                continue 'outer;
            }
        }
        if rest.starts_with('ん') {
            out.push('n');
            rest = rest['ん'.len_utf8()..].to_string();
            continue;
        }
        return None;
    }
    Some(out)
}

/// 元音的全部写法：罗马音（`a`）与平假名（`あ`）。
/// VCV 音源的前接部分两种都存在，候选必须都试，否则纯假名音源会整首未命中。
fn prev_forms(vowel: &str) -> Vec<String> {
    let mut out = vec![vowel.to_string()];
    let kana = match vowel {
        "a" => Some("あ"),
        "i" => Some("い"),
        "u" => Some("う"),
        "e" => Some("え"),
        "o" => Some("お"),
        "n" => Some("ん"),
        _ => None,
    };
    if let Some(k) = kana {
        out.push(k.to_string());
    } else if let Some(ro) = hiragana_to_romaji(vowel) {
        // 传进来的是假名（あ），补上罗马音（a）
        if ro != vowel {
            out.push(ro);
        }
    }
    out
}

/// 别名归一化：UTAU 音源常用全角连字符与全角空格，统一成半角再比对。
fn normalize_alias(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '－' | '−' | '—' | '‐' | '–' => '-',
            '　' | '\u{00A0}' => ' ',
            _ => c,
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// 读音的可选写法（原文、假名、罗马音），供音素器交叉匹配。
fn reading_forms(reading: &str) -> Vec<String> {
    let mut forms = vec![reading.to_string()];
    let all_ascii = reading.chars().all(|c| c.is_ascii_alphabetic() || c == '-');
    if all_ascii {
        if let Some(kana) = romaji_to_hiragana(reading) {
            forms.push(kana);
        }
    } else if let Some(ro) = hiragana_to_romaji(reading) {
        forms.push(ro);
    }
    // 假名异体：づ/ぢ 在多数音源里只录了 ず/じ（重音テト連続音就没有 づ），
    // 追加同音写法，避免「づ」这种词整段失配。
    if let Some(variant) = kana_variant(reading) {
        forms.push(variant.clone());
        if let Some(ro) = hiragana_to_romaji(&variant) {
            forms.push(ro);
        }
    }
    forms.dedup();
    forms
}

/// 同音假名的另一种写法（づ→ず、ぢ→じ，含片假名）。
fn kana_variant(s: &str) -> Option<String> {
    let mapped: String = s
        .chars()
        .map(|c| match c {
            'づ' => 'ず',
            'ぢ' => 'じ',
            'ヅ' => 'ズ',
            'ヂ' => 'ジ',
            _ => c,
        })
        .collect();
    if mapped == s {
        None
    } else {
        Some(mapped)
    }
}

/// 读 presamp.ini 的全部段：`[(段名, 行列表)]`。
fn load_presamp_sections(dir: &std::path::Path) -> Vec<(String, Vec<String>)> {
    let Ok(bytes) = std::fs::read(dir.join("presamp.ini")) else {
        return Vec::new();
    };
    let text = crate::text::decode(&bytes).text;
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            out.push((line[1..line.len() - 1].trim().to_string(), Vec::new()));
        } else if let Some(last) = out.last_mut() {
            last.1.push(line.to_string());
        }
    }
    out
}

/// 读 `prefix.map`：UTAU 用制表符分三列（音名 / 前 / 后），也兼容逗号分隔。
fn load_prefix_map(dir: &std::path::Path) -> (Vec<(i32, String, String)>, Option<(String, String)>) {
    let mut out = Vec::new();
    let mut default = None;
    let Ok(bytes) = std::fs::read(dir.join("prefix.map")) else {
        return (out, default);
    };
    let text = crate::text::decode(&bytes).text;
    for line in text.lines() {
        // 只去掉行尾换行：空的前/后列是合法的，不能整体 trim（会把制表符吃掉）
        let line = line.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() || line.trim_start().starts_with(';') || line.trim_start().starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = if line.contains('\t') {
            line.split('\t').collect()
        } else {
            line.split(',').collect()
        };
        if parts.len() < 3 {
            continue;
        }
        let (key, pre, suf) = (parts[0].trim(), parts[1].trim(), parts[2].trim());
        if key == "_" || key.is_empty() {
            default = Some((pre.to_string(), suf.to_string()));
            continue;
        }
        if let Some(midi) = note_name_to_midi(key) {
            out.push((midi, pre.to_string(), suf.to_string()));
        }
    }
    (out, default)
}

/// `C4` / `A#3` / `Bb3` → MIDI（C4 = 60，UTAU 的音名习惯）。
pub fn note_name_to_midi(name: &str) -> Option<i32> {
    let name = name.trim();
    let mut chars = name.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    let base = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest: String = chars.collect();
    let (acc, octave) = if let Some(r) = rest.strip_prefix('#') {
        (1, r)
    } else if let Some(r) = rest.strip_prefix('b') {
        (-1, r)
    } else {
        (0, rest.as_str())
    };
    let octave: i32 = octave.trim().parse().ok()?;
    Some((octave + 1) * 12 + base + acc)
}

/// 读 `.frq` 周波数表的平均频率：`FREQ` + f32 平均频率 + u32 帧数 + i16 帧。
pub fn frq_base_freq(wav: &std::path::Path) -> Option<f32> {
    let path = wav.with_extension("frq");
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 12 || &bytes[0..4] != b"FREQ" {
        return None;
    }
    let freq = f32::from_le_bytes(bytes[4..8].try_into().ok()?);
    if freq.is_finite() && freq > 0.0 {
        Some(freq)
    } else {
        None
    }
}

/// 读 `presamp.ini` 的 `[REPLACE]` 段（`ra,ら` 形式）。
fn load_presamp_replace(dir: &std::path::Path) -> Option<Vec<(String, String)>> {
    // 日文音源的 presamp.ini 通常是 Shift-JIS，必须和 oto.ini/ust 一样走解码器
    let bytes = std::fs::read(dir.join("presamp.ini")).ok()?;
    let decoded = crate::text::decode(&bytes);
    let mut out = Vec::new();
    let mut in_section = false;
    for line in decoded.text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = line.eq_ignore_ascii_case("[REPLACE]");
            continue;
        }
        if !in_section || line.is_empty() || line.starts_with(';') {
            continue;
        }
        if let Some((from, to)) = line.split_once(',') {
            let (from, to) = (from.trim(), to.trim());
            if !from.is_empty() && !to.is_empty() {
                out.push((from.to_lowercase(), to.to_string()));
            }
        }
    }
    // 长串优先，避免 "k" 抢先于 "ky"
    out.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
    Some(out)
}

/// 从歌词里取辅音（用于 CVVC 的 VC 别名，如 `ka` → `k`、`shi` → `sh`）。
pub fn consonant_of(lyric: &str) -> Option<String> {
    let reading = reading_of(lyric);
    let romaji = if reading.chars().all(|c| c.is_ascii_alphabetic()) {
        reading.to_ascii_lowercase()
    } else {
        hiragana_to_romaji(reading)?
    };
    let vowel_pos = romaji.rfind(|c| matches!(c, 'a' | 'i' | 'u' | 'e' | 'o'))?;
    if vowel_pos == 0 {
        return None; // 元音开头的音节没有辅音
    }
    Some(romaji[..vowel_pos].to_string())
}

/// 从歌词里取元音（支持平假名与罗马音）。
pub fn vowel_of(lyric: &str) -> Option<String> {
    let s = reading_of(lyric).trim();
    if s.is_empty() {
        return None;
    }

    // 罗马音：先尝试转假名取尾音，失败再退回"最后一个元音字母"
    if s.chars().all(|c| c.is_ascii_alphabetic() || c == '-') {
        if let Some(kana) = romaji_to_hiragana(s) {
            if let Some(v) = kana_vowel(&kana) {
                return Some(v);
            }
        }
        let lower = s.to_ascii_lowercase();
        return lower
            .chars()
            .rev()
            .find(|c| matches!(c, 'a' | 'i' | 'u' | 'e' | 'o'))
            .map(|c| c.to_string());
    }

    kana_vowel(s)
}

/// 片假名 → 平假名（只处理清音/浊音区，长音符保持）。
fn to_hiragana_char(c: char) -> char {
    match c as u32 {
        0x30A1..=0x30F6 => char::from_u32(c as u32 - 0x60).unwrap_or(c),
        _ => c,
    }
}

#[cfg(test)]
pub(crate) fn kana_vowel_for_test(text: &str) -> Option<String> {
    kana_vowel(text)
}

fn kana_vowel(text: &str) -> Option<String> {
    let mut chars: Vec<char> = text
        .chars()
        .map(to_hiragana_char)
        .filter(|c| *c != 'っ')
        .collect();
    // 长音「ー」沿用前一个假名的元音
    while let Some(&last) = chars.last() {
        if last == 'ー' {
            chars.pop();
            continue;
        }
        let v = KANA_VOWEL
            .iter()
            .find(|(k, _)| k.contains(last))
            .map(|(_, v)| (*v).to_string());
        if v.is_some() {
            return v;
        }
        return None;
    }
    None
}

/// 五十音 → 元音（只收常用清音/浊音/半浊音）。
const KANA_VOWEL: &[(&str, &str)] = &[
    ("あかさたなはまやらわがざだばぱぁゃ", "a"),
    ("いきしちにひみりぎじぢびぴぃ", "i"),
    ("うくすつぬふむゆるぐずづぶぷぅゅゔゐ", "u"),
    ("えけせてねへめれげぜでべぺぇゑ", "e"),
    ("おこそとのほもよろをごぞどぼぽぉょを", "o"),
    ("ん", "n"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kanji_annotation_uses_reading() {
        assert_eq!(reading_of("漢字(かんじ)"), "かんじ");
        assert_eq!(reading_of("歌[うた]"), "うた");
        assert_eq!(reading_of("君（きみ）"), "きみ");
        assert_eq!(reading_of("空"), "空");
        assert_eq!(vowel_of("歌(うた)").as_deref(), Some("a"));
        assert_eq!(vowel_of("君(きみ)").as_deref(), Some("i"));
    }

    #[test]
    fn annotated_kanji_resolves_to_kana_alias() {
        let dir = std::env::temp_dir().join("nanofish-vb-kanji");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("oto.ini"), "a.wav=- a,0,0,0,0,0\nb.wav=a きみ,0,0,0,0,0\n").unwrap();
        let vb = Voicebank::open(&dir).unwrap();
        assert_eq!(vb.resolve(None, "歌(うた)").as_deref(), Some("- a"));
        assert_eq!(vb.resolve(Some("歌(うた)"), "君(きみ)").as_deref(), Some("a きみ"));
    }

    #[test]
    fn presamp_sections_are_loaded() {
        let dir = std::env::temp_dir().join("nanofish-vb-presamp-sections");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("oto.ini"), "a.wav=あ,0,0,0,0,0\n").unwrap();
        std::fs::write(
            dir.join("presamp.ini"),
            "[PRIORITY]\nk,ky\n[VOWEL]\na=あ=ぁ,あ,か=100\n[CONSONANT]\nk=k,か,き=1\n",
        )
        .unwrap();
        let vb = Voicebank::open(&dir).unwrap();
        assert!(vb.presamp_priority.contains(&"k".to_string()));
        assert_eq!(vb.vowel_of_lyric("か").as_deref(), Some("a"));
        assert_eq!(vb.consonant_of_lyric("か").as_deref(), Some("k"));
    }

    #[test]
    fn prefix_map_picks_pitch_alias() {
        let dir = std::env::temp_dir().join("nanofish-vb-prefixmap");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("oto.ini"), "a.wav=あ,0,0,0,0,0\nb.wav=あ↑,0,0,0,0,0\n").unwrap();
        // UTAU 用制表符分三列：音名 / 前 / 后
        std::fs::write(dir.join("prefix.map"), "C4\t\t↑\nA3\t\t\n").unwrap();
        let vb = Voicebank::open(&dir).unwrap();
        assert_eq!(vb.resolve_pitched(None, "あ", 60).as_deref(), Some("あ↑"));
        assert_eq!(vb.resolve_pitched(None, "あ", 57).as_deref(), Some("あ"));
    }

    #[test]
    fn note_names_and_frq_base_freq() {
        assert_eq!(note_name_to_midi("C4"), Some(60));
        assert_eq!(note_name_to_midi("A#3"), Some(58));
        assert_eq!(note_name_to_midi("Bb3"), Some(58));
        let dir = std::env::temp_dir().join("nanofish-vb-frq");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"FREQ");
        bytes.extend_from_slice(&311.0f32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        std::fs::write(dir.join("a.frq"), &bytes).unwrap();
        assert_eq!(frq_base_freq(&dir.join("a.wav")), Some(311.0));
    }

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
    fn romaji_kana_roundtrip() {
        assert_eq!(romaji_to_hiragana("ka").as_deref(), Some("か"));
        assert_eq!(romaji_to_hiragana("kya").as_deref(), Some("きゃ"));
        assert_eq!(romaji_to_hiragana("shimbun").as_deref(), None); // 未收录的音节
        assert_eq!(hiragana_to_romaji("か").as_deref(), Some("ka"));
        assert_eq!(vowel_of("ka").as_deref(), Some("a"));
        assert_eq!(vowel_of("shi").as_deref(), Some("i"));
        assert_eq!(vowel_of("きー").as_deref(), Some("i"));
        assert_eq!(vowel_of("コーヒー").as_deref(), Some("i"));
        assert_eq!(vowel_of("っか").as_deref(), Some("a"));
    }

    #[test]
    fn cross_script_aliases_resolve() {
        let dir = std::env::temp_dir().join("nanofish-vb-crossscript");
        std::fs::create_dir_all(&dir).unwrap();
        // 假名别名音源 + 罗马音歌词
        std::fs::write(dir.join("oto.ini"), "a.wav=- a,0,0,0,0,0\nb.wav=a き,0,0,0,0,0\n").unwrap();
        let vb = Voicebank::open(&dir).unwrap();
        assert_eq!(vb.resolve(Some("ka"), "ki").as_deref(), Some("a き"));

        // 罗马音别名音源 + 假名歌词
        let dir2 = std::env::temp_dir().join("nanofish-vb-crossscript2");
        std::fs::create_dir_all(&dir2).unwrap();
        std::fs::write(dir2.join("oto.ini"), "a.wav=- a,0,0,0,0,0\nb.wav=a ki,0,0,0,0,0\n").unwrap();
        let vb2 = Voicebank::open(&dir2).unwrap();
        assert_eq!(vb2.resolve(Some("か"), "き").as_deref(), Some("a ki"));
    }

    #[test]
    fn presamp_replacements_loaded() {
        let dir = std::env::temp_dir().join("nanofish-vb-presamp");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("oto.ini"), "a.wav=ら,0,0,0,0,0\n").unwrap();
        std::fs::write(
            dir.join("presamp.ini"),
            "[VOWEL]\na,i,u,e,o\n[REPLACE]\nra,ら\n",
        )
        .unwrap();
        let vb = Voicebank::open(&dir).unwrap();
        assert!(!vb.replacements.is_empty());
        let replaced = apply_replacements("ra", &vb.replacements);
        assert_eq!(replaced, "ら");
        assert_eq!(vb.resolve(None, "ra").as_deref(), Some("ら"));
    }

    #[test]
    fn presamp_replace_fills_missing_romaji() {
        // `zi` 不在内置 ROMAJI_KANA 表里，只能靠 presamp [REPLACE] 补
        let dir = std::env::temp_dir().join("nanofish-vb-presamp-zi");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("oto.ini"), "a.wav=ずぃ,0,0,0,0,0\n").unwrap();
        std::fs::write(dir.join("presamp.ini"), "[REPLACE]\nzi,ずぃ\n").unwrap();
        let vb = Voicebank::open(&dir).unwrap();
        assert_eq!(vb.resolve(None, "zi").as_deref(), Some("ずぃ"));
        // 没有 presamp.ini 时这个写法确实查不到，说明是 REPLACE 起的作用
        let dir2 = std::env::temp_dir().join("nanofish-vb-presamp-zi-none");
        std::fs::create_dir_all(&dir2).unwrap();
        std::fs::write(dir2.join("oto.ini"), "a.wav=ずぃ,0,0,0,0,0\n").unwrap();
        let vb2 = Voicebank::open(&dir2).unwrap();
        assert_eq!(vb2.resolve(None, "zi"), None);
    }

    #[test]
    fn presamp_replace_is_whole_word_case_insensitive() {
        let reps = vec![("ra".to_string(), "ら".to_string())];
        // 整词命中，大小写不敏感
        assert_eq!(apply_replacements("RA", &reps), "ら");
        // 不能当子串替换，`kura` 不该被改成 `kuら`
        assert_eq!(apply_replacements("kura", &reps), "kura");
        // 没有替换时借用原串
        assert!(matches!(apply_replacements("ka", &reps), std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn presamp_ini_read_as_shift_jis() {
        // 日文音源的 presamp.ini 常是 Shift-JIS：`じ` = 82 B6
        let dir = std::env::temp_dir().join("nanofish-vb-presamp-sjis");
        std::fs::create_dir_all(&dir).unwrap();
        let mut oto = b"a.wav=".to_vec();
        oto.extend_from_slice(&[0x82, 0xB6]);
        oto.extend_from_slice(b",0,0,0,0,0\n");
        std::fs::write(dir.join("oto.ini"), oto).unwrap();
        let mut presamp = b"[REPLACE]\nzi,".to_vec();
        presamp.extend_from_slice(&[0x82, 0xB6]);
        presamp.push(b'\n');
        std::fs::write(dir.join("presamp.ini"), presamp).unwrap();
        let vb = Voicebank::open(&dir).unwrap();
        assert_eq!(vb.replacements, vec![("zi".to_string(), "じ".to_string())]);
        assert_eq!(vb.resolve(None, "zi").as_deref(), Some("じ"));
    }

    #[test]
    fn detects_bank_kind() {
        let bank = OtoBank::parse("a.wav=- a,0,0,0,0,0\na.wav=a ka,0,0,0,0,0\n");
        assert_eq!(detect_kind(&bank), BankKind::Vcv);

        let bank = OtoBank::parse("a.wav=a,0,0,0,0,0\na.wav=ka,0,0,0,0,0\n");
        assert_eq!(detect_kind(&bank), BankKind::Cv);

        let bank = OtoBank::parse("a.wav=a,0,0,0,0,0\na.wav=a k,0,0,0,0,0\n");
        assert_eq!(detect_kind(&bank), BankKind::Cvvc);

        // 一条 `- あ` 都没有的連続音音源也要认成 VCV
        let bank = OtoBank::parse("a.wav=a a,0,0,0,0,0\na.wav=a ka,0,0,0,0,0\n");
        assert_eq!(detect_kind(&bank), BankKind::Vcv);
    }

    #[test]
    fn resolves_kana_prefixed_vcv_alias() {
        // 日式 VCV 音源前接写假名（あ か），歌词却常是罗马音（a / ka）。
        // 只按罗马音拼前接会整首未命中，这是「所有音符都找不到别名」的根因。
        let dir = std::env::temp_dir().join("nanofish-vb-kana-vcv");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("oto.ini"),
            "a.wav=- か,0,0,0,0,0\na.wav=あ か,0,0,0,0,0\na.wav=い か,0,0,0,0,0\n",
        )
        .unwrap();
        let vb = Voicebank::open(&dir).unwrap();
        assert_eq!(vb.resolve(None, "か").as_deref(), Some("- か"));
        assert_eq!(vb.resolve(Some("あ"), "か").as_deref(), Some("あ か"));
        assert_eq!(vb.resolve(Some("a"), "か").as_deref(), Some("あ か"));
        assert_eq!(vb.resolve(Some("い"), "か").as_deref(), Some("い か"));
        assert_eq!(vb.resolve(Some("a"), "ka").as_deref(), Some("あ か"));
    }

    #[test]
    fn normalizes_fullwidth_alias_separators() {
        // 全角连字符 `－ か` 与全角空格是 UTAU 音源的常见写法，
        // 归一化后必须能和半角候选匹配上。
        let dir = std::env::temp_dir().join("nanofish-vb-fullwidth");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("oto.ini"),
            "a.wav=－ か,0,0,0,0,0\na.wav=あ　か,0,0,0,0,0\n",
        )
        .unwrap();
        let vb = Voicebank::open(&dir).unwrap();
        assert_eq!(vb.resolve(None, "か").as_deref(), Some("- か"));
        assert_eq!(vb.resolve(Some("あ"), "か").as_deref(), Some("あ か"));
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
    fn resolves_vcv_phrase_start_without_dash_alias() {
        // 重音テト連続音 887 条别名里只有一条 `- う`，没有 `- あ`。
        // 乐句开头（无前接元音）必须退回「同元音前接」的 VCV 别名，否则整句第一音静音。
        let dir = std::env::temp_dir().join("nanofish-vb-vcv-start");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("oto.ini"),
            "a.wav=a a,0,0,0,0,0\na.wav=a i,0,0,0,0,0\na.wav=i i,0,0,0,0,0\n",
        )
        .unwrap();
        let vb = Voicebank::open(&dir).unwrap();
        assert_eq!(vb.kind, BankKind::Vcv);
        assert_eq!(vb.resolve(None, "あ").as_deref(), Some("a a"));
        assert_eq!(vb.resolve(None, "い").as_deref(), Some("i i"));
        // 有前接元音时仍按真实前接来
        assert_eq!(vb.resolve(Some("あ"), "い").as_deref(), Some("a i"));
    }

    #[test]
    fn resolves_voiced_variant_kana() {
        // 音源没有 づ，退回 ず
        let dir = std::env::temp_dir().join("nanofish-vb-dakuten");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("oto.ini"), "a.wav=ず,0,0,0,0,0\n").unwrap();
        let vb = Voicebank::open(&dir).unwrap();
        assert_eq!(vb.resolve(None, "づ").as_deref(), Some("ず"));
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