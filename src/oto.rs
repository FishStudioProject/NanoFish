//! `oto.ini` 解析。
//!
//! 每行格式（UTAU 原始定义）：
//!
//! ```text
//! 波形文件名=别名,offset,consonant,cutoff,preutterance,overlap
//! ```
//!
//! * `offset`：音频起点（毫秒），跳过前导静音；
//! * `consonant`：固定区长度（毫秒），从 offset 起；
//! * `cutoff`：右端留白（end blank）。正数 = 从文件末尾往前裁掉多少毫秒；
//!   负数 = 从 offset 起保留多少毫秒（OpenUtau `WorldlineRenderer` 的语义：
//!   `length = cutoff >= 0 ? samples.Length - offset - cutoff : -cutoff`）；
//! * `preutterance`：预发声，辅音结束/元音开始的时刻（毫秒）；
//! * `overlap`：与前一个音符交叉淡化区的宽度（毫秒）。
//!
//! 空字段按 0 处理，坏行只记 warning。

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use crate::text;

#[derive(Debug, Clone, PartialEq)]
pub struct OtoEntry {
    /// 波形文件名（`=` 左边，原样保留）
    pub wav: String,
    /// 别名（`=` 右边第一段）
    pub alias: String,
    pub offset_ms: f32,
    pub consonant_ms: f32,
    pub cutoff_ms: f32,
    pub preutterance_ms: f32,
    pub overlap_ms: f32,
    /// 源文件行号，便于报错定位
    pub line: usize,
}

impl OtoEntry {
    /// cutoff 是否为"从 offset 起保留的长度"（负数语义）。
    ///
    /// 注意：这与本文件早期实现相反。UTAU / OpenUtau 的约定是
    /// **正数 = 右端留白**（end blank），**负数 = 保留长度**；
    /// 用 TETO 単独音 319 条别名验证过：正数按末尾留白算能量 100% 落在片段内，
    /// 按绝对终点算则 0% 落在片段内。
    pub fn cutoff_is_relative(&self) -> bool {
        self.cutoff_ms < 0.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OtoBank {
    pub encoding: &'static str,
    pub entries: Vec<OtoEntry>,
    pub warnings: Vec<String>,
    index: BTreeMap<String, usize>,
}

impl Default for OtoBank {
    fn default() -> Self {
        Self {
            encoding: "utf-8",
            entries: Vec::new(),
            warnings: Vec::new(),
            index: BTreeMap::new(),
        }
    }
}

impl OtoBank {
    /// 解析 `oto.ini` 文本。空行和 `#` 注释行会被跳过。
    pub fn parse(src: &str) -> Self {
        let src = src.strip_prefix('\u{feff}').unwrap_or(src);
        let mut bank = Self::default();

        for (idx, raw) in src.lines().enumerate() {
            let line_no = idx + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
                continue;
            }

            let Some((wav, rest)) = line.split_once('=') else {
                bank.warnings
                    .push(format!("第 {line_no} 行: 缺少 '='，已跳过"));
                continue;
            };

            let wav = unquote(wav.trim());
            if wav.is_empty() {
                bank.warnings
                    .push(format!("第 {line_no} 行: 波形文件名为空，已跳过"));
                continue;
            }

            let fields: Vec<&str> = rest.split(',').collect();
            if fields.len() < 1 {
                bank.warnings
                    .push(format!("第 {line_no} 行: 没有别名，已跳过"));
                continue;
            }

            // 全角连字符/全角空格归一成半角，否则音素器生成的半角别名查不到
            let alias = normalize_alias(&unquote(fields[0].trim()));
            if fields.len() < 6 {
                bank.warnings.push(format!(
                    "第 {line_no} 行: 参数不足 6 段（别名 + 5 个数值），缺少的按 0 处理"
                ));
            }

            let num = |i: usize| -> f32 {
                fields
                    .get(i)
                    .map(|s| unquote(s.trim()))
                    .and_then(|s| s.parse::<f32>().ok())
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0)
            };

            // 别名为空时 UTAU 会用文件名（不含扩展名）代替。
            let alias = if alias.is_empty() {
                Path::new(&wav)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            } else {
                alias
            };

            let entry = OtoEntry {
                wav,
                alias: alias.clone(),
                offset_ms: num(1),
                consonant_ms: num(2),
                cutoff_ms: num(3),
                preutterance_ms: num(4),
                overlap_ms: num(5),
                line: line_no,
            };

            if bank.index.contains_key(&alias) {
                bank.warnings
                    .push(format!("第 {line_no} 行: 别名 `{alias}` 重复，查找时使用先出现的条目"));
            } else {
                bank.index.insert(alias, bank.entries.len());
            }
            bank.entries.push(entry);
        }

        bank
    }

