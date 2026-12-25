//! Сводит пакеты звука с общей шкалой времени.
//!
//! У микрофона и у звука программы разные часы, поэтому счёт отсчётов со временем
//! расходится с настоящим временем. Каждая дорожка сверяется с часами системы:
//! большой разрыв закрывается тишиной, медленный уход правится по одному отсчёту.

use std::ops::Range;

use crate::{RATE, TICKS_PER_SEC};

/// Разрыв больше этого — потеря пакетов или смена устройства.
const JUMP: i64 = RATE as i64 * 40 / 1000;
/// Начинаем подправлять при сглаженной ошибке 2 мс…
const START_FIX: f64 = RATE as f64 * 0.002;
/// …и заканчиваем при 0,25 мс.
const STOP_FIX: f64 = RATE as f64 * 0.00025;
const SMOOTHING: f64 = 0.02;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Тишина, вставленная вместо пропусков, в отсчётах.
    pub filled: u64,
    /// Отброшенные отсчёты, которые пришли на уже занятое место.
    pub dropped: u64,
    pub jumps: u64,
    /// Поправки часов по одному отсчёту: плюс — добавлено, минус — убрано.
    pub drift: i64,
}

#[derive(Debug)]
pub struct Timeline {
    origin: i64,
    written: i64,
    error: f64,
    fixing: bool,
    stats: Stats,
    /// Где с прошлого вопроса вставлена тишина, номера отсчётов.
    holes: Vec<Range<u64>>,
}

impl Timeline {
    /// `origin` — общий ноль дорожек по часам системы, в единицах 100 нс.
    pub fn new(origin: i64) -> Self {
        Self { origin, written: 0, error: 0.0, fixing: false, stats: Stats::default(), holes: Vec::new() }
    }

    pub fn written(&self) -> u64 {
        self.written as u64
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// Где звука не было и вставлена тишина. Повторно те же места не отдаёт.
    pub fn take_holes(&mut self) -> Vec<Range<u64>> {
        std::mem::take(&mut self.holes)
    }

    /// Номер отсчёта, который приходится на время `time`.
    pub fn index(&self, time: i64) -> i64 {
        let ticks = i128::from(time - self.origin);
        ((ticks * i128::from(RATE) + i128::from(TICKS_PER_SEC / 2)).div_euclid(i128::from(TICKS_PER_SEC))) as i64
    }

    /// Добавляет пакет; `time` — время его первого отсчёта по часам системы.
    pub fn push(&mut self, time: i64, pcm: &[i16], out: &mut Vec<i16>) {
        if pcm.is_empty() {
            return;
        }
        let gap = self.index(time) - self.written;
        if gap.abs() > JUMP || self.written == 0 {
            return self.jump(gap, pcm, out);
        }
        self.error += (gap as f64 - self.error) * SMOOTHING;
        self.fixing = self.error.abs() > if self.fixing { STOP_FIX } else { START_FIX };
        let mid = pcm.len() / 2;
        let before = out.len();
        if self.fixing && self.error > 0.0 {
            out.extend_from_slice(&pcm[..=mid]);
            out.extend_from_slice(&pcm[mid..]);
            self.error -= 1.0;
            self.stats.drift += 1;
        } else if self.fixing && pcm.len() > 1 {
            out.extend_from_slice(&pcm[..mid]);
            out.extend_from_slice(&pcm[mid + 1..]);
            self.error += 1.0;
            self.stats.drift -= 1;
        } else {
            out.extend_from_slice(pcm);
        }
        self.written += (out.len() - before) as i64;
    }

    /// Время, на котором дорожка сейчас заканчивается.
    pub fn end(&self) -> i64 {
        self.origin + (i128::from(self.written) * i128::from(TICKS_PER_SEC) / i128::from(RATE)) as i64
    }

    /// Доводит дорожку тишиной до `time`, если устройство ничего не присылает.
    pub fn fill_to(&mut self, time: i64, out: &mut Vec<i16>) {
        let gap = self.index(time) - self.written;
        if gap > 0 {
            self.silence(gap, out);
        }
    }

    fn jump(&mut self, gap: i64, pcm: &[i16], out: &mut Vec<i16>) {
        self.error = 0.0;
        self.fixing = false;
        if gap != 0 && self.written > 0 {
            self.stats.jumps += 1;
        }
        if gap > 0 {
            self.silence(gap, out);
        }
        let skip = usize::try_from(-gap).unwrap_or(0).min(pcm.len());
        self.stats.dropped += skip as u64;
        out.extend_from_slice(&pcm[skip..]);
        self.written += (pcm.len() - skip) as i64;
    }

    fn silence(&mut self, n: i64, out: &mut Vec<i16>) {
        let start = self.written();
        match self.holes.last_mut() {
            Some(hole) if hole.end == start => hole.end += n as u64,
            _ => self.holes.push(start..start + n as u64),
        }
        out.resize(out.len() + n as usize, 0);
        self.written += n;
        self.stats.filled += n as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKET: usize = 160; // 10 мс
    const MS: i64 = TICKS_PER_SEC / 1000;

    /// Ошибка положения последнего отсчёта в миллисекундах после `secs` секунд,
    /// если часы устройства спешат на `ppm` миллионных долей.
    fn drift_after(secs: i64, ppm: f64) -> (f64, Stats) {
        let mut t = Timeline::new(0);
        let mut out = Vec::new();
        let packets = secs * 100;
        let mut worst = 0f64;
        for i in 0..packets {
            let time = (i as f64 * 10.0 * MS as f64 / (1.0 + ppm * 1e-6)) as i64;
            // дрожание отметок времени ±0,3 мс
            let jitter = (i * 7919 % 7 - 3) * MS / 10;
            out.clear();
            t.push((time + jitter).max(0), &[1; PACKET], &mut out);
            let ideal = (time + 10 * MS) as f64 / TICKS_PER_SEC as f64 * f64::from(RATE);
            if i > 100 {
                worst = worst.max((t.written() as f64 - ideal).abs() * 1000.0 / f64::from(RATE));
            }
        }
        (worst, t.stats().clone())
    }

    #[test]
    fn три_часа_при_уходе_часов() {
        for ppm in [-300.0, -50.0, 0.0, 50.0, 300.0] {
            let (worst, stats) = drift_after(3 * 3600, ppm);
            assert!(worst < 5.0, "уход {ppm} ppm: ошибка {worst:.2} мс, {stats:?}");
            assert_eq!(stats.jumps, 0, "уход {ppm} ppm принят за разрыв");
        }
    }

    #[test]
    fn поздний_старт_дополняется_тишиной() {
        let mut t = Timeline::new(1_000);
        let mut out = Vec::new();
        t.push(1_000 + 500 * MS, &[7; PACKET], &mut out);
        assert_eq!(out.len(), 8_000 + PACKET);
        assert!(out[..8_000].iter().all(|&s| s == 0) && out[8_000] == 7);
    }

    #[test]
    fn разрыв_и_наложение() {
        let mut t = Timeline::new(0);
        let mut out = Vec::new();
        t.push(0, &[1; PACKET], &mut out);
        t.push(2_000 * MS, &[2; PACKET], &mut out);
        assert_eq!(out.len(), 32_000 + PACKET);
        // дорожку успели довести тишиной, а пакет пришёл с опозданием
        t.fill_to(2_100 * MS, &mut out);
        t.push(2_050 * MS, &[3; 1_600], &mut out);
        assert_eq!(t.written(), 2_150 * 16);
        assert_eq!(out.len() as u64, t.written());
        assert_eq!(t.stats().dropped, 800);
    }
}
