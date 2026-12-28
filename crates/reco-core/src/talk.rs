//! Разговор из слов двух дорожек: кто говорил, где реплики начинаются и что записать в файлы.
//!
//! Файлы читают внешние программы, поэтому `speaker` бывает только `me` и `them`. Номер голоса
//! собеседника лежит в дополнительном поле `voice`.

use std::collections::BTreeMap;

use serde_json::{Value, json};

/// Слово на дорожке, время в миллисекундах от начала записи.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word {
    pub start: u64,
    pub end: u64,
    pub text: String,
}

/// Отрезок, в котором звучит голос `voice`. Отрезки разных голосов могут накладываться.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn {
    pub start: u64,
    pub end: u64,
    pub voice: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub start: u64,
    pub end: u64,
    pub text: String,
    pub me: bool,
    pub voice: Option<u32>,
}

/// Голос, который звучал меньше, — ошибка разделения, а не человек.
const MIN_VOICE: u64 = 1_000;
/// Дальше от реплики слово к ней не относим.
const NEAR: u64 = 1_500;
/// Тишина, после которой начинается новая реплика.
const PAUSE: u64 = 1_000;
/// После конца предложения реплика не длиннее этого.
const LONG: u64 = 8_000;
/// Насколько повтор чужих слов в микрофоне расходится с ними по времени.
const ECHO: u64 = 900;
/// Запись длиннее не бывает: 1000 часов в миллисекундах.
pub const LONGEST: u64 = 3_600_000_000;

/// Слова из частей модели. Часть, которая начинает слово, помечена «▁».
pub fn words<'a>(tokens: impl IntoIterator<Item = (&'a str, i64, i64)>) -> Vec<(String, i64, i64)> {
    let mut out: Vec<(String, i64, i64)> = Vec::new();
    for (text, start, end) in tokens {
        if text.starts_with('<') && text.ends_with('>') {
            continue; // служебная часть
        }
        let fresh = text.strip_prefix('▁');
        let body = fresh.unwrap_or(text);
        match out.last_mut() {
            Some(last) if fresh.is_none() => {
                last.0.push_str(body);
                // точку модель ставит уже в тишине: конец слова — по буквам
                if body.chars().any(char::is_alphanumeric) {
                    last.2 = end;
                }
            }
            _ => out.push((body.to_owned(), start, end)),
        }
    }
    out.retain(|w| !w.0.is_empty());
    out
}

pub(crate) fn ends_sentence(text: &str) -> bool {
    text.ends_with(['.', '?', '!', '…'])
}

/// Приписывает словам голоса. Номера — с единицы, по порядку появления в разговоре.
pub fn voices(words: &[Word], turns: &[Turn]) -> Vec<Option<u32>> {
    let mut total: BTreeMap<i32, u64> = BTreeMap::new();
    for t in turns {
        *total.entry(t.voice).or_default() += t.end - t.start;
    }
    let most = total.values().copied().max().unwrap_or(0);
    let turns: Vec<&Turn> = turns.iter().filter(|t| total[&t.voice] >= MIN_VOICE.min(most)).collect();
    let mut own: Vec<Option<i32>> = Vec::with_capacity(words.len());
    for w in words {
        let before = own.last().copied().flatten();
        // сколько слова покрыто репликой, а если ничего — далеко ли до неё
        let best = turns.iter().max_by_key(|t| {
            let covered = w.end.min(t.end).saturating_sub(w.start.max(t.start));
            let away = t.start.saturating_sub(w.end).max(w.start.saturating_sub(t.end));
            (covered, std::cmp::Reverse(away), Some(t.voice) == before)
        });
        let near = |t: &&&Turn| t.start.saturating_sub(w.end).max(w.start.saturating_sub(t.end)) <= NEAR;
        own.push(best.filter(near).map(|t| t.voice).or(before));
    }
    // слова до первой найденной реплики
    if let Some(first) = own.iter().flatten().next().copied() {
        own.iter_mut().take_while(|v| v.is_none()).for_each(|v| *v = Some(first));
    }
    smooth(words, &mut own);
    snap(words, &mut own);
    let mut order: Vec<i32> = Vec::new();
    own.into_iter()
        .map(|v| {
            let v = v?;
            let at = order.iter().position(|&o| o == v).unwrap_or_else(|| {
                order.push(v);
                order.len() - 1
            });
            Some(at as u32 + 1)
        })
        .collect()
}

