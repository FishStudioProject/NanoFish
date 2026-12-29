//! UST（UTAU Sequence Text）解析。
//!
//! 兼容两种版本：
//! * 旧版：每个音符只用 `Length` 表示"从前一个音符结束处开始、持续 Length"；
//! * UST 2.0（`Mode2=True`）：`Delta`（相对上一音符**起点**的偏移）+ `Duration`。
//!
//! 解析策略是**宽松**的：未知键进 `extras`，坏行记 `warnings`；
//! 只有结构性错误（没有段、缺少必需字段）才返回 [`UstError`]。

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use crate::text;

// ---------------------------------------------------------------------------
// 错误
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UstError {
    pub line: usize,
    pub message: String,
}

impl UstError {
    pub fn new(line: usize, message: impl Into<String>) -> Self {
        Self {
            line,
            message: message.into(),
        }
    }
}

impl fmt::Display for UstError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "UST 第 {} 行: {}", self.line, self.message)
    }
}

impl std::error::Error for UstError {}

/// 读取文件时的错误：IO 或解析。
#[derive(Debug)]
pub enum LoadError {
    Io(std::io::Error),
    Parse(UstError),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Io(e) => write!(f, "{e}"),
            LoadError::Parse(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for LoadError {}

impl From<std::io::Error> for LoadError {
    fn from(e: std::io::Error) -> Self {
        LoadError::Io(e)
    }
}

impl From<UstError> for LoadError {
    fn from(e: UstError) -> Self {
        LoadError::Parse(e)
    }
}

// ---------------------------------------------------------------------------
// 数据模型
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct UstSettings {
    pub tempo: f32,
    pub tracks: u32,
    pub project_name: String,
    pub voice_dir: Option<String>,
    pub out_file: Option<String>,
    pub mode2: bool,
    pub flags: Option<String>,
    /// 未识别的 `[#SETTING]` 键值，原样保留。
    pub extras: BTreeMap<String, String>,
}

impl Default for UstSettings {
    fn default() -> Self {
        Self {
            tempo: 120.0,
            tracks: 1,
            project_name: String::new(),
            voice_dir: None,
            out_file: None,
            mode2: false,
            flags: None,
            extras: BTreeMap::new(),
        }
    }
}

/// 音高曲线段形状，对应 UTAU 的 PBM 字母：
/// `s` 直线、`r` R 型（前陡后缓）、`j` J 型（前缓后陡）、
/// 省略（或未知字母）为「曲線」即 S 型（两端缓中间陡）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PitchShape {
    /// PBM `s`：直线
    Linear,
    /// PBM 省略：S 型（余弦缓入缓出）
    #[default]
    S,
    /// PBM `r`：R 型（前陡后缓）
    R,
    /// PBM `j`：J 型（前缓后陡）
    J,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PitchPoint {
    pub x: f32,
    pub y: f32,
    pub shape: PitchShape,
}

/// UST 音高弯曲：`PBS=起点;起始音高`，随后 `PBW` 给宽度、`PBY` 给音高、
/// `PBM` 给每段形状。
///
/// 单位：x 为毫秒偏移，y 在 UST 里是 **10 音分（0.1 半音）**，
/// 解析时换算成半音（引擎与编辑器内部都用半音）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PitchBend {
    pub start_x: f32,
    pub start_y: f32,
    /// 段宽，长度 = 点数 - 1
    pub widths: Vec<f32>,
    /// 各拐点音高，长度 = 点数 - 1
    pub pitches: Vec<f32>,
    pub shapes: Vec<PitchShape>,
}

impl PitchBend {
    /// 展开成绝对坐标的拐点序列。
    pub fn points(&self) -> Vec<PitchPoint> {
        let mut out = Vec::with_capacity(self.widths.len() + 1);
        out.push(PitchPoint {
            x: self.start_x,
            y: self.start_y,
            shape: self.shapes.first().copied().unwrap_or(PitchShape::S),
        });
        let mut x = self.start_x;
        for (i, w) in self.widths.iter().enumerate() {
            x += *w;
            out.push(PitchPoint {
                x,
                y: self.pitches.get(i).copied().unwrap_or(0.0),
                shape: self.shapes.get(i + 1).copied().unwrap_or(PitchShape::S),
            });
        }
        out
    }
}

/// 音量包络：`p1,p2,p3,v1,v2,v3,v4`，可带 `%` 与扩展段 `p4,p5,v5`。
#[derive(Debug, Clone, PartialEq)]
pub struct Envelope {
    pub p1: f32,
    pub p2: f32,
    pub p3: f32,
    pub v1: f32,
    pub v2: f32,
    pub v3: f32,
    pub v4: f32,
    /// 是否带 `%`（百分比模式）
    pub percentage: bool,
    pub p4: Option<f32>,
    pub p5: Option<f32>,
    pub v5: Option<f32>,
}

impl Default for Envelope {
    fn default() -> Self {
        Self {
            p1: 0.0,
            p2: 5.0,
            p3: 35.0,
            v1: 0.0,
            v2: 100.0,
            v3: 100.0,
            v4: 0.0,
            percentage: false,
            p4: None,
            p5: None,
            v5: None,
        }
    }
}

/// `VBR=length,period,depth,in,out,shift,drift`
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vibrato {
    pub length: f32,
    pub period: f32,
    pub depth: f32,
    pub fade_in: f32,
    pub fade_out: f32,
    pub shift: f32,
    pub drift: f32,
}

/// UTAU 的 Flags（如 `g-5H30Y0`）：字母 + 数值，按出现顺序解析。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NoteFlags {
    /// g：共振峰（正 = 更粗/更男声，负 = 更细）
    pub g: Option<f32>,
    /// H：低通（0..100，越大越闷）
    pub h: Option<f32>,
    /// B：息声（0..100，默认 50）
    pub bre: Option<f32>,
    /// Y：母音部息声（默认 100）
    pub y: Option<f32>,
    /// N：不做共振峰调整
    pub no_formant: bool,
}

