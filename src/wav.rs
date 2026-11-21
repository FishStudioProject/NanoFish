//! 最小 WAV 读写：只处理渲染需要的场景（16-bit PCM / 32-bit float，
//! 单声道或立体声，立体声下混为单声道）。

use std::fmt;
use std::io::Write;
use std::path::Path;

#[derive(Debug)]
pub enum WavError {
    Io(std::io::Error),
    Format(String),
}

impl fmt::Display for WavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WavError::Io(e) => write!(f, "{e}"),
            WavError::Format(m) => write!(f, "不是可用的 WAV: {m}"),
        }
    }
}

impl std::error::Error for WavError {}

impl From<std::io::Error> for WavError {
    fn from(e: std::io::Error) -> Self {
        WavError::Io(e)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Wav {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
}

impl Wav {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, WavError> {
        let bytes = std::fs::read(path)?;
        Self::parse(&bytes)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, WavError> {
        if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err(WavError::Format("缺少 RIFF/WAVE 头".into()));
        }

        let mut pos = 12usize;
        let mut fmt: Option<(u16, u16, u32, u16)> = None; // format, channels, rate, bits
        let mut data: Option<&[u8]> = None;

        while pos + 8 <= bytes.len() {
            let id = &bytes[pos..pos + 4];
            let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
            let body_start = pos + 8;
            let body_end = body_start.checked_add(size).ok_or_else(|| {
                WavError::Format("chunk 长度溢出".into())
            })?;
            if body_end > bytes.len() {
                return Err(WavError::Format("chunk 长度超出文件".into()));
            }
            let body = &bytes[body_start..body_end];

            match id {
                b"fmt " => {
                    if body.len() < 16 {
                        return Err(WavError::Format("fmt chunk 过短".into()));
                    }
                    let format = u16::from_le_bytes(body[0..2].try_into().unwrap());
                    let channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
                    let rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
                    let bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
                    fmt = Some((format, channels, rate, bits));
                }
                b"data" => data = Some(body),
                _ => {}
            }

            // chunk 按偶数对齐
            pos = body_end + (size & 1);
        }

        let (format, channels, sample_rate, bits) =
            fmt.ok_or_else(|| WavError::Format("缺少 fmt chunk".into()))?;
        let data = data.ok_or_else(|| WavError::Format("缺少 data chunk".into()))?;
        if channels == 0 {
            return Err(WavError::Format("声道数为 0".into()));
        }

        let channels = channels as usize;
        let mut samples = Vec::new();
        match (format, bits) {
            (1, 16) => {
                let frame_bytes = 2 * channels;
                for frame in data.chunks_exact(frame_bytes) {
                    let mut acc = 0.0f32;
                    for c in 0..channels {
                        let v = i16::from_le_bytes([frame[c * 2], frame[c * 2 + 1]]);
                        acc += v as f32 / 32768.0;
                    }
                    samples.push(acc / channels as f32);
                }
            }
            (3, 32) => {
                let frame_bytes = 4 * channels;
                for frame in data.chunks_exact(frame_bytes) {
                    let mut acc = 0.0f32;
                    for c in 0..channels {
                        let b = &frame[c * 4..c * 4 + 4];
                        acc += f32::from_le_bytes(b.try_into().unwrap());
                    }
                    samples.push(acc / channels as f32);
                }
            }
            _ => {
                return Err(WavError::Format(format!(
                    "暂不支持 format={format} bits={bits}（仅 PCM16 / float32）"
                )))
            }
        }

        Ok(Wav {
            sample_rate,
            samples,
        })
    }

    /// 写 16-bit PCM 单声道。
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), WavError> {
        let mut file = std::fs::File::create(path)?;
        let data_len = (self.samples.len() * 2) as u32;
        file.write_all(b"RIFF")?;
        file.write_all(&(36 + data_len).to_le_bytes())?;
        file.write_all(b"WAVE")?;
        file.write_all(b"fmt ")?;
        file.write_all(&16u32.to_le_bytes())?;
        file.write_all(&1u16.to_le_bytes())?; // PCM
        file.write_all(&1u16.to_le_bytes())?; // mono
        file.write_all(&self.sample_rate.to_le_bytes())?;
        let byte_rate = self.sample_rate * 2;
        file.write_all(&byte_rate.to_le_bytes())?;
        file.write_all(&2u16.to_le_bytes())?; // block align
        file.write_all(&16u16.to_le_bytes())?; // bits
        file.write_all(b"data")?;
        file.write_all(&data_len.to_le_bytes())?;
        for s in &self.samples {
            let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            file.write_all(&v.to_le_bytes())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_pcm16_mono() {
        let dir = std::env::temp_dir().join("nanofish-wav-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.wav");

        let wav = Wav {
            sample_rate: 44_100,
            samples: (0..100)
                .map(|i| (i as f32 / 100.0 * std::f32::consts::TAU).sin() * 0.5)
                .collect(),
        };
        wav.save(&path).unwrap();

        let back = Wav::load(&path).unwrap();
        assert_eq!(back.sample_rate, 44_100);
        assert_eq!(back.samples.len(), 100);
        for (a, b) in wav.samples.iter().zip(back.samples.iter()) {
            assert!((a - b).abs() < 1.0 / 32767.0 * 2.0, "{a} vs {b}");
        }
    }

    #[test]
    fn downmixes_stereo() {
        // 手工拼一个立体声 PCM16：左 +0.5，右 -0.5，期望下混为 0
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36u32 + 8).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&16384i16.to_le_bytes()); // L +0.5
        bytes.extend_from_slice(&(-16384i16).to_le_bytes()); // R -0.5

        let wav = Wav::parse(&bytes).unwrap();
        assert_eq!(wav.samples.len(), 1);
        assert!(wav.samples[0].abs() < 0.01);
    }

    #[test]
    fn rejects_garbage() {
        assert!(Wav::parse(b"not a wav file at all").is_err());
    }
}