/// Одно-два слова другим голосом посреди слитной речи — ошибка, а не реплика.
fn smooth(words: &[Word], own: &mut [Option<i32>]) {
    let mut from = 0;
    while from < own.len() {
        let to = (from..own.len()).find(|&i| own[i] != own[from]).unwrap_or(own.len());
        let gap = |i: usize| words[i].start.saturating_sub(words[i - 1].end);
        if from > 0
            && to < own.len()
            && own[from - 1] == own[to]
            && to - from <= 2
            && words[to - 1].end - words[from].start < 700
            && gap(from) < 250
            && gap(to) < 250
        {
            let around = own[to];
            own[from..to].fill(around);
        }
        from = to;
    }
}

/// Границу голосов на слово-два раньше или позже конца предложения переносит на него.
fn snap(words: &[Word], own: &mut [Option<i32>]) {
    let border = |i: usize| ends_sentence(&words[i - 1].text);
    let mut i = 1;
    while i < own.len() {
        if own[i] != own[i - 1] && !border(i) {
            if (i + 1..=(i + 2).min(own.len() - 1)).any(border) {
                let to = (i + 1..own.len()).find(|&j| border(j)).expect("только что найдено");
                if own[i..to].iter().all(|v| *v == own[i]) {
                    let left = own[i - 1];
                    own[i..to].fill(left);
                    i = to;
                }
            } else if let Some(to) = (i.saturating_sub(2).max(1)..i).rev().find(|&j| border(j))
                && own[to..i].iter().all(|v| *v == own[i - 1])
            {
                let right = own[i];
                own[to..i].fill(right);
            }
        }
        i += 1;
    }
}

/// Слово без знаков и регистра: так сравниваем две расшифровки одной фразы.
fn plain(text: &str) -> String {
    text.to_lowercase().replace('ё', "е").chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Похожи ли слова: в эхе модель слышит окончания по-разному.
fn alike(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (short, long) = (a.chars().count().min(b.chars().count()), a.chars().count().max(b.chars().count()));
    let same = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    short >= 4 && long - short <= 2 && same * 3 >= long * 2
}

/// Какие слова микрофона — голоса собеседников из колонок.
///
/// Решает вся фраза: совпавшее «да» ничего не значит, а три совпавших слова подряд — эхо.
pub fn echo(mic: &[Word], call: &[Word]) -> Vec<bool> {
    let call_plain: Vec<String> = call.iter().map(|w| plain(&w.text)).collect();
    let heard: Vec<bool> = mic
        .iter()
        .map(|w| {
            let text = plain(&w.text);
            let from = call.partition_point(|c| c.start + ECHO < w.start);
            let near = call[from..].iter().zip(&call_plain[from..]).take_while(|(c, _)| c.start <= w.start + ECHO);
            !text.is_empty() && near.into_iter().any(|(_, c)| alike(c, &text))
        })
        .collect();
    let mut phrases = Vec::new();
    let mut from = 0;
    for i in 1..=mic.len() {
        if i == mic.len() || mic[i].start.saturating_sub(mic[i - 1].end) >= 500 {
            phrases.push(from..i);
            from = i;
        }
    }
    phrases.retain(|r| !r.is_empty());
    let same = |r: &std::ops::Range<usize>| heard[r.clone()].iter().filter(|h| **h).count();
    let sure: Vec<_> = phrases.iter().filter(|r| r.len() >= 3 && same(r) * 10 >= r.len() * 6).cloned().collect();
    let mut out = vec![false; mic.len()];
    for r in phrases {
        // короткая фраза — эхо, только если рядом уже нашлось несомненное
        let near = |s: &std::ops::Range<usize>| {
            mic[s.start].start <= mic[r.end - 1].end + 10_000 && mic[r.start].start <= mic[s.end - 1].end + 10_000
        };
        if sure.contains(&r) || (r.len() < 3 && same(&r) == r.len() && sure.iter().any(near)) {
            out[r].fill(true);
        }
    }
    out
}

/// Собирает реплики из слов одной дорожки.
pub fn segments(words: &[Word], voices: &[Option<u32>], me: bool) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    for (i, (w, voice)) in words.iter().zip(voices).enumerate() {
        let go_on = out.last().is_some_and(|s| {
            s.voice == *voice
                && w.start.saturating_sub(s.end) < PAUSE
                && !(ends_sentence(&words[i - 1].text) && s.end - s.start >= LONG)
        });
        if go_on {
            let last = out.last_mut().expect("есть реплика");
            last.text.push(' ');
            last.text.push_str(&w.text);
            last.end = w.end.max(last.end);
        } else {
            out.push(Segment { start: w.start, end: w.end, text: w.text.clone(), me, voice: *voice });
        }
    }
    out
}

/// Реплики обеих дорожек по порядку.
pub fn merge(mut mine: Vec<Segment>, theirs: Vec<Segment>) -> Vec<Segment> {
    mine.extend(theirs);
    mine.sort_by_key(|s| (s.start, s.end));
    mine
}

