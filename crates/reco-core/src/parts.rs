//! Деление готовой встречи на две и соединение двух в одну. Собирает новые папки, прежние не трогает:
//! подменяет их `reco-engine`.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io;
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::RATE;
use crate::calendar::{self, Event, unix_ms};
use crate::library::{self, NAME_LOG, WINDOW, page, read_json, sections, text, write, write_json};
use crate::opus_file;
use crate::stages::{self, FILE, MARK, TRACKS, Task};
use crate::talk::{self, Names, Segment};
use crate::topic::Topic;

/// Настолько раньше первого слова начинается вторая встреча, если тишина это позволяет.
const LEAD: u64 = 500;
/// Так далеко от начала встречи в календаре ищем стык.
const NEAR: u64 = 5 * 60_000;
const HALF_HOUR: u64 = 30 * 60_000;
/// Файлы, которые собираются заново. Остальные переносятся как есть.
const OWN: [&str; 9] =
    [TRACKS[0], TRACKS[1], "meta.json", "transcript.json", "transcript.md", "speakers.json", "summary.md", FILE, MARK];

fn fault(text: &str) -> io::Error {
    io::Error::other(text)
}

/// Звук оборван или пуст: так и говорим, вместо слов про формат файла.
fn unreadable(e: io::Error) -> io::Error {
    if e.kind() == io::ErrorKind::InvalidData { fault(BROKEN) } else { e }
}

pub const BROKEN: &str = "звук этой встречи повреждён, запись осталась как была";

/// Время начала записи, мс Unix.
pub fn began(meta: &Value) -> io::Result<u64> {
    meta["started"].as_str().and_then(unix_ms).ok_or_else(|| fault("не видно, когда началась запись"))
}

pub fn length_ms(meta: &Value) -> u64 {
    ms(&meta["duration_seconds"], 1000)
}

/// Время из файла встречи в миллисекундах. То, чего в записи быть не может, считает нулём.
fn ms(v: &Value, unit: u64) -> u64 {
    v.as_u64().filter(|&n| n <= talk::LONGEST / unit).unwrap_or(0) * unit
}

// ---------- где делить ----------

/// Тишина перед репликой: где кончились все прежние и сколько до неё.
fn pause(segments: &[Segment], line: usize) -> u64 {
    let before = segments[..line].iter().map(|s| s.end).max().unwrap_or(0);
    segments[line].start.saturating_sub(before)
}

/// Место деления перед репликой `line`, мс от начала записи.
pub fn place(segments: &[Segment], line: usize) -> io::Result<u64> {
    if line == 0 || line >= segments.len() {
        return Err(fault("здесь разделить нельзя: одна из встреч останется без реплик"));
    }
    Ok(segments[line].start - (pause(segments, line) / 2).min(LEAD))
}

/// По чему найдено место.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hint {
    Calendar,
    HalfHour,
    Pause,
}

impl Hint {
    pub fn name(self) -> &'static str {
        match self {
            Self::Calendar => "calendar",
            Self::HalfHour => "half_hour",
            Self::Pause => "pause",
        }
    }
}

/// Сколько собеседников говорят и до реплики, и после её начала. На стыке встреч люди меняются.
fn shared(segments: &[Segment], line: usize) -> usize {
    let voices = |part: &[Segment]| part.iter().filter(|s| !s.me).filter_map(|s| s.voice).collect::<BTreeSet<_>>();
    voices(&segments[..line]).intersection(&voices(&segments[line..])).count()
}

/// Предлагает, с какой реплики начинается вторая встреча. Ищет рядом с началом встречи в календаре, без неё —
/// рядом с началом получаса: сначала смену голосов, потом самую долгую паузу. Если рядом никто не
/// говорил, это самая долгая пауза во всей записи. `starts` — начала других встреч календаря, мс Unix.
pub fn guess(segments: &[Segment], began: u64, starts: &[u64]) -> Option<(usize, Hint)> {
    let end = began + segments.iter().map(|s| s.end).max()?;
    let near = |moments: &[u64]| {
        let away = |i: usize| moments.iter().map(|&m| (began + segments[i].start).abs_diff(m)).min();
        let close = (1..segments.len()).filter_map(|i| Some((i, away(i).filter(|d| *d <= NEAR)?)));
        close.max_by_key(|&(i, away)| (Reverse(shared(segments, i)), pause(segments, i), Reverse(away))).map(|(i, _)| i)
    };
    // у самого начала и конца записи получас ничего не говорит: созвоны с него и начинаются
    let first = (began + NEAR).next_multiple_of(HALF_HOUR);
    let halves: Vec<u64> = (first..end.saturating_sub(NEAR)).step_by(HALF_HOUR as usize).collect();
    near(starts)
        .map(|i| (i, Hint::Calendar))
        .or_else(|| near(&halves).map(|i| (i, Hint::HalfHour)))
        .or_else(|| (1..segments.len()).max_by_key(|&i| pause(segments, i)).map(|i| (i, Hint::Pause)))
}

/// Встреча календаря и вторая подходящая.
pub type Found = (Option<Event>, Option<Event>);

/// Чьи это половины по календарю. Первая — `None`, если её встреча верна и менять её не нужно.
pub fn events(
    events: &[Event],
    only: Option<&[String]>,
    app: Option<&str>,
    meta: &Value,
    (start, at, end): (u64, u64, u64),
) -> (Option<Found>, Found) {
    // тема из окна остаётся у первой встречи: она висела дольше, а о второй ничего не говорит
    let (now, topic) = (&meta["calendar"], Topic::read(&meta["reco"][WINDOW]));
    let is_now = |e: &Event| {
        let own = text(&now["event_title"]).or_else(|| text(&now["title"]));
        own.as_ref() == Some(&e.title) && now["start"].as_u64().is_none_or(|s| s == e.start)
    };
    let second = calendar::pick(events, only, app, None, at, Some(end));
    if !second.0.as_ref().is_some_and(is_now) {
        return (None, second);
    }
    // общую запись отнесли ко второй встрече
    let first = calendar::pick(events, only, app, topic.as_ref(), start, Some(at));
    match &first.0 {
        Some(e) if !is_now(e) => (Some(first), second),
        // судя по окну, первой встречи в календаре нет
        None if topic.is_some_and(|t| t.names) => (Some(first), second),
        _ => (None, (None, None)),
    }
}

