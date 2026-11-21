//! 多音源库：扫描一个目录下的多个 UTAU 音源（每个子目录含 `oto.ini`）。

use std::path::{Path, PathBuf};

use crate::voicebank::{BankKind, Voicebank};

#[derive(Debug, Clone)]
pub struct BankSummary {
    pub dir: PathBuf,
    pub name: String,
    pub kind: BankKind,
    pub alias_count: usize,
}

/// 扫描音源库根目录：根目录本身是音源时也会被收录。
///
/// 不做递归（避免把采样子目录误当音源），只看一级子目录和根目录。
pub fn scan(root: impl AsRef<Path>) -> Vec<BankSummary> {
    let root = root.as_ref();
    let mut out = Vec::new();

    let mut candidates: Vec<PathBuf> = Vec::new();
    if root.join("oto.ini").is_file() {
        candidates.push(root.to_path_buf());
    }
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && path.join("oto.ini").is_file() {
                candidates.push(path);
            }
        }
    }
    candidates.sort();

    for dir in candidates {
        if let Ok(vb) = Voicebank::open(&dir) {
            out.push(BankSummary {
                name: if vb.character.name.is_empty() {
                    dir.file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default()
                } else {
                    vb.character.name.clone()
                },
                kind: vb.kind,
                alias_count: vb.alias_count(),
                dir,
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_nested_banks() {
        let root = std::env::temp_dir().join("nanofish-library-test");
        let _ = std::fs::remove_dir_all(&root);
        for (name, kind_line, char_name) in [
            ("alpha", "a.wav=a,0,0,0,0,0\n", "Alpha"),
            ("beta", "b.wav=- a,0,0,0,0,0\n", "Beta"),
        ] {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("oto.ini"), kind_line).unwrap();
            std::fs::write(dir.join("character.txt"), format!("name={char_name}\n")).unwrap();
        }

        let banks = scan(&root);
        assert_eq!(banks.len(), 2);
        assert_eq!(banks[0].name, "Alpha");
        assert_eq!(banks[0].kind, BankKind::Cv);
        assert_eq!(banks[0].alias_count, 1);
        assert_eq!(banks[1].name, "Beta");
        assert_eq!(banks[1].kind, BankKind::Vcv);
    }

    #[test]
    fn empty_dir_returns_empty() {
        let root = std::env::temp_dir().join("nanofish-library-empty");
        std::fs::create_dir_all(&root).unwrap();
        assert!(scan(&root).is_empty());
    }
}
