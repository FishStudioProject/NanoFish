//! Tempo 映射：把 tick 换算成采样点，支持曲中变速。

use crate::ust::UstProject;

/// Tempo 事件表：tick → BPM，用于把 tick 换算成采样点。
#[derive(Debug, Clone)]
pub struct TempoMap {
    /// 按 tick 升序；第一个事件固定为 0。
    pub events: Vec<(u64, f32)>,
    pub ticks_per_beat: u32,
}

impl TempoMap {
    pub fn from_project(project: &UstProject, ticks_per_beat: u32) -> Self {
        let mut events = vec![(0u64, project.settings.tempo.max(1.0))];
        for note in &project.notes {
            if let Some(t) = note.tempo {
                let t = t.max(1.0);
                if note.start_tick == 0 {
                    events[0].1 = t;
                } else if let Some(last) = events.last_mut().filter(|(tick, _)| *tick == note.start_tick) {
                    last.1 = t;
                } else {
                    events.push((note.start_tick, t));
                }
            }
        }
        events.sort_by_key(|(tick, _)| *tick);
        Self { events, ticks_per_beat }
    }

    pub fn bpm_at(&self, tick: u64) -> f32 {
        let mut bpm = self.events[0].1;
        for (t, value) in &self.events {
            if *t <= tick {
                bpm = *value;
            } else {
                break;
            }
        }
        bpm
    }

    /// `[from, to)` 区间对应的采样数（按事件分段积分）。
    pub fn samples_between(&self, from: u64, to: u64, sample_rate: u32) -> f64 {
        if to <= from {
            return 0.0;
        }
        let mut samples = 0.0f64;
        let mut cursor = from;
        let mut i = 0usize;
        while cursor < to {
            let bpm = self.bpm_at(cursor);
            // 下一段边界：下一个 tempo 事件或终点
            let next_event = self
                .events
                .iter()
                .skip(i)
                .find(|(t, _)| *t > cursor)
                .map(|(t, _)| *t)
                .unwrap_or(to)
                .min(to);
            let ticks = (next_event - cursor) as f64;
            samples += ticks * (sample_rate as f64 * 60.0 / bpm as f64) / self.ticks_per_beat as f64;
            cursor = next_event;
            i += 1;
            if i > self.events.len() + 1 {
                break;
            }
        }
        samples
    }

    /// tick 对应的采样点（从 0 起算）。
    pub fn samples_at(&self, tick: u64, sample_rate: u32) -> f64 {
        self.samples_between(0, tick, sample_rate)
    }
}


#[cfg(test)]
mod tests {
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

    #[test]
    fn tempo_map_integrates_across_changes() {
        let p = project(&[("a", 480, 60, None), ("a", 480, 60, Some(240.0))]);
        let map = TempoMap::from_project(&p, 480);
        // 第一拍 120BPM = 0.5s = 24000 采样；第二拍 240BPM = 0.25s = 12000
        assert!((map.samples_at(480, 48_000) - 24_000.0).abs() < 1.0);
        assert!((map.samples_at(960, 48_000) - 36_000.0).abs() < 1.0);
        assert!((map.samples_between(480, 960, 48_000) - 12_000.0).abs() < 1.0);
    }

    #[test]
    fn tempo_map_constant_when_no_events() {
        let p = project(&[("a", 960, 60, None)]);
        let map = TempoMap::from_project(&p, 480);
        // 2 拍 @120BPM = 1s
        assert!((map.samples_at(960, 48_000) - 48_000.0).abs() < 1.0);
    }
}
