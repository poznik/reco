//! Знакомые голоса: чей это голос и как подписать его в других встречах.
//!
//! Отпечаток каждого голоса лежит в служебном файле своей встречи. Имена, которые поставил человек,
//! учат; имена, которые поставил Reco, — только следствие. Поэтому после любой правки всё
//! пересчитывается заново: [`recognize`] приводит встречи к тому, что следует из слов человека.
//! Поставленное имя держится, пока голос на него похож: удалённая встреча или забытый голос
//! не должны снимать подписи с остальных встреч.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::library::{self, ids, read_json, share};
use crate::stages;
use crate::talk::{self, Names};

/// Чисел в отпечатке.
pub const SIZE: usize = 192;
/// Какой сетью снят отпечаток: другая сеть даёт другие числа.
const MADE_BY: &str = "ecapa-voxceleb";
/// Похожи настолько, что имя ставится само. Разные люди в проверке давали не больше 0,62.
const SURE: f32 = 0.70;
/// Похожи настолько, что стоит спросить.
const ASK: f32 = 0.55;
/// Настолько лучший должен обгонять второго, иначе это не уверенность.
const LEAD: f32 = 0.10;
/// Столько речи нужно, чтобы поставить имя без вопроса, секунды.
const SURE_S: f64 = 16.0;
/// Столько речи нужно, чтобы вообще сравнивать.
pub const LEAST_S: f64 = 8.0;
/// Столько отпечатков одного человека сравниваем. Лишним уходит самый похожий на остальные:
/// голос в редкой гарнитуре иначе вытеснили бы свежие встречи с обычной.
const MOST: usize = 8;
/// Столько похожих людей показываем на выбор.
const CHOICE: usize = 3;

/// Отпечаток: числа длины 1 и сколько речи за ними.
#[derive(Clone, Debug, PartialEq)]
struct Print {
    seconds: f64,
    v: Vec<f32>,
}

impl Print {
    fn like(&self, other: &Self) -> f32 {
        self.v.iter().zip(&other.v).map(|(a, b)| a * b).sum()
    }

    fn read(v: &Value) -> Option<Self> {
        let v_ = v["v"].as_str()?;
        if v_.len() != SIZE * 2 {
            return None;
        }
        let number = |i: usize| u8::from_str_radix(v_.get(i * 2..i * 2 + 2)?, 16).ok().map(|b| f32::from(b as i8));
        let v_: Vec<f32> = (0..SIZE).map(number).collect::<Option<_>>()?;
        Some(Self { seconds: v["seconds"].as_f64().unwrap_or(0.0), v: unit(v_)? })
    }
}

fn unit(mut v: Vec<f32>) -> Option<Vec<f32>> {
    let long = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !long.is_finite() || long <= 0.0 {
        return None;
    }
    v.iter_mut().for_each(|x| *x /= long);
    Some(v)
}

/// Отпечаток для файла: по байту на число, этого хватает с запасом. `None` — числа негодные.
pub fn pack(v: &[f32], seconds: f64) -> Option<Value> {
    let v = unit(v.to_vec()).filter(|v| v.len() == SIZE)?;
    let most = v.iter().fold(0f32, |m, x| m.max(x.abs()));
    let text: String = v.iter().map(|x| format!("{:02x}", (x / most * 127.0).round() as i8 as u8)).collect();
    Some(json!({ "seconds": (seconds * 10.0).round() / 10.0, "v": text }))
}

/// Записывает отпечатки встречи: по номеру голоса. Голос без отпечатка тоже записан: второй раз его не снимают.
pub fn store(folder: &Path, voices: &Value) -> io::Result<()> {
    stages::update(folder, |all| drop(all.insert("prints".into(), json!({ "by": MADE_BY, "voices": voices }))))
}

/// Отпечатков у встречи ещё нет.
pub fn wanted(state: &Value) -> bool {
    state["prints"]["by"] != MADE_BY
}

/// Голос одной встречи.
struct Voice {
    n: String,
    name: Option<String>,
    /// Имя поставил Reco.
    auto: bool,
    print: Option<Print>,
}

struct Room {
    id: String,
    voices: Vec<Voice>,
    /// О ком здесь спрашивает Reco и кого человек уже отклонил.
    like: Value,
    not: Value,
}

fn room(root: &Path, id: &str) -> Option<Room> {
    let folder = root.join(id);
    let mut state = stages::state(&folder);
    if wanted(&state) {
        return None;
    }
    let speakers = read_json(&folder.join("speakers.json")).unwrap_or_default();
    let names = Names::read(&speakers);
    let list = state["prints"]["voices"].as_object()?;
    let voices = list.iter().map(|(n, v)| Voice {
        n: n.clone(),
        name: n.parse().ok().and_then(|n: u32| names.voices.get(&n).cloned()),
        auto: talk::is_auto(&speakers, n),
        print: Print::read(v),
    });
    let voices = voices.collect();
    Some(Room { id: id.into(), voices, like: state["like"].take(), not: state["not"].take() })
}

