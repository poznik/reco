//! Уровень дорожки и граница тишины.

use crate::RATE;

/// Громче этого считаем звуком программы (около −60 дБ).
pub const AUDIBLE_PEAK: f32 = 0.001;

/// Отсчёты не громче этого — тишина (около −78 дБ). Чистых нулей ждать нельзя:
/// при преобразовании в 16 бит Windows подмешивает шум в один шаг, −90 дБ.
pub const FLOOR: u16 = 4;

/// Что происходит на дорожке.
#[derive(Clone, Debug, Default)]
pub struct Meter {
    total: u64,
    sounding: u64,
    peak: u16,
    window_peak: u16,
    window: u32,
    sound_s: u32,
    recent: u16,
}

impl Meter {
    pub fn push(&mut self, pcm: &[i16]) {
        self.total += pcm.len() as u64;
        for &s in pcm {
            let level = s.unsigned_abs();
            self.window_peak = self.window_peak.max(level);
            self.sounding += u64::from(level > FLOOR);
            self.window += 1;
            if self.window == RATE {
                self.sound_s += u32::from(f32::from(self.window_peak) / 32768.0 >= AUDIBLE_PEAK);
                self.peak = self.peak.max(self.window_peak);
                (self.window, self.window_peak) = (0, 0);
            }
        }
        self.peak = self.peak.max(self.window_peak);
        self.recent = pcm.iter().map(|s| s.unsigned_abs()).fold(self.recent, u16::max);
    }

    /// Пик с прошлого вызова.
    pub fn take_recent(&mut self) -> f32 {
        f32::from(std::mem::take(&mut self.recent)) / 32768.0
    }

    /// Сколько секунд дорожки со слышимым звуком.
    pub fn sound_s(&self) -> u32 {
        self.sound_s
    }

    /// На дорожке нет ничего, кроме шума преобразования.
    pub fn is_dead(&self) -> bool {
        self.total > 0 && self.sounding == 0
    }

    pub fn peak_db(&self) -> f32 {
        if self.peak == 0 { f32::NEG_INFINITY } else { 20.0 * (f32::from(self.peak) / 32768.0).log10() }
    }

    pub fn sounding_share(&self) -> f32 {
        if self.total == 0 { 0.0 } else { self.sounding as f32 / self.total as f32 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn мёртвая_дорожка() {
        let mut m = Meter::default();
        m.push(&[0; 16_000]);
        assert!(m.is_dead());
        m.push(&[0, 300, 0, 0]);
        assert!(!m.is_dead());
    }

    #[test]
    fn шум_преобразования_это_тишина() {
        // так выглядела дорожка собеседников в первой живой записи 2026-12-23
        let mut m = Meter::default();
        m.push(&[0, 1, 0, -1, 0, 0, 1, 0]);
        assert!(m.is_dead() && m.peak_db() > -91.0);
    }
}
