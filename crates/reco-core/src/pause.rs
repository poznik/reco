//! Пауза записи: звук за это время на дорожки не попадает, а время идёт дальше.
//!
//! Вместо звука пишется тишина. Так реплики после паузы остаются на своём месте по часам.

/// Отрезки пауз в отсчётах дорожки.
#[derive(Clone, Debug, Default)]
pub struct Pauses(Vec<(u64, u64)>);

impl Pauses {
    /// Моменты нажатий по порядку: начало, конец, начало… Без последнего конца пауза ещё идёт.
    pub fn new(moments: &[u64]) -> Self {
        Self(moments.chunks(2).map(|c| (c[0], c.get(1).copied().unwrap_or(u64::MAX))).collect())
    }

    /// Заглушает паузы в куске дорожки, который начинается с отсчёта `start`.
    pub fn mute(&self, start: u64, pcm: &mut [i16]) {
        let end = start + pcm.len() as u64;
        for &(from, to) in &self.0 {
            if from < end && to > start {
                pcm[from.saturating_sub(start) as usize..(to.min(end) - start) as usize].fill(0);
            }
        }
    }

    /// Сколько отсчётов на паузе из первых `length`.
    pub fn total(&self, length: u64) -> u64 {
        self.0.iter().map(|&(from, to)| to.min(length).saturating_sub(from)).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn глушит_только_паузу() {
        let pauses = Pauses::new(&[3, 6, 14]);
        let mut whole = [1i16; 20];
        pauses.mute(0, &mut whole);
        let expected: Vec<i16> = (0..20).map(|i| i16::from(!((3..6).contains(&i) || i >= 14))).collect();
        assert_eq!(whole.to_vec(), expected);
        // те же паузы кусками: границы не зависят от нарезки
        let mut parts = Vec::new();
        for start in (0..20).step_by(7) {
            let mut part = vec![1i16; 7.min(20 - start)];
            pauses.mute(start as u64, &mut part);
            parts.extend(part);
        }
        assert_eq!(parts, expected);
        assert_eq!(pauses.total(20), 9);
    }
}
