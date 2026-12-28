//! Встречи на диске: список, содержимое, поиск и правки.
//!
//! Базы нет: всё, что известно о встрече, лежит в её папке. Читать может кто угодно,
//! а меняет файлы только `reco`, поэтому правки не затирают друг друга.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde_json::{Map, Value, json};

use crate::calendar::{self, Event};
use crate::files;
use crate::models;
use crate::stages::{self, MARK, TRACKS, Task};
use crate::talk::{self, Names, Segment};
use crate::topic::{self, Topic};

/// Файлы, которые меняют правки: их прежний вид возвращает [`restore`].
const EDITED: [&str; 4] = ["meta.json", "speakers.json", "transcript.md", "summary.md"];
/// Сколько найденных мест одной встречи отдаём: остальные только считаем.
const HITS: usize = 50;

/// Файл встречи: в нём всегда объект. Другое значит, что файл испорчен.
pub fn read_json(path: &Path) -> Option<Value> {
    let bytes = fs::read(path).ok()?;
    let read: Option<Value> = serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes)).ok();
    read.filter(Value::is_object)
}

/// Раздел внутри файла встречи, чтобы писать в него. Если на его месте что-то другое, начинает его заново:
/// запись в строку или число уронила бы программу.
pub(crate) fn section<'a>(all: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let v = all.entry(key).or_insert_with(|| json!({}));
    if !v.is_object() {
        *v = json!({});
    }
    v.as_object_mut().expect("только что создан")
}

pub(crate) fn write(folder: &Path, name: &str, text: &str) -> io::Result<()> {
    let temp = folder.join(format!("{name}.tmp"));
    fs::write(&temp, text)?;
    files::replace(&temp, &folder.join(name))
}

pub(crate) fn write_json(folder: &Path, name: &str, value: &Value) -> io::Result<()> {
    write(folder, name, &serde_json::to_string_pretty(value)?)
}

/// Папка встречи по имени. Имя приходит от другой программы, поэтому выйти за папку записей не должно.
pub fn folder(root: &Path, id: &str) -> io::Result<PathBuf> {
    let plain = !id.is_empty() && !id.starts_with('.') && !id.contains(['/', '\\', ':']);
    let path = root.join(id);
    if plain && path.is_dir() {
        Ok(path)
    } else {
        Err(io::Error::new(io::ErrorKind::NotFound, "встречи с таким именем нет"))
    }
}

pub(crate) fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// Время начала из имени папки «2026.12.23-1005».
fn started_by_name(id: &str) -> Option<String> {
    let part = |r: std::ops::Range<usize>| id.get(r).filter(|s| s.bytes().all(|b| b.is_ascii_digit()));
    let (y, mo, d, h, m) = (part(0..4)?, part(5..7)?, part(8..10)?, part(11..13)?, part(13..15)?);
    Some(format!("{y}-{mo}-{d}T{h}:{m}:00"))
}

/// Поле с темой из окна: в `reco` внутри `meta.json`, а пока идёт запись — в служебном файле.
pub const WINDOW: &str = "window";

/// Поле служебного файла: из чего и почему выбирали название. В журнале то же самое без слов.
pub const NAME_LOG: &str = "name_log";
/// Сколько последних выборов помнить.
const NAME_LINES: usize = 20;

struct Known {
    meta: Value,
    state: Value,
    names: Names,
}

impl Known {
    fn read(folder: &Path) -> Self {
        Self {
            meta: read_json(&folder.join("meta.json")).unwrap_or_default(),
            state: stages::state(folder),
            names: Names::read(&read_json(&folder.join("speakers.json")).unwrap_or_default()),
        }
    }

    /// Встреча календаря. До конца записи она лежит в служебном файле.
    fn event(&self) -> &Value {
        if self.meta["calendar"].is_object() { &self.meta["calendar"] } else { &self.state["calendar"] }
    }

    fn title(&self) -> Option<String> {
        let own = text(&self.meta["title"]).or_else(|| text(&self.state["title"]));
        own.or_else(|| text(&self.event()["title"])).or_else(|| self.window())
    }

    /// Тема из окна созвона, если она годится в название.
    fn window(&self) -> Option<String> {
        self.topic().filter(|t| t.names).map(|t| t.text)
    }

    fn topic(&self) -> Option<Topic> {
        Topic::read(&self.meta["reco"][WINDOW]).or_else(|| Topic::read(&self.state[WINDOW]))
    }

    /// Названные собеседники.
    fn speakers(&self) -> Vec<&String> {
        let mut all: Vec<&String> = self.names.voices.values().chain(&self.names.them).collect();
        all.sort();
        all.dedup();
        all
    }

    fn people(&self) -> Vec<String> {
        let list = self.event()["attendees"].as_array().into_iter().flatten();
        let mut people: Vec<String> = list.filter_map(|p| text(p).or_else(|| text(&p["name"]))).collect();
        people.retain(|p| Some(p) != self.names.me.as_ref());
        if people.is_empty() {
            people.extend(self.names.them.clone());
            for name in self.names.voices.values() {
                if !people.contains(name) {
                    people.push(name.clone());
                }
            }
        }
        people
    }
}

fn trouble(folder: &Path) -> Value {
    for task in [Task::Text, Task::Summary] {
        if let Some(t) = stages::failure(folder, task) {
            return json!({ "stage": task.name(), "kind": t.kind, "text": t.text, "next": t.next, "tries": t.tries });
        }
    }
    Value::Null
}

/// Строка списка.
fn card(folder: &Path, id: &str) -> Option<Value> {
    let has = |name: &str| folder.join(name).is_file();
    let recording = has(MARK);
    if !recording && !has("meta.json") {
        return None;
    }
    let known = Known::read(folder);
    let again = [Task::Text, Task::Summary].map(|t| known.state["again"].get(t.name()).is_some());
    Some(json!({
        "id": id,
        "started": text(&known.meta["started"]).or_else(|| started_by_name(id)),
        "seconds": known.meta["duration_seconds"].as_u64().unwrap_or(0),
        "app": known.meta["process_family"],
        "manual": known.meta["trigger"] == "manual",
        "title": known.title(),
        "people": known.people(),
        "in_calendar": known.event().is_object(),
        // кого можно искать по репликам
        "speakers": known.speakers(),
        "text": has("transcript.json"),
        "summary": has("summary.md"),
        "audio": TRACKS.map(has),
        "trouble": trouble(folder),
        "recording": recording,
        "again": if again[0] { "text".into() } else if again[1] { "summary".into() } else { Value::Null },
        "imported": known.state["imported"],
    }))
}

/// Имена папок, свежие первыми.
pub fn ids(root: &Path) -> Vec<String> {
    let list = fs::read_dir(root).into_iter().flatten().flatten();
    let mut ids: Vec<String> = list.filter_map(|e| e.file_name().into_string().ok()).collect();
    ids.retain(|id| !id.starts_with('.'));
    // десятая встреча той же минуты позже второй, хотя по буквам «-10» раньше «-2»
    let order = |id: &str| {
        let (minute, rest) = id.split_at_checked(15).unwrap_or((id, ""));
        (minute.to_owned(), rest.strip_prefix('-').and_then(|n| n.parse().ok()).unwrap_or(1u32))
    };
    ids.sort_by(|a, b| order(b).cmp(&order(a)).then_with(|| b.cmp(a)));
    ids
}

/// Все встречи, свежие первыми.
pub fn list(root: &Path) -> Vec<Value> {
    newest(root, usize::MAX)
}