    pub fn load(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let bytes = std::fs::read(path)?;
        let decoded = text::decode(&bytes);
        let mut bank = Self::parse(&decoded.text);
        bank.encoding = decoded.encoding;
        Ok(bank)
    }

    /// 按别名查找（先出现的优先）。
    pub fn find(&self, alias: &str) -> Option<&OtoEntry> {
        self.index.get(alias).map(|i| &self.entries[*i])
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl fmt::Display for OtoBank {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OtoBank({} 条, {})", self.entries.len(), self.encoding)
    }
}

/// 别名归一化：UTAU 音源里 `－ か`（全角）与 `- か`（半角）是同一件事。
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

fn unquote(s: &str) -> String {
    let s = s.trim();
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        s[1..s.len() - 1].to_owned()
    } else {
        s.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
ka-ka-ki-ka.wav=- か,700,400,-600,300,100
ka-ka-ki-ka.wav=a か,1200,400,-600,300,100
ka-ka-ki-ka.wav=i か,1700,, ,,
A-pA.wav=A b,1200,225,-250,200,50
short.wav=x,1,2
# 注释行
broken line without equals
";

    #[test]
    fn parses_entries_and_blanks() {
        let bank = OtoBank::parse(SAMPLE);
        assert_eq!(bank.entries.len(), 5);
        // 注释行被跳过；坏行 1 条 + 参数不足 1 条
        assert_eq!(bank.warnings.len(), 2);

        let first = &bank.entries[0];
        assert_eq!(first.wav, "ka-ka-ki-ka.wav");
        assert_eq!(first.alias, "- か");
        assert_eq!(first.offset_ms, 700.0);
        assert_eq!(first.consonant_ms, 400.0);
        assert_eq!(first.cutoff_ms, -600.0);
        assert_eq!(first.preutterance_ms, 300.0);
        assert_eq!(first.overlap_ms, 100.0);
        assert!(first.cutoff_is_relative());

        // 空字段按 0
        let third = &bank.entries[2];
        assert_eq!(third.offset_ms, 1700.0);
        assert_eq!(third.consonant_ms, 0.0);
        assert_eq!(third.cutoff_ms, 0.0);
        assert_eq!(third.preutterance_ms, 0.0);
        assert_eq!(third.overlap_ms, 0.0);
    }

    #[test]
    fn find_and_duplicates() {
        let bank = OtoBank::parse("a.wav=x,0,1,2,3,4\na.wav=x,9,9,9,9,9\n");
        assert_eq!(bank.find("x").unwrap().offset_ms, 0.0);
        assert!(bank.warnings.iter().any(|w| w.contains("重复")));
    }

    #[test]
    fn empty_alias_falls_back_to_file_stem() {
        let bank = OtoBank::parse("samples/あ.wav=,10,20,-30,40,5\n");
        assert_eq!(bank.entries[0].alias, "あ");
        assert_eq!(bank.find("あ").unwrap().offset_ms, 10.0);
    }

    #[test]
    fn handles_quotes_crlf_and_bom() {
        let bank = OtoBank::parse("\u{feff}\"a.wav\"=\"a か\",1,2,3,4,5\r\n");
        assert_eq!(bank.entries.len(), 1);
        assert_eq!(bank.entries[0].wav, "a.wav");
        assert_eq!(bank.entries[0].alias, "a か");
    }

    #[test]
    fn rejects_lines_without_wav_name() {
        let bank = OtoBank::parse("=x,0,0,0,0,0\n");
        assert!(bank.entries.is_empty());
        assert_eq!(bank.warnings.len(), 1);
    }
}