fn rooms(root: &Path) -> Vec<Room> {
    share(&ids(root), |id| room(root, id))
}

/// Отпечатки людей, которых назвал человек. Встречи идут от свежих к старым.
type Known<'a> = BTreeMap<&'a str, Vec<&'a Print>>;

fn known(rooms: &[Room]) -> Known<'_> {
    let mut all = Known::new();
    for v in rooms.iter().flat_map(|r| &r.voices).filter(|v| !v.auto) {
        if let (Some(name), Some(print)) = (&v.name, v.print.as_ref().filter(|p| p.seconds >= LEAST_S)) {
            let list = all.entry(name).or_default();
            list.push(print);
            if list.len() > MOST {
                list.remove(spare(list));
            }
        }
    }
    all
}

/// Лишний отпечаток: из двух самых похожих тот, за которым мало речи, иначе тот, что старше.
fn spare(list: &[&Print]) -> usize {
    let pairs = (0..list.len()).flat_map(|a| (a + 1..list.len()).map(move |b| (a, b)));
    let like = |&(a, b): &(usize, usize)| list[a].like(list[b]);
    let (new, old) = pairs.max_by(|a, b| like(a).total_cmp(&like(b))).expect("отпечатков больше одного");
    let enough = |n: usize| list[n].seconds >= SURE_S;
    if enough(old) && !enough(new) { new } else { old }
}

/// Что решили о голосе.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Sure,
    Ask,
    Stranger,
}

struct Guess<'a> {
    verdict: Verdict,
    name: Option<&'a str>,
    best: f32,
    second: f32,
}

/// На кого похож голос: похожесть, сколько речи за лучшим отпечатком и имя. Сначала самые похожие.
fn ranked<'a>(print: &Print, known: &Known<'a>, not: &Value) -> Vec<(f32, f64, &'a str)> {
    let refused = |name: &str| not.as_array().into_iter().flatten().any(|n| n == name);
    let mut all: Vec<(f32, f64, &str)> = Vec::new();
    for (name, prints) in known.iter().filter(|(name, _)| !refused(name)) {
        let best = prints.iter().map(|p| (print.like(p), p.seconds)).max_by(|a, b| a.0.total_cmp(&b.0));
        all.extend(best.map(|(like, seconds)| (like, seconds, *name)));
    }
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    all
}

fn guess<'a>(print: &Print, known: &Known<'a>, not: &Value) -> Guess<'a> {
    let all = ranked(print, known, not);
    let second = all.get(1).map_or(0.0, |a| a.0);
    let Some(&(best, seconds, name)) = all.first().filter(|_| print.seconds >= LEAST_S) else {
        return Guess { verdict: Verdict::Stranger, name: None, best: all.first().map_or(0.0, |a| a.0), second };
    };
    let verdict = if best >= SURE && best - second >= LEAD && print.seconds.min(seconds) >= SURE_S {
        Verdict::Sure
    } else if best >= ASK {
        Verdict::Ask
    } else {
        Verdict::Stranger
    };
    Guess { verdict, name: (verdict != Verdict::Stranger).then_some(name), best, second }
}

/// Одна исправленная встреча: прежние файлы вернёт [`restore`].
#[derive(Debug)]
pub struct Change {
    pub id: String,
    pub files: Value,
    /// Прежние отказы от имён, если правка меняла и их.
    pub not: Option<Value>,
}

impl Change {
    /// Ещё одна правка той же встречи: прежний вид — тот, что был до первой из них.
    fn add(&mut self, undo: &Value) {
        // расшифровка пишется заново из остальных файлов, хранить её прежний вид незачем
        for (name, old) in undo.as_object().into_iter().flatten().filter(|(name, _)| *name != "transcript.md") {
            if self.files.get(name).is_none() {
                self.files[name] = old.clone();
            }
        }
    }

    pub fn json(&self) -> Value {
        let mut v = json!({ "id": self.id, "files": self.files });
        if let Some(not) = &self.not {
            v["not"] = not.clone();
        }
        v
    }
}

/// Сводит правки одной встречи в одну.
pub fn join(all: &mut Vec<Change>, more: Vec<Change>) {
    for change in more {
        match all.iter_mut().find(|c| c.id == change.id) {
            Some(first) => first.add(&change.files),
            None => all.push(change),
        }
    }
}

/// Итог узнавания, для окна и журнала. Имён в `judged` нет.
#[derive(Debug, Default)]
pub struct Report {
    pub changed: Vec<Change>,
    /// Встречи, которые сейчас трогать нельзя: к ним вернёмся.
    pub skipped: usize,
    pub known: usize,
    pub voices: usize,
    pub judged: Vec<Value>,
    pub failed: Vec<(String, String)>,
}