/// Начала встреч календаря, которые пришлись на эту запись.
pub fn starts(events: &[Event], only: Option<&[String]>, app: Option<&str>, (start, end): (u64, u64)) -> Vec<u64> {
    let inside = events.iter().map(|e| e.start).filter(|s| (start + 60_000..end).contains(s));
    inside.filter(|&s| calendar::is_next(events, only, app, start, s)).collect()
}

// ---------- люди ----------

/// Собеседник записи: номер голоса и имя.
type Person = (Option<u32>, Option<String>);

/// Собеседники по порядку появления.
fn people(segments: &[Segment], names: &Names) -> Vec<Person> {
    let many = talk::many(segments);
    let mut out: Vec<Person> = Vec::new();
    for s in segments.iter().filter(|s| !s.me) {
        if !out.iter().any(|p| p.0 == s.voice) {
            let name = s.voice.and_then(|n| names.voices.get(&n)).or(names.them.as_ref().filter(|_| !many));
            out.push((s.voice, name.cloned()));
        }
    }
    out
}

/// `speakers.json` для новых собеседников. Имя единственного собеседника внешние программы считают верным,
/// поэтому при нескольких его быть не должно.
/// `heard` — имена, которые поставил Reco: они остаются неподтверждёнными.
fn cast(old: &Value, people: &[Person], heard: &BTreeSet<String>) -> Value {
    let mut all = if old.is_object() { old.clone() } else { json!({}) };
    let was = Names::read(old).them;
    let voices: Map<String, Value> =
        people.iter().filter_map(|(n, name)| Some((n.as_ref()?.to_string(), name.clone()?.into()))).collect();
    let map = all.as_object_mut().expect("это объект");
    map.remove("voices");
    if let Some(s) = map.get_mut("speakers").and_then(Value::as_object_mut) {
        s.remove("them");
    }
    if !voices.is_empty() {
        map.insert("voices".into(), voices.into());
    }
    for key in ["names", "sources"] {
        let list = map.entry(key).or_insert_with(|| json!({}));
        if !list.is_object() {
            *list = json!({});
        }
    }
    let is_heard = |p: &&Person| p.1.as_ref().is_some_and(|name| heard.contains(name));
    let marks: Map<String, Value> =
        people.iter().filter(is_heard).filter_map(|p| Some((p.0?.to_string(), talk::HEARD.into()))).collect();
    let sources = map["sources"].as_object_mut().expect("создан выше");
    if marks.is_empty() {
        drop(sources.remove("voices"))
    } else {
        drop(sources.insert("voices".into(), marks.into()))
    }
    let only = if let [p @ (_, Some(name))] = people { (!is_heard(&p)).then(|| name.clone()) } else { None };
    let source =
        if only == was && old["sources"]["them"].is_string() { old["sources"]["them"].clone() } else { "user".into() };
    for (key, value) in [("names", only.clone().map(Value::from)), ("sources", only.map(|_| source))] {
        let list = map[key].as_object_mut().expect("создан выше");
        match value {
            Some(v) => drop(list.insert("them".into(), v)),
            None => drop(list.remove("them")),
        }
    }
    all
}

/// Номера голосов — с единицы, по порядку появления, как после расшифровки. Кто молчит, тех уже нет.
fn renumber(segments: &mut [Segment], mut people: Vec<Person>) -> Vec<Person> {
    let first = |p: &Person| segments.iter().position(|s| !s.me && s.voice == p.0);
    people.retain(|p| first(p).is_some());
    people.sort_by_key(first);
    let mut next = 0;
    let fresh: Vec<Person> = people
        .iter()
        .map(|(n, name)| {
            let n = n.map(|_| {
                next += 1;
                next
            });
            (n, name.clone())
        })
        .collect();
    let numbers: BTreeMap<u32, u32> = people.iter().zip(&fresh).filter_map(|(a, b)| Some((a.0?, b.0?))).collect();
    for s in segments {
        s.voice = s.voice.and_then(|n| numbers.get(&n).copied());
    }
    fresh
}

/// Собирает собеседников двух записей. Одинаковое имя — один человек, безымянные остаются разными.
fn unite(a: (&mut [Segment], Vec<Person>), b: (&mut [Segment], Vec<Person>)) -> Vec<Person> {
    let ((a, mut all), (b, more)) = (a, b);
    let mut next = all.iter().chain(&more).filter_map(|p| p.0).max().unwrap_or(0);
    // Имя без номера голоса значит «на записи один собеседник». Если людей больше, ему нужен номер.
    let alone = all.iter().chain(&more).all(|p| p.0.is_none() && p.1 == all.first().and_then(|f| f.1.clone()));
    for p in all.iter_mut().filter(|p| !alone && p.0.is_none() && p.1.is_some()) {
        next += 1;
        p.0 = Some(next);
        a.iter_mut().filter(|s| !s.me && s.voice.is_none()).for_each(|s| s.voice = p.0);
    }
    let mut numbers: BTreeMap<Option<u32>, Option<u32>> = BTreeMap::new();
    for (n, name) in more {
        // безымянных без номера различить нельзя, они остаются вместе
        let blank = n.is_none() && name.is_none();
        let same = all.iter().find(|p| if blank { p.0.is_none() } else { name.is_some() && p.1 == name });
        let new = match same {
            Some(p) => p.0,
            None if blank || (alone && n.is_none()) => None,
            None => {
                next += 1;
                Some(next)
            }
        };
        if same.is_none() {
            all.push((new, name));
        }
        numbers.insert(n, new);
    }
    b.iter_mut().filter(|s| !s.me).for_each(|s| s.voice = numbers.get(&s.voice).copied().flatten());
    all
}

