//! 用真实文件跑一遍"读盘 + 编码探测 + 解析"的完整链路。

use nanofish::oto::OtoBank;
use nanofish::ust::UstProject;

#[test]
fn loads_utf8_ust_fixture() {
    let p = UstProject::load("tests/data/handshake.ust").expect("load handshake.ust");
    assert_eq!(p.encoding, "utf-8");
    assert_eq!(p.settings.tempo, 132.0);
    assert_eq!(p.settings.project_name, "握手测试");
    assert_eq!(p.notes.len(), 4);
    assert_eq!(p.notes[1].pitch.as_ref().map(|b| b.points().len()), Some(3));
    assert_eq!(p.duration_ticks(), 1680);
}

#[test]
fn loads_shift_jis_ust_fixture() {
    let p = UstProject::load("tests/data/shift_jis.ust").expect("load shift_jis.ust");
    assert_eq!(p.encoding, "shift_jis");
    assert_eq!(p.settings.project_name, "シフトジス");
    assert_eq!(p.notes[0].lyric, "あ");
    assert_eq!(p.notes[1].note_num, 62);
}

#[test]
fn loads_oto_fixture() {
    let bank = OtoBank::load("tests/data/oto.ini").expect("load oto.ini");
    assert_eq!(bank.len(), 7);
    let ka = bank.find("- か").expect("alias - か");
    assert_eq!(ka.offset_ms, 700.0);
    assert_eq!(ka.preutterance_ms, 300.0);
    assert!(ka.cutoff_is_relative());
}

#[test]
fn missing_file_is_io_error() {
    assert!(UstProject::load("tests/data/does-not-exist.ust").is_err());
}