/// Остаётся ли имя, которое Reco поставил раньше: без новых доводов подпись не снимается.
fn holds(name: &str, print: &Print, known: &Known, not: &Value, dropped: &BTreeSet<String>) -> bool {
    if not.as_array().into_iter().flatten().any(|n| n == name) {
        return false;
    }
    match known.get(name) {
        Some(prints) => prints.iter().any(|p| print.like(p) >= ASK),
        None => !dropped.contains(name),
    }
}

/// Подписывает голоса во всех встречах по тому, кого назвал человек. Имена от человека не меняет.
/// `busy` — встреча сейчас занята. `dropped` — имена, которые человек только что снял или исправил.
pub fn recognize(root: &Path, busy: &dyn Fn(&str) -> bool, dropped: &BTreeSet<String>) -> Report {
    let rooms = rooms(root);
    let known = known(&rooms);
    let mut report = Report { known: known.len(), ..Report::default() };
    for room in &rooms {
        if busy(&room.id) {
            report.skipped += 1;
            continue;
        }
        report.voices += room.voices.len();
        // диктор уже отличил эти голоса друг от друга, поэтому одно имя дважды само не ставится
        let mut taken: BTreeSet<&str> =
            room.voices.iter().filter(|v| !v.auto).filter_map(|v| v.name.as_deref()).collect();
        let open = room.voices.iter().filter(|v| v.auto || v.name.is_none());
        let mut open: Vec<(&Voice, Guess)> =
            open.filter_map(|v| Some((v, guess(v.print.as_ref()?, &known, &room.not[&v.n])))).collect();
        open.sort_by(|a, b| b.1.best.total_cmp(&a.1.best));
        let mut like = Map::new();
        let mut change = Change { id: room.id.clone(), files: json!({}), not: None };
        let mut touched = false;
        for (voice, mut g) in open {
            if let (Some(name), Some(print)) = (voice.name.as_deref(), &voice.print)
                && g.verdict != Verdict::Sure
                && holds(name, print, &known, &room.not[&voice.n], dropped)
            {
                (g.verdict, g.name) = (Verdict::Sure, Some(name));
            }
            if let (Verdict::Sure, Some(name)) = (g.verdict, g.name)
                && !taken.insert(name)
            {
                g.verdict = Verdict::Ask;
            }
            let now = g.name.filter(|_| g.verdict == Verdict::Sure);
            if let (Verdict::Ask, Some(name)) = (g.verdict, g.name) {
                like.insert(voice.n.clone(), name.into());
            }
            let differs = now != voice.name.as_deref();
            if differs {
                match library::put_name(&root.join(&room.id), &voice.n, now, true) {
                    Ok(undo) => {
                        touched = true;
                        change.add(&undo);
                    }
                    Err(e) => report.failed.push((room.id.clone(), e.to_string())),
                }
            }
            if differs || room.like[&voice.n].is_string() != (g.verdict == Verdict::Ask) {
                let verdict = format!("{:?}", g.verdict).to_lowercase();
                let round = |x: f32| (f64::from(x) * 100.0).round() / 100.0;
                report
                    .judged
                    .push(json!({ "folder": room.id, "voice": voice.n, "verdict": verdict, "best": round(g.best),
                    "second": round(g.second), "seconds": voice.print.as_ref().map(|p| p.seconds) }));
            }
        }
        if touched {
            report.changed.push(change);
        }
        let like = if like.is_empty() { Value::Null } else { like.into() };
        if like != room.like
            && let Err(e) = keep(&root.join(&room.id), "like", like)
        {
            report.failed.push((room.id.clone(), e.to_string()));
        }
    }
    report
}

fn keep(folder: &Path, key: &str, value: Value) -> io::Result<()> {
    stages::update(
        folder,
        |all| {
            if value.is_null() { drop(all.remove(key)) } else { drop(all.insert(key.into(), value)) }
        },
    )
}

/// Снимает вопросы о голосах: узнавание выключили. Имена остаются.
pub fn hush(root: &Path) -> io::Result<()> {
    let asked = |id: &String| stages::state(&root.join(id))["like"].is_object();
    ids(root).iter().filter(|id| asked(id)).try_for_each(|id| keep(&root.join(id), "like", Value::Null))
}

/// Меняет имя человека во всех встречах: и там, где его назвал человек, и там, где Reco. Имя, которое уже
/// носит другой, объединяет обоих. Не вышло в одной встрече — остальные возвращаются к прежнему.
pub fn rename(root: &Path, old: &str, new: &str) -> io::Result<Vec<Change>> {
    let mut done = Vec::new();
    for id in ids(root) {
        let mut change = Change { id, files: json!({}), not: None };
        let result = rename_in(&root.join(&change.id), old, new, &mut change);
        if change.not.is_some() || change.files.as_object().is_some_and(|f| !f.is_empty()) {
            done.push(change);
        }
        if let Err(e) = result {
            let undo: Vec<Value> = done.iter().map(Change::json).collect();
            restore(root, &undo.into())?;
            return Err(e);
        }
    }
    Ok(done)
}

