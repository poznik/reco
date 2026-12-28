//! Живой текст: слова, которые приходят прямо во время созвона.
//!
//! Показанное не меняется, слова только дописываются. Голоса собеседников на лету не различаются:
//! есть «я» и «они». Точный текст с именами даёт обычная расшифровка после встречи.

use std::collections::VecDeque;

use crate::RATE;
use crate::talk::{self, Word, ends_sentence};

/// Тишина, после которой следующее слово начинает новую фразу, мс.
const PAUSE: u64 = 1_500;
/// Фраза без точки не длиннее этого: дальше она не поместилась бы в облачко.
const LONG: usize = 180;
/// Сколько после последнего слова фраза ещё считается недосказанной: точка приходит позже слова.
const OVER: u64 = 1_800;

/// Предложение или его часть. Время — миллисекунды Unix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phrase {
    pub id: u64,
    pub me: bool,
    /// Когда её начали говорить.
    pub at: u64,
    /// Когда дописали последнее слово.
    pub last: u64,
    pub text: String,
    closed: bool,
}

impl Phrase {
    /// Досказана: больше в неё ничего не допишется, кроме запоздавшей точки.
    pub fn is_over(&self, now: u64) -> bool {
        self.closed || now >= self.last + OVER
    }
}

/// Всё сказанное за встречу.
#[derive(Clone, Debug, Default)]
pub struct Said {
    phrases: VecDeque<Phrase>,
    next: u64,
    words: u64,
    /// Когда кончилось последнее слово: моё и собеседников.
    heard: [u64; 2],
}

impl Said {
    /// Дописывает часть слова. Новое слово начинается с «▁» или пробела.
    pub fn add(&mut self, me: bool, at: u64, part: &str, now: u64) {
        if part.starts_with('<') && part.ends_with('>') {
            return;
        }
        let fresh = part.starts_with(['▁', ' ']);
        let body = part.trim_start_matches(['▁', ' ']);
        if body.is_empty() {
            return;
        }
        let gap = at.saturating_sub(self.heard[usize::from(me)]);
        self.heard[usize::from(me)] = at;
        self.words += u64::from(fresh);
        let last = self.phrases.iter_mut().rev().find(|p| p.me == me);
        if let Some(p) = last
            && (!fresh || !(gap >= PAUSE || ends_sentence(&p.text) || p.text.chars().count() >= LONG))
        {
            if fresh {
                p.text.push(' ');
            }
            p.text.push_str(body);
            p.last = now;
            p.closed = ends_sentence(&p.text);
            return;
        }
        self.phrases.push_back(Phrase { id: self.next, me, at, last: now, text: body.to_owned(), closed: false });
        self.next += 1;
    }

    /// Фразы с этого номера.
    pub fn from(&self, id: u64) -> impl Iterator<Item = &Phrase> {
        self.phrases.iter().skip_while(move |p| p.id < id)
    }

    /// Последние фразы, новые первыми.
    pub fn latest(&self) -> impl Iterator<Item = &Phrase> {
        self.phrases.iter().rev()
    }

    /// Началась следующая встреча: сказанное до `at` остаётся прошлой.
    pub fn cut(&mut self, at: u64) {
        self.phrases.retain(|p| p.at >= at);
    }

    pub fn words(&self) -> u64 {
        self.words
    }

    pub fn len(&self) -> usize {
        self.phrases.len()
    }

    pub fn is_empty(&self) -> bool {
        self.phrases.is_empty()
    }
}

/// Часть слова, как её отдала модель: текст, начало и конец в миллисекундах.
pub type Part = (String, i64, i64);

/// Мои слова, пока не ясно, не эхо ли это: из колонок микрофон слышит собеседников.
///
/// Пока собеседники молчат, слова проходят сразу. Иначе ждут, когда модель дослушает звонок до того же места.
#[derive(Default)]
pub struct Own {
    parts: Vec<Part>,
    /// Уже решённые слова: короткое «да» судится по соседям.
    past: Vec<Word>,
}

/// Столько ждём звонок, прежде чем сверить с ним свои слова, мс.
const CATCH_UP: u64 = 1_300;
/// Слово кончилось, если после него столько ничего не пришло, мс.
const DONE: u64 = 500;
/// Слов хватает, чтобы судить, не дожидаясь конца фразы.
const ENOUGH: usize = 4;
/// Столько прошлого помним для сверки, мс.
const MEMORY: u64 = 20_000;