/// Не больше `count` самых свежих встреч: остальные с диска не читаются.
pub fn newest(root: &Path, count: usize) -> Vec<Value> {
    let mut ids = ids(root);
    ids.truncate(count);
    let cards = share(&ids, |id| card(&root.join(id), id));
    // имя папки — местное время: после перелёта или перевода часов оно идёт не по порядку
    let mut last = u64::MAX;
    let mut dated: Vec<(u64, Value)> = Vec::with_capacity(cards.len());
    for one in cards {
        let started = one["started"].as_str().and_then(calendar::unix_ms);
        last = if one["recording"] == true { u64::MAX } else { started.unwrap_or(last) };
        dated.push((last, one));
    }
    dated.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    dated.into_iter().map(|(_, one)| one).collect()
}

/// Обрабатывает список в четыре потока и сохраняет порядок.
pub(crate) fn share<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> Option<R> + Sync) -> Vec<R> {
    let size = items.len().div_ceil(4).max(1);
    std::thread::scope(|s| {
        let work = &work;
        let parts: Vec<_> =
            items.chunks(size).map(|part| s.spawn(move || part.iter().filter_map(work).collect::<Vec<R>>())).collect();
        parts.into_iter().flat_map(|p| p.join().unwrap_or_default()).collect()
    })
}

fn who(s: &Segment) -> String {
    match s.voice {
        _ if s.me => "me".into(),
        Some(n) => n.to_string(),
        None => "them".into(),
    }
}

/// Встреча целиком: реплики, голоса и итоги.
pub fn meeting(root: &Path, id: &str) -> io::Result<Value> {
    let folder = folder(root, id)?;
    let mut all = card(&folder, id).ok_or_else(|| io::Error::other("в папке нет встречи"))?;
    let known = Known::read(&folder);
    let transcript = read_json(&folder.join("transcript.json")).unwrap_or_default();
    let segments = talk::read(&transcript).unwrap_or_default();
    let many = talk::many(&segments);
    let cast = read_json(&folder.join("speakers.json")).unwrap_or_default();
    let mut speakers: Vec<Value> = Vec::new();
    for s in segments.iter().filter(|s| !s.me) {
        let id = who(s);
        if !speakers.iter().any(|v| v["id"] == id) {
            let named =
                s.voice.and_then(|n| known.names.voices.get(&n)).or(known.names.them.as_ref().filter(|_| !many));
            let like = if named.is_none() { known.state["like"][&id].clone() } else { Value::Null };
            speakers.push(json!({ "id": id, "name": named, "label": known.names.them(s.voice, many),
                "auto": talk::is_auto(&cast, &id), "like": like }));
        }
    }
    let lines: Vec<Value> =
        segments.iter().map(|s| json!({ "start": s.start, "end": s.end, "who": who(s), "text": s.text })).collect();
    let event = known.event();
    all["lines"] = lines.into();
    all["speakers"] = speakers.into();
    all["me"] = known.names.me().into();
    // без номеров голосов всех собеседников различить нельзя
    all["split"] = segments.iter().any(|s| s.voice.is_some()).into();
    all["model"] = transcript["model"].clone();
    all["sections"] = sections(&fs::read_to_string(folder.join("summary.md")).unwrap_or_default()).into();
    all["event_title"] = event["event_title"].clone();
    all["link"] = event["link"].clone();
    let other = if known.meta.is_object() { &known.meta["reco"]["other_event"] } else { &known.state["other_event"] };
    all["other"] = other.clone();
    all["warnings"] = known.meta["reco"]["warnings"].clone();
    all["call_silent"] = (known.meta["reco"]["heard_seconds"]["call"] == 0).into();
    Ok(all)
}

/// Итоги по разделам: `title` и строки. У пункта списка `item: true`.
pub fn sections(summary: &str) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for line in summary.lines() {
        let bare = line.trim();
        if let Some(title) = bare.strip_prefix('#') {
            let title = title.trim_start_matches('#').trim().trim_matches('*').trim_end_matches(':');
            out.push(json!({ "title": title, "lines": [] }));
        } else if !bare.is_empty() {
            let marks = ["- ", "* ", "• ", "— ", "– "];
            let item = marks.iter().find_map(|m| bare.strip_prefix(m));
            let body = item.unwrap_or(bare).replace("**", "");
            if out.is_empty() {
                out.push(json!({ "title": "", "lines": [] }));
            }
            let last = out.last_mut().expect("раздел есть");
            let level = (line.len() - line.trim_start().len()) / 2;
            last["lines"]
                .as_array_mut()
                .expect("строки")
                .push(json!({ "text": body.trim(), "item": item.is_some(), "level": level.min(3) }));
        }
    }
    out
}

/// Собирает `summary.md` из разделов после правки. Пустой раздел получает «Нет»: внешние программы ждут все.
pub fn compose(sections: &Value) -> String {
    let mut out = String::new();
    for s in sections.as_array().into_iter().flatten() {
        let title = s["title"].as_str().unwrap_or_default().trim();
        if !title.is_empty() {
            out.push_str(&format!("## {title}\n"));
        }
        let mut lines = 0;
        for line in s["lines"].as_array().into_iter().flatten() {
            let Some(body) = text(&line["text"]) else { continue };
            let indent = "  ".repeat(line["level"].as_u64().unwrap_or(0).min(3) as usize);
            let mark = if line["item"].as_bool().unwrap_or(false) { "- " } else { "" };
            out.push_str(&format!("{indent}{mark}{body}\n"));
            lines += 1;
        }
        if lines == 0 {
            out.push_str("Нет.\n");
        }
        out.push('\n');
    }
    out.trim_end().to_owned() + "\n"
}

fn fold(text: &str) -> String {
    text.to_lowercase().replace('ё', "е")
}

/// Реплики одного человека во встрече и их места в расшифровке. `None` — его здесь нет.
fn lines_of(folder: &Path, person: &str) -> Option<Vec<(usize, Segment)>> {
    let names = Names::read(&read_json(&folder.join("speakers.json"))?);
    if !names.voices.values().chain(&names.them).any(|n| n == person) {
        return None;
    }
    let segments = talk::read(&read_json(&folder.join("transcript.json"))?)?;
    let many = talk::many(&segments);
    let own = |s: &Segment| !s.me && names.them(s.voice, many) == person;
    let lines: Vec<(usize, Segment)> = segments.into_iter().enumerate().filter(|(_, s)| own(s)).collect();
    (!lines.is_empty()).then_some(lines)
}

/// Ищет слова в репликах одного человека. Без слов находит все его реплики.
pub fn said(root: &Path, person: &str, query: &str) -> Vec<Value> {
    let query = fold(query.trim());
    share(&ids(root), |id| {
        let mut lines = lines_of(&root.join(id), person)?;
        lines.retain(|(_, s)| fold(&s.text).contains(&query));
        let hit = |(i, s): &(usize, Segment)| json!({ "i": i, "start": s.start, "name": person, "text": s.text });
        let hits: Vec<Value> = lines.iter().take(HITS).map(hit).collect();
        (!hits.is_empty()).then(|| json!({ "id": id, "hits": hits, "total": lines.len() }))
    })
}

/// Все реплики человека по встречам, свежие первыми: прочитать и послушать. `sound` — звук собеседников ещё на месте.
pub fn speech(root: &Path, person: &str) -> Vec<Value> {
    share(&ids(root), |id| {
        let folder = root.join(id);
        let line = |(i, s): (usize, Segment)| json!({ "i": i, "start": s.start, "end": s.end, "text": s.text });
        let lines: Vec<Value> = lines_of(&folder, person)?.into_iter().map(line).collect();
        let known = Known::read(&folder);
        let started = text(&known.meta["started"]).or_else(|| started_by_name(id));
        Some(json!({ "id": id, "title": known.title(), "started": started, "sound": folder.join(TRACKS[1]).is_file(),
            "lines": lines }))
    })
}