/// Содержимое `transcript.json`.
pub fn transcript(segments: &[Segment], engine: &str, model: &str, created: &str) -> Value {
    let list: Vec<Value> = segments
        .iter()
        .map(|s| {
            let mut v = json!({ "start_ms": s.start, "end_ms": s.end, "text": s.text,
                "speaker": if s.me { "me" } else { "them" } });
            if let Some(n) = s.voice {
                v["voice"] = n.into();
            }
            v
        })
        .collect();
    json!({ "engine": engine, "model": model, "created_at": created, "segments": list })
}

/// Читает реплики обратно: для итогов и повторов.
pub fn read(transcript: &Value) -> Option<Vec<Segment>> {
    let segment = |v: &Value| {
        // время за пределами любой записи — испорченный файл
        let start = v["start_ms"].as_u64().filter(|&t| t <= LONGEST)?;
        Some(Segment {
            start,
            end: v["end_ms"].as_u64()?.clamp(start, LONGEST),
            text: v["text"].as_str()?.to_owned(),
            me: v["speaker"].as_str()? == "me",
            voice: v["voice"].as_u64().and_then(|n| u32::try_from(n).ok()),
        })
    };
    transcript["segments"].as_array()?.iter().map(segment).collect()
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// Кто есть кто на записи: содержимое `speakers.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Names {
    pub me: Option<String>,
    /// Имя единственного собеседника. Внешние программы принимают его как подтверждённое.
    pub them: Option<String>,
    /// Имена по номеру голоса.
    pub voices: BTreeMap<u32, String>,
}

impl Names {
    pub fn read(v: &Value) -> Self {
        let text = |v: &Value| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let voices = v["voices"].as_object().into_iter().flatten();
        Self {
            me: text(&v["names"]["me"]),
            them: text(&v["names"]["them"]).or_else(|| text(&v["speakers"]["them"]["name"])),
            voices: voices.filter_map(|(k, v)| Some((k.parse().ok()?, text(v)?))).collect(),
        }
    }

    pub fn me(&self) -> &str {
        self.me.as_deref().unwrap_or("Я")
    }

    /// Имя собеседника. `many` — голосов на записи несколько.
    pub fn them(&self, voice: Option<u32>, many: bool) -> String {
        let known = voice.and_then(|n| self.voices.get(&n)).or(self.them.as_ref().filter(|_| !many));
        known.cloned().unwrap_or_else(|| unnamed(voice.filter(|_| many)))
    }
}

/// Имя этому голосу поставил Reco, человек его не подтверждал.
pub fn is_auto(speakers: &Value, voice: &str) -> bool {
    speakers["sources"]["voices"][voice] == HEARD
}

/// Отметка об имени, поставленном по голосу. Она лежит в `sources.voices` под номером голоса.
pub const HEARD: &str = "voice";

/// Как подписан собеседник без имени.
pub fn unnamed(voice: Option<u32>) -> String {
    voice.map_or_else(|| "Собеседник".into(), |n| format!("Собеседник {n}"))
}

pub fn many(segments: &[Segment]) -> bool {
    segments.iter().filter_map(|s| s.voice).max().unwrap_or(1) > 1
}

/// Разговор строками «[время] имя: текст». Соседние реплики одного человека складываются.
pub fn lines(segments: &[Segment], names: &Names, bold: bool) -> String {
    let many = many(segments);
    let name = |s: &Segment| if s.me { names.me().to_owned() } else { names.them(s.voice, many) };
    let mut out = String::new();
    let mut last: Option<(&Segment, usize)> = None;
    for s in segments {
        if let Some((l, size)) = last
            && (l.me, l.voice) == (s.me, s.voice)
            && size < 700
        {
            out.push(' ');
            out.push_str(&s.text);
            last = Some((l, size + s.text.len() / 2));
            continue;
        }
        if last.is_some() {
            out.push_str(if bold { "\n\n" } else { "\n" });
        }
        let head = format!("[{}] {}:", clock(s.start), name(s));
        out.push_str(&if bold { format!("**{head}** ") } else { format!("{head} ") });
        out.push_str(&s.text);
        last = Some((s, s.text.len() / 2));
    }
    out
}

/// Содержимое `transcript.md`.
pub fn markdown(folder: &str, segments: &[Segment], names: &Names, model: &str, created: &str) -> String {
    format!("# {folder}\n\nМодель: {model}\nРасшифровано: {created}\n\n{}\n", lines(segments, names, true))
}