fn rename_in(folder: &Path, old: &str, new: &str, change: &mut Change) -> io::Result<()> {
    // без расшифровки подписывать нечего
    if folder.join("transcript.json").is_file() {
        let speakers = read_json(&folder.join("speakers.json")).unwrap_or_default();
        for (n, _) in Names::read(&speakers).voices.iter().filter(|(_, name)| *name == old) {
            let n = n.to_string();
            change.add(&library::put_name(folder, &n, Some(new), talk::is_auto(&speakers, &n))?);
        }
        // собеседника без номера голоса тоже могли назвать
        if library::name_of(folder, "them").as_deref() == Some(old) {
            change.add(&library::set_name(folder, "them", Some(new))?);
        }
    }
    // «Нет, это не он» относится к человеку, а не к буквам его имени
    let was = stages::state(folder)["not"].take();
    let mut now = was.clone();
    for list in now.as_object_mut().into_iter().flat_map(Map::values_mut).filter_map(Value::as_array_mut) {
        if list.iter().any(|n| n == old) {
            list.retain(|n| n != old && n != new);
            list.push(new.into());
        }
    }
    if now != was {
        keep(folder, "not", now)?;
        change.not = Some(was);
    }
    Ok(())
}

/// Возвращает встречи, которые исправили [`recognize`] и [`rename`].
pub fn restore(root: &Path, changed: &Value) -> io::Result<Vec<String>> {
    let mut done = Vec::new();
    for c in changed.as_array().into_iter().flatten() {
        let id = c["id"].as_str().unwrap_or_default();
        let folder = library::folder(root, id)?;
        library::restore(&folder, &c["files"])?;
        library::repaint(&folder)?;
        if let Some(not) = c.get("not") {
            keep(&folder, "not", not.clone())?;
        }
        done.push(id.to_owned());
    }
    Ok(done)
}

/// «Нет»: в этой встрече этот голос — не он. `on: false` отменяет отказ.
pub fn refuse(folder: &Path, voice: &str, name: &str, on: bool) -> io::Result<()> {
    let mut not = stages::state(folder)["not"].as_object().cloned().unwrap_or_default();
    let mut list = not.get(voice).and_then(Value::as_array).cloned().unwrap_or_default();
    list.retain(|n| n != name);
    if on {
        list.push(name.into());
    }
    if list.is_empty() {
        drop(not.remove(voice))
    } else {
        drop(not.insert(voice.into(), list.into()))
    }
    keep(folder, "not", if not.is_empty() { Value::Null } else { not.into() })
}

/// Люди, которых Reco узнаёт: имя, сколько встреч и отпечатков, когда последняя и фраза, чтобы послушать.
pub fn list(root: &Path) -> Vec<Value> {
    let rooms = rooms(root);
    let known = known(&rooms);
    let mut out: Vec<Value> = Vec::new();
    for (name, prints) in &known {
        let own = |r: &&Room| r.voices.iter().any(|v| v.name.as_deref() == Some(name));
        let theirs: Vec<&Room> = rooms.iter().filter(own).collect();
        // образец — из встречи, где имя поставил человек
        let sample = theirs.iter().find_map(|r| {
            let voice = r.voices.iter().find(|v| !v.auto && v.name.as_deref() == Some(name))?;
            let folder = root.join(&r.id);
            folder.join(stages::TRACKS[1]).is_file().then(|| phrase(&folder, &voice.n)).flatten()
        });
        out.push(
            json!({ "name": name, "meetings": theirs.len(), "last": theirs.first().map(|r| &r.id), "sample": sample,
                "prints": prints.len() }),
        );
    }
    let last = |v: &Value| v["last"].as_str().unwrap_or_default().to_owned();
    out.sort_by_key(|v| Reverse(last(v)));
    out
}

/// На кого похож голос встречи, кроме имени, которое у него уже есть: выбор для человека.
/// Два имени рядом бывают, когда один голос по ошибке назван двумя людьми.
pub fn alike(root: &Path, id: &str, voice: &str) -> Vec<String> {
    let rooms = rooms(root);
    let Some(room) = rooms.iter().find(|r| r.id == id) else { return Vec::new() };
    let Some(voice) = room.voices.iter().find(|v| v.n == voice) else { return Vec::new() };
    let Some(print) = voice.print.as_ref().filter(|p| p.seconds >= LEAST_S) else { return Vec::new() };
    let all = ranked(print, &known(&rooms), &room.not[&voice.n]);
    let others = all.iter().filter(|a| a.0 >= ASK && Some(a.2) != voice.name.as_deref());
    others.take(CHOICE).map(|a| a.2.to_owned()).collect()
}

/// Самая длинная фраза голоса, пока молчат остальные.
fn phrase(folder: &Path, voice: &str) -> Option<Value> {
    let segments = read_json(&folder.join("transcript.json")).and_then(|t| talk::read(&t))?;
    let n: u32 = voice.parse().ok()?;
    let mine = |s: &talk::Segment| !s.me && s.voice == Some(n);
    let alone = |a: &talk::Segment| !segments.iter().any(|b| !mine(b) && b.start < a.end && a.start < b.end);
    let best = segments.iter().filter(|s| mine(s)).max_by_key(|s| (alone(s), s.end - s.start))?;
    Some(json!({ "id": folder.file_name()?.to_string_lossy(), "start": best.start, "end": best.end }))
}