/// Ищет слова в теме, участниках, итогах и репликах.
pub fn search(root: &Path, query: &str) -> Vec<Value> {
    let query = fold(query.trim());
    if query.is_empty() {
        return Vec::new();
    }
    let has = |text: &str| fold(text).contains(&query);
    share(&ids(root), |id| {
        let folder = root.join(id);
        let known = Known::read(&folder);
        let title = known.title().is_some_and(|t| has(&t));
        let people = known.people().iter().any(|p| has(p));
        let summary = fs::read_to_string(folder.join("summary.md")).unwrap_or_default();
        let found = sections(&summary).into_iter().flat_map(|s| s["lines"].as_array().cloned().unwrap_or_default());
        let summary: Vec<Value> = found.map(|l| l["text"].clone()).filter(|t| t.as_str().is_some_and(has)).collect();
        let segments = read_json(&folder.join("transcript.json")).and_then(|t| talk::read(&t)).unwrap_or_default();
        let many = talk::many(&segments);
        let (mut hits, mut total) = (Vec::new(), 0);
        for (i, s) in segments.iter().enumerate().filter(|(_, s)| has(&s.text)) {
            total += 1;
            if hits.len() < HITS {
                let name = if s.me { known.names.me().to_owned() } else { known.names.them(s.voice, many) };
                hits.push(json!({ "i": i, "start": s.start, "name": name, "text": s.text }));
            }
        }
        let any = title || people || total > 0 || !summary.is_empty();
        any.then(
            || json!({ "id": id, "title": title, "people": people, "hits": hits, "total": total, "summary": summary }),
        )
    })
}

// ---------- правки ----------

/// Выполняет правку и возвращает прежний вид изменённых файлов.
fn edit(folder: &Path, change: impl FnOnce() -> io::Result<()>) -> io::Result<Value> {
    // окно правит встречу, а очередь в это же время может подписывать в ней голоса
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let read = |name: &str| fs::read_to_string(folder.join(name)).ok();
    let before = EDITED.map(read);
    let done = change();
    let mut undo = Map::new();
    for (name, old) in EDITED.into_iter().zip(before) {
        if read(name) != old {
            undo.insert(name.into(), json!(old));
        }
    }
    if let Err(e) = done {
        // половина правки хуже её отсутствия
        restore(folder, &undo.into())?;
        return Err(e);
    }
    Ok(undo.into())
}

/// Возвращает файлы, какими они были до правки.
pub fn restore(folder: &Path, undo: &Value) -> io::Result<()> {
    for (name, old) in undo.as_object().into_iter().flatten() {
        if !EDITED.contains(&name.as_str()) {
            return Err(io::Error::other("этот файл правки не меняют"));
        }
        match old.as_str() {
            Some(text) => write(folder, name, text)?,
            None => files::remove(&folder.join(name))?,
        }
    }
    Ok(())
}

/// `change` получает объект: другого [`read_json`] не отдаёт.
fn change_meta(folder: &Path, change: impl FnOnce(&mut Value)) -> io::Result<()> {
    let mut meta = read_json(&folder.join("meta.json")).ok_or_else(|| io::Error::other("meta.json не читается"))?;
    change(&mut meta);
    write_json(folder, "meta.json", &meta)
}

/// Пока идёт запись, имя встречи лежит в служебном файле, а в её конце переезжает в `meta.json`.
/// Правка в этот миг не должна попасть между ними, поэтому и она, и закрытие записи делаются по очереди.
pub fn in_turn<T>(work: impl FnOnce() -> T) -> T {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    work()
}

/// Имя встречи целиком: тема от человека, встреча календаря, вторая подходящая и кто выбрал.
fn naming(folder: &Path) -> Value {
    let known = Known::read(folder);
    let (from, other) = if folder.join("meta.json").exists() {
        (&known.meta, &known.meta["reco"]["other_event"])
    } else {
        (&known.state, &known.state["other_event"])
    };
    json!({ "title": from["title"], "calendar": from["calendar"], "other_event": other, "picked": known.state["picked"],
        "calendar_checked": known.state["calendar_checked"] })
}

fn put_naming(folder: &Path, new: &Value) -> io::Result<()> {
    let finished = folder.join("meta.json").exists();
    if finished {
        change_meta(folder, |meta| {
            meta["title"] = json!(text(&new["title"]));
            if new["calendar"].is_object() {
                let mut event = new["calendar"].clone();
                if event["event_title"].is_string() {
                    event["title"] = event["event_title"].clone();
                }
                attach(meta, event, new["other_event"].clone());
            } else {
                detach(meta, &new["other_event"]);
            }
        })?;
    }
    stages::update(folder, |all| {
        let draft = if finished { &[][..] } else { &["title", "calendar", "other_event"][..] };
        for key in draft.iter().chain(&["picked", "calendar_checked"]) {
            let value = &new[*key];
            if value.is_null() { drop(all.remove(*key)) } else { drop(all.insert((*key).into(), value.clone())) }
        }
    })
}

/// Встреча, которую выбрал человек, вместе с участниками. `None` — её нет в календаре.
/// Подбор её больше не меняет. Ответ — прежнее имя, его возвращает [`put_back`].
pub fn choose_event(folder: &Path, event: Option<&Value>) -> io::Result<Value> {
    if event.is_some_and(|e| text(&e["event_title"]).is_none()) {
        return Err(io::Error::other("у встречи календаря нет имени"));
    }
    in_turn(|| {
        let was = naming(folder);
        let new = json!({ "title": null, "calendar": event, "other_event": null, "picked": true,
            "calendar_checked": was["calendar_checked"] });
        put_naming(folder, &new).map(|()| was)
    })
}

/// Своё имя, участники остаются прежними. Пустое возвращает имя из календаря.
/// Ответ — прежнее имя, его возвращает [`put_back`].
pub fn choose_title(folder: &Path, title: &str) -> io::Result<Value> {
    in_turn(|| {
        let was = naming(folder);
        let mut new = was.clone();
        new["title"] = json!(text(&title.split_whitespace().collect::<Vec<_>>().join(" ").into()));
        put_naming(folder, &new).map(|()| was)
    })
}

pub fn put_back(folder: &Path, was: &Value) -> io::Result<()> {
    if !was.is_object() {
        return Err(io::Error::other("непонятно, что вернуть"));
    }
    in_turn(|| put_naming(folder, was))
}

/// Имя сейчас: `title` — что видно, `event` — встреча календаря, `own` — имя задал человек,
/// `window` — тема из окна созвона.
pub fn name_now(folder: &Path) -> Value {
    let known = Known::read(folder);
    let own = text(&known.meta["title"]).or_else(|| text(&known.state["title"])).is_some();
    json!({ "title": known.title(), "event": known.event(), "own": own, "window": known.window() })
}

/// Встречу календаря выбрал человек.
pub fn is_picked(folder: &Path) -> bool {
    stages::state(folder)["picked"] == true
}

/// Человек просит поискать в календаре заново.
pub fn forget_pick(folder: &Path) -> io::Result<()> {
    stages::update(folder, |all| drop(all.remove("picked")))
}