fn word((text, start, end): (String, i64, i64)) -> Word {
    let start = start.max(0) as u64;
    Word { start, end: (end.max(0) as u64).max(start + 40), text }
}

/// Слова из частей, которые пришли с модели.
pub fn words(parts: &[Part]) -> Vec<Word> {
    talk::words(parts.iter().map(|(t, a, b)| (t.as_str(), *a, *b))).into_iter().map(word).collect()
}

impl Own {
    pub fn push(&mut self, parts: impl IntoIterator<Item = Part>) {
        self.parts.extend(parts);
    }

    /// Что можно показать. `now` — до какого места дослушан звук, `call` — слова собеседников,
    /// `speaking` — звучит ли звонок сейчас, `all` — больше ничего не придёт.
    pub fn take(&mut self, now: u64, call: &[Word], speaking: bool, all: bool) -> (Vec<Part>, usize) {
        self.past.retain(|w| w.end + MEMORY > now);
        let Some(end) = self.parts.last().map(|p| p.2.max(0) as u64) else { return (Vec::new(), 0) };
        let start = self.parts[0].1.max(0) as u64;
        let near = call.iter().rev().take_while(|w| w.end + 2 * CATCH_UP > start).next().is_some();
        if !near && !speaking {
            let out = std::mem::take(&mut self.parts);
            self.past.extend(words(&out));
            return (out, 0);
        }
        // последнее слово может быть ещё не договорено
        let done = all || now >= end + DONE;
        let whole =
            if done { self.parts.len() } else { self.parts.iter().rposition(|p| p.0.starts_with('▁')).unwrap_or(0) };
        let mine = words(&self.parts[..whole]);
        let Some(last) = mine.last() else { return (Vec::new(), 0) };
        let heard = now >= last.end + CATCH_UP;
        if !all && !(heard && (mine.len() >= ENOUGH || done)) {
            return (Vec::new(), 0);
        }
        let from = self.past.len();
        self.past.extend(mine);
        let echo = talk::echo(&self.past, call).split_off(from);
        let mut verdicts = echo.iter().copied();
        let (mut out, mut dropped, mut skip) = (Vec::new(), 0, false);
        for (n, part) in self.parts.drain(..whole).enumerate() {
            if n == 0 || part.0.starts_with('▁') {
                skip = verdicts.next().unwrap_or(false);
                dropped += usize::from(skip);
            }
            if !skip {
                out.push(part);
            }
        }
        (out, dropped)
    }
}

/// Решает, какой звук стоит считать: тишина занимала бы процессор впустую.
pub struct Ear {
    /// Сколько отсчётов подряд нет речи.
    quiet: usize,
    open: bool,
    /// Последний звук перед речью: начало слова детектор слышит с опозданием.
    before: VecDeque<f32>,
}

/// Запас перед речью и после неё, отсчёты.
const LEAD: usize = RATE as usize / 2;
const TRAIL: usize = RATE as usize * 13 / 10;
/// С какой вероятностью речи начинать слушать. Ниже, чем при расшифровке: лишний счёт дешевле пропуска.
const OPEN: f32 = 0.3;

impl Default for Ear {
    fn default() -> Self {
        Self { quiet: TRAIL, open: false, before: VecDeque::with_capacity(LEAD) }
    }
}

/// Что делать с очередным куском звука.
#[derive(Debug, PartialEq)]
pub enum Heard {
    /// Считать это. Пусто — речи нет.
    Feed(Vec<f32>),
    /// Считать это, после чего речь закончилась.
    Last(Vec<f32>),
}

