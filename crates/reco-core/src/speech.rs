//! Где на дорожке речь и какими кусками отдавать её модели.
//!
//! Модель точнее, когда слышит речь подряд, а память растёт с длиной куска. Поэтому фразы
//! складываются в куски до [`MAX`], длинная тишина между ними сжимается.

use std::ops::Range;

use crate::RATE;

const fn ms(n: u64) -> u64 {
    n * RATE as u64 / 1000
}

/// Самый длинный кусок для модели.
pub const MAX: u64 = ms(28_000);
/// Тишина между фразами в куске не длиннее этой.
pub const GAP: u64 = ms(600);
/// Запас по краям фразы: детектор речи срезает тихие начала и концы слов.
const PAD: u64 = ms(200);
/// Тишина короче не разрывает фразу.
const MIN_SILENCE: u64 = ms(300);
/// Звук короче — щелчок, а не слово.
const MIN_SPEECH: u64 = ms(160);
const SPEECH: f32 = 0.5;
const SILENCE: f32 = 0.35;

/// Фразы по вероятностям речи. `frame` — сколько отсчётов в одной вероятности.
pub fn phrases(probs: &[f32], frame: u64) -> Vec<Range<u64>> {
    let mut raw: Vec<Range<usize>> = Vec::new();
    let (mut from, mut quiet) = (None, None);
    for (i, &p) in probs.iter().enumerate() {
        match (from, quiet) {
            (None, _) if p >= SPEECH => (from, quiet) = (Some(i), None),
            (Some(_), _) if p >= SPEECH => quiet = None,
            (Some(start), _) if p < SILENCE => {
                let since = *quiet.get_or_insert(i);
                if (i + 1 - since) as u64 * frame >= MIN_SILENCE {
                    raw.push(start..since);
                    (from, quiet) = (None, None);
                }
            }
            _ => {}
        }
    }
    if let Some(start) = from {
        raw.push(start..quiet.unwrap_or(probs.len()));
    }
    let longest = ((MAX - 2 * PAD) / frame) as usize;
    let mut out: Vec<Range<u64>> = Vec::new();
    for mut r in raw.into_iter().filter(|r| r.len() as u64 * frame >= MIN_SPEECH) {
        while r.len() > longest {
            let at = quietest(probs, r.start + longest / 2..r.start + longest);
            out.push(r.start as u64 * frame..at as u64 * frame);
            r.start = at;
        }
        out.push(r.start as u64 * frame..r.end as u64 * frame);
    }
    let end = probs.len() as u64 * frame;
    for i in 0..out.len() {
        // запас не залезает на соседнюю фразу дальше середины тишины
        let before = if i == 0 { 0 } else { out[i - 1].end };
        out[i].start = out[i].start.saturating_sub(PAD).max(before);
        let after = out.get(i + 1).map_or(end, |n| n.start.midpoint(out[i].end));
        out[i].end = (out[i].end + PAD).min(after);
    }
    out
}

/// Самое тихое место: там человек, скорее всего, вдохнул.
fn quietest(probs: &[f32], range: Range<usize>) -> usize {
    let around = |i: usize| probs[i.saturating_sub(4)..(i + 5).min(probs.len())].iter().sum::<f32>();
    range.rev().min_by(|&a, &b| around(a).total_cmp(&around(b))).expect("отрезок не пуст")
}

/// Непрерывный отрезок дорожки внутри куска.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Part {
    /// Место в куске.
    at: u64,
    source: Range<u64>,
}

/// Кусок для модели: фразы подряд, длинная тишина между ними сжата.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chunk {
    parts: Vec<Part>,
    pub len: u64,
}

impl Chunk {
    fn add(&mut self, phrase: &Range<u64>) {
        match self.parts.last_mut() {
            Some(last) if phrase.start - last.source.end <= GAP => last.source.end = phrase.end,
            last => {
                let at = if last.is_some() { self.len + GAP } else { 0 };
                self.parts.push(Part { at, source: phrase.clone() });
            }
        }
        let last = self.parts.last().expect("только что добавлен");
        self.len = last.at + (last.source.end - last.source.start);
    }