/// 解析 `g-5H30Y0` 这类 Flags 字符串（未知字母也接受，只是不解释）。
pub fn parse_flags(text: &str) -> NoteFlags {
    let mut flags = NoteFlags::default();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if !c.is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        i += 1;
        let start = i;
        if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
            i += 1;
        }
        while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
            i += 1;
        }
        let value: Option<f32> = if start == i {
            None
        } else {
            chars[start..i].iter().collect::<String>().parse().ok()
        };
        match c {
            'g' => flags.g = value,
            'H' => flags.h = value,
            'B' => flags.bre = value,
            'Y' => flags.y = value,
            'N' => flags.no_formant = true,
            _ => {}
        }
    }
    flags
}

#[derive(Debug, Clone, PartialEq)]
pub struct UstNote {
    /// 段标题里的序号，如 `[#0003]` → 3。
    pub index: u32,
    /// 在整首歌里的起始 tick（480 tick = 1 拍，与 `RenderOptions::ticks_per_beat` 一致）。
    pub start_tick: u64,
    pub length_ticks: u64,
    pub lyric: String,
    pub note_num: i32,
    pub velocity: Option<i32>,
    pub intensity: Option<i32>,
    pub modulation: Option<i32>,
    pub pre_utterance: Option<f32>,
    pub voice_overlap: Option<f32>,
    pub tempo: Option<f32>,
    pub flags: Option<String>,
    pub pitch: Option<PitchBend>,
    pub envelope: Option<Envelope>,
    pub vibrato: Option<Vibrato>,
    pub extras: BTreeMap<String, String>,
    /// 解析时的原始 `key=value` 行（保存时原样写回，避免丢 PBS/Envelope 等字段）
    pub raw_lines: Vec<String>,
}

impl UstNote {
    /// 休止符：`R`（大小写不敏感）或空歌词。
    pub fn is_rest(&self) -> bool {
        self.lyric.trim().is_empty() || self.lyric.trim().eq_ignore_ascii_case("r")
    }