/// Тема от человека. `None` возвращает тему из календаря.
pub fn set_title(folder: &Path, title: Option<&str>) -> io::Result<Value> {
    let title = title.map(|t| t.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|t| !t.is_empty());
    in_turn(|| {
        if !folder.join("meta.json").exists() {
            // запись ещё идёт, meta.json появится в её конце
            stages::update(folder, |all| match &title {
                Some(t) => drop(all.insert("title".into(), t.clone().into())),
                None => drop(all.remove("title")),
            })?;
            return Ok(json!({}));
        }
        edit(folder, || {
            change_meta(folder, |meta| {
                if meta["calendar"].is_object() {
                    let own = meta["calendar"]["event_title"].clone();
                    meta["calendar"]["title"] = title.clone().map_or(own, Value::from);
                }
                meta["title"] = json!(title);
            })
        })
    })
}

/// Тема из окна созвона, какой её узнали.
pub fn topic(folder: &Path) -> Option<Topic> {
    Known::read(folder).topic()
}

/// Запоминает тему из окна, пока запись идёт. Встречу календаря, которую выбрали только по времени и которая
/// на эту тему не похожа, снимает: она остаётся подсказкой. `false` — запись уже закрыта, там тема своя.
pub fn set_topic(folder: &Path, topic: &Topic) -> io::Result<bool> {
    in_turn(|| {
        if folder.join("meta.json").exists() || !folder.is_dir() {
            return Ok(false);
        }
        stages::update(folder, |all| {
            all.insert(WINDOW.into(), topic.json());
            let picked = all.get("picked") == Some(&true.into());
            let wrong = |v: &Value| {
                let people = v["attendees"].as_array().into_iter().flatten().filter_map(text).collect();
                let event = Event { title: text(&v["event_title"]).unwrap_or_default(), people, ..Event::default() };
                topic::alike(&topic.text, &event).is_none()
            };
            if !picked && topic.names && all.get("calendar").is_some_and(wrong) {
                let event = all.remove("calendar").expect("только что была");
                all.insert("other_event".into(), event);
            }
        })?;
        Ok(true)
    })
}

/// Созвон закончился, и темы в его окнах нет: та, что узнали по ходу, была ошибкой. Событие, которое она
/// отменила, возвращается. Ответ — была ли тема.
pub fn drop_topic(folder: &Path) -> io::Result<bool> {
    in_turn(|| {
        let mut was = false;
        if folder.join("meta.json").exists() || !folder.is_dir() {
            return Ok(was);
        }
        stages::update(folder, |all| {
            let Some(topic) = all.remove(WINDOW) else { return };
            was = true;
            let picked = all.get("picked") == Some(&true.into());
            if !picked
                && topic["names"] == true
                && !all.contains_key("calendar")
                && let Some(event) = all.remove("other_event")
            {
                all.insert("calendar".into(), event);
            }
        })?;
        Ok(was)
    })
}

/// Запоминает, из чего и почему выбрали название. Слова остаются в папке встречи, в журнал они не идут.
pub fn note_name(folder: &Path, line: Value) -> io::Result<()> {
    if !folder.is_dir() {
        return Ok(());
    }
    stages::update(folder, |all| {
        let list = all.entry(NAME_LOG).or_insert_with(|| json!([]));
        if !list.is_array() {
            *list = json!([]);
        }
        let list = list.as_array_mut().expect("создан выше");
        list.push(line);
        list.drain(..list.len().saturating_sub(NAME_LINES));
    })
}

/// Откуда взято нынешнее название: `own` — дал человек, `calendar`, `window` — тема окна, `none` — его нет.
pub fn name_from(folder: &Path) -> (&'static str, Option<String>) {
    let known = Known::read(folder);
    let own = text(&known.meta["title"]).or_else(|| text(&known.state["title"])).is_some();
    let from = if own {
        "own"
    } else if text(&known.event()["title"]).is_some() {
        "calendar"
    } else if known.window().is_some() {
        "window"
    } else {
        "none"
    };
    (from, known.title())
}

/// Записывает найденную встречу календаря и вторую подходящую. Выбор человека не трогает.
pub fn set_event(folder: &Path, event: Option<&Event>, other: Option<&Event>) -> io::Result<()> {
    in_turn(|| if is_picked(folder) { Ok(()) } else { write_event(folder, event, other) })
}

fn write_event(folder: &Path, event: Option<&Event>, other: Option<&Event>) -> io::Result<()> {
    let [event, other] = [event, other].map(|e| e.map_or(Value::Null, Event::json));
    let finished = folder.join("meta.json").exists();
    if finished && event.is_object() {
        change_meta(folder, |meta| attach(meta, event.clone(), other.clone()))?;
    } else if finished && Known::read(folder).window().is_some() {
        // тема из окна известна, и встреча календаря на неё не похожа: та, что нашли раньше, чужая
        change_meta(folder, |meta| detach(meta, &other))?;
    }
    stages::update(folder, |all| {
        if finished {
            all.insert("calendar_checked".into(), true.into());
            return;
        }
        for (key, value) in [("calendar", event), ("other_event", other)] {
            if value.is_null() { drop(all.remove(key)) } else { drop(all.insert(key.into(), value)) }
        }
    })
}

fn attach(meta: &mut Value, mut event: Value, other: Value) {
    if let Some(own) = text(&meta["title"]) {
        event["title"] = own.into();
    }
    detach(meta, &other);
    if let Some(meta) = meta.as_object_mut() {
        meta.insert("calendar".into(), event);
    }
}

/// Встречи календаря у записи нет. `other` остаётся подсказкой.
fn detach(meta: &mut Value, other: &Value) {
    let Some(meta) = meta.as_object_mut() else { return };
    meta.remove("calendar");
    if other.is_object() {
        section(meta, "reco").insert("other_event".into(), other.clone());
    } else if let Some(reco) = meta.get_mut("reco").and_then(Value::as_object_mut) {
        reco.remove("other_event");
    }
}

/// Переносит в `meta.json` то, что узнали во время записи. Зовёт запись, когда закрывается, внутри [`in_turn`].
pub fn take_draft(folder: &Path, meta: &mut Value) -> io::Result<()> {
    let state = stages::state(folder);
    if let Some(title) = text(&state["title"]) {
        meta["title"] = title.into();
    }
    if state["calendar"].is_object() {
        attach(meta, state["calendar"].clone(), state["other_event"].clone());
    }
    if let (Some(topic), Some(meta)) = (Topic::read(&state[WINDOW]), meta.as_object_mut()) {
        let reco = section(meta, "reco");
        reco.insert(WINDOW.into(), topic.json());
        if state["other_event"].is_object() {
            reco.insert("other_event".into(), state["other_event"].clone());
        }
    }
    stages::update(folder, |all| {
        for key in ["title", "calendar", "other_event", WINDOW] {
            all.remove(key);
        }
    })
}

/// Тема встречи: от человека, из календаря или из окна созвона.
pub fn title(folder: &Path) -> Option<String> {
    Known::read(folder).title()
}

/// Записана без календаря, и в нём её ещё не искали.
pub fn needs_event(folder: &Path) -> bool {
    let state = stages::state(folder);
    if state["calendar_checked"] == true
        || state["picked"] == true
        || state["imported"].is_string()
        || folder.join(MARK).exists()
    {
        return false;
    }
    read_json(&folder.join("meta.json")).is_some_and(|meta| !meta["calendar"].is_object())
}

/// Меняет местами выбранную встречу и вторую подходящую.
pub fn swap_event(folder: &Path) -> io::Result<Value> {
    edit(folder, || {
        change_meta(folder, |meta| {
            if meta["reco"]["other_event"].is_object() {
                let mut wanted = meta["reco"]["other_event"].take();
                wanted["title"] = wanted["event_title"].clone();
                let mut old = std::mem::replace(&mut meta["calendar"], wanted);
                if old.is_object() {
                    old["title"] = old["event_title"].clone();
                }
                meta["reco"]["other_event"] = old;
                meta["title"] = Value::Null;
            }
        })
    })
}