impl Ear {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// `speech` — наибольшая вероятность речи в этом куске.
    pub fn hear(&mut self, pcm: &[f32], speech: f32) -> Heard {
        self.quiet = if speech >= OPEN { 0 } else { self.quiet + pcm.len() };
        if self.quiet >= TRAIL && !self.open {
            self.before.extend(pcm);
            let extra = self.before.len().saturating_sub(LEAD);
            self.before.drain(..extra);
            return Heard::Feed(Vec::new());
        }
        let mut out: Vec<f32> = self.before.drain(..).collect();
        out.extend(pcm);
        self.open = self.quiet < TRAIL;
        if self.open { Heard::Feed(out) } else { Heard::Last(out) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(s: &Said) -> Vec<(bool, String)> {
        s.from(0).map(|p| (p.me, p.text.clone())).collect()
    }

    #[test]
    fn слова_складываются_в_фразы() {
        let mut s = Said::default();
        for (at, part) in
            [(0, "▁Отоп"), (200, "ление"), (400, "▁выходит"), (900, "."), (1_000, "▁Это"), (1_200, "▁много")]
        {
            s.add(false, at, part, at + 300);
        }
        // чужая реплика чужую фразу не рвёт
        s.add(true, 1_300, "▁Угу", 1_600);
        s.add(false, 1_400, "▁денег", 1_700);
        assert_eq!(
            texts(&s),
            [(false, "Отопление выходит.".into()), (false, "Это много денег".into()), (true, "Угу".into())]
        );
        // после тишины новая фраза, но опоздавшая точка достаётся прежней
        s.add(false, 5_000, ".", 5_000);
        s.add(false, 9_000, "▁Дальше", 9_300);
        assert_eq!(texts(&s)[1].1, "Это много денег.");
        assert_eq!(texts(&s)[3].1, "Дальше");
        assert_eq!((s.words(), s.len()), (7, 4));
        assert!(s.from(0).nth(1).unwrap().is_over(5_001), "точка закрывает фразу");
        assert!(!s.from(3).next().unwrap().is_over(9_400));
        assert!(s.from(3).next().unwrap().is_over(12_000));
        s.cut(9_000);
        assert_eq!(texts(&s), [(false, "Дальше".into())]);
    }

    #[test]
    fn длинная_фраза_рвётся_по_слову() {
        let mut s = Said::default();
        (0..60).for_each(|i| s.add(false, i * 200, "▁слово", i * 200));
        assert!(s.len() >= 2);
        assert!(s.from(0).all(|p| p.text.chars().count() <= LONG + 6 && !p.text.starts_with(' ')));
    }

    fn parts(from: u64, list: &[&str]) -> Vec<Part> {
        list.iter()
            .enumerate()
            .map(|(i, t)| (format!("▁{t}"), (from + i as u64 * 300) as i64, (from + i as u64 * 300 + 250) as i64))
            .collect()
    }

    #[test]
    fn свои_слова_ждут_только_рядом_с_чужими() {
        let mut own = Own::default();
        own.push(parts(1_000, &["А", "досветка"]));
        assert_eq!(own.take(1_600, &[], false, false).0.len(), 2, "собеседники молчат");
        // собеседник говорит то же самое: это колонки
        let call = words(&parts(10_000, &["Нет", "досветка", "отдельно", "ещё", "сто"]));
        own.push(parts(10_150, &["Нет", "досветка", "отдельно", "ещё"]));
        assert_eq!(own.take(11_400, &call, true, false), (Vec::new(), 0), "рано судить");
        assert_eq!(own.take(13_000, &call, true, false), (Vec::new(), 4));
        // а перебили — остаётся
        own.push(parts(11_000, &["Тогда", "давайте", "перенесём"]));
        assert_eq!(own.take(13_500, &call, true, false).0.len(), 3);
        // конец созвона не ждёт
        own.push(parts(13_600, &["Всё"]));
        assert_eq!(own.take(13_700, &call, true, true).0.len(), 1);
    }

    #[test]
    fn тишина_не_считается() {
        let mut ear = Ear::default();
        let step = vec![0.0f32; 1_600];
        for _ in 0..20 {
            assert_eq!(ear.hear(&step, 0.0), Heard::Feed(Vec::new()));
        }
        let Heard::Feed(first) = ear.hear(&step, 0.9) else { panic!("речь") };
        assert_eq!(first.len(), LEAD + 1_600, "начало слова с запасом");
        let tail = (0..).take_while(|_| matches!(ear.hear(&step, 0.0), Heard::Feed(p) if !p.is_empty())).count();
        assert_eq!(tail, 12);
        assert!(!ear.is_open());
        assert_eq!(ear.hear(&step, 0.0), Heard::Feed(Vec::new()));
    }
}