    pub fn end_tick(&self) -> u64 {
        self.start_tick + self.length_ticks
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UstProject {
    pub version: Option<String>,
    pub encoding: &'static str,
    pub settings: UstSettings,
    pub notes: Vec<UstNote>,
    /// `[#PREV]` 块（插件上下文，正常歌曲文件里没有）
    pub prev: Option<UstNote>,
    /// `[#NEXT]` 块
    pub next: Option<UstNote>,
    pub warnings: Vec<String>,
}

impl UstProject {
    /// 解析内存中的 UST 文本。
    pub fn parse(src: &str) -> Result<Self, UstError> {
        let src = src.strip_prefix('\u{feff}').unwrap_or(src);
        let blocks = split_blocks(src)?;

        let mut project = Self {
            version: None,
            encoding: "utf-8",
            settings: UstSettings::default(),
            notes: Vec::new(),
            prev: None,
            next: None,
            warnings: Vec::new(),
        };

        let mut last_start = 0u64;
        let mut last_end = 0u64;

        for block in &blocks {
            match block.header.as_str() {
                "[#VERSION]" => {
                    project.version = block
                        .lines
                        .iter()
                        .map(|(_, l)| l.trim())
                        .find(|l| !l.is_empty())
                        .map(str::to_owned);
                }
                "[#SETTING]" => parse_settings(block, &mut project)?,
                "[#TRACKEND]" => {}
                "[#PREV]" => {
                    let (note, _, _) = parse_note(block, last_start, last_end, false)?;
                    project.prev = Some(note);
                }
                "[#NEXT]" => {
                    let (note, _, _) = parse_note(block, last_start, last_end, false)?;
                    project.next = Some(note);
                }
                "[#INSERT]" | "[#DELETE]" => {
                    project.warnings.push(format!(
                        "第 {} 行: 跳过插件专用的 {} 段",
                        block.line, block.header
                    ));
                }
                header => match note_index(header) {
                    Some(index) => {
                        let (mut note, start, end) = parse_note(block, last_start, last_end, true)?;
                        note.index = index;
                        project.notes.push(note);
                        last_start = start;
                        last_end = end;
                    }
                    None => project
                        .warnings
                        .push(format!("第 {} 行: 未知段 {}", block.line, header)),
                },
            }
        }

        if project.notes.is_empty() {
            project.warnings.push("文件里没有音符".to_owned());
        }

        project.warnings.sort();
        project.warnings.dedup();
        Ok(project)
    }

    /// 读取文件，自动处理 BOM 与 Shift-JIS。
    pub fn load(path: impl AsRef<Path>) -> Result<Self, LoadError> {
        let bytes = std::fs::read(path)?;
        let decoded = text::decode(&bytes);
        let mut project = Self::parse(&decoded.text)?;
        project.encoding = decoded.encoding;
        Ok(project)
    }

    /// 最后一个音符结束位置（tick）。
    pub fn duration_ticks(&self) -> u64 {
        // 取所有音符的最大终点：音符块不按 start 排序时，只看最后一个会截掉尾部。
        self.notes.iter().map(UstNote::end_tick).max().unwrap_or(0)
    }
}

// ---------------------------------------------------------------------------
// 解析实现
// ---------------------------------------------------------------------------

struct RawBlock {
    header: String,
    line: usize,
    lines: Vec<(usize, String)>,
}

fn split_blocks(src: &str) -> Result<Vec<RawBlock>, UstError> {
    let mut blocks: Vec<RawBlock> = Vec::new();
    let mut current: Option<RawBlock> = None;

    for (idx, raw_line) in src.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        if line.starts_with('[') && line.ends_with(']') {
            if let Some(block) = current.take() {
                blocks.push(block);
            }
            current = Some(RawBlock {
                header: line.to_owned(),
                line: line_no,
                lines: Vec::new(),
            });
            continue;
        }

        match current.as_mut() {
            Some(block) => block.lines.push((line_no, line.to_owned())),
            None => {
                return Err(UstError::new(
                    line_no,
                    "第一个 [#...] 段之前出现了内容，文件可能不是 UST",
                ))
            }
        }
    }

    if let Some(block) = current.take() {
        blocks.push(block);
    }

    if blocks.is_empty() {
        return Err(UstError::new(1, "文件里没有任何 [#...] 段"));
    }

    Ok(blocks)
}

fn note_index(header: &str) -> Option<u32> {
    let inner = header.strip_prefix("[#")?.strip_suffix(']')?;
    if inner.is_empty() || !inner.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    inner.parse().ok()
}

fn parse_settings(block: &RawBlock, project: &mut UstProject) -> Result<(), UstError> {
    for (line_no, line) in &block.lines {
        let Some((key, value)) = split_kv(line) else {
            project
                .warnings
                .push(format!("第 {line_no} 行: 设置项缺少 '='，已跳过"));
            continue;
        };
        let value = value.trim();
        match key {
            "Tempo" => match parse_f32(value) {
                Some(v) if v > 0.0 => project.settings.tempo = v,
                _ => project
                    .warnings
                    .push(format!("第 {line_no} 行: 非法 Tempo `{value}`")),
            },
            "Tracks" => {
                if let Some(v) = parse_f32(value) {
                    project.settings.tracks = v.max(1.0) as u32;
                }
            }
            "ProjectName" => project.settings.project_name = value.to_owned(),
            "VoiceDir" => project.settings.voice_dir = Some(value.to_owned()),
            "OutFile" => project.settings.out_file = Some(value.to_owned()),
            "Mode2" => project.settings.mode2 = value.eq_ignore_ascii_case("true"),
            "Flags" => project.settings.flags = Some(value.to_owned()),
            _ => {
                project
                    .settings
                    .extras
                    .insert(key.to_owned(), value.to_owned());
            }
        }
    }
    Ok(())
}

/// 解析一个音符块；返回 (音符, 起始 tick, 结束 tick)。
fn parse_note(
    block: &RawBlock,
    prev_start: u64,
    prev_end: u64,
    require_length: bool,
) -> Result<(UstNote, u64, u64), UstError> {
    let mut lyric = String::new();
    let mut note_num = 60i32;
    let mut length: Option<u64> = None;
    let mut delta: Option<i64> = None;
    let mut duration: Option<u64> = None;
    let mut velocity = None;
    let mut intensity = None;
    let mut modulation = None;
    let mut pre_utterance = None;
    let mut voice_overlap = None;
    let mut tempo = None;
    let mut flags = None;
    let mut envelope = None;
    let mut vibrato = None;
    let mut extras = BTreeMap::new();

    let mut raw_lines: Vec<String> = Vec::new();
    let mut pbs = String::new();
    let mut pbw = String::new();
    let mut pby = String::new();
    let mut pbm = String::new();

    for (line_no, line) in &block.lines {
        let Some((key, value)) = split_kv(line) else {
            return Err(UstError::new(
                *line_no,
                format!("音符字段缺少 '='：`{line}`"),
            ));
        };
        let value = value.trim();
        raw_lines.push(line.to_string());
        match key {
            "Length" => {
                if let Some(v) = parse_f32(value) {
                    length = Some(v.max(0.0) as u64);
                }
            }
            "Delta" => {
                if let Some(v) = parse_f32(value) {
                    delta = Some(v as i64);
                }
            }
            "Duration" => {
                if let Some(v) = parse_f32(value) {
                    duration = Some(v.max(0.0) as u64);
                }
            }
            "Lyric" => lyric = value.trim_start_matches('?').to_owned(),
            "NoteNum" => {
                if let Some(v) = parse_f32(value) {
                    note_num = v as i32;
                }
            }
            "Velocity" => velocity = parse_f32(value).map(|v| v as i32),
            "Intensity" => intensity = parse_f32(value).map(|v| v as i32),
            "Modulation" => modulation = parse_f32(value).map(|v| v as i32),
            "PreUtterance" => pre_utterance = parse_f32(value),
            "VoiceOverlap" => voice_overlap = parse_f32(value),
            "Tempo" => tempo = parse_f32(value),
            "Flags" => flags = Some(value.to_owned()),
            "Envelope" => envelope = Some(parse_envelope(value)),
            "VBR" => vibrato = Some(parse_vibrato(value)),
            "PBS" => pbs = value.to_owned(),
            "PBW" => pbw = value.to_owned(),
            "PBY" => pby = value.to_owned(),
            "PBM" => pbm = value.to_owned(),
            _ => {
                extras.insert(key.to_owned(), value.to_owned());
            }
        }
    }

    if require_length && length.is_none() && duration.is_none() {
        return Err(UstError::new(
            block.line,
            format!("音符段 {} 缺少 Length", block.header),
        ));
    }

    // UST 2.0: Delta 相对"上一音符起点"；旧版: 紧接上一音符结束。
    let (start_tick, length_ticks) = match (delta, duration, length) {
        (Some(d), Some(dur), _) => {
            let start = (prev_start as i64 + d).max(0) as u64;
            (start, dur)
        }
        (_, dur, len) => (prev_end, dur.or(len).unwrap_or(0)),
    };

    let pitch = if !pbs.is_empty() || !pbw.is_empty() || !pby.is_empty() {
        Some(parse_pitch_bend(&pbs, &pbw, &pby, &pbm))
    } else {
        None
    };

    let note = UstNote {
        index: 0,
        start_tick,
        length_ticks,
        lyric,
        note_num,
        velocity,
        intensity,
        modulation,
        pre_utterance,
        voice_overlap,
        tempo,
        flags,
        pitch,
        envelope,
        vibrato,
        extras,
        raw_lines,
    };

    Ok((note, start_tick, start_tick + length_ticks))
}

fn split_kv(line: &str) -> Option<(&str, &str)> {
    line.split_once('=').map(|(k, v)| (k.trim(), v))
}

fn parse_f32(s: &str) -> Option<f32> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    s.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn parse_envelope(value: &str) -> Envelope {
    let percentage = value.contains('%');
    let nums: Vec<Option<f32>> = value
        .split(',')
        .map(|p| {
            let p = p.trim();
            if p == "%" {
                None
            } else {
                parse_f32(p)
            }
        })
        .collect();

    let get = |i: usize, default: f32| nums.get(i).copied().flatten().unwrap_or(default);

    // 扩展段：p4 在 `%` 之后（下标 8），p5=9，v5=10。
    // UTAU 有 4 种写法：7 项（p1,p2,p3,v1,v2,v3,v4）、
    // 9 项（+%,p4）、10 项（+%,p4,p5）、11 项（+%,p4,p5,v5）。
    // 只认 11 项会把 9/10 项的 p4/p5 丢掉，长音符的释放段就消失了。
    let (p4, p5, v5) = (
        nums.get(8).copied().flatten(),
        nums.get(9).copied().flatten(),
        nums.get(10).copied().flatten(),
    );

    Envelope {
        p1: get(0, 0.0),
        p2: get(1, 5.0),
        p3: get(2, 35.0),
        v1: get(3, 0.0),
        v2: get(4, 100.0),
        v3: get(5, 100.0),
        v4: get(6, 0.0),
        percentage,
        p4,
        p5,
        v5,
    }
}

fn parse_vibrato(value: &str) -> Vibrato {
    let nums: Vec<f32> = value
        .split(',')
        .map(|p| parse_f32(p).unwrap_or(0.0))
        .collect();
    let get = |i: usize| nums.get(i).copied().unwrap_or(0.0);
    Vibrato {
        length: get(0),
        period: get(1),
        depth: get(2),
        fade_in: get(3),
        fade_out: get(4),
        shift: get(5),
        drift: get(6),
    }
}

/// UST 的 PBS/PBY 音高单位是 10 音分，1 半音 = 10 个这样的单位。
const TENTHS_PER_SEMITONE: f32 = 10.0;

fn parse_pitch_bend(pbs: &str, pbw: &str, pby: &str, pbm: &str) -> PitchBend {
    let mut bend = PitchBend::default();

    if !pbs.is_empty() {
        let parts: Vec<&str> = if pbs.contains(';') {
            pbs.split(';').collect()
        } else {
            pbs.split(',').collect()
        };
        bend.start_x = parts.first().and_then(|p| parse_f32(p)).unwrap_or(0.0);
        // UST 的 y 是 10 音分（0.1 半音），引擎与编辑器内部用半音。
        bend.start_y = parts.get(1).and_then(|p| parse_f32(p)).unwrap_or(0.0) / TENTHS_PER_SEMITONE;
    }

    bend.widths = pbw
        .split(',')
        .filter(|p| !p.trim().is_empty())
        .map(|p| parse_f32(p).unwrap_or(0.0))
        .collect();
    bend.pitches = pby
        .split(',')
        .filter(|p| !p.trim().is_empty())
        .map(|p| parse_f32(p).unwrap_or(0.0) / TENTHS_PER_SEMITONE)
        .collect();
    // PBW / PBY 长度不一致时补齐，保证 points() 不越界。
    while bend.pitches.len() < bend.widths.len() {
        bend.pitches.push(0.0);
    }

    // PBM 字母含义：s=直线、r=R 型、j=J 型，省略/未知 = S 型（UTAU 的「曲線」）。
    bend.shapes = pbm
        .split(',')
        .map(|p| match p.trim().to_ascii_lowercase().as_str() {
            "s" => PitchShape::Linear,
            "r" => PitchShape::R,
            "j" => PitchShape::J,
            _ => PitchShape::S,
        })
        .collect();

    bend
}

/// 保存时每个音符需要的最小信息。
pub struct UstNoteOut<'a> {
    pub start_tick: u64,
    pub length_ticks: u64,
    pub note_num: i32,
    pub lyric: &'a str,
    /// 原样写回的附加行（PBS / PBW / Envelope / VBR / Velocity ...）
    pub extras: &'a str,
}

