//! 端到端：UST + oto.ini + 音源目录 → 整首歌的 PCM。

use nanofish::oto::OtoBank;
use nanofish::render::{render_from_dir, RenderOptions};
use nanofish::ust::UstProject;

#[test]
fn renders_demo_song_from_files() {
    let project = UstProject::load("tests/data/demo.ust").expect("demo.ust");
    let bank = OtoBank::load("tests/data/voicebank/oto.ini").expect("oto.ini");

    let out = render_from_dir(
        &project,
        &bank,
        "tests/data/voicebank",
        &RenderOptions::default(),
    );

    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    assert_eq!(out.rendered_notes, 8);
    assert_eq!(out.skipped_notes, 0);
    // 120 BPM、8 个 240 tick 音符 → 2.0 秒
    assert_eq!(out.samples.len(), 96_000);

    let rms = (out.samples.iter().map(|s| s * s).sum::<f32>() / out.samples.len() as f32).sqrt();
    assert!(rms > 0.05, "整体几乎无声: rms = {rms}");

    let peak = out.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(peak <= 0.991, "未做归一化，peak = {peak}");

    // 每个音符区间都应该有能量（没有掉音）
    for i in 0..8 {
        let start = (i as f32 * 0.25 * 48_000.0) as usize;
        let end = ((i as f32 * 0.25 + 0.22) * 48_000.0) as usize;
        let seg = &out.samples[start..end];
        let note_rms = (seg.iter().map(|s| s * s).sum::<f32>() / seg.len() as f32).sqrt();
        assert!(note_rms > 0.05, "第 {i} 个音符没有声音: rms = {note_rms}");
    }
}

#[test]
fn renders_shift_jis_song_too() {
    let project = UstProject::load("tests/data/shift_jis.ust").expect("shift_jis.ust");
    // 音源里没有「あ」这个别名，应当跳过并给出 warning 而不是崩掉
    let bank = OtoBank::load("tests/data/voicebank/oto.ini").expect("oto.ini");
    let out = render_from_dir(
        &project,
        &bank,
        "tests/data/voicebank",
        &RenderOptions::default(),
    );
    assert_eq!(out.rendered_notes, 0);
    assert_eq!(out.skipped_notes, 2);
    assert_eq!(out.warnings.len(), 2);
    assert_eq!(out.samples.len(), 48_000); // 时长仍然正确
}