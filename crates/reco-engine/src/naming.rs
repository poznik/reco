//! Почему встреча названа так, а не иначе.
//!
//! Каждый выбор записан дважды. В журнал идут причины, номера и числа. Сами заголовки окон и события
//! календаря остаются в папке встречи, в служебном файле: это темы и имена. Вместе их показывает
//! `tools/analyze.py`.

use std::path::Path;

use reco_core::calendar::Weighed;
use reco_core::journal::{self, Value, json};
use reco_core::library;
use reco_core::seam::Choice;
use reco_core::topic::Topic;
use reco_win::system::Local;

use crate::store::name_of;

/// Больше вариантов одного выбора не пишем, остальные только считаем.
const MOST: usize = 12;

/// Вариант: что можно сказать в журнале и его текст.
type Row = (Value, Option<String>);

/// Пишет выбор в журнал под именем `event`, а вместе со словами — в папку встречи.
fn tell(folder: &Path, event: &str, mut head: Value, key: &str, mut rows: Vec<Row>) {
    let more = rows.len().saturating_sub(MOST);
    rows.truncate(MOST);
    let mut note = head.clone();
    head[key] = rows.iter().map(|r| r.0.clone()).collect();
    head["more"] = more.into();
    journal::info(event, head);

    let worded = rows.into_iter().map(|(mut row, text)| {
        row["text"] = json!(text);
        row
    });
    note[key] = worded.collect();
    (note["ev"], note["t"], note["more"]) = (event.into(), Local::now().iso().into(), more.into());
    if let Some(note) = note.as_object_mut() {
        note.remove("folder");
    }
    if let Err(e) = library::note_name(folder, note) {
        journal::error("name.note_failed", json!({ "folder": name_of(folder), "text": e.to_string() }));
    }
}

/// Тема из окон созвона. `when` — `live` посреди записи, `seam` на стыке встреч, `end` в конце.
pub fn by_window(folder: &Path, app: &str, when: &str, choice: &Choice, topic: Option<&Topic>) {
    let head = json!({ "app": app, "folder": name_of(folder), "when": when,
        "from": topic.map(|t| if t.names { "window" } else { "browser" }),
        "chars": topic.map(|t| t.text.chars().count()),
        "why": if choice.why.is_empty() { "early" } else { choice.why } });
    let mut list: Vec<_> = choice.list.iter().collect();
    list.sort_by_key(|v| (v.why != "chosen", std::cmp::Reverse(v.shown_ms)));
    let rows = list.into_iter().map(|v| {
        let row = json!({ "window": v.window, "n": v.number, "chars": v.title.chars().count(),
            "from_s": v.first_ms / 1000, "to_s": v.last_ms / 1000, "shown_s": v.shown_ms / 1000, "why": v.why });
        (row, Some(v.title.clone()))
    });
    tell(folder, "call.topic", head, "variants", rows.collect());
}

/// Встреча календаря для записи, которая началась в `start`.
pub fn by_calendar(folder: &Path, all: &[Weighed], topic: Option<&Topic>, start: u64, live: bool) {
    let best = all.iter().find(|w| w.why == "chosen");
    let shift = |w: &Weighed| (start as i64 - w.event.start as i64) / 60_000;
    let head = json!({ "folder": name_of(folder), "live": live, "found": best.is_some(),
        "second": all.iter().any(|w| ["second", "hint"].contains(&w.why)), "why": why(all, topic),
        // была ли тема в окне и по ней ли выбрано; сама тема в журнал не идёт
        "topic": topic.map(|t| if t.names { "window" } else { "browser" }),
        "by_topic": topic.map(|_| best.is_some_and(|w| w.alike.is_some())),
        "people": best.map(|w| w.event.people.len()), "candidates": all.len(), "shift_min": best.map(shift) });
    let mut list: Vec<&Weighed> = all.iter().collect();
    // сначала подходившие по времени, они уже по порядку, за ними ближайшие из остальных
    list.sort_by_key(|w| if w.score.is_some() { (false, 0) } else { (true, shift(w).unsigned_abs()) });
    let round = |x: Option<f64>| x.map(|x| (x * 100.0).round() / 100.0);
    let rows = list.into_iter().enumerate().map(|(n, w)| {
        let row = json!({ "n": n + 1, "shift_min": shift(w), "length_min": w.event.end.saturating_sub(w.event.start) / 60_000,
            "people": w.event.people.len(), "link": !w.event.link.is_empty(), "score": round(w.score),
            "alike": round(w.alike), "why": w.why });
        // из календаря, который человек не выбрал, слова не берём и сюда
        (row, (w.why != "calendar").then(|| w.event.title.clone()))
    });
    tell(folder, "calendar.matched", head, "events", rows.collect());
}

/// Чем решён выбор: `topic` — событие похоже на тему окна, `time` — подошло по времени, `alien` — ни одно
/// не похоже на тему окна, `none` — подходящего события нет.
pub fn why(all: &[Weighed], topic: Option<&Topic>) -> &'static str {
    match all.iter().find(|w| w.why == "chosen") {
        Some(w) if w.alike.is_some() => "topic",
        Some(_) => "time",
        None if topic.is_some_and(|t| t.names) => "alien",
        None => "none",
    }
}

/// Делает `work` и говорит в журнале, если название встречи от этого сменилось.
pub fn change<T>(folder: &Path, why: &str, work: impl FnOnce() -> T) -> T {
    let was = library::name_from(folder);
    let out = work();
    let now = library::name_from(folder);
    if was != now {
        journal::info(
            "name.chosen",
            json!({ "folder": name_of(folder), "was": was.0, "from": now.0, "why": why,
                "chars": now.1.map(|t| t.chars().count()) }),
        );
    }
    out
}
