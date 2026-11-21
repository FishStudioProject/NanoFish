//! 文本解码：UTAU 生态里 UST / oto.ini 可能是 UTF-8（含 BOM），也可能是
//! Shift-JIS（老音源、日文 Windows）。这里统一探测并给出实际使用的编码，
//! 方便解析层在诊断信息里说明"这份文件是什么编码"。

use std::borrow::Cow;

/// 解码结果。
pub struct Decoded {
    pub text: Cow<'static, str>,
    /// `utf-8` / `utf-8-bom` / `shift_jis`
    pub encoding: &'static str,
}

/// 优先按 UTF-8 解码；非法 UTF-8 时回退 Shift-JIS。
///
/// Shift-JIS 解码失败（极少见）会保留替换字符，而不是让整个文件解析崩掉。
pub fn decode(bytes: &[u8]) -> Decoded {
    let bytes = strip_bom(bytes);

    match std::str::from_utf8(bytes) {
        Ok(text) => Decoded {
            text: Cow::Owned(text.to_owned()),
            encoding: "utf-8",
        },
        Err(_) => {
            let (cow, _, _) = encoding_rs::SHIFT_JIS.decode(bytes);
            Decoded {
                text: Cow::Owned(cow.into_owned()),
                encoding: "shift_jis",
            }
        }
    }
}

fn strip_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf8_with_bom() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice("[#VERSION]".as_bytes());
        let d = decode(&bytes);
        assert_eq!(d.encoding, "utf-8");
        assert_eq!(&*d.text, "[#VERSION]");
    }

    #[test]
    fn falls_back_to_shift_jis() {
        // "あ" 的 Shift-JIS 编码
        let d = decode(&[0x82, 0xA0]);
        assert_eq!(d.encoding, "shift_jis");
        assert_eq!(&*d.text, "あ");
    }
}