/// Отпечаток голоса в служебной записи встречи.
fn print_of<'a>(all: &'a mut Map<String, Value>, voice: &str) -> Option<&'a mut Value> {
    all.get_mut("prints")?.get_mut("voices")?.get_mut(voice)
}

/// Забывает голос: отпечатки человека удаляются во всех встречах, имена остаются.
/// Ответ — удалённое, его возвращает [`remember`].
pub fn forget(root: &Path, name: &str) -> io::Result<Value> {
    let mut removed = Vec::new();
    for room in rooms(root) {
        let folder = root.join(&room.id);
        for v in room.voices.iter().filter(|v| v.name.as_deref() == Some(name) && v.print.is_some()) {
            let old = stages::state(&folder)["prints"]["voices"][&v.n].clone();
            stages::update(&folder, |all| {
                if let Some(print) = print_of(all, &v.n).and_then(Value::as_object_mut) {
                    print.remove("v");
                }
            })?;
            removed.push(json!({ "id": room.id, "voice": v.n, "print": old }));
        }
    }
    Ok(removed.into())
}

pub fn remember(root: &Path, removed: &Value) -> io::Result<()> {
    for r in removed.as_array().into_iter().flatten() {
        let folder = library::folder(root, r["id"].as_str().unwrap_or_default())?;
        let voice = r["voice"].as_str().unwrap_or_default();
        if Print::read(&r["print"]).is_none() {
            return Err(io::Error::other("непонятно, что вернуть"));
        }
        stages::update(&folder, |all| {
            // за это время встречу могли расшифровать заново, тогда номера голосов другие
            if let Some(print) = print_of(all, voice) {
                *print = r["print"].clone();
            }
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;
    use crate::talk::Segment;

    struct Home(PathBuf);

    impl Home {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("reco-people-{}-{name}", std::process::id()));
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        /// Встреча с голосами: отпечаток и сколько секунд речи.
        fn meeting(&self, id: &str, voices: &[(&[f32], f64)]) -> PathBuf {
            let folder = self.0.join(id);
            fs::create_dir_all(&folder).unwrap();
            let line = |i: usize| Segment {
                start: i as u64 * 1000,
                end: i as u64 * 1000 + 900,
                text: format!("Реплика {i}."),
                me: false,
                voice: Some(i as u32 + 1),
            };
            let lines: Vec<Segment> = (0..voices.len()).map(line).collect();
            fs::write(folder.join("meta.json"), "{}").unwrap();
            fs::write(folder.join("transcript.json"), talk::transcript(&lines, "д", "м", "с").to_string()).unwrap();
            fs::write(folder.join("speakers.json"), talk::speakers(None).to_string()).unwrap();
            fs::write(folder.join("summary.md"), "## Задачи\n- Собеседник 1: смета\n- Собеседник 2: план\n").unwrap();
            let prints =
                voices.iter().enumerate().map(|(i, (v, s))| ((i + 1).to_string(), pack(&full(v), *s).unwrap()));
            store(&folder, &Value::Object(prints.collect())).unwrap();
            folder
        }

        fn names(&self, id: &str) -> Vec<Option<String>> {
            let r = room(&self.0, id).unwrap();
            r.voices.into_iter().map(|v| v.name.map(|n| if v.auto { format!("{n}*") } else { n })).collect()
        }

        fn ids(&self) -> Vec<String> {
            ids(&self.0)
        }

        fn look(&self) -> Report {
            self.drop(&[])
        }

        fn drop(&self, names: &[&str]) -> Report {
            let report = recognize(&self.0, &|_| false, &names.iter().map(|n| (*n).to_owned()).collect());
            assert!(report.failed.is_empty(), "{:?}", report.failed);
            report
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn full(v: &[f32]) -> Vec<f32> {
        let mut all = v.to_vec();
        all.resize(SIZE, 0.0);
        all
    }

    const ANNA: &[f32] = &[1.0, 0.0, 0.0];
    const VERA: &[f32] = &[0.0, 1.0, 0.0];
    /// Похожи на Анну на 0,89 и 0,6.
    const NEAR: &[f32] = &[0.89, 0.0, 0.456];
    const MAYBE: &[f32] = &[0.6, 0.0, 0.8];

    fn some(names: &[&str]) -> Vec<Option<String>> {
        names.iter().map(|n| Some((*n).to_owned()).filter(|n| !n.is_empty())).collect()
    }

    #[test]
    fn отпечаток_помещается_в_файл_без_потерь() {
        let v: Vec<f32> = (0..SIZE).map(|i| ((i * 37 % 101) as f32 - 50.0) * 0.3).collect();
        let print = Print::read(&pack(&v, 21.04).unwrap()).unwrap();
        let exact = Print { seconds: 21.0, v: unit(v).unwrap() };
        assert!(print.like(&exact) > 0.9999 && print.seconds == 21.0);
        assert!(pack(&full(&[]), 9.0).is_none() && Print::read(&json!({ "seconds": 3, "v": "zz" })).is_none());
    }

    #[test]
    fn имя_расходится_по_встречам_и_возвращается() {
        let h = Home::new("spread");
        let new = h.meeting("2026.12.24-1000", &[(ANNA, 60.0), (VERA, 60.0)]);
        let old = h.meeting("2026.12.20-1000", &[(VERA, 40.0), (NEAR, 40.0)]);
        h.meeting("2026.12.19-1000", &[(MAYBE, 40.0)]);
        h.meeting("2026.12.18-1000", &[(NEAR, 12.0)]);
        assert!(h.look().changed.is_empty());
        let before = fs::read_to_string(old.join("summary.md")).unwrap();
        library::set_name(&new, "1", Some("Анна")).unwrap();
        let report = h.look();
        assert_eq!((report.changed.len(), report.known), (1, 1), "{:?}", report.judged);
        assert_eq!(h.names("2026.12.20-1000"), some(&["", "Анна*"]));
        assert!(fs::read_to_string(old.join("summary.md")).unwrap().contains("- Анна: план"));
        assert!(fs::read_to_string(old.join("transcript.md")).unwrap().contains("Анна:"));
        // сомнение и короткая речь — вопрос
        for id in ["2026.12.19-1000", "2026.12.18-1000"] {
            assert_eq!((h.names(id), stages::state(&h.0.join(id))["like"]["1"].as_str()), (some(&[""]), Some("Анна")));
        }
        // имя, которое поставил Reco, не подтверждено для внешних программ
        let speakers = read_json(&old.join("speakers.json")).unwrap();
        assert_eq!(speakers["sources"]["voices"], json!({ "2": "voice" }));
        assert!(h.look().changed.is_empty(), "второй раз менять нечего");
        // человек исправил имя: узнанные следуют за ним
        library::set_name(&new, "1", Some("Анна Липова")).unwrap();
        let undo: Vec<Value> = h.look().changed.iter().map(|c| json!({ "id": c.id, "files": c.files })).collect();
        assert_eq!(h.names("2026.12.20-1000"), some(&["", "Анна Липова*"]));
        library::set_name(&new, "1", Some("Анна")).unwrap();
        assert_eq!(restore(&h.0, &undo.into()).unwrap(), ["2026.12.20-1000"]);
        assert!(h.look().changed.is_empty() && h.names("2026.12.20-1000") == some(&["", "Анна*"]));
        // имя сняли: у остальных оно тоже держаться не на чем
        library::set_name(&new, "1", None).unwrap();
        h.drop(&["Анна"]);
        assert_eq!(h.names("2026.12.20-1000"), some(&["", ""]));
        assert_eq!(fs::read_to_string(old.join("summary.md")).unwrap(), before);
        assert!(stages::state(&h.0.join("2026.12.19-1000"))["like"].is_null());
    }

    #[test]
    fn имя_от_человека_не_меняется_а_подтверждённое_учит() {
        let h = Home::new("human");
        let a = h.meeting("2026.12.24-1000", &[(ANNA, 60.0)]);
        let b = h.meeting("2026.12.20-1000", &[(NEAR, 40.0)]);
        library::set_name(&b, "1", Some("Вера")).unwrap();
        library::set_name(&a, "1", Some("Анна")).unwrap();
        assert!(h.look().changed.is_empty());
        assert_eq!(h.names("2026.12.20-1000"), some(&["Вера"]));
        // похожая сразу на двоих: решает человек
        let c = h.meeting("2026.12.18-1000", &[(NEAR, 40.0)]);
        library::set_name(&b, "1", Some("Анна")).unwrap();
        h.look();
        assert_eq!(h.names("2026.12.18-1000"), some(&["Анна*"]));
        library::set_name(&c, "1", Some("Анна")).unwrap();
        assert_eq!(h.names("2026.12.18-1000"), some(&["Анна"]));
        let speakers = read_json(&c.join("speakers.json")).unwrap();
        assert_eq!((&speakers["names"]["them"], &speakers["sources"]["voices"]), (&"Анна".into(), &Value::Null));
    }

    #[test]
    fn одно_имя_двум_голосам_встречи_само_не_ставится() {
        let h = Home::new("twice");
        library::set_name(&h.meeting("2026.12.24-1000", &[(ANNA, 60.0)]), "1", Some("Анна")).unwrap();
        h.meeting("2026.12.20-1000", &[(NEAR, 40.0), (ANNA, 40.0)]);
        h.look();
        assert_eq!(h.names("2026.12.20-1000"), some(&["", "Анна*"]));
        assert_eq!(stages::state(&h.0.join("2026.12.20-1000"))["like"], json!({ "1": "Анна" }));
    }

    #[test]
    fn отказ_помнится_а_занятая_встреча_ждёт() {
        let h = Home::new("refuse");
        library::set_name(&h.meeting("2026.12.24-1000", &[(ANNA, 60.0)]), "1", Some("Анна")).unwrap();
        let old = h.meeting("2026.12.20-1000", &[(MAYBE, 40.0)]);
        let report = recognize(&h.0, &|id| id == "2026.12.20-1000", &BTreeSet::new());
        assert_eq!((report.skipped, stages::state(&old)["like"].is_null()), (1, true));
        h.look();
        assert_eq!(stages::state(&old)["like"]["1"], "Анна");
        refuse(&old, "1", "Анна", true).unwrap();
        h.look();
        assert!(stages::state(&old)["like"].is_null());
        refuse(&old, "1", "Анна", false).unwrap();
        h.look();
        assert!(stages::state(&old)["like"]["1"] == "Анна" && stages::state(&old)["not"].is_null());
    }

    #[test]
    fn подпись_держится_без_встречи_где_её_дали() {
        let h = Home::new("holds");
        let new = h.meeting("2026.12.24-1000", &[(ANNA, 60.0)]);
        library::set_name(&new, "1", Some("Анна")).unwrap();
        let old = h.meeting("2026.12.20-1000", &[(NEAR, 40.0)]);
        h.look();
        fs::remove_dir_all(&new).unwrap();
        assert!(h.look().changed.is_empty());
        assert_eq!(h.names("2026.12.20-1000"), some(&["Анна*"]));
        // человек сказал, что это не она
        refuse(&old, "1", "Анна", true).unwrap();
        assert_eq!((h.look().changed.len(), h.names("2026.12.20-1000")), (1, some(&[""])));
        // узнавание выключили: вопросов больше нет
        refuse(&old, "1", "Анна", false).unwrap();
        keep(&old, "like", json!({ "1": "Анна" })).unwrap();
        hush(&h.0).unwrap();
        assert!(stages::state(&old)["like"].is_null());
    }

    #[test]
    fn у_человека_несколько_отпечатков_и_редкий_не_теряется() {
        let h = Home::new("several");
        // та же Анна в другой гарнитуре: на обычную похожа слабо
        let rare = h.meeting("2026.12.01-1000", &[(MAYBE, 60.0)]);
        library::set_name(&rare, "1", Some("Анна")).unwrap();
        for day in 2..=2 + MOST {
            let id = format!("2026.12.{day:02}-1000");
            library::set_name(&h.meeting(&id, &[(ANNA, 60.0)]), "1", Some("Анна")).unwrap();
        }
        h.meeting("2026.12.24-1000", &[(MAYBE, 40.0)]);
        h.meeting("2026.12.25-1000", &[(ANNA, 40.0)]);
        h.look();
        assert_eq!((h.names("2026.12.24-1000"), h.names("2026.12.25-1000")), (some(&["Анна*"]), some(&["Анна*"])));
        assert_eq!(list(&h.0)[0]["prints"], MOST);
        // из двух одинаковых уходит тот, за которым мало речи, иначе старый
        let print = |v: &[f32], seconds| Print { seconds, v: unit(full(v)).unwrap() };
        let (short, long, other) = (print(ANNA, 9.0), print(ANNA, 60.0), print(VERA, 60.0));
        assert_eq!((spare(&[&short, &other, &long]), spare(&[&long, &other, &long])), (0, 2));
    }

    #[test]
    fn похожих_на_выбор_несколько() {
        let h = Home::new("alike");
        // один голос назван двумя людьми: сам Reco не решает, а человеку показывает обоих
        for (id, name) in [("2026.12.20-1000", "Анна"), ("2026.12.21-1000", "Вера")] {
            library::set_name(&h.meeting(id, &[(ANNA, 60.0)]), "1", Some(name)).unwrap();
        }
        let new = h.meeting("2026.12.24-1000", &[(NEAR, 60.0), (VERA, 60.0)]);
        h.look();
        assert_eq!(h.names("2026.12.24-1000"), some(&["", ""]));
        let mut both = alike(&h.0, "2026.12.24-1000", "1");
        both.sort();
        assert_eq!(both, ["Анна", "Вера"]);
        assert!(alike(&h.0, "2026.12.24-1000", "2").is_empty() && alike(&h.0, "нет такой", "1").is_empty());
        assert_eq!(alike(&h.0, "2026.12.20-1000", "1"), ["Вера"], "своё имя не предлагаем");
        refuse(&new, "1", "Вера", true).unwrap();
        assert_eq!(alike(&h.0, "2026.12.24-1000", "1"), ["Анна"]);
        // ошибку исправили: дальше Reco подписывает сам
        library::set_name(&h.0.join("2026.12.21-1000"), "1", Some("Анна")).unwrap();
        h.look();
        assert_eq!(h.names("2026.12.24-1000"), some(&["Анна*", ""]));
    }

    #[test]
    fn человек_переименован_везде_и_возвращается() {
        let h = Home::new("rename");
        let new = h.meeting("2026.12.24-1000", &[(ANNA, 60.0), (VERA, 60.0)]);
        let old = h.meeting("2026.12.20-1000", &[(VERA, 40.0), (NEAR, 40.0)]);
        let asked = h.meeting("2026.12.18-1000", &[(MAYBE, 40.0)]);
        library::set_name(&new, "1", Some("Анна")).unwrap();
        h.look();
        refuse(&asked, "1", "Анна", true).unwrap();
        h.look();
        let before = [&new, &old].map(|f| fs::read_to_string(f.join("speakers.json")).unwrap());
        let mut done = rename(&h.0, "Анна", "Анна Липова").unwrap();
        assert_eq!(done.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), h.ids());
        assert_eq!(
            (h.names("2026.12.24-1000"), h.names("2026.12.20-1000")),
            (some(&["Анна Липова", ""]), some(&["", "Анна Липова*"]))
        );
        assert!(fs::read_to_string(old.join("summary.md")).unwrap().contains("- Анна Липова: план"));
        join(&mut done, h.drop(&["Анна"]).changed);
        assert!(stages::state(&asked)["like"].is_null(), "отказ действует и на новое имя");
        let undo: Vec<Value> = done.iter().map(Change::json).collect();
        restore(&h.0, &undo.into()).unwrap();
        assert!(h.drop(&["Анна Липова"]).changed.is_empty());
        assert_eq!([&new, &old].map(|f| fs::read_to_string(f.join("speakers.json")).unwrap()), before);
        assert_eq!(stages::state(&asked)["not"], json!({ "1": ["Анна"] }));
        assert!(rename(&h.0, "Никто", "Кто-то").unwrap().is_empty());
    }

    #[test]
    fn имя_другого_человека_объединяет_двоих() {
        let h = Home::new("merge");
        for (id, name, voice) in [("2026.12.20-1000", "Анна", ANNA), ("2026.12.21-1000", "Аня", MAYBE)] {
            library::set_name(&h.meeting(id, &[(voice, 60.0)]), "1", Some(name)).unwrap();
        }
        let done: Vec<Value> = rename(&h.0, "Аня", "Анна").unwrap().iter().map(Change::json).collect();
        let people = list(&h.0);
        assert_eq!((people.len(), &people[0]["prints"], &people[0]["meetings"]), (1, &2.into(), &2.into()));
        // обратно расходятся те же двое, а не все Анны
        restore(&h.0, &done.into()).unwrap();
        assert_eq!((h.names("2026.12.20-1000"), h.names("2026.12.21-1000")), (some(&["Анна"]), some(&["Аня"])));
    }

    #[test]
    fn сбой_посреди_переименования_возвращает_прежнее() {
        let h = Home::new("broken");
        library::set_name(&h.meeting("2026.12.24-1000", &[(ANNA, 60.0)]), "1", Some("Анна")).unwrap();
        let bad = h.meeting("2026.12.20-1000", &[(ANNA, 60.0)]);
        library::set_name(&bad, "1", Some("Анна")).unwrap();
        fs::write(bad.join("transcript.json"), "{}").unwrap();
        assert!(rename(&h.0, "Анна", "Вера").is_err());
        assert_eq!(h.names("2026.12.24-1000"), some(&["Анна"]));
    }

    #[test]
    fn забытый_голос_не_узнаётся_имена_остаются() {
        let h = Home::new("forget");
        let new = h.meeting("2026.12.24-1000", &[(ANNA, 60.0), (VERA, 60.0)]);
        library::set_name(&new, "1", Some("Анна")).unwrap();
        fs::write(new.join("call.opus"), "звук").unwrap();
        h.meeting("2026.12.20-1000", &[(NEAR, 40.0)]);
        h.look();
        let people = list(&h.0);
        assert_eq!((people.len(), &people[0]["name"], &people[0]["meetings"]), (1, &"Анна".into(), &2.into()));
        assert_eq!(people[0]["sample"], json!({ "id": "2026.12.24-1000", "start": 0, "end": 900 }));
        let removed = forget(&h.0, "Анна").unwrap();
        assert_eq!(removed.as_array().unwrap().len(), 2);
        assert!(list(&h.0).is_empty() && !wanted(&stages::state(&new)), "второй раз отпечаток не снимаем");
        h.meeting("2026.12.18-1000", &[(NEAR, 40.0)]);
        assert!(h.look().changed.is_empty());
        assert_eq!((h.names("2026.12.24-1000"), h.names("2026.12.20-1000")), (some(&["Анна", ""]), some(&["Анна*"])));
        remember(&h.0, &removed).unwrap();
        h.look();
        assert_eq!((list(&h.0).len(), h.names("2026.12.18-1000")), (1, some(&["Анна*"])));
    }
}
