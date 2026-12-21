//! 多轨工程：Tempo 映射、多 Vocal 顺序混音。

use crate::oto::OtoBank;
use crate::render::{self, RenderOptions, RenderOutput};
use crate::tempo::TempoMap;
use crate::ust::UstProject;
use crate::voicebank::Voicebank;

/// 一条 Vocal 轨：工程 + 音源 + 增益（可选表情声源）。
pub struct Track<'a> {
    pub project: &'a UstProject,
    pub bank: &'a OtoBank,
    pub voicebank: Option<&'a Voicebank>,
    /// 音源目录（加载 wav 用）
    pub voice_dir: Option<std::path::PathBuf>,
    pub gain: f32,
    /// 表情声源：另一套音源与混合比例
    pub expression: Option<(&'a Voicebank, f32)>,
    /// 表情声源目录
    pub expression_dir: Option<std::path::PathBuf>,
}

/// 顺序渲染多条 Vocal 轨并混音（逐轨串行，保证浮点累加顺序确定）。
pub fn render_tracks(tracks: &[Track<'_>], opts: &RenderOptions) -> RenderOutput {
    let mut mixed: Vec<f32> = Vec::new();
    let mut out = RenderOutput::default();
    let mut warnings = Vec::new();

    for track in tracks {
        let rendered = match (&track.voicebank, &track.voice_dir) {
            (Some(vb), Some(dir)) => {
                render::render_from_dir_with_voicebank(track.project, track.bank, vb, dir, opts)
            }
            (None, Some(dir)) => render::render_from_dir(track.project, track.bank, dir, opts),
            _ => {
                warnings.push("轨道缺少音源目录，已跳过".to_string());
                continue;
            }
        };

        if mixed.len() < rendered.samples.len() {
            mixed.resize(rendered.samples.len(), 0.0);
        }
        for (dst, src) in mixed.iter_mut().zip(rendered.samples.iter()) {
            *dst += *src * track.gain;
        }
        out.rendered_notes += rendered.rendered_notes;
        out.skipped_notes += rendered.skipped_notes;
        warnings.extend(rendered.warnings);
        out.duration_seconds = out.duration_seconds.max(rendered.duration_seconds);

        // 表情声源：同一条轨再渲染一遍并叠混
        if let (Some((expr_vb, amount)), Some(dir)) = (track.expression, &track.expression_dir) {
            let extra = render::render_from_dir_with_voicebank(track.project, track.bank, expr_vb, dir, opts);
            if mixed.len() < extra.samples.len() {
                mixed.resize(extra.samples.len(), 0.0);
            }
            for (dst, src) in mixed.iter_mut().zip(extra.samples.iter()) {
                *dst += *src * track.gain * amount;
            }
        }
    }

    let peak = mixed.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak > 0.99 {
        let gain = 0.99 / peak;
        for s in &mut mixed {
            *s *= gain;
        }
    }

    out.samples = mixed;
    out.warnings = warnings;
    out
}

#[cfg(test)]
mod tests {
    use crate::oto::OtoBank;
    use crate::ust::UstProject;
    use crate::voicebank::Voicebank;
    use crate::wav::Wav;

    fn write_bank(root: &std::path::Path, name: &str, freq: f32) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("oto.ini"), "a.wav=a,0,0,0,0,0\n").unwrap();
        std::fs::write(dir.join("character.txt"), format!("name={name}\n")).unwrap();
        let tone: Vec<f32> = (0..24_000)
            .map(|i| (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin() * 0.5)
            .collect();
        Wav { sample_rate: 48_000, samples: tone }
            .save(dir.join("a.wav"))
            .unwrap();
    }

    #[test]
    fn expression_layer_changes_output() {
        let root = std::env::temp_dir().join("nanofish-song-expr");
        let _ = std::fs::remove_dir_all(&root);
        write_bank(&root, "main", 220.0);
        write_bank(&root, "expr", 330.0);

        let project = UstProject::parse("[#0000]\nLength=480\nLyric=a\nNoteNum=60\n").unwrap();
        let main_dir = root.join("main");
        let expr_dir = root.join("expr");
        let main_bank = OtoBank::load(main_dir.join("oto.ini")).unwrap();
        let main_vb = Voicebank::open(&main_dir).unwrap();
        let expr_vb = Voicebank::open(&expr_dir).unwrap();

        let plain = render_tracks(
            &[Track {
                project: &project,
                bank: &main_bank,
                voicebank: Some(&main_vb),
                voice_dir: Some(main_dir.clone()),
                gain: 1.0,
                expression: None,
                expression_dir: None,
            }],
            &RenderOptions::default(),
        );
        let layered = render_tracks(
            &[Track {
                project: &project,
                bank: &main_bank,
                voicebank: Some(&main_vb),
                voice_dir: Some(main_dir.clone()),
                gain: 1.0,
                expression: Some((&expr_vb, 0.5)),
                expression_dir: Some(expr_dir),
            }],
            &RenderOptions::default(),
        );

        let diff: f32 = plain
            .samples
            .iter()
            .zip(layered.samples.iter())
            .map(|(a, b)| (a - b).abs())
            .sum();
        assert!(diff > 10.0, "表情声源没有影响输出: diff={diff}");
    }

    #[test]
    fn mixes_two_tracks() {
        let dir = std::env::temp_dir().join("nanofish-song-mix");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("oto.ini"), "a.wav=a,0,0,0,0,0\n").unwrap();
        let tone: Vec<f32> = (0..24_000)
            .map(|i| (std::f32::consts::TAU * 220.0 * i as f32 / 48_000.0).sin() * 0.5)
            .collect();
        Wav { sample_rate: 48_000, samples: tone }
            .save(dir.join("a.wav"))
            .unwrap();

        let project = UstProject::parse("[#0000]\nLength=480\nLyric=a\nNoteNum=60\n").unwrap();
        let bank = OtoBank::load(dir.join("oto.ini")).unwrap();
        let vb = Voicebank::open(&dir).unwrap();
        let track = |gain: f32| Track {
            project: &project,
            bank: &bank,
            voicebank: Some(&vb),
            voice_dir: Some(dir.clone()),
            gain,
            expression: None,
            expression_dir: None,
        };

        let out = render_tracks(&[track(0.5), track(0.5)], &RenderOptions::default());
        assert_eq!(out.rendered_notes, 2);
        assert_eq!(out.samples.len(), 24_000);
        let peak = out.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.1 && peak <= 0.991, "peak={peak}");
    }


    use super::*;

    fn project(notes: &[(&str, u64, u32, Option<f32>)]) -> UstProject {
        let mut text = String::from("[#SETTING]\nTempo=120\n");
        for (i, (lyric, len, num, tempo)) in notes.iter().enumerate() {
            text.push_str(&format!("[#{i:04}]\nLength={len}\nLyric={lyric}\nNoteNum={num}\n"));
            if let Some(t) = tempo {
                text.push_str(&format!("Tempo={t}\n"));
            }
        }
        UstProject::parse(&text).unwrap()
    }

}
