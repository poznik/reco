//! Ускоренное воспроизведение с прежней высотой голоса.
//!
//! Способ WSOLA: звук режется на куски по 40 мс, следующий кусок берётся там, где он лучше
//! всего продолжает предыдущий, а стыки плавно смешиваются.

use crate::RATE;

const OVERLAP: usize = RATE as usize / 100; // 10 мс
const STEP: usize = RATE as usize * 3 / 100; // 30 мс нового звука за шаг
const SEARCH: usize = RATE as usize / 125; // ±8 мс

/// Сколько исходного звука нужно на один шаг при скорости `rate`.
pub fn need(rate: f32) -> usize {
    (STEP as f32 * rate) as usize + 2 * SEARCH + OVERLAP + STEP
}

#[derive(Default)]
pub struct Stretch {
    /// Конец прошлого куска: с ним смешивается начало следующего.
    tail: Vec<f32>,
}

impl Stretch {
    /// Забывает прошлый звук: началось новое место.
    pub fn reset(&mut self) {
        self.tail.clear();
    }

    /// Дописывает в `out` [`STEP`] отсчётов и возвращает, сколько исходных прошло.
    /// `input` начинается с текущего места и не короче [`need`]; короче бывает только в конце.
    pub fn step(&mut self, input: &[f32], rate: f32, out: &mut Vec<f32>) -> usize {
        if (rate - 1.0).abs() < 0.01 || input.len() < need(rate) {
            let n = input.len().min(STEP);
            let mix = self.tail.len().min(n);
            for (i, s) in input[..n].iter().enumerate() {
                let old = self.tail.get(i).filter(|_| i < mix);
                let part = i as f32 / OVERLAP as f32;
                out.push(old.map_or(*s, |old| old * (1.0 - part) + s * part));
            }
            self.tail.clear();
            return n;
        }
        let from = if self.tail.is_empty() { 0 } else { best(&self.tail, &input[..2 * SEARCH + OVERLAP]) };
        let piece = &input[from..from + STEP + OVERLAP];
        for (i, s) in piece[..STEP].iter().enumerate() {
            let part = i as f32 / OVERLAP as f32;
            out.push(self.tail.get(i).map_or(*s, |old| old * (1.0 - part) + s * part));
        }
        self.tail.clear();
        self.tail.extend_from_slice(&piece[STEP..]);
        (STEP as f32 * rate) as usize
    }
}

/// Сдвиг, при котором звук похож на `tail` больше всего.
fn best(tail: &[f32], input: &[f32]) -> usize {
    let score = |at: usize| {
        let part = &input[at..at + tail.len()];
        let (mut same, mut power) = (0f32, 1e-6f32);
        // каждого второго отсчёта хватает, а считать вдвое меньше
        for (a, b) in tail.iter().zip(part).step_by(2) {
            same += a * b;
            power += b * b;
        }
        same / power.sqrt()
    };
    (0..=input.len() - tail.len()).max_by(|a, b| score(*a).total_cmp(&score(*b))).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(sound: &[f32], rate: f32) -> Vec<f32> {
        let (mut s, mut at, mut out) = (Stretch::default(), 0, Vec::new());
        while at < sound.len() {
            at += s.step(&sound[at..(at + need(rate)).min(sound.len())], rate, &mut out).max(1);
        }
        out
    }

    /// Частота по числу переходов через ноль.
    fn pitch(v: &[f32]) -> f32 {
        v.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 * RATE as f32 / v.len() as f32
    }

    #[test]
    fn быстрее_а_высота_прежняя() {
        let tone: Vec<f32> = (0..RATE as usize * 4)
            .map(|i| (i as f32 * 220.0 * std::f32::consts::TAU / RATE as f32).sin() * 0.5)
            .collect();
        assert_eq!(play(&tone, 1.0), tone);
        for rate in [1.25, 1.5, 2.0] {
            let out = play(&tone, rate);
            let len = out.len() as f32 * rate / tone.len() as f32;
            assert!((0.97..1.05).contains(&len), "{rate}: длина {len}");
            assert!((pitch(&out) - 220.0).abs() < 6.0, "{rate}: {} Гц", pitch(&out));
            let jump = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
            assert!(jump < 0.09, "{rate}: щелчок {jump}");
        }
    }
}