// ---------- файлы ----------

struct Story {
    transcript: Value,
    segments: Vec<Segment>,
    speakers: Value,
    /// Кого назвал Reco и кого человек.
    heard: BTreeSet<String>,
    named: BTreeSet<String>,
}

impl Story {
    /// Разговор встречи. `None` — расшифровки нет.
    fn read(folder: &Path) -> io::Result<Option<Self>> {
        let Some(transcript) = read_json(&folder.join("transcript.json")) else { return Ok(None) };
        let segments = talk::read(&transcript).ok_or_else(|| fault("расшифровка не читается"))?;
        let speakers = read_json(&folder.join("speakers.json")).unwrap_or_default();
        let voices = Names::read(&speakers).voices.into_iter();
        let (heard, named): (Vec<_>, Vec<_>) = voices.partition(|(n, _)| talk::is_auto(&speakers, &n.to_string()));
        let [heard, named] = [heard, named].map(|l| l.into_iter().map(|(_, name)| name).collect());
        Ok(Some(Self { transcript, segments, speakers, heard, named }))
    }

    fn people(&self) -> Vec<Person> {
        people(&self.segments, &Names::read(&self.speakers))
    }

    /// Записывает разговор. `transcript.json` последним: по нему видно, что расшифровка готова.
    fn save(mut self, to: &Path, people: &[Person]) -> io::Result<()> {
        let speakers = cast(&self.speakers, people, &(&self.heard - &self.named));
        write_json(to, "speakers.json", &speakers)?;
        let id = to.file_name().unwrap_or_default().to_string_lossy();
        write(to, "transcript.md", &page(&id, &self.transcript, &self.segments, &Names::read(&speakers)))?;
        self.transcript["segments"] = talk::transcript(&self.segments, "", "", "")["segments"].take();
        write_json(to, "transcript.json", &self.transcript)
    }
}

/// Переносит чужие файлы встречи. Уже занятые имена пропускает.
fn copy_rest(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let own = OWN.iter().any(|n| name.eq_ignore_ascii_case(n));
        if !own && entry.file_type()?.is_file() && !to.join(&name).exists() {
            fs::copy(entry.path(), to.join(name))?;
        }
    }
    Ok(())
}

/// Сколько звук хранить, решает возраст файла, поэтому новый не моложе прежнего.
fn same_age(from: &Path, to: &Path) -> io::Result<()> {
    if to.is_file() {
        File::options().write(true).open(to)?.set_modified(from.metadata()?.modified()?)?;
    }
    Ok(())
}

/// Служебная запись новой папки. `summary` — итоги нужны заново.
fn mark(to: &Path, old: &Value, summary: bool, checked: bool) -> io::Result<()> {
    stages::update(to, |all| {
        if old["imported"].is_string() {
            all.insert("imported".into(), old["imported"].clone());
        }
        if old[NAME_LOG].is_array() {
            all.insert(NAME_LOG.into(), old[NAME_LOG].clone());
        }
        for key in ["calendar_checked", "picked"] {
            if checked && old[key] == true {
                all.insert(key.into(), true.into());
            }
        }
    })?;
    if summary { stages::ask_again(to, Task::Summary, json!({})) } else { Ok(()) }
}

fn offset(meta: &Value, track: usize) -> u64 {
    ms(&meta["start_offset_ms"][["mic", "system"][track]], 1)
}

/// Нажатия паузы и другие события из отрезка записи.
fn events_of(meta: &Value, from: u64, to: u64) -> Vec<Value> {
    let list = meta["reco"]["events"].as_array().into_iter().flatten();
    let inside = list.filter(|e| e["at_ms"].as_u64().is_some_and(|t| (from..to.min(talk::LONGEST)).contains(&t)));
    inside
        .map(|e| {
            let mut e = e.clone();
            e["at_ms"] = (e["at_ms"].as_u64().unwrap_or(0) - from).into();
            e
        })
        .collect()
}

/// Сколько миллисекунд из отрезка запись стояла на паузе.
fn paused(meta: &Value, from: u64, to: u64) -> u64 {
    let (mut total, mut since) = (0, None);
    let span = |a: u64, b: u64| b.min(to).saturating_sub(a.max(from));
    for e in meta["reco"]["events"].as_array().into_iter().flatten() {
        let Some(at) = e["at_ms"].as_u64() else { continue };
        match e["event"].as_str() {
            Some("paused") => since = since.or(Some(at)),
            Some("resumed") => total += since.take().map_or(0, |s| span(s, at)),
            _ => {}
        }
    }
    total + since.map_or(0, |s| span(s, u64::MAX))
}

/// Сведения самого Reco о части записи. Счётчики захвата остаются от всей записи, об этом говорит `part_of`.
fn details(meta: &Value, lengths: [Option<u64>; 2], from: u64, to: u64, whole: &Value) -> Value {
    let mut reco = if meta["reco"].is_object() { meta["reco"].clone() } else { json!({}) };
    for (key, length) in ["mic", "call"].into_iter().zip(lengths) {
        if let Some(length) = length {
            if !reco[key].is_object() {
                reco[key] = json!({});
            }
            reco[key]["file"] = json!({ "duration_ms": length });
        }
    }
    if reco["events"].is_array() {
        reco["events"] = events_of(meta, from, to).into();
    }
    reco["part_of"] = whole.clone();
    reco
}

/// Чем кончилось деление или соединение, для журнала. Слов из разговора здесь нет.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Место стыка, мс от начала первой встречи.
    pub at_ms: u64,
    /// Длины новых встреч.
    pub lengths_ms: Vec<u64>,
    pub lines: Vec<usize>,
}