/// 生成 UST 文本（UST 2.0：Delta + Duration，允许音符重叠/留空）。
pub fn write_ust(notes: &[UstNoteOut<'_>], tempo: f32, project_name: &str) -> String {
    let mut out = String::new();
    out.push_str("[#VERSION]\nUST Version1.2\n[#SETTING]\n");
    out.push_str(&format!("Tempo={:.2}\nTracks=1\n", tempo.max(1.0)));
    if !project_name.is_empty() {
        out.push_str(&format!("ProjectName={project_name}\n"));
    }
    out.push_str("Mode2=True\n");

    let mut prev_start: i64 = 0;
    for (i, note) in notes.iter().enumerate() {
        let delta = note.start_tick as i64 - prev_start;
        prev_start = note.start_tick as i64;
        out.push_str(&format!(
            "[#{i:04}]\nDelta={delta}\nDuration={}\nLength={}\nLyric={}\nNoteNum={}\n",
            note.length_ticks, note.length_ticks, note.lyric, note.note_num
        ));
        for line in note.extras.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            // 这些字段由写出行生成，避免重复；Tempo（曲中变速）要保留
            let key = line.split('=').next().unwrap_or("").trim();
            if matches!(key, "Length" | "Delta" | "Duration" | "Lyric" | "NoteNum") {
                continue;
            }
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str("[#TRACKEND]\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
[#VERSION]
UST Version1.2
[#SETTING]
Tempo=120.00
Tracks=1
ProjectName=握手测试
VoiceDir=C:\\voice
Mode2=True
UnknownSetting=42
[#0000]
Length=480
Lyric=か
NoteNum=60
PreUtterance=25.5
[#0001]
Length=240
Lyric=R
NoteNum=60
[#0002]
Length=480
Lyric=?き
NoteNum=62
PBS=-40;0.5
PBW=60,90
PBY=0.5,-0.3
PBM=,r
Envelope=0,5,35,0,100,100,0,%
VBR=0,180,25,0,100,0,0
[#TRACKEND]
";

    #[test]
    fn flags_parse_letters_and_numbers() {
        let f = super::parse_flags("g-5H30Y0B75");
        assert_eq!(f.g, Some(-5.0));
        assert_eq!(f.h, Some(30.0));
        assert_eq!(f.y, Some(0.0));
        assert_eq!(f.bre, Some(75.0));
        assert!(!f.no_formant);
        assert!(super::parse_flags("N").no_formant);
    }

    #[test]
    fn parses_settings_and_notes() {
        let p = UstProject::parse(SAMPLE).expect("parse");
        assert_eq!(p.settings.tempo, 120.0);
        assert_eq!(p.settings.project_name, "握手测试");
        assert!(p.settings.mode2);
        assert_eq!(p.settings.extras.get("UnknownSetting").map(String::as_str), Some("42"));

        assert_eq!(p.notes.len(), 3);
        assert_eq!(p.notes[0].start_tick, 0);
        assert_eq!(p.notes[0].length_ticks, 480);
        assert_eq!(p.notes[0].lyric, "か");
        assert_eq!(p.notes[0].note_num, 60);
        assert_eq!(p.notes[0].pre_utterance, Some(25.5));

        // 休止符，长度照常推进
        assert!(p.notes[1].is_rest());
        assert_eq!(p.notes[1].start_tick, 480);
        assert_eq!(p.notes[2].start_tick, 720);
        assert_eq!(p.notes[2].lyric, "き"); // 前导 '?' 被去掉
        assert_eq!(p.duration_ticks(), 1200);
    }

    #[test]
    fn parses_pitch_envelope_vibrato() {
        let p = UstProject::parse(SAMPLE).unwrap();
        let note = &p.notes[2];

        let pitch = note.pitch.as_ref().expect("pitch");
        assert_eq!(pitch.start_x, -40.0);
        assert_eq!(pitch.start_y, 0.05);   // UST 的 0.5 = 5 音分
        assert_eq!(pitch.widths, vec![60.0, 90.0]);
        let points = pitch.points();
        assert_eq!(points.len(), 3);
        assert_eq!(points[1].x, 20.0);
        assert_eq!(points[1].y, 0.05);
        assert_eq!(points[2].x, 110.0);
        // PBM 按段下标对齐：第 0 段（点 0→1）省略 = S 型，第 1 段 `r` = R 型
        assert_eq!(points[0].shape, PitchShape::S);
        assert_eq!(points[1].shape, PitchShape::R);

        let env = note.envelope.as_ref().expect("envelope");
        assert!(env.percentage);
        assert_eq!(env.v3, 100.0);
        assert_eq!(env.p2, 5.0);

        let vbr = note.vibrato.expect("vibrato");
        assert_eq!(vbr.period, 180.0);
        assert_eq!(vbr.depth, 25.0);
    }

    #[test]
    fn mode2_delta_duration() {
        let src = "\
[#0000]
Delta=0
Duration=480
Length=999
Lyric=a
NoteNum=60
[#0001]
Delta=120
Duration=240
Length=999
Lyric=i
NoteNum=62
";
        let p = UstProject::parse(src).unwrap();
        assert_eq!(p.notes[0].start_tick, 0);
        assert_eq!(p.notes[0].length_ticks, 480);
        assert_eq!(p.notes[1].start_tick, 120); // 相对上一音符起点
        assert_eq!(p.notes[1].length_ticks, 240);
    }

    #[test]
    fn missing_length_is_an_error() {
        let src = "[#0000]\nLyric=a\nNoteNum=60\n";
        let err = UstProject::parse(src).unwrap_err();
        assert!(err.message.contains("缺少 Length"), "{err}");
    }

    #[test]
    fn crlf_and_bom_are_handled() {
        let src = "\u{feff}[#SETTING]\r\nTempo=90\r\n[#0000]\r\nLength=96\r\nLyric=a\r\n";
        let p = UstProject::parse(src).unwrap();
        assert_eq!(p.settings.tempo, 90.0);
        assert_eq!(p.notes[0].length_ticks, 96);
    }

    #[test]
    fn write_roundtrip_preserves_pitch_and_envelope() {
        let p = UstProject::parse(SAMPLE).unwrap();
        let extras: Vec<String> = p.notes.iter().map(|n| n.raw_lines.join("\n")).collect();
        let outs: Vec<UstNoteOut> = p
            .notes
            .iter()
            .zip(extras.iter())
            .map(|(n, e)| UstNoteOut {
                start_tick: n.start_tick,
                length_ticks: n.length_ticks,
                note_num: n.note_num,
                lyric: &n.lyric,
                extras: e,
            })
            .collect();
        let text = write_ust(&outs, p.settings.tempo, "回写测试");
        let back = UstProject::parse(&text).unwrap();

        assert_eq!(back.notes.len(), p.notes.len());
        assert_eq!(back.settings.tempo, 120.0);
        assert_eq!(back.notes[2].note_num, 62);
        assert_eq!(back.notes[2].lyric, "き");
        // PBS/PBW/PBY/PBM 与 Envelope/VBR 都应保留
        let pitch = back.notes[2].pitch.as_ref().expect("pitch preserved");
        assert_eq!(pitch.points().len(), 3);
        assert!(back.notes[2].envelope.is_some());
        assert!(back.notes[2].vibrato.is_some());
        // 休止符
        assert!(back.notes[1].is_rest());
    }

    #[test]
    fn tempo_changes_survive_roundtrip() {
        // 曲中变速（音符级 Tempo）必须原样写回，否则存一次盘速度变化就没了
        let src = "\
[#SETTING]
Tempo=120
[#0000]
Length=480
Lyric=a
NoteNum=60
[#0001]
Length=480
Lyric=a
NoteNum=60
Tempo=240
";
        let p = UstProject::parse(src).unwrap();
        assert_eq!(p.notes[1].tempo, Some(240.0));
        let extras: Vec<String> = p.notes.iter().map(|n| n.raw_lines.join("\n")).collect();
        let outs: Vec<UstNoteOut> = p
            .notes
            .iter()
            .zip(extras.iter())
            .map(|(n, e)| UstNoteOut {
                start_tick: n.start_tick,
                length_ticks: n.length_ticks,
                note_num: n.note_num,
                lyric: &n.lyric,
                extras: e,
            })
            .collect();
        let text = write_ust(&outs, p.settings.tempo, "");
        let back = UstProject::parse(&text).unwrap();
        assert_eq!(back.notes[1].tempo, Some(240.0), "曲中变速丢失");
    }

    #[test]
    fn envelope_keeps_p4_and_p5_without_v5() {
        // 9 项写法 p1,p2,p3,v1,v2,v3,v4,%,p4 和 10 项写法都必须保留 p4/p5
        let src = "\
[#0000]
Length=480
Lyric=a
NoteNum=60
Envelope=0,5,35,0,100,100,0,%,0,10
";
        let p = UstProject::parse(src).unwrap();
        let env = p.notes[0].envelope.as_ref().unwrap();
        assert_eq!(env.p4, Some(0.0));
        assert_eq!(env.p5, Some(10.0));
        assert_eq!(env.v5, None);
    }

    #[test]
    fn rejects_non_ust_text() {
        assert!(UstProject::parse("hello world\n").is_err());
        assert!(UstProject::parse("").is_err());
    }

    #[test]
    fn unknown_note_keys_go_to_extras() {
        let src = "[#0000]\nLength=96\nLyric=a\nMyPluginParam=7\n";
        let p = UstProject::parse(src).unwrap();
        assert_eq!(p.notes[0].extras.get("MyPluginParam").map(String::as_str), Some("7"));
    }
}