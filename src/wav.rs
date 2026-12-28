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

/// ITU-T G.711 A-law → 归一化浮点。
fn alaw_to_f32(byte: u8) -> f32 {
    let a = byte ^ 0x55;
    let sign = if a & 0x80 != 0 { -1.0 } else { 1.0 };
    let exponent = ((a >> 4) & 0x07) as i32;
    let mantissa = (a & 0x0F) as i32;
    let magnitude = if exponent == 0 {
        (mantissa << 4) + 8
    } else {
        ((mantissa << 4) + 264) << (exponent - 1)
    };
    sign * magnitude as f32 / 32768.0
}

/// ITU-T G.711 μ-law → 归一化浮点。
fn ulaw_to_f32(byte: u8) -> f32 {
    let u = !byte;
    let sign = if u & 0x80 != 0 { -1.0 } else { 1.0 };
    let exponent = ((u >> 4) & 0x07) as i32;
    let mantissa = (u & 0x0F) as i32;
    let magnitude = (((mantissa << 3) + 132) << exponent) - 132;
    sign * magnitude as f32 / 32768.0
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
                    let mut format = u16::from_le_bytes(body[0..2].try_into().unwrap());
                    let channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
                    let rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
                    let bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
                    // WAVE_FORMAT_EXTENSIBLE (0xFFFE)：真实格式在 SubFormat GUID 的前两字节。
                    // 很多编辑器的 24/32bit 多声道 WAV 走这种写法，不认会整条报错。
                    if format == 0xFFFE && body.len() >= 26 {
                        format = u16::from_le_bytes(body[24..26].try_into().unwrap());
                    }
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
        // UTAU 音源格式很杂：PCM 8/16/24/32、IEEE float32/64、A-law、μ-law 都有人用。
        // 只认 PCM16 会让大量音源整首静音，所以这里全部支持。
        let bytes_per_sample = (bits as usize + 7) / 8;
        let frame_bytes = bytes_per_sample.checked_mul(channels).unwrap_or(0);
        if frame_bytes == 0 {
            return Err(WavError::Format(format!("bits={bits} 无效")));
        }

        match (format, bits) {
            // PCM 8-bit 是无符号（0..255），其余位深是有符号
            (1, 8) => {
                for frame in data.chunks_exact(frame_bytes) {
                    let mut acc = 0.0f32;
                    for c in 0..channels {
                        let v = frame[c] as f32;
                        acc += (v - 128.0) / 128.0;
                    }
                    samples.push(acc / channels as f32);
                }
            }
            (1, 16) => {
                for frame in data.chunks_exact(frame_bytes) {
                    let mut acc = 0.0f32;
                    for c in 0..channels {
                        let o = c * 2;
                        let v = i16::from_le_bytes([frame[o], frame[o + 1]]);
                        acc += v as f32 / 32768.0;
                    }
                    samples.push(acc / channels as f32);
                }
            }
            (1, 24) => {
                for frame in data.chunks_exact(frame_bytes) {
                    let mut acc = 0.0f32;
                    for c in 0..channels {
                        let o = c * 3;
                        // 小端三字节，符号扩展到 32 位
                        let raw = (frame[o] as i32) | ((frame[o + 1] as i32) << 8) | ((frame[o + 2] as i32) << 16);
                        let v = if raw & 0x800000 != 0 { raw | !0xFFFFFF } else { raw };
                        acc += v as f32 / 8_388_608.0;
                    }
                    samples.push(acc / channels as f32);
                }
            }
            (1, 32) => {
                for frame in data.chunks_exact(frame_bytes) {
                    let mut acc = 0.0f32;
                    for c in 0..channels {
                        let o = c * 4;
                        let v = i32::from_le_bytes([frame[o], frame[o + 1], frame[o + 2], frame[o + 3]]);
                        acc += v as f32 / 2_147_483_648.0;
                    }
                    samples.push(acc / channels as f32);
                }
            }
            (3, 32) => {
                for frame in data.chunks_exact(frame_bytes) {
                    let mut acc = 0.0f32;
                    for c in 0..channels {
                        let o = c * 4;
                        acc += f32::from_le_bytes([frame[o], frame[o + 1], frame[o + 2], frame[o + 3]]);
                    }
                    samples.push(acc / channels as f32);
                }
            }
            (3, 64) => {
                for frame in data.chunks_exact(frame_bytes) {
                    let mut acc = 0.0f32;
                    for c in 0..channels {
                        let o = c * 8;
                        let mut b = [0u8; 8];
                        b.copy_from_slice(&frame[o..o + 8]);
                        acc += f64::from_le_bytes(b) as f32;
                    }
                    samples.push(acc / channels as f32);
                }
            }
            // A-law / μ-law：UTAU 老音源偶见，查表解码
            (6, 8) | (7, 8) => {
                let is_alaw = format == 6;
                for frame in data.chunks_exact(frame_bytes) {
                    let mut acc = 0.0f32;
                    for c in 0..channels {
                        acc += if is_alaw { alaw_to_f32(frame[c]) } else { ulaw_to_f32(frame[c]) };
                    }
                    samples.push(acc / channels as f32);
                }
            }
            _ => {
                return Err(WavError::Format(format!(
                    "暂不支持 format={format} bits={bits}"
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
    fn reads_wave_format_extensible() {
        // WAVE_FORMAT_EXTENSIBLE (0xFFFE)：真实格式在 SubFormat GUID 前两字节
        let data: Vec<u8> = vec![0x00, 0x40, 0x00, 0xC0];
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&0xFFFEu16.to_le_bytes());
        fmt.extend_from_slice(&1u16.to_le_bytes()); // mono
        fmt.extend_from_slice(&48_000u32.to_le_bytes());
        fmt.extend_from_slice(&(96_000u32).to_le_bytes());
        fmt.extend_from_slice(&2u16.to_le_bytes());
        fmt.extend_from_slice(&16u16.to_le_bytes());
        fmt.extend_from_slice(&22u16.to_le_bytes()); // cbSize
        fmt.extend_from_slice(&16u16.to_le_bytes()); // valid bits
        fmt.extend_from_slice(&4u32.to_le_bytes()); // channel mask
        fmt.extend_from_slice(&1u16.to_le_bytes()); // SubFormat = PCM
        fmt.extend_from_slice(&[0u8; 14]);
        let mut body = Vec::new();
        body.extend_from_slice(b"RIFF");
        body.extend_from_slice(&(4u32 + 8 + fmt.len() as u32 + 8 + data.len() as u32).to_le_bytes());
        body.extend_from_slice(b"WAVE");
        body.extend_from_slice(b"fmt ");
        body.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
        body.extend_from_slice(&fmt);
        body.extend_from_slice(b"data");
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(&data);
        let wav = Wav::parse(&body).expect("EXTENSIBLE 应可解码");
        assert_eq!(wav.sample_rate, 48_000);
        assert_eq!(wav.samples.len(), 2);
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

#[cfg(test)]
mod format_tests {
    use super::*;

    /// 构造一个最小 WAV 头 + 指定格式的数据块。
    fn build(format: u16, bits: u16, channels: u16, rate: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        let riff_size = 36 + payload.len() as u32;
        out.extend_from_slice(&riff_size.to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&format.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        let byte_rate = rate * channels as u32 * (bits as u32 / 8);
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&(channels * (bits / 8)).to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn decodes_pcm24() {
        // 0x400000 = 半幅正峰，0xC00000 = 半幅负峰
        let payload = [0x00, 0x00, 0x40, 0x00, 0x00, 0xC0];
        let w = Wav::parse(&build(1, 24, 1, 44_100, &payload)).unwrap();
        assert_eq!(w.samples.len(), 2);
        assert!((w.samples[0] - 0.5).abs() < 0.01, "got {}", w.samples[0]);
        assert!((w.samples[1] + 0.5).abs() < 0.01, "got {}", w.samples[1]);
    }

    #[test]
    fn decodes_pcm8_unsigned() {
        // 8-bit PCM 以 128 为零点
        let payload = [192u8, 64u8];
        let w = Wav::parse(&build(1, 8, 1, 44_100, &payload)).unwrap();
        assert!((w.samples[0] - 0.5).abs() < 0.01, "got {}", w.samples[0]);
        assert!((w.samples[1] + 0.5).abs() < 0.01, "got {}", w.samples[1]);
    }

    #[test]
    fn decodes_pcm32() {
        let payload = [0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0xC0];
        let w = Wav::parse(&build(1, 32, 1, 44_100, &payload)).unwrap();
        assert!((w.samples[0] - 0.5).abs() < 0.01, "got {}", w.samples[0]);
        assert!((w.samples[1] + 0.5).abs() < 0.01, "got {}", w.samples[1]);
    }

    #[test]
    fn decodes_float64() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&0.5f64.to_le_bytes());
        payload.extend_from_slice(&(-0.25f64).to_le_bytes());
        let w = Wav::parse(&build(3, 64, 1, 44_100, &payload)).unwrap();
        assert!((w.samples[0] - 0.5).abs() < 0.001);
        assert!((w.samples[1] + 0.25).abs() < 0.001);
    }

    #[test]
    fn alaw_and_ulaw_match_reference() {
        // 参考值由 ITU-T G.711 公式算得：A-law 0xAA ≈ -0.9844，
        // μ-law 0x00 ≈ -0.9803。用这两个字节可以验证解码表而不是"非零即可"。
        let alaw = Wav::parse(&build(6, 8, 1, 8_000, &[0xAA])).unwrap();
        assert!((alaw.samples[0] + 0.9844).abs() < 0.01, "alaw got {}", alaw.samples[0]);

        let ulaw = Wav::parse(&build(7, 8, 1, 8_000, &[0x00])).unwrap();
        assert!((ulaw.samples[0] + 0.9803).abs() < 0.01, "ulaw got {}", ulaw.samples[0]);
    }

    #[test]
    fn stereo_averages_channels() {
        // 左右分别是 +0.5 / -0.5，混成单声道应为 0
        let payload = [0x00, 0x40, 0x00, 0xC0];
        let w = Wav::parse(&build(1, 16, 2, 44_100, &payload)).unwrap();
        assert_eq!(w.samples.len(), 1);
        assert!(w.samples[0].abs() < 0.001, "got {}", w.samples[0]);
    }
}
}