/// Делит встречу перед репликой `line`. `iso` превращает мс Unix в местное время для `meta.json`,
/// `title` — тема второй встречи от человека, `summary` — итоги напишутся заново.
pub fn split(
    from: &Path,
    to: [&Path; 2],
    line: usize,
    title: Option<&str>,
    summary: bool,
    iso: &dyn Fn(u64) -> String,
) -> io::Result<Report> {
    let meta = read_json(&from.join("meta.json")).ok_or_else(|| fault("meta.json не читается"))?;
    let state = stages::state(from);
    let story = Story::read(from)?.ok_or_else(|| fault("расшифровки ещё нет"))?;
    let (began, at) = (began(&meta)?, place(&story.segments, line)?);
    to.iter().try_for_each(fs::create_dir_all)?;

    let (mut lengths, mut whole) = ([[None; 2]; 2], length_ms(&meta).max(at));
    for (n, name) in TRACKS.iter().enumerate().filter(|(_, name)| from.join(name).is_file()) {
        let (source, shift) = (from.join(name), offset(&meta, n));
        let parts = to.map(|d| d.join(name));
        let cut = at.saturating_sub(shift) * u64::from(RATE) / 1000;
        let [a, b] = opus_file::split(&source, [&parts[0], &parts[1]], cut).map_err(unreadable)?;
        for (part, length) in [a, b].into_iter().enumerate() {
            lengths[part][n] = Some(length * 1000 / u64::from(RATE));
            same_age(&source, &parts[part])?;
        }
        whole = whole.max(shift + (a + b) * 1000 / u64::from(RATE));
    }

    let mut tail = meta.clone();
    let mut head = meta.clone();
    let id = from.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mark_of = |from: u64| json!({ "folder": id, "from_ms": from, "length_ms": whole });
    head["ended"] = iso(began + at).into();
    head["duration_seconds"] = (at / 1000).into();
    head["stop_reason"] = "next-call".into();
    head["paused_seconds"] = (paused(&meta, 0, at) / 1000).into();
    head["reco"] = details(&meta, lengths[0], 0, at, &mark_of(0));
    tail["started"] = iso(began + at).into();
    if tail["ended"].is_null() {
        tail["ended"] = iso(began + whole).into();
    }
    tail["duration_seconds"] = ((whole - at) / 1000).into();
    tail["paused_seconds"] = (paused(&meta, at, whole) / 1000).into();
    tail["title"] = json!(title);
    tail["reco"] = details(&meta, lengths[1], at, whole, &mark_of(at));
    if let Some(map) = tail.as_object_mut() {
        map.remove("calendar");
    }
    if let Some(reco) = tail["reco"].as_object_mut() {
        reco.remove("other_event");
        reco.remove(WINDOW);
    }
    if tail["start_offset_ms"].is_object() {
        for (n, key) in ["mic", "system"].into_iter().enumerate() {
            tail["start_offset_ms"][key] = offset(&meta, n).saturating_sub(at).into();
        }
    }

    let known = story.people();
    let mut lines = Vec::new();
    for (part, dir) in to.into_iter().enumerate() {
        let mut segments = if part == 0 { story.segments[..line].to_vec() } else { story.segments[line..].to_vec() };
        for s in &mut segments {
            if part == 0 {
                s.end = s.end.min(at).max(s.start);
            } else {
                (s.start, s.end) = (s.start - at, s.end - at);
            }
        }
        lines.push(segments.len());
        let people = renumber(&mut segments, known.clone());
        let (heard, named) = (story.heard.clone(), story.named.clone());
        let own =
            Story { transcript: story.transcript.clone(), segments, speakers: story.speakers.clone(), heard, named };
        own.save(dir, &people)?;
        write_json(dir, "meta.json", if part == 0 { &head } else { &tail })?;
        mark(dir, &state, summary, part == 0)?;
    }
    copy_rest(from, to[0])?;
    if !summary && from.join("summary.md").is_file() {
        // писать итоги некому, прежние остаются у первой
        fs::copy(from.join("summary.md"), to[0].join("summary.md"))?;
    }
    Ok(Report { at_ms: at, lengths_ms: vec![at, whole - at], lines })
}

/// Соединяет списки людей без повторов.
fn all_people(a: &Value, b: &Value) -> Value {
    let name = |p: &Value| text(p).or_else(|| text(&p["name"]));
    let mut out: Vec<Value> = a.as_array().cloned().unwrap_or_default();
    for p in b.as_array().into_iter().flatten() {
        if !out.iter().any(|o| name(o) == name(p)) {
            out.push(p.clone());
        }
    }
    out.into()
}

/// Итоги обеих встреч по разделам: заново их написать некому.
fn both_summaries(a: &str, b: &str) -> String {
    let mut all = sections(a);
    let nothing = |l: &Value| l["text"].as_str().is_some_and(|t| t.trim_end_matches('.') == "Нет");
    for s in sections(b) {
        match all.iter_mut().find(|o| o["title"] == s["title"]) {
            Some(old) => {
                let lines = old["lines"].as_array_mut().expect("строки");
                lines.retain(|l| !nothing(l));
                lines.extend(s["lines"].as_array().into_iter().flatten().filter(|l| !nothing(l)).cloned());
            }
            None => all.push(s),
        }
    }
    library::compose(&all.into())
}