/// Больше не предлагать вторую встречу.
pub fn drop_other(folder: &Path) -> io::Result<Value> {
    edit(folder, || {
        change_meta(folder, |meta| {
            if let Some(reco) = meta["reco"].as_object_mut() {
                reco.remove("other_event");
            }
        })
    })
}

/// Меняет имя целиком, не задевая слова, в которые оно входит частью.
fn rename(text: &str, old: &str, new: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(old).filter(|_| !old.is_empty()) {
        let end = at + old.len();
        let before = rest[..at].chars().next_back().or(out.chars().next_back().filter(|_| at == 0));
        let free = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
        out.push_str(&rest[..at]);
        out.push_str(if free(before) && free(rest[end..].chars().next()) { new } else { old });
        rest = &rest[end..];
    }
    out + rest
}

/// Голоса собеседников встречи.
fn voices(segments: &[Segment]) -> BTreeSet<Option<u32>> {
    segments.iter().filter(|s| !s.me).map(|s| s.voice).collect()
}

/// Носит ли это имя ещё кто-то во встрече: ты или другой голос. Тогда по тексту итогов не понять, о ком речь.
fn shared(name: &str, voices: &BTreeSet<Option<u32>>, voice: Option<u32>, names: &Names, many: bool) -> bool {
    names.me() == name || voices.iter().any(|v| *v != voice && names.them(*v, many) == name)
}

/// Собеседников назвали, пока готовились итоги: в тексте стоят прежние имена, и [`set_name`] его ещё не видел.
/// Имя, которое носили двое, меняется в тексте, только если обоих теперь зовут одинаково.
pub fn renamed(text: &str, segments: &[Segment], before: &Names, after: &Names) -> String {
    let many = talk::many(segments);
    let voices = voices(segments);
    voices.iter().fold(text.to_owned(), |text, &voice| {
        let (was, now) = (before.them(voice, many), after.them(voice, many));
        let unclear =
            || before.me() == was || voices.iter().any(|&v| before.them(v, many) == was && after.them(v, many) != now);
        if was == now || unclear() { text } else { rename(&text, &was, &now) }
    })
}

fn mark_auto(speakers: &mut Map<String, Value>, voice: u32, on: bool) {
    let sources = section(speakers, "sources");
    if on {
        section(sources, "voices").insert(voice.to_string(), talk::HEARD.into());
    } else if let Some(list) = sources.get_mut("voices").and_then(Value::as_object_mut) {
        list.remove(&voice.to_string());
        if list.is_empty() {
            sources.remove("voices");
        }
    }
}

/// Содержимое `transcript.md`.
pub(crate) fn page(id: &str, transcript: &Value, segments: &[Segment], names: &Names) -> String {
    let model = transcript["model"].as_str().unwrap_or_default();
    let model = models::TEXT.iter().find(|m| m.id == model).map_or(model, |m| m.name);
    talk::markdown(id, segments, names, model, transcript["created_at"].as_str().unwrap_or_default())
}

/// Как сейчас назван голос.
pub fn name_of(folder: &Path, who: &str) -> Option<String> {
    let names = Names::read(&read_json(&folder.join("speakers.json"))?);
    if who == "them" { names.them } else { names.voices.get(&who.parse().ok()?).cloned() }
}

/// Имена всех собеседников встречи.
pub fn names_of(folder: &Path) -> BTreeSet<String> {
    let names = Names::read(&read_json(&folder.join("speakers.json")).unwrap_or_default());
    names.voices.into_values().chain(names.them).collect()
}

/// Человек называет собеседника. `who` — номер голоса или `them`, `None` снимает имя.
pub fn set_name(folder: &Path, who: &str, name: Option<&str>) -> io::Result<Value> {
    put_name(folder, who, name, false)
}

/// Пишет `transcript.md` заново по остальным файлам.
pub(crate) fn repaint(folder: &Path) -> io::Result<()> {
    let Some(transcript) = read_json(&folder.join("transcript.json")) else { return Ok(()) };
    let segments = talk::read(&transcript).ok_or_else(|| io::Error::other("расшифровка не читается"))?;
    let names = Names::read(&read_json(&folder.join("speakers.json")).unwrap_or_default());
    let id = folder.file_name().unwrap_or_default().to_string_lossy();
    write(folder, "transcript.md", &page(&id, &transcript, &segments, &names))
}

/// `auto` — имя по голосу ставит Reco.
pub(crate) fn put_name(folder: &Path, who: &str, name: Option<&str>, auto: bool) -> io::Result<Value> {
    let transcript = read_json(&folder.join("transcript.json"));
    let segments = transcript.as_ref().and_then(talk::read).ok_or_else(|| io::Error::other("расшифровки ещё нет"))?;
    let name = name.map(|n| n.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|n| !n.is_empty());
    let many = talk::many(&segments);
    let voice: Option<u32> = who.parse().ok();
    if voice.is_none() && who != "them" {
        return Err(io::Error::other("такого собеседника нет"));
    }
    edit(folder, || {
        let speakers = read_json(&folder.join("speakers.json")).unwrap_or_else(|| json!({}));
        let was = Names::read(&speakers).them(voice, many);
        let Value::Object(mut speakers) = speakers else { unreachable!("read_json отдаёт объект") };
        for key in ["names", "sources"] {
            section(&mut speakers, key);
        }
        let mut put = |path: [&str; 2], value: Option<Value>| match value {
            Some(v) => drop(section(&mut speakers, path[0]).insert(path[1].into(), v)),
            None => drop(speakers.get_mut(path[0]).and_then(Value::as_object_mut).map(|map| map.remove(path[1]))),
        };
        if !many && !auto {
            // голос один, и назвал его человек: такому имени внешняя программа может верить
            put(["names", "them"], name.clone().map(Value::from));
            put(["sources", "them"], name.as_ref().map(|_| "user".into()));
        }
        if let Some(n) = voice {
            put(["voices", &n.to_string()], name.clone().map(Value::from));
            mark_auto(&mut speakers, n, auto && name.is_some());
        }
        let speakers = Value::Object(speakers);
        write_json(folder, "speakers.json", &speakers)?;
        let names = Names::read(&speakers);
        let now = names.them(voice, many);
        let transcript = transcript.as_ref().expect("прочитана выше");
        let id = folder.file_name().unwrap_or_default().to_string_lossy();
        write(folder, "transcript.md", &page(&id, transcript, &segments, &names))?;
        if let Ok(summary) = fs::read_to_string(folder.join("summary.md")) {
            // имя осталось у другого голоса: в итогах его не трогаем, иначе чужие слова уйдут новому человеку
            if !shared(&was, &voices(&segments), voice, &names, many) {
                write(folder, "summary.md", &rename(&summary, &was, &now))?;
            }
        }
        Ok(())
    })
}

pub fn set_summary(folder: &Path, sections: &Value) -> io::Result<Value> {
    let text = compose(sections);
    if text.trim().is_empty() {
        return Err(io::Error::other("итоги пустые"));
    }
    edit(folder, || write(folder, "summary.md", &text))
}

