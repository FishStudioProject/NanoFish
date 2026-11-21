//! 命令行工具：不进 UI 先把解析结果看清楚。
//!
//! ```text
//! nanofish-cli ust  path/to/song.ust
//! nanofish-cli oto  path/to/oto.ini
//! ```

use std::process::ExitCode;

use nanofish::oto::OtoBank;
use nanofish::render::{render_from_dir, RenderOptions};
use nanofish::ust::UstProject;
use nanofish::wav::Wav;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, ust, oto, out] if cmd == "render" => render_song(ust, oto, out, None),
        [cmd, ust, oto, out, dir] if cmd == "render" => render_song(ust, oto, out, Some(dir)),
        [cmd, path] if cmd == "ust" => show_ust(path),
        [cmd, path] if cmd == "oto" => show_oto(path),
        _ => {
            eprintln!(
                "用法:\n  nanofish-cli ust <file.ust>\n  nanofish-cli oto <oto.ini>\n  \
                 nanofish-cli render <song.ust> <oto.ini> <out.wav> [voice_dir]"
            );
            ExitCode::from(2)
        }
    }
}

fn show_ust(path: &str) -> ExitCode {
    let project = match UstProject::load(path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("读取失败: {e}");
            return ExitCode::FAILURE;
        }
    };

    let ticks_per_beat = 480.0;
    let tempo = project.settings.tempo.max(1.0);
    let beats = project.duration_ticks() as f64 / ticks_per_beat;
    let seconds = beats * 60.0 / tempo as f64;
    let rests = project.notes.iter().filter(|n| n.is_rest()).count();

    println!("UST: {path}");
    println!("  编码      : {}", project.encoding);
    println!(
        "  版本      : {}",
        project.version.as_deref().unwrap_or("(未声明)")
    );
    println!(
        "  工程      : {}  Tempo={}  Tracks={}  Mode2={}",
        if project.settings.project_name.is_empty() {
            "(未命名)"
        } else {
            &project.settings.project_name
        },
        tempo,
        project.settings.tracks,
        project.settings.mode2
    );
    println!(
        "  音符      : {} 个（休止 {rests}），{} tick ≈ {beats:.2} 拍 ≈ {seconds:.2} 秒",
        project.notes.len(),
        project.duration_ticks()
    );

    if !project.notes.is_empty() {
        println!("\n  前几个音符:");
        println!("    {:>4} {:>7} {:>7}  {:<6} {:>5}  曲线", "#", "start", "length", "lyric", "note");
        for n in project.notes.iter().take(10) {
            let pitch = n
                .pitch
                .as_ref()
                .map(|p| format!("{} 点", p.points().len()))
                .unwrap_or_else(|| "-".to_owned());
            println!(
                "    {:>4} {:>7} {:>7}  {:<6} {:>5}  {}",
                n.index,
                n.start_tick,
                n.length_ticks,
                if n.is_rest() { "R" } else { &n.lyric },
                note_name(n.note_num),
                pitch
            );
        }
        if project.notes.len() > 10 {
            println!("    …… 其余 {} 个省略", project.notes.len() - 10);
        }
    }

    for w in &project.warnings {
        println!("  ⚠ {w}");
    }
    ExitCode::SUCCESS
}

fn show_oto(path: &str) -> ExitCode {
    let bank = match OtoBank::load(path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("读取失败: {e}");
            return ExitCode::FAILURE;
        }
    };

    println!("oto.ini: {path}");
    println!("  编码  : {}", bank.encoding);
    println!("  条目  : {} 条", bank.len());
    println!("\n  前 5 条:");
    for e in bank.entries.iter().take(5) {
        println!(
            "    {:<10} offset={:>5} cons={:>4} cutoff={:>5} pre={:>4} ovl={:>3}",
            e.alias, e.offset_ms, e.consonant_ms, e.cutoff_ms, e.preutterance_ms, e.overlap_ms
        );
    }
    for w in &bank.warnings {
        println!("  ⚠ {w}");
    }
    ExitCode::SUCCESS
}

/// MIDI 音高名，60 = C4（与 UTAU 一致）。
fn note_name(note_num: i32) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let n = note_num.clamp(0, 127);
    format!("{}{}", NAMES[(n % 12) as usize], n / 12 - 1)
}
fn render_song(ust_path: &str, oto_path: &str, out_path: &str, voice_dir: Option<&str>) -> ExitCode {
    let project = match UstProject::load(ust_path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("读取 UST 失败: {e}");
            return ExitCode::FAILURE;
        }
    };
    let bank = match OtoBank::load(oto_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("读取 oto.ini 失败: {e}");
            return ExitCode::FAILURE;
        }
    };

    let dir = match voice_dir {
        Some(d) => std::path::PathBuf::from(d),
        None => std::path::Path::new(oto_path)
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| std::path::PathBuf::from(".")),
    };

    let opts = RenderOptions::default();
    let result = render_from_dir(&project, &bank, &dir, &opts);

    let wav = Wav {
        sample_rate: opts.sample_rate,
        samples: result.samples,
    };
    if let Err(e) = wav.save(out_path) {
        eprintln!("写出 WAV 失败: {e}");
        return ExitCode::FAILURE;
    }

    println!("渲染完成: {out_path}");
    println!("  音源目录: {}", dir.display());
    println!(
        "  采样率  : {} Hz  时长: {:.2}s  已渲染 {} 个音符（跳过 {}）",
        opts.sample_rate, result.duration_seconds, result.rendered_notes, result.skipped_notes
    );
    for w in &result.warnings {
        println!("  ⚠ {w}");
    }
    ExitCode::SUCCESS
}