/// Соединяет две встречи, `from[0]` раньше. Перерыв между ними остаётся тишиной.
pub fn merge(from: [&Path; 2], to: &Path, summary: bool) -> io::Result<Report> {
    let read = |d: &Path| read_json(&d.join("meta.json")).ok_or_else(|| fault("meta.json не читается"));
    let (a, b) = (read(from[0])?, read(from[1])?);
    let after = began(&b)?.checked_sub(began(&a)?).ok_or_else(|| fault("эта встреча началась раньше"))?;
    let stories = [Story::read(from[0])?, Story::read(from[1])?];
    fs::create_dir_all(to)?;

    let (mut lengths, mut shift, mut whole) = ([None; 2], None, 0);
    for (n, name) in TRACKS.iter().enumerate() {
        let sources = from.map(|d| Some(d.join(name)).filter(|p| p.is_file()));
        let Some(oldest) = sources.iter().flatten().next() else { continue };
        // вторая дорожка встаёт на то же место, что и первая
        let start = shift.unwrap_or(after) + offset(&b, n);
        let at = start.saturating_sub(offset(&a, n)) * u64::from(RATE) / 1000;
        let (begins, length) =
            opus_file::join(&to.join(name), sources[0].as_deref(), sources[1].as_deref(), at).map_err(unreadable)?;
        let ms = |samples: u64| samples * 1000 / u64::from(RATE);
        if sources[1].is_some() {
            shift.get_or_insert((ms(begins) + offset(&a, n)).saturating_sub(offset(&b, n)));
        }
        lengths[n] = Some(ms(length));
        whole = whole.max(offset(&a, n) + ms(length));
        same_age(oldest, &to.join(name))?;
    }
    let shift = shift.unwrap_or(after.max(length_ms(&a)));
    let whole = whole.max(shift + length_ms(&b));

    let mut meta = a.clone();
    meta["ended"] = b["ended"].clone();
    meta["stop_reason"] = b["stop_reason"].clone();
    meta["duration_seconds"] = (whole / 1000).into();
    let seconds = |v: &Value| ms(&v["paused_seconds"], 1000) / 1000;
    meta["paused_seconds"] = (seconds(&a) + seconds(&b)).into();
    let joined = json!({ "folder": from[1].file_name().unwrap_or_default().to_string_lossy(), "at_ms": shift, "reco": b["reco"] });
    let mut reco = details(&a, lengths, 0, u64::MAX, &Value::Null);
    if let Some(map) = reco.as_object_mut() {
        map.remove("part_of");
        map.insert("joined".into(), joined);
    }
    let mut events = events_of(&a, 0, u64::MAX);
    events.extend(events_of(&b, 0, u64::MAX).into_iter().map(|mut e| {
        e["at_ms"] = e["at_ms"].as_u64().unwrap_or(0).saturating_add(shift).into();
        e
    }));
    reco["events"] = events.into();
    reco["warnings"] = all_people(&a["reco"]["warnings"], &b["reco"]["warnings"]);
    for key in ["mic", "call", "app", "others"] {
        let of = |v: &Value| v["reco"]["heard_seconds"][key].as_f64();
        if let (Some(x), Some(y)) = (of(&a), of(&b)) {
            reco["heard_seconds"][key] = if x + y == 0.0 { 0.into() } else { (x + y).into() };
        }
    }
    if !reco[WINDOW].is_object() && b["reco"][WINDOW].is_object() {
        reco[WINDOW] = b["reco"][WINDOW].clone();
    }
    meta["reco"] = reco;
    let named = text(&a["title"]).is_some() || a["calendar"].is_object();
    if !named {
        meta["title"] = b["title"].clone();
    }
    if a["calendar"].is_object() {
        meta["calendar"]["attendees"] = all_people(&a["calendar"]["attendees"], &b["calendar"]["attendees"]);
    } else if b["calendar"].is_object() {
        meta["calendar"] = b["calendar"].clone();
        if let Some(own) = text(&meta["title"]) {
            meta["calendar"]["title"] = own.into();
        }
        if b["reco"]["other_event"].is_object() {
            meta["reco"]["other_event"] = b["reco"]["other_event"].clone();
        }
    }
    let checked = meta["calendar"].is_object();
    write_json(to, "meta.json", &meta)?;

    let [first, second] = stories;
    let mut lines =
        vec![first.as_ref().map_or(0, |s| s.segments.len()), second.as_ref().map_or(0, |s| s.segments.len())];
    let spoken = first.is_some() || second.is_some();
    let empty = |s: &Story| Story {
        transcript: s.transcript.clone(),
        segments: Vec::new(),
        speakers: Value::Null,
        heard: BTreeSet::new(),
        named: BTreeSet::new(),
    };
    let pair = match (first, second) {
        (None, None) => None,
        (Some(a), None) => Some((a, None)),
        (None, Some(b)) => Some((empty(&b), Some(b))),
        (a, b) => a.map(|a| (a, b)),
    };
    if let Some((mut a, b)) = pair {
        let mut b = b.unwrap_or_else(|| empty(&a));
        if !a.speakers.is_object() {
            a.speakers = b.speakers.clone();
        }
        let (one, two) = (a.people(), b.people());
        let people = unite((&mut a.segments, one), (&mut b.segments, two));
        for s in &mut b.segments {
            (s.start, s.end) = (s.start + shift, s.end + shift);
        }
        a.segments.append(&mut b.segments);
        a.heard.append(&mut b.heard);
        a.named.append(&mut b.named);
        lines.push(a.segments.len());
        let people = renumber(&mut a.segments, people);
        a.save(to, &people)?;
    }
    mark(to, &stages::state(from[0]), summary && spoken, checked)?;
    from.iter().try_for_each(|d| copy_rest(d, to))?;
    if !(summary && spoken) {
        let [a, b] = from.map(|d| fs::read_to_string(d.join("summary.md")).unwrap_or_default());
        let all = both_summaries(&a, &b);
        if !all.trim().is_empty() {
            write(to, "summary.md", &all)?;
        }
    }
    Ok(Report { at_ms: shift, lengths_ms: vec![whole], lines })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::opus_file::{Contents, NORMAL, TrackWriter};
    use crate::stages::{Step, Want};

    #[test]
    fn узнанное_имя_не_становится_подтверждённым() {
        let old =
            json!({ "names": {}, "sources": { "voices": { "3": "voice" } }, "voices": { "1": "Анна", "3": "Борис" } });
        let heard = BTreeSet::from(["Борис".to_owned()]);
        let one = |n: u32, name: &str| (Some(n), Some(name.to_owned()));
        let both = cast(&old, &[one(1, "Борис"), one(2, "Анна")], &heard);
        assert_eq!((&both["voices"]["1"], &both["sources"]), (&"Борис".into(), &json!({ "voices": { "1": "voice" } })));
        let alone = cast(&old, &[one(1, "Борис")], &heard);
        assert!(alone["names"]["them"].is_null() && talk::is_auto(&alone, "1"));
        let known = cast(&old, &[one(1, "Анна")], &heard);
        assert_eq!((&known["names"]["them"], &known["sources"]), (&"Анна".into(), &json!({ "them": "user" })));
    }

    const SUMMARY: Want = Want { voices: false, summary: true };

    /// 2026-12-22T15:30:00+04:00.
    const START: u64 = 1_797_939_000_000;

    fn iso(ms: u64) -> String {
        let s = (ms - START) / 1000 + 15 * 3600 + 30 * 60;
        format!("2026-12-22T{:02}:{:02}:{:02}.{:03}+04:00", s / 3600, s / 60 % 60, s % 60, (ms - START) % 1000)
    }

    fn root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("reco-parts-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Реплики: начало и конец в секундах, `me`, голос.
    fn said(list: &[(u64, u64, bool, Option<u32>)]) -> Vec<Segment> {
        let one = |(i, &(a, b, me, voice)): (usize, &(u64, u64, bool, Option<u32>))| Segment {
            start: a * 1000,
            end: b * 1000,
            text: format!("Фраза {i}."),
            me,
            voice,
        };
        list.iter().enumerate().map(one).collect()
    }

    fn put(dir: &Path, start: u64, segments: &[Segment], speakers: Value, more: Value) {
        fs::create_dir_all(dir).unwrap();
        let mut meta = json!({ "started": iso(start), "ended": iso(start + 60_000), "duration_seconds": 60,
            "process_family": "a.exe", "stop_reason": "mic-released", "title": null });
        for (k, v) in more.as_object().unwrap() {
            meta[k] = v.clone();
        }
        write_json(dir, "meta.json", &meta).unwrap();
        write_json(dir, "speakers.json", &speakers).unwrap();
        write_json(dir, "transcript.json", &talk::transcript(segments, "движок", "gigaam-v4", "сейчас")).unwrap();
        write(dir, "summary.md", "## Решения\n- Из встречи.\n\n## Задачи\nНет.\n").unwrap();
    }

    fn sound(dir: &Path, seconds: [usize; 2]) {
        for (name, n) in TRACKS.iter().zip(seconds) {
            let mut w = TrackWriter::create(&dir.join(name), 1, NORMAL).unwrap();
            let tone = |i: usize| ((i as f32 * 0.1).sin() * 8_000.0) as i16;
            w.write(&(0..RATE as usize * n).map(tone).collect::<Vec<_>>()).unwrap();
            w.finish().unwrap();
        }
    }

    fn json_of(dir: &Path, name: &str) -> Value {
        read_json(&dir.join(name)).unwrap()
    }

    fn story(dir: &Path) -> Vec<(u64, bool, Option<u64>)> {
        let t = json_of(dir, "transcript.json");
        let one = |s: &Value| (s["start_ms"].as_u64().unwrap(), s["speaker"] == "me", s["voice"].as_u64());
        t["segments"].as_array().unwrap().iter().map(one).collect()
    }

    #[test]
    fn встреча_делится_и_соединяется_обратно() {
        let root = root("cycle");
        let [whole, one, two, back] = ["2026.12.22-1530", "a", "b", "c"].map(|n| root.join(n));
        let segments = said(&[
            (1, 5, false, Some(1)),
            (6, 9, true, None),
            (10, 15, false, Some(2)),
            (24, 26, false, Some(3)),
            (27, 30, true, None),
            (31, 40, false, Some(2)),
        ]);
        let speakers = json!({ "names": { "me": "Мира" }, "sources": { "me": "settings" }, "voices": { "2": "Анна", "3": "Борис" } });
        let events = json!([{ "at_ms": 2000, "event": "paused" }, { "at_ms": 4000, "event": "resumed" },
            { "at_ms": 30_000, "event": "paused" }, { "at_ms": 36_500, "event": "resumed" }]);
        put(
            &whole,
            START,
            &segments,
            speakers,
            json!({ "paused_seconds": 8,
            "calendar": { "title": "Планёрка", "event_title": "Планёрка", "attendees": ["Анна"] },
            "reco": { "events": events, "warnings": ["одно"], "heard_seconds": { "mic": 5, "call": 9 }, "other_event": { "title": "Х" } } }),
        );
        // дорожка микрофона чуть короче
        sound(&whole, [59, 60]);
        fs::write(whole.join("заметка.txt"), "своё").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(5 * 86_400);
        File::options().write(true).open(whole.join(TRACKS[0])).unwrap().set_modified(old).unwrap();

        let done = split(&whole, [&one, &two], 3, Some("Ретро"), true, &iso).unwrap();
        // перед четвёртой репликой девять секунд тишины: режем за полсекунды до слов
        assert_eq!(done, Report { at_ms: 23_500, lengths_ms: vec![23_500, 36_500], lines: vec![3, 3] });
        let (a, b) = (json_of(&one, "meta.json"), json_of(&two, "meta.json"));
        assert_eq!(
            (&a["started"], &a["ended"], &a["duration_seconds"]),
            (&json!(iso(START)), &json!(iso(START + 23_500)), &json!(23))
        );
        assert_eq!(
            (&b["started"], &b["ended"], &b["duration_seconds"]),
            (&json!(iso(START + 23_500)), &json!(iso(START + 60_000)), &json!(36))
        );
        assert_eq!((&a["stop_reason"], &b["stop_reason"]), (&json!("next-call"), &json!("mic-released")));
        assert_eq!((&a["paused_seconds"], &b["paused_seconds"]), (&json!(2), &json!(6)));
        assert_eq!(
            (&a["calendar"]["title"], &b["calendar"], &b["title"]),
            (&json!("Планёрка"), &Value::Null, &json!("Ретро"))
        );
        assert_eq!(
            b["reco"]["events"],
            json!([{ "at_ms": 6500, "event": "paused" }, { "at_ms": 13_000, "event": "resumed" }])
        );
        assert_eq!(
            (&b["reco"]["mic"]["file"]["duration_ms"], &b["reco"]["other_event"]),
            (&json!(35_500), &Value::Null)
        );
        assert_eq!(
            b["reco"]["part_of"],
            json!({ "folder": "2026.12.22-1530", "from_ms": 23_500, "length_ms": 60_000 })
        );
        assert_eq!(story(&one), [(1000, false, Some(1)), (6000, true, None), (10_000, false, Some(2))]);
        assert_eq!(story(&two), [(500, false, Some(1)), (3500, true, None), (7500, false, Some(2))]);
        assert_eq!(json_of(&one, "speakers.json")["voices"], json!({ "2": "Анна" }));
        assert_eq!(json_of(&two, "speakers.json")["voices"], json!({ "1": "Борис", "2": "Анна" }));
        assert_eq!(
            json_of(&two, "speakers.json")["names"],
            json!({ "me": "Мира" }),
            "собеседников двое, подтверждённого имени нет"
        );
        let page = fs::read_to_string(two.join("transcript.md")).unwrap();
        assert!(page.contains("Борис") && page.contains("Мира") && !page.contains("Собеседник"), "{page}");
        for dir in [&one, &two] {
            assert!(!dir.join("summary.md").exists());
            assert_eq!(stages::step(dir, SUMMARY, 0), Step::Do(Task::Summary));
            let age = old.duration_since(dir.join(TRACKS[0]).metadata().unwrap().modified().unwrap());
            assert!(age.is_ok_and(|d| d.as_secs() < 2), "возраст звука прежний");
        }
        assert!(one.join("заметка.txt").exists() && !two.join("заметка.txt").exists());

        let done = merge([&one, &two], &back, true).unwrap();
        assert_eq!(done, Report { at_ms: 23_500, lengths_ms: vec![60_000], lines: vec![3, 3, 6] });
        let c = json_of(&back, "meta.json");
        assert_eq!(
            (&c["ended"], &c["duration_seconds"], &c["stop_reason"]),
            (&json!(iso(START + 60_000)), &json!(60), &json!("mic-released"))
        );
        assert_eq!(c["reco"]["events"], events, "нажатия паузы на прежних местах");
        assert_eq!(c["calendar"]["title"], "Планёрка");
        let times: Vec<u64> = segments.iter().map(|s| s.start).collect();
        assert_eq!(story(&back).iter().map(|s| s.0).collect::<Vec<_>>(), times);
        assert_eq!(json_of(&back, "speakers.json")["voices"], json!({ "2": "Анна", "3": "Борис" }));
        assert_eq!(
            story(&back).iter().map(|s| s.2).collect::<Vec<_>>(),
            [Some(1), None, Some(2), Some(3), None, Some(2)]
        );
        for (name, n) in TRACKS.iter().zip([59, 60]) {
            assert_eq!(Contents::read(&back.join(name)).unwrap().samples(), n * u64::from(RATE));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn перерыв_итоги_и_тема_при_соединении() {
        let root = root("merge");
        let [one, two, both] = ["a", "b", "c"].map(|n| root.join(n));
        let single = |name: &str| json!({ "names": { "them": name }, "sources": { "them": "user" } });
        put(&one, START, &said(&[(1, 5, false, None)]), single("Анна"), json!({}));
        let event = json!({ "title": "Обзор", "event_title": "Обзор", "attendees": ["Анна", "Вера"] });
        put(&two, START + 180_000, &said(&[(2, 5, false, None)]), single("Анна"), json!({ "calendar": event }));
        write(&two, "summary.md", "## Решения\nНет.\n\n## Задачи\n- Сделать.\n").unwrap();
        sound(&two, [60, 60]);
        // писать итоги некому, поэтому прежние складываются; звук первой уже удалён
        merge([&one, &two], &both, false).unwrap();
        let meta = json_of(&both, "meta.json");
        assert_eq!((&meta["duration_seconds"], &meta["calendar"]["title"]), (&json!(240), &json!("Обзор")));
        assert_eq!(story(&both), [(1000, false, None), (182_000, false, None)]);
        assert_eq!(
            json_of(&both, "speakers.json"),
            json!({ "names": { "them": "Анна" }, "sources": { "them": "user" } })
        );
        assert_eq!(
            fs::read_to_string(both.join("summary.md")).unwrap(),
            "## Решения\n- Из встречи.\n\n## Задачи\n- Сделать.\n"
        );
        assert_eq!(stages::step(&both, SUMMARY, 0), Step::Nothing);
        assert_eq!(Contents::read(&both.join(TRACKS[0])).unwrap().samples() / u64::from(RATE), 240);
        fs::remove_dir_all(&both).unwrap();
        // разные люди в дорожках без деления по голосам остаются разными
        write_json(&two, "speakers.json", &single("Борис")).unwrap();
        merge([&one, &two], &both, true).unwrap();
        assert_eq!(story(&both).iter().map(|s| s.2).collect::<Vec<_>>(), [Some(1), Some(2)]);
        assert_eq!(
            json_of(&both, "speakers.json"),
            json!({ "names": {}, "sources": {}, "voices": { "1": "Анна", "2": "Борис" } })
        );
        assert!(merge([&two, &one], &root.join("d"), true).is_err(), "порядок важен");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn собеседники_двух_записей() {
        let all =
            |a: &[(u64, u64, bool, Option<u32>)], an: &[Person], b: &[(u64, u64, bool, Option<u32>)], bn: &[Person]| {
                let (mut a, mut b) = (said(a), said(b));
                let people = unite((&mut a, an.to_vec()), (&mut b, bn.to_vec()));
                a.append(&mut b);
                let people = renumber(&mut a, people);
                (a.iter().map(|s| s.voice).collect::<Vec<_>>(), people)
            };
        let name = |n: &str| Some(n.to_owned());
        let (one, two) = ([(0, 1, false, None)], [(0, 1, false, Some(1)), (2, 3, false, Some(2))]);
        // общая безымянная дорожка остаётся общей, номера второй записи сдвигать незачем
        let (voices, people) = all(&one, &[(None, None)], &two, &[(Some(1), None), (Some(2), name("Вера"))]);
        assert_eq!(voices, [None, Some(1), Some(2)]);
        assert_eq!(people, [(None, None), (Some(1), None), (Some(2), name("Вера"))]);
        // единственная собеседница первой записи — второй голос второй
        let (voices, people) = all(&one, &[(None, name("Вера"))], &two, &[(Some(1), None), (Some(2), name("Вера"))]);
        assert_eq!((voices, people), (vec![Some(1), Some(2), Some(1)], vec![(Some(1), name("Вера")), (Some(2), None)]));
        // безымянные голоса двух записей не склеиваем
        let (voices, _) = all(&two, &[(Some(1), None), (Some(2), None)], &two, &[(Some(1), None), (Some(2), None)]);
        assert_eq!(voices, [Some(1), Some(2), Some(3), Some(4)]);
        let (voices, people) = all(&one, &[(None, name("Вера"))], &one, &[(None, None)]);
        assert_eq!((voices, people), (vec![Some(1), None], vec![(Some(1), name("Вера")), (None, None)]));
    }

    #[test]
    fn место_стыка_предлагается() {
        // 20-я минута: долгая пауза посреди встречи; 31-я: стык; остальное слитно
        let mut list = Vec::new();
        let mut at = 0;
        while at < 55 * 60 {
            let gap = if at == 20 * 60 {
                90
            } else if at == 31 * 60 {
                40
            } else {
                2
            };
            list.push((at + gap, at + 60, false, Some(1)));
            at += 60;
        }
        let segments = said(&list);
        let minute = |line: usize| segments[line].start / 60_000;
        let (line, hint) = guess(&segments, START, &[]).unwrap();
        assert_eq!((minute(line), hint), (31, Hint::HalfHour));
        let (line, hint) = guess(&segments, START, &[START + 23 * 60_000]).unwrap();
        assert_eq!((minute(line), hint), (21, Hint::Calendar), "пауза рядом со встречей календаря");
        // от начала получаса далеко
        let (line, hint) = guess(&segments[8..24], START, &[]).unwrap();
        assert_eq!((line > 0, hint), (true, Hint::Pause));
        // голоса сменились на две реплики позже долгой паузы: перед ней ещё прощались
        let mut list: Vec<_> = (0..10).map(|i| (i * 60, i * 60 + 50, false, Some(1 + i as u32 % 2))).collect();
        list.extend([
            (700, 705, false, Some(1)),
            (710, 715, false, Some(2)),
            (740, 745, false, Some(3)),
            (750, 1500, false, Some(4)),
        ]);
        let (line, hint) = guess(&said(&list), START, &[START + 720_000]).unwrap();
        assert_eq!((line, hint), (12, Hint::Calendar));
        assert_eq!(guess(&segments[..1], START, &[]), None);
        assert_eq!(guess(&[], START, &[]), None);
        assert!(place(&segments, 0).is_err() && place(&segments, 999).is_err());
        // перебили на полуслове: режем ровно по началу реплики
        assert_eq!(place(&said(&[(0, 9, true, None), (5, 12, false, None)]), 1).unwrap(), 5_000);
    }

    #[test]
    fn чьи_половины_по_календарю() {
        let event = |title: &str, from: u64, to: u64| Event {
            title: title.into(),
            start: START + from * 60_000,
            end: START + to * 60_000,
            people: vec!["Анна".into()],
            accepted: true,
            ..Event::default()
        };
        let list = [event("Планёрка", 0, 30), event("Ретро", 30, 60)];
        let times = (START, START + 31 * 60_000, START + 59 * 60_000);
        let title = |f: &Found| f.0.as_ref().map(|e| e.title.clone());
        let now = |i: usize| json!({ "calendar": list[i].json() });
        assert_eq!(starts(&list, None, None, (times.0, times.2)), [list[1].start]);
        let (first, second) = events(&list, None, None, &now(0), times);
        assert_eq!((first.is_none(), title(&second)), (true, Some("Ретро".into())));
        // всю запись отнесли ко второй встрече: темы расходятся по местам
        let (first, second) = events(&list, None, None, &now(1), times);
        assert_eq!((first.as_ref().and_then(title), title(&second)), (Some("Планёрка".into()), Some("Ретро".into())));
        // в окне была другая тема: первой половине встреча по времени не подходит
        let mut other = now(1);
        other["reco"] = json!({ "window": { "title": "Разбор аварии", "names": true } });
        let (first, second) = events(&list, None, None, &other, times);
        let (found, hint) = first.expect("вторая встреча к первой половине не относится");
        assert_eq!(
            (found, hint.map(|e| e.title), title(&second)),
            (None, Some("Планёрка".into()), Some("Ретро".into()))
        );
        // одна длинная встреча: второй половине её тему не навязываем
        let long = [event("Обзор", 0, 60)];
        let (first, second) = events(&long, None, None, &json!({ "calendar": long[0].json() }), times);
        assert!(first.is_none() && second.0.is_none());
    }
}