/// Текст встречи для копирования и экспорта. Без `markdown` — обычный текст.
pub fn export(root: &Path, id: &str, summary: bool, transcript: bool, markdown: bool) -> io::Result<String> {
    let m = meeting(root, id)?;
    let mut out = String::new();
    let head = |level: usize, text: &str| {
        if markdown { format!("{} {text}\n\n", "#".repeat(level)) } else { format!("{text}\n\n") }
    };
    out += &head(1, m["title"].as_str().unwrap_or("Без темы"));
    let started = m["started"].as_str().unwrap_or_default();
    let day = |r| started.get(r).unwrap_or("??");
    out += &format!(
        "{}.{}.{} {}, {} мин\n",
        day(8..10),
        day(5..7),
        day(0..4),
        day(11..16),
        m["seconds"].as_u64().unwrap_or(0) / 60
    );
    let people: Vec<&str> = m["people"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if !people.is_empty() {
        out += &format!("Участники: {}\n", people.join(", "));
    }
    out.push('\n');
    if summary {
        for s in m["sections"].as_array().into_iter().flatten() {
            out += &head(2, s["title"].as_str().unwrap_or_default());
            for line in s["lines"].as_array().into_iter().flatten() {
                let mark = if line["item"] == true { "- " } else { "" };
                out += &format!("{mark}{}\n", line["text"].as_str().unwrap_or_default());
            }
            out.push('\n');
        }
    }
    if transcript {
        let folder = folder(root, id)?;
        let names = Names::read(&read_json(&folder.join("speakers.json")).unwrap_or_default());
        let segments = read_json(&folder.join("transcript.json")).and_then(|t| talk::read(&t)).unwrap_or_default();
        out += &head(2, "Расшифровка");
        out += &talk::lines(&segments, &names, markdown);
        out.push('\n');
    }
    Ok(out.trim_end().to_owned() + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn встречи_идут_по_времени_начала() {
        let root = std::env::temp_dir().join(format!("reco-order-{}", std::process::id()));
        // от поздних к ранним: перелёт на час назад, Новый год, одна минута на двенадцать встреч
        let mut right = vec![("2027.01.01-1450".to_owned(), "2027-01-01T14:50:00.000+03:00")];
        right.push(("2027.01.01-1500".into(), "2027-01-01T15:00:00.000+04:00"));
        right.push(("2027.01.01-0000".into(), "2027-01-01T00:00:05.000+04:00"));
        right.extend((2..=12).rev().map(|n| (format!("2026.12.31-2359-{n}"), "2026-12-31T23:59:00.000+04:00")));
        right.push(("2026.12.31-2359".into(), "2026-12-31T23:59:00.000+04:00"));
        for (id, started) in &right {
            fs::create_dir_all(root.join(id)).unwrap();
            fs::write(root.join(id).join("meta.json"), json!({ "started": started }).to_string()).unwrap();
        }
        // живая запись всегда первая, начало известно только по имени папки
        let live = root.join("2027.01.01-1451");
        fs::create_dir_all(&live).unwrap();
        fs::write(live.join(MARK), "").unwrap();
        fs::create_dir_all(root.join(".2027.01.01-1452")).unwrap();
        fs::create_dir_all(root.join("я")).unwrap();
        let found: Vec<String> = list(&root).iter().map(|c| c["id"].as_str().unwrap().to_owned()).collect();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(found[0], "2027.01.01-1451");
        assert_eq!(found[1..], right.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>());
    }

    struct Room(PathBuf);

    impl Room {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("reco-library-{}-{name}", std::process::id()));
            fs::create_dir_all(root.join("2026.12.23-1005")).unwrap();
            let room = Self(root);
            room.put(
                "meta.json",
                &json!({ "started": "2026-12-23T10:05:00+04:00", "duration_seconds": 1500,
                "title": null, "process_family": "a.exe", "trigger": "mic-activity", "reco": {} })
                .to_string(),
            );
            room
        }

        fn at(&self) -> PathBuf {
            self.0.join("2026.12.23-1005")
        }

        fn put(&self, name: &str, text: &str) {
            fs::write(self.at().join(name), text).unwrap();
        }

        fn get(&self, name: &str) -> String {
            fs::read_to_string(self.at().join(name)).unwrap()
        }

        /// Два собеседника и я.
        fn talk(&self) {
            let line = |start: u64, me: bool, voice: Option<u32>, text: &str| Segment {
                start,
                end: start + 900,
                text: text.into(),
                me,
                voice,
            };
            let all = [
                line(0, true, None, "Начнём со сметы."),
                line(1000, false, Some(1), "Смёта готова."),
                line(2000, false, Some(2), "Проверю."),
            ];
            self.put("transcript.json", &talk::transcript(&all, "д", "gigaam-v4", "сейчас").to_string());
            self.put("speakers.json", &talk::speakers(None).to_string());
            self.put("summary.md", "## Решения\n- Собеседник 1 готовит, Собеседник 12 ни при чём\n## Задачи\nНет.\n");
        }
    }

    impl Drop for Room {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn имя_дали_пока_готовились_итоги() {
        let r = Room::new("late");
        r.talk();
        let segments = talk::read(&read_json(&r.at().join("transcript.json")).unwrap()).unwrap();
        let names = || Names::read(&read_json(&r.at().join("speakers.json")).unwrap());
        let (before, ready) =
            (names(), "## Задачи\n- Собеседник 1: смета\n- Собеседник 2: проверка\n- Собеседник 12: нет\n");
        assert_eq!(renamed(ready, &segments, &before, &names()), ready);
        set_name(&r.at(), "1", Some("Анна")).unwrap();
        let now = renamed(ready, &segments, &before, &names());
        assert_eq!(now, ready.replace("Собеседник 1:", "Анна:"));
        // имя сняли, пока готовились следующие
        let named = names();
        set_name(&r.at(), "1", None).unwrap();
        assert_eq!(renamed(&now, &segments, &named, &names()), ready);
    }

    #[test]
    fn имя_двух_голосов_в_итогах_меняется_когда_его_не_осталось() {
        let r = Room::new("shared");
        r.talk();
        let segments = talk::read(&read_json(&r.at().join("transcript.json")).unwrap()).unwrap();
        let names = || Names::read(&read_json(&r.at().join("speakers.json")).unwrap());
        let ready = "## Задачи\n- Анна: смета\n";
        r.put("summary.md", ready);
        set_name(&r.at(), "1", Some("Анна")).unwrap();
        set_name(&r.at(), "2", Some("Анна")).unwrap();
        let both = names();
        // второй голос по-прежнему Анна: кто из них в итогах, неизвестно
        set_name(&r.at(), "1", Some("Борис")).unwrap();
        assert_eq!(r.get("summary.md"), ready);
        assert!(
            r.get("transcript.md").contains("**[0:01] Борис:**") && r.get("transcript.md").contains("**[0:02] Анна:**")
        );
        assert_eq!(renamed(ready, &segments, &both, &names()), ready);
        // разошлись оба: по-прежнему неизвестно, кто где
        set_name(&r.at(), "2", Some("Глеб")).unwrap();
        assert_eq!(renamed(ready, &segments, &both, &names()), ready);
        // обе Анны стали Верой
        set_name(&r.at(), "1", Some("Анна")).unwrap();
        set_name(&r.at(), "2", Some("Анна")).unwrap();
        r.put("summary.md", ready);
        set_name(&r.at(), "1", Some("Вера")).unwrap();
        set_name(&r.at(), "2", Some("Вера")).unwrap();
        assert_eq!(r.get("summary.md"), ready.replace("Анна", "Вера"));
        assert_eq!(renamed(ready, &segments, &both, &names()), ready.replace("Анна", "Вера"));
    }

    #[test]
    fn имя_меняется_во_всей_встрече_и_возвращается() {
        let r = Room::new("name");
        r.talk();
        let undo = set_name(&r.at(), "1", Some(" Анна  Липова ")).unwrap();
        assert!(r.get("summary.md").contains("- Анна Липова готовит, Собеседник 12 ни"));
        assert!(r.get("transcript.md").contains("**[0:01] Анна Липова:** Смёта"));
        let speakers = read_json(&r.at().join("speakers.json")).unwrap();
        assert_eq!((&speakers["voices"]["1"], &speakers["names"]["them"]), (&"Анна Липова".into(), &Value::Null));
        let m = meeting(&r.0, "2026.12.23-1005").unwrap();
        assert_eq!(
            (&m["speakers"][0]["name"], &m["speakers"][1]["label"]),
            (&"Анна Липова".into(), &"Собеседник 2".into())
        );
        assert_eq!(m["people"], json!(["Анна Липова"]));
        restore(&r.at(), &undo).unwrap();
        assert!(r.get("summary.md").contains("Собеседник 1 готовит") && !r.at().join("transcript.md").exists());
        assert!(set_name(&r.at(), "../x", Some("а")).is_err());
        assert!(restore(&r.at(), &json!({ "../meta.json": "" })).is_err());
    }

    #[test]
    fn единственный_собеседник_подтверждён_для_внешних_программ() {
        let r = Room::new("one");
        let one = [Segment { start: 0, end: 9, text: "Да".into(), me: false, voice: Some(1) }];
        r.put("transcript.json", &talk::transcript(&one, "д", "м", "с").to_string());
        set_name(&r.at(), "1", Some("Борис")).unwrap();
        let speakers = read_json(&r.at().join("speakers.json")).unwrap();
        assert_eq!((&speakers["names"]["them"], &speakers["sources"]["them"]), (&"Борис".into(), &"user".into()));
        set_name(&r.at(), "1", None).unwrap();
        assert_eq!(read_json(&r.at().join("speakers.json")).unwrap()["names"], json!({}));
    }

    #[test]
    fn тема_и_две_встречи_календаря() {
        let r = Room::new("title");
        let event =
            |title: &str, person: &str| Event { title: title.into(), people: vec![person.into()], ..Event::default() };
        set_event(&r.at(), Some(&event("Планёрка", "Анна")), Some(&event("Обзор", "Борис"))).unwrap();
        let card = || list(&r.0).remove(0);
        assert_eq!((&card()["title"], &card()["people"][0]), (&"Планёрка".into(), &"Анна".into()));
        let undo = set_title(&r.at(), Some("Своя\n тема")).unwrap();
        let meta = read_json(&r.at().join("meta.json")).unwrap();
        assert_eq!((&meta["title"], &meta["calendar"]["title"]), (&"Своя тема".into(), &"Своя тема".into()));
        restore(&r.at(), &undo).unwrap();
        assert_eq!(card()["title"], "Планёрка");
        swap_event(&r.at()).unwrap();
        assert_eq!((&card()["title"], &card()["people"][0]), (&"Обзор".into(), &"Борис".into()));
        assert_eq!(meeting(&r.0, "2026.12.23-1005").unwrap()["other"]["title"], "Планёрка");
        drop_other(&r.at()).unwrap();
        assert!(meeting(&r.0, "2026.12.23-1005").unwrap()["other"].is_null());
        assert!(stages::state(&r.at())["calendar_checked"].as_bool().unwrap());
    }

    #[test]
    fn найденное_во_время_записи_не_теряется() {
        let r = Room::new("draft");
        fs::remove_file(r.at().join("meta.json")).unwrap();
        r.put(MARK, "");
        let event = Event { title: "Планёрка".into(), ..Event::default() };
        set_event(&r.at(), Some(&event), None).unwrap();
        assert_eq!(list(&r.0)[0]["title"], "Планёрка");
        set_title(&r.at(), Some("Своя")).unwrap();
        assert_eq!(
            (&list(&r.0)[0]["title"], &list(&r.0)[0]["started"]),
            (&"Своя".into(), &"2026-12-23T10:05:00".into())
        );
        let mut meta = json!({ "title": null });
        take_draft(&r.at(), &mut meta).unwrap();
        assert_eq!(
            (&meta["title"], &meta["calendar"]["title"], &meta["calendar"]["event_title"]),
            (&"Своя".into(), &"Своя".into(), &"Планёрка".into())
        );
        assert_eq!(stages::state(&r.at()), json!({}));
    }

    #[test]
    fn неверная_тема_окна_возвращает_событие() {
        let event = |title: &str| Event { title: title.into(), ..Event::default() };
        let topic = |names: bool| Topic { text: "Чужое окно".into(), names };
        let r = Room::new("dropped");
        fs::remove_file(r.at().join("meta.json")).unwrap();
        r.put(MARK, "");
        assert_eq!(name_from(&r.at()), ("none", None));
        assert!(!drop_topic(&r.at()).unwrap(), "темы и не было");
        // календарь выбрал верно, а окно посреди записи назвало чужое
        set_event(&r.at(), Some(&event("Планёрка")), Some(&event("Обзор"))).unwrap();
        set_topic(&r.at(), &topic(true)).unwrap();
        assert_eq!(name_from(&r.at()), ("window", Some("Чужое окно".into())));
        assert!(drop_topic(&r.at()).unwrap());
        assert_eq!(name_from(&r.at()), ("calendar", Some("Планёрка".into())));
        assert!(stages::state(&r.at())["other_event"].is_null());
        // вкладка браузера событие не отменяла: второе остаётся вторым
        set_event(&r.at(), None, Some(&event("Обзор"))).unwrap();
        set_topic(&r.at(), &topic(false)).unwrap();
        drop_topic(&r.at()).unwrap();
        assert_eq!((name_from(&r.at()).0, &naming(&r.at())["other_event"]["title"]), ("none", &"Обзор".into()));

        // память о выборе короткая и переживает конец записи
        for n in 0..NAME_LINES + 3 {
            note_name(&r.at(), json!({ "n": n })).unwrap();
        }
        take_draft(&r.at(), &mut json!({})).unwrap();
        let state = stages::state(&r.at());
        let list = state[NAME_LOG].as_array().unwrap();
        assert_eq!((list.len(), &list[0]["n"]), (NAME_LINES, &json!(3)));
        note_name(&r.0.join("нет такой"), json!({})).unwrap();
        assert!(!r.0.join("нет такой").exists());
    }

    #[test]
    fn название_из_окна_созвона() {
        let event =
            |title: &str, person: &str| Event { title: title.into(), people: vec![person.into()], ..Event::default() };
        let topic = |text: &str, names: bool| Topic { text: text.into(), names };
        let r = Room::new("window");
        fs::remove_file(r.at().join("meta.json")).unwrap();
        r.put(MARK, "");
        let shown = || {
            let card = list(&r.0).remove(0);
            (card["title"].as_str().unwrap_or("-").to_owned(), card["in_calendar"] == true)
        };
        // пока тема неизвестна, встречу выбрали по времени
        set_event(&r.at(), Some(&event("Планёрка", "Анна")), None).unwrap();
        assert!(set_topic(&r.at(), &topic("Планёрка отдела", true)).unwrap());
        assert_eq!(shown(), ("Планёрка".into(), true), "похожая остаётся");
        assert!(set_topic(&r.at(), &topic("Погода на завтра", false)).unwrap());
        assert_eq!(shown(), ("Планёрка".into(), true), "вкладка браузера встречу не снимает");
        assert!(set_topic(&r.at(), &topic("Разбор аварии", true)).unwrap());
        assert_eq!(shown(), ("Разбор аварии".into(), false), "другая встреча снята");
        assert_eq!(naming(&r.at())["other_event"]["title"], "Планёрка");

        // после записи тема лежит в meta.json
        let mut meta = json!({ "started": "2026-12-23T10:05:00.000+04:00", "title": null, "reco": {} });
        take_draft(&r.at(), &mut meta).unwrap();
        assert_eq!(stages::state(&r.at()), json!({}));
        write_json(&r.at(), "meta.json", &meta).unwrap();
        fs::remove_file(r.at().join(MARK)).unwrap();
        assert_eq!(shown(), ("Разбор аварии".into(), false));
        assert!(!set_topic(&r.at(), &topic("Поздно", true)).unwrap() && needs_event(&r.at()));
        // календарь ответил позже: похожая встреча даёт имя и людей, непохожая остаётся подсказкой
        set_event(&r.at(), None, Some(&event("Ретро", "Вера"))).unwrap();
        assert_eq!((shown(), needs_event(&r.at())), (("Разбор аварии".into(), false), false));
        assert_eq!(meeting(&r.0, "2026.12.23-1005").unwrap()["other"]["title"], "Ретро");
        set_event(&r.at(), Some(&event("Разбор аварии на линии", "Борис")), None).unwrap();
        assert_eq!(shown(), ("Разбор аварии на линии".into(), true));
        // своё имя важнее всех, а «нет в календаре» возвращает имя из окна вместе с подсказкой
        set_event(&r.at(), None, Some(&event("Ретро", "Вера"))).unwrap();
        let was = choose_title(&r.at(), "Своё").unwrap();
        assert_eq!(shown().0, "Своё");
        put_back(&r.at(), &was).unwrap();
        assert_eq!((shown().0, &naming(&r.at())["other_event"]["title"]), ("Разбор аварии".into(), &"Ретро".into()));
        swap_event(&r.at()).unwrap();
        assert_eq!(shown(), ("Ретро".into(), true));
        choose_event(&r.at(), None).unwrap();
        assert_eq!((shown(), &name_now(&r.at())["window"]), (("Разбор аварии".into(), false), &"Разбор аварии".into()));
    }

    #[test]
    fn выбор_человека_важнее_подбора_и_возвращается() {
        let event =
            |title: &str, person: &str| Event { title: title.into(), people: vec![person.into()], ..Event::default() };
        for finished in [false, true] {
            let r = Room::new(if finished { "pick-after" } else { "pick-live" });
            if !finished {
                fs::remove_file(r.at().join("meta.json")).unwrap();
                r.put(MARK, "");
            }
            let shown = || {
                let card = list(&r.0).remove(0);
                (card["title"].as_str().unwrap_or("-").to_owned(), card["people"].as_array().unwrap().len())
            };
            let is = |title: &str, people: usize| assert_eq!(shown(), (title.to_owned(), people), "{finished}");
            set_event(&r.at(), Some(&event("Планёрка", "Анна")), Some(&event("Ретро", "Вера"))).unwrap();
            let first = choose_title(&r.at(), "  Своя\n тема ").unwrap();
            is("Своя тема", 1);
            put_back(&r.at(), &first).unwrap();
            is("Планёрка", 1);
            let was = choose_event(&r.at(), Some(&event("Обзор", "Борис").json())).unwrap();
            is("Обзор", 1);
            // подбор в конце записи выбор не меняет
            set_event(&r.at(), Some(&event("Планёрка", "Анна")), None).unwrap();
            is("Обзор", 1);
            choose_event(&r.at(), None).unwrap();
            is("-", 0);
            set_event(&r.at(), Some(&event("Планёрка", "Анна")), None).unwrap();
            is("-", 0);
            assert!(!needs_event(&r.at()));
            put_back(&r.at(), &was).unwrap();
            is("Планёрка", 1);
            assert_eq!(naming(&r.at())["other_event"]["title"], "Ретро");
            assert!(!is_picked(&r.at()));
            choose_title(&r.at(), "Своя").unwrap();
            choose_title(&r.at(), " ").unwrap();
            is("Планёрка", 1);
            assert!(choose_event(&r.at(), Some(&json!({}))).is_err() && put_back(&r.at(), &Value::Null).is_err());
        }
    }

    #[test]
    fn выбранное_во_время_записи_доходит_до_meta() {
        let r = Room::new("pick-draft");
        fs::remove_file(r.at().join("meta.json")).unwrap();
        r.put(MARK, "");
        let event = Event { title: "Обзор".into(), people: vec!["Борис".into()], ..Event::default() };
        choose_event(&r.at(), Some(&event.json())).unwrap();
        choose_title(&r.at(), "Своя").unwrap();
        let mut meta = json!({ "title": null });
        take_draft(&r.at(), &mut meta).unwrap();
        assert_eq!((&meta["title"], &meta["calendar"]["attendees"]), (&"Своя".into(), &json!(["Борис"])));
        assert_eq!(stages::state(&r.at()), json!({ "picked": true }));
    }

    #[test]
    fn поиск_не_различает_е_и_ё() {
        let r = Room::new("search");
        r.talk();
        let found = search(&r.0, " СМЕТ");
        assert_eq!(
            (found.len(), &found[0]["total"], &found[0]["hits"][1]["name"]),
            (1, &2.into(), &"Собеседник 1".into())
        );
        assert_eq!(search(&r.0, "готовит")[0]["summary"].as_array().unwrap().len(), 1);
        assert!(search(&r.0, "переезд").is_empty() && search(&r.0, "  ").is_empty());
        // реплики одного человека: по словам и все сразу
        assert!(said(&r.0, "Анна", "").is_empty());
        set_name(&r.at(), "1", Some("Анна")).unwrap();
        let found = said(&r.0, "Анна", "смет");
        assert_eq!((found.len(), &found[0]["total"], &found[0]["hits"][0]["i"]), (1, &1.into(), &1.into()));
        assert_eq!(said(&r.0, "Анна", "")[0]["total"], 1);
        assert!(said(&r.0, "Анна", "проверю").is_empty() && said(&r.0, "Анн", "").is_empty());
        assert_eq!(list(&r.0)[0]["speakers"], json!(["Анна"]));
    }

    #[test]
    fn итоги_по_разделам_и_обратно() {
        let text =
            "## О чём была встреча\nОбсудили **план**.\n\n## Задачи\n- Анна: смета\n  - до пятницы\n\n## Решения\n";
        let parts = sections(text);
        assert_eq!((parts.len(), &parts[1]["lines"][1]["level"]), (3, &1.into()));
        assert_eq!(
            compose(&parts.into()),
            "## О чём была встреча\nОбсудили план.\n\n## Задачи\n- Анна: смета\n  - до пятницы\n\n## Решения\nНет.\n"
        );
        let r = Room::new("summary");
        r.talk();
        set_summary(&r.at(), &json!([{ "title": "Решения", "lines": [{ "text": "Едем", "item": true }] }])).unwrap();
        assert_eq!(r.get("summary.md"), "## Решения\n- Едем\n");
        assert!(set_summary(&r.at(), &json!([])).is_err());
        let out = export(&r.0, "2026.12.23-1005", true, true, false).unwrap();
        assert!(
            out.starts_with("Без темы\n\n23.12.2026 10:05, 25 мин\n") && out.contains("[0:02] Собеседник 2: Проверю."),
            "{out}"
        );
    }

    #[test]
    fn чужие_имена_папок_не_проходят() {
        let r = Room::new("path");
        for id in ["", "..", "../x", "C:\\", ".git"] {
            assert!(folder(&r.0, id).is_err(), "{id}");
        }
        assert!(folder(&r.0, "2026.12.23-1005").is_ok());
    }
}