/// Содержимое `speakers.json` сразу после расшифровки. Имена собеседников даёт только человек.
pub fn speakers(me: Option<&str>) -> Value {
    let (mut names, mut sources) = (json!({}), json!({}));
    if let Some(name) = me {
        names["me"] = name.into();
        sources["me"] = "settings".into();
    }
    json!({ "names": names, "sources": sources })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Слова через `step` мс, каждое длиной 250 мс.
    fn say(start: u64, step: u64, text: &str) -> Vec<Word> {
        let word = |(i, t): (usize, &str)| {
            let at = start + i as u64 * step;
            Word { start: at, end: at + 250, text: t.to_owned() }
        };
        text.split(' ').enumerate().map(word).collect()
    }

    fn turn(start: u64, end: u64, voice: i32) -> Turn {
        Turn { start, end, voice }
    }

    #[test]
    fn слова_из_частей_модели() {
        let parts = [("▁При", 100, 140), ("вет", 200, 240), (",", 700, 740), ("<unk>", 750, 760), ("▁мир", 800, 840)];
        assert_eq!(words(parts), vec![("Привет,".into(), 100, 240), ("мир".into(), 800, 840)]);
    }

    #[test]
    fn голоса_по_порядку_появления_и_без_случайных() {
        let mut w = say(0, 300, "Первый сказал это вслух.");
        w.extend(say(5_000, 300, "Второй ответил ему сразу."));
        w.extend(say(9_000, 300, "Первый согласился."));
        // голос 3 — короткий обман, голос 7 говорит первым
        let turns =
            [turn(0, 1_300, 7), turn(5_000, 6_200, 2), turn(9_000, 9_800, 7), turn(400, 600, 3), turn(6_200, 7_200, 2)];
        let v: Vec<u32> = voices(&w, &turns).into_iter().flatten().collect();
        assert_eq!(v, [1, 1, 1, 1, 2, 2, 2, 2, 1, 1]);
        assert_eq!(voices(&w, &[]), vec![None; 10], "голоса не разделяли");
    }

    #[test]
    fn граница_голосов_встаёт_на_конец_предложения() {
        let w = say(0, 300, "Готово, проверил всё. А сроки мы успеваем?");
        // разделение ошиблось на слово: «А» досталось первому
        let v: Vec<u32> = voices(&w, &[turn(0, 1_160, 0), turn(1_190, 4_000, 1)]).into_iter().flatten().collect();
        assert_eq!(v, [1, 1, 1, 2, 2, 2, 2]);
        let v: Vec<u32> = voices(&w, &[turn(0, 560, 0), turn(590, 4_000, 1), turn(20_000, 22_000, 0)])
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(v, [1, 1, 1, 2, 2, 2, 2], "и в другую сторону");
    }

    #[test]
    fn эхо_из_колонок_убрано_а_свои_слова_остались() {
        let call = say(10_000, 300, "Давайте перенесём релиз на пятницу. Да.");
        let mut mic = say(10_200, 300, "давайте перенесем релиза на пятницу");
        mic.extend(say(13_000, 300, "Согласен, на пятницу."));
        let e = echo(&mic, &call);
        assert_eq!(e, [true, true, true, true, true, false, false, false]);
        // одинаковое короткое «да» одновременно — это двое согласились
        assert_eq!(echo(&say(11_600, 300, "Да."), &call), [false]);
    }

    #[test]
    fn реплики_файлы_и_обратное_чтение() {
        let mine = say(4_000, 300, "Понял, спасибо.");
        let theirs = say(0, 300, "Отчёт готов. Смотрите.");
        let all = merge(segments(&mine, &[None; 2], true), segments(&theirs, &[Some(1), Some(1), Some(2)], false));
        assert_eq!(all.len(), 3);
        let json = transcript(&all, "движок", "модель", "2026-12-23T10:00:00+04:00");
        assert_eq!(
            json["segments"][0],
            json!({"start_ms": 0, "end_ms": 550, "text": "Отчёт готов.", "speaker": "them", "voice": 1})
        );
        assert!(json["segments"][2].get("voice").is_none());
        assert_eq!(read(&json).unwrap(), all);
        let anna = Names { me: Some("Анна".into()), ..Names::default() };
        let text = lines(&all, &anna, false);
        assert_eq!(
            text,
            "[0:00] Собеседник 1: Отчёт готов.\n[0:00] Собеседник 2: Смотрите.\n[0:04] Анна: Понял, спасибо."
        );
        assert!(
            markdown("2026.12.23-1000", &all, &Names::default(), "м", "д").contains("**[0:04] Я:** Понял, спасибо.")
        );
        assert_eq!(speakers(None), json!({"names": {}, "sources": {}}));
    }
}