    /// Собирает звук. `read` дописывает отрезок дорожки.
    pub fn sound(&self, mut read: impl FnMut(Range<u64>, &mut Vec<f32>)) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.len as usize);
        for p in &self.parts {
            out.resize(p.at as usize, 0.0);
            read(p.source.clone(), &mut out);
        }
        out.resize(self.len as usize, 0.0);
        out
    }

    /// Время на дорожке, мс, по времени внутри куска.
    pub fn time(&self, inside_ms: i64) -> u64 {
        let at = ms(inside_ms.max(0) as u64).min(self.len);
        let part = self.parts.iter().rfind(|p| p.at <= at);
        let place = part.map_or(0, |p| (p.source.start + at - p.at).min(p.source.end));
        place * 1000 / u64::from(RATE)
    }
}

/// Складывает фразы в куски не длиннее `max`.
pub fn pack(phrases: &[Range<u64>], max: u64) -> Vec<Chunk> {
    let mut chunks: Vec<Chunk> = Vec::new();
    for phrase in phrases {
        let next = chunks.last().map(|c| {
            let mut longer = c.clone();
            longer.add(phrase);
            longer
        });
        match next.filter(|c| c.len <= max) {
            Some(longer) => *chunks.last_mut().expect("есть предыдущий") = longer,
            None => {
                let mut fresh = Chunk::default();
                fresh.add(phrase);
                chunks.push(fresh);
            }
        }
    }
    chunks
}

/// Сколько всего секунд речи.
pub fn seconds(phrases: &[Range<u64>]) -> u64 {
    phrases.iter().map(|p| p.end - p.start).sum::<u64>() / u64::from(RATE)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: u64 = 512;

    fn probs(parts: &[(f32, u64)]) -> Vec<f32> {
        parts.iter().flat_map(|&(p, n)| std::iter::repeat_n(p, (ms(n) / FRAME) as usize)).collect()
    }

    #[test]
    fn щелчок_не_речь_а_короткое_да_речь() {
        let p = probs(&[(0.0, 1000), (0.9, 100), (0.0, 1000), (0.9, 220), (0.0, 1000)]);
        let found = phrases(&p, FRAME);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].start > ms(1700) && found[0].end < ms(2700), "{found:?}");
    }

    #[test]
    fn длинный_монолог_режется_на_вдохе() {
        let p = probs(&[(0.95, 20_000), (0.4, 200), (0.95, 20_000)]);
        let found = phrases(&p, FRAME);
        assert_eq!(found.len(), 2);
        assert!(found[0].end.abs_diff(ms(20_100)) < ms(300), "{found:?}");
        assert!(found.iter().all(|r| r.end - r.start <= MAX));
        assert_eq!(found[0].end, found[1].start, "ничего не потеряно");
    }

    #[test]
    fn тишина_сжата_а_время_верное() {
        // фраза 0–5 с, минута тишины, фраза 65–70 с
        let chunks = pack(&[0..ms(5_000), ms(65_000)..ms(70_000)], MAX);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].len, ms(5_000) + GAP + ms(5_000));
        assert_eq!(chunks[0].time(4_000), 4_000);
        assert_eq!(chunks[0].time(6_600), 66_000);
        assert_eq!(chunks[0].time(99_000), 70_000, "дальше конца не уходит");
        let sound = chunks[0].sound(|r, out| out.extend(r.map(|i| i as f32)));
        assert_eq!((sound.len() as u64, sound[0]), (chunks[0].len, 0.0));
        assert_eq!(sound[ms(5_700) as usize] as u64, ms(65_100));
        assert_eq!(sound[ms(5_300) as usize], 0.0, "между фразами тишина");
    }

    #[test]
    fn короткая_пауза_остаётся_как_была_и_куски_не_длиннее_предела() {
        let list: Vec<_> = (0..30).map(|i| ms(i * 3_400)..ms(i * 3_400 + 3_000)).collect();
        let chunks = pack(&list, MAX);
        assert!(chunks.iter().all(|c| c.len <= MAX && c.parts.len() == 1), "{chunks:?}");
        assert_eq!(chunks.len(), 4);
        assert_eq!(seconds(&list), 90);
    }
}
