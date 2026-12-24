//! Правка деления руками: одна запись становится двумя или две — одной.
//!
//! Новые папки собираются в стороне, в `.undo` внутри папки встреч, и встают на место разом. Прежние
//! лежат там же, пока правку можно вернуть, а потом уходят в корзину Windows.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reco_core::calendar::Event;
use reco_core::journal::{self, Value, json};
use reco_core::library::{self, read_json};
use reco_core::parts::{self, Found, Report};
use reco_core::settings::Calendar;
use reco_core::stages::{MARK, TRACKS};
use reco_core::talk;
use reco_win::shell;
use reco_win::system::{Com, Local, unix_ms};

use crate::processing::set_event;
use crate::store::name_of;
use crate::wincal;

/// Имя начинается с точки: таких папок не видят ни список встреч, ни очередь.
const UNDO: &str = ".undo";
const PLAN: &str = "plan.json";
/// С таким перерывом встречи ещё можно соединить.
const MAX_GAP: u64 = 30 * 60_000;
/// Возврат предлагает окно, а оно могло закрыться. Старше этого уже никто не вернёт.
const OLD: u64 = 3_600_000;

fn fault(text: &str) -> io::Error {
    io::Error::other(text)
}

/// Перемещает папку. Антивирус и поиск Windows держат свежие файлы доли секунды.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    for _ in 0..30 {
        match fs::rename(from, to) {
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32)) => std::thread::sleep(Duration::from_millis(100)),
            other => return other,
        }
    }
    fs::rename(from, to).map_err(|e| match e.raw_os_error() {
        Some(5 | 32) => fault("файлы встречи заняты другой программой, попробуй ещё раз"),
        _ => e,
    })
}

/// Что сделала правка. Пока `done` не записано, её можно только отменить.
struct Swap {
    /// Папка правки, её имя — ключ для возврата.
    home: PathBuf,
    root: PathBuf,
    was: Vec<String>,
    made: Vec<String>,
    why: &'static str,
}

impl Swap {
    fn plan(root: &Path, why: &'static str, was: &[&str], made: &[&str]) -> io::Result<Self> {
        let all = root.join(UNDO);
        let own = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let mut key = unix_ms();
        while all.join(key.to_string()).exists() {
            key += 1;
        }
        let home = all.join(key.to_string());
        fs::create_dir_all(home.join("was"))?;
        fs::create_dir_all(home.join("new"))?;
        let swap = Self { home, root: root.to_owned(), was: own(was), made: own(made), why };
        swap.note(false)?;
        Ok(swap)
    }

    fn note(&self, done: bool) -> io::Result<()> {
        let plan = json!({ "why": self.why, "was": self.was, "made": self.made, "done": done });
        fs::write(self.home.join(PLAN), plan.to_string())
    }

    fn read(root: &Path, key: &str) -> io::Result<(Self, bool)> {
        let plain = !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit());
        let home = root.join(UNDO).join(key);
        let plan = read_json(&home.join(PLAN)).filter(|_| plain).ok_or_else(|| fault("возвращать уже нечего"))?;
        let names = |v: &Value| {
            let list = v.as_array().into_iter().flatten().filter_map(Value::as_str);
            // за папку встреч имена вести не должны
            list.filter(|n| !n.is_empty() && !n.contains(['/', '\\', ':']) && !n.starts_with('.'))
                .map(str::to_owned)
                .collect()
        };
        let why = if plan["why"] == "merge" { "merge" } else { "split" };
        let swap = Self { home, root: root.to_owned(), was: names(&plan["was"]), made: names(&plan["made"]), why };
        Ok((swap, plan["done"] == true))
    }

    fn key(&self) -> String {
        name_of(&self.home)
    }

    fn fresh(&self, id: &str) -> PathBuf {
        self.home.join("new").join(id)
    }

    /// Ставит новые папки на место прежних.
    fn go(&self) -> io::Result<()> {
        let all = || {
            for id in &self.was {
                rename(&self.root.join(id), &self.home.join("was").join(id))?;
            }
            for id in &self.made {
                rename(&self.fresh(id), &self.root.join(id))?;
            }
            self.note(true)
        };
        all().inspect_err(|_| self.give_up())
    }

    /// Возвращает всё, как было. Прежние папки — это главное, поэтому они идут, даже если новая не убралась.
    fn back(&self) -> io::Result<()> {
        fs::create_dir_all(self.home.join("new"))?;
        for id in &self.made {
            // если на её место прежняя папка ещё не уходила, там не новая встреча, а прежняя
            let ours = !self.was.contains(id) || self.home.join("was").join(id).exists();
            if ours && self.root.join(id).exists() && !self.fresh(id).exists() {
                rename(&self.root.join(id), &self.fresh(id))?;
            }
        }
        for id in &self.was {
            let old = self.home.join("was").join(id);
            if old.exists() {
                rename(&old, &self.root.join(id))?;
            }
        }
        self.clean()
    }

    fn give_up(&self) {
        if let Err(e) = self.back() {
            journal::error("meeting.undo_failed", json!({ "key": self.key(), "text": e.to_string() }));
        }
    }

    /// Убирает папку правки. Прежние встречи к этому времени уже не в ней.
    fn clean(&self) -> io::Result<()> {
        if fs::read_dir(self.home.join("was"))?.next().is_some() {
            return Err(fault("прежние встречи ещё не на месте"));
        }
        // что не удалилось сейчас, уберёт следующая уборка
        if let Err(e) = fs::remove_dir_all(&self.home) {
            journal::warn("meeting.settle_failed", json!({ "key": self.key(), "text": e.to_string() }));
        }
        // пустую общую папку тоже не оставляем
        let _ = fs::remove_dir(self.root.join(UNDO));
        Ok(())
    }

    /// Под каким именем прежняя встреча уходит в корзину. Имя говорит, что это, и восстановленная
    /// оттуда папка — снова встреча.
    fn last_name(&self, id: &str) -> String {
        let end = if self.why == "merge" { "до объединения" } else { "до разделения" };
        let name = format!("{id} {end}");
        let more = (2..).map(|n| format!("{name} {n}"));
        std::iter::once(name.clone()).chain(more).find(|n| !self.root.join(n).exists()).unwrap_or(name)
    }

    /// Убирает прежние папки в корзину.
    fn trash(&self) -> io::Result<usize> {
        let _com = Com::for_windows().map_err(io::Error::other)?;
        let mut count = 0;
        for entry in fs::read_dir(self.home.join("was"))? {
            let old = entry?.path();
            let shown = self.root.join(self.last_name(&name_of(&old)));
            rename(&old, &shown)?;
            if let Err(e) = shell::trash(std::slice::from_ref(&shown)) {
                rename(&shown, &old)?;
                return Err(io::Error::other(e));
            }
            count += 1;
        }
        self.clean()?;
        Ok(count)
    }
}

/// Чем кончилась правка: ключ для возврата и новые встречи.
pub struct Done {
    pub key: String,
    pub made: Vec<String>,
}

impl Done {
    pub fn json(&self) -> Value {
        json!({ "key": self.key, "made": self.made })
    }
}

/// Встреча, которую можно делить и соединять: законченная.
fn finished(root: &Path, id: &str) -> io::Result<PathBuf> {
    let folder = library::folder(root, id)?;
    if folder.join(MARK).exists() || !folder.join("meta.json").is_file() {
        return Err(fault("эта встреча ещё записывается"));
    }
    if reco_core::stages::again(&folder, reco_core::stages::Task::Text).is_some() {
        return Err(fault("эта встреча ждёт новой расшифровки, поправь деление после неё"));
    }
    Ok(folder)
}

struct Talk {
    folder: PathBuf,
    meta: Value,
    segments: Vec<talk::Segment>,
    began: u64,
    end: u64,
}

fn talk_of(root: &Path, id: &str) -> io::Result<Talk> {
    let folder = finished(root, id)?;
    let meta = read_json(&folder.join("meta.json")).ok_or_else(|| fault("meta.json не читается"))?;
    let segments = read_json(&folder.join("transcript.json")).and_then(|t| talk::read(&t));
    let segments = segments.ok_or_else(|| fault("расшифровки ещё нет"))?;
    let began = parts::began(&meta)?;
    let end = began + parts::length_ms(&meta).max(segments.last().map_or(0, |s| s.end));
    Ok(Talk { folder, meta, segments, began, end })
}

/// События календаря вокруг записи. `None` — календарь не ответил или выключен.
fn events(t: &Talk, calendar: &Calendar) -> Option<(Vec<Event>, bool)> {
    const DAY: u64 = 86_400_000;
    if calendar.on { wincal::events(t.began.saturating_sub(DAY / 2), t.end + DAY / 2) } else { None }
}

fn halves(t: &Talk, calendar: &Calendar, events: &[Event], line: usize) -> io::Result<(Option<Found>, Found)> {
    let at = t.began + parts::place(&t.segments, line)?;
    let app = t.meta["process_family"].as_str();
    Ok(parts::events(events, calendar.only.as_deref(), app, &t.meta["calendar"], (t.began, at, t.end)))
}

/// Что показать до деления: с какой реплики начинается вторая встреча и какие темы у обеих в календаре.
/// `line` — реплика, которую выбрал человек, иначе место предлагает Reco.
pub fn hint(root: &Path, id: &str, line: Option<usize>, calendar: &Calendar) -> io::Result<Value> {
    let t = talk_of(root, id)?;
    let events = events(&t, calendar).map(|e| e.0).unwrap_or_default();
    let (line, by) = if let Some(line) = line {
        (line.clamp(1, t.segments.len().max(2) - 1), "line")
    } else {
        let app = t.meta["process_family"].as_str();
        let starts = parts::starts(&events, calendar.only.as_deref(), app, (t.began, t.end));
        let found = parts::guess(&t.segments, t.began, &starts);
        let (line, hint) = found.ok_or_else(|| fault("в этой встрече одна реплика, делить нечего"))?;
        (line, hint.name())
    };
    let (first, second) = halves(&t, calendar, &events, line)?;
    let title = |f: &Found| f.0.as_ref().map(|e| e.title.clone());
    journal::info(
        "meeting.split_hint",
        json!({ "folder": id, "line": line, "lines": t.segments.len(), "by": by, "calendar": second.0.is_some() }),
    );
    // тему, которую дал человек, календарь не заменит
    let own = t.meta["title"].as_str().is_some_and(|s| !s.trim().is_empty());
    Ok(json!({ "line": line, "title": title(&second), "first": first.as_ref().and_then(title).filter(|_| !own) }))
}

/// Делит встречу перед репликой `line`. `start` — её время: по нему видно, что расшифровка та же.
pub fn split(
    root: &Path,
    id: &str,
    (line, start): (usize, u64),
    title: Option<&str>,
    summary: bool,
    calendar: &Calendar,
) -> io::Result<Done> {
    let begun = std::time::Instant::now();
    let t = talk_of(root, id)?;
    if t.segments.get(line).is_none_or(|s| s.start.abs_diff(start) > 1) {
        return Err(fault("расшифровка изменилась, открой деление ещё раз"));
    }
    let moment = t.began + parts::place(&t.segments, line)?;
    let name = Local::from_unix_ms(moment).folder();
    let free = |n: &String| *n != id && !root.join(n).exists();
    let second = std::iter::once(name.clone()).chain((2..).map(|n| format!("{name}-{n}"))).find(free);
    let second = second.expect("имён хватит");
    let calendars = events(&t, calendar);
    let found = calendars.as_ref().map(|(list, all)| Ok::<_, io::Error>((halves(&t, calendar, list, line)?, *all)));
    let found = found.transpose()?;
    // тема, взятая из календаря, остаётся календарной: с ней придут участники
    let own = title.map(str::trim).filter(|t| !t.is_empty());
    let own = own.filter(|t| found.as_ref().is_none_or(|((_, s), _)| s.0.as_ref().is_none_or(|e| e.title != *t)));

    let swap = Swap::plan(root, "split", &[id], &[id, &second])?;
    let work = || {
        let to = [swap.fresh(id), swap.fresh(&second)];
        let iso = |ms: u64| Local::from_unix_ms(ms).iso();
        let report = parts::split(&t.folder, [&to[0], &to[1]], line, own, summary, &iso)?;
        whole(&[&t.folder], &to.iter().map(PathBuf::as_path).collect::<Vec<_>>())?;
        if let Some(((first, second), all)) = &found {
            if let Some(first) = first {
                library::set_event(&to[0], first.0.as_ref(), first.1.as_ref())?;
            }
            set_event(&to[1], second, *all);
        }
        swap.go()?;
        Ok(report)
    };
    let report = finish(&swap, work())?;
    journal::info(
        "meeting.split",
        json!({ "folder": id, "second": second, "line": line, "at_ms": report.at_ms, "lengths_ms": report.lengths_ms,
            "lines": report.lines, "stop_reason": t.meta["stop_reason"], "summary": summary, "own_title": own.is_some(),
            "calendar": found.as_ref().is_some_and(|((_, s), _)| s.0.is_some()), "ms": begun.elapsed().as_millis() as u64 }),
    );
    Ok(Done { key: swap.key(), made: swap.made })
}

/// Соединяет встречу `second` с предыдущей `first`.
pub fn merge(root: &Path, first: &str, second: &str, summary: bool) -> io::Result<Done> {
    let begun = std::time::Instant::now();
    if first == second {
        return Err(fault("это одна и та же встреча"));
    }
    let from = [finished(root, first)?, finished(root, second)?];
    let [a, b] = from.each_ref().map(|f| f.join("transcript.json").is_file());
    let quiet = |f: &Path| {
        let failure = reco_core::stages::failure(f, reco_core::stages::Task::Text);
        failure.is_some_and(|t| t.is_quiet())
    };
    if a != b && !quiet(&from[usize::from(a)]) {
        return Err(fault("одна из встреч ещё не расшифрована, объедини их после расшифровки"));
    }
    let meta = from.each_ref().map(|f| read_json(&f.join("meta.json")).unwrap_or_default());
    let gap = parts::began(&meta[1])?.saturating_sub(parts::began(&meta[0])? + parts::length_ms(&meta[0]));
    if gap > MAX_GAP {
        return Err(fault("между встречами больше получаса, это разные встречи"));
    }
    let swap = Swap::plan(root, "merge", &[first, second], &[first])?;
    let work = || {
        let to = swap.fresh(first);
        let report = parts::merge([&from[0], &from[1]], &to, summary)?;
        whole(&[&from[0], &from[1]], &[&to])?;
        swap.go()?;
        Ok(report)
    };
    let report = finish(&swap, work())?;
    journal::info(
        "meeting.merged",
        json!({ "folder": first, "second": second, "at_ms": report.at_ms, "lengths_ms": report.lengths_ms,
            "lines": report.lines, "gap_ms": gap, "stop_reason": meta[0]["stop_reason"], "summary": summary,
            "ms": begun.elapsed().as_millis() as u64 }),
    );
    Ok(Done { key: swap.key(), made: swap.made })
}

/// При неудаче прежние встречи остаются на месте, начатое убирается.
fn finish(swap: &Swap, result: io::Result<Report>) -> io::Result<Report> {
    result.inspect_err(|e| {
        journal::error("meeting.swap_failed", json!({ "why": swap.why, "folder": swap.was[0], "text": e.to_string() }));
        if swap.home.exists() {
            swap.give_up();
        }
    })
}

/// Сверяет звук: в новых папках его не меньше, чем было. Прежние уйдут в корзину, поэтому верить на слово нельзя.
fn whole(from: &[&Path], to: &[&Path]) -> io::Result<()> {
    let length = |dirs: &[&Path], name: &str| {
        let files = dirs.iter().map(|d| d.join(name)).filter(|p| p.is_file());
        files.map(|p| Ok(reco_core::opus_file::Contents::read(&p)?.samples())).sum::<io::Result<u64>>()
    };
    for name in TRACKS {
        let (was, now) = (length(from, name)?, length(to, name)?);
        // при соединении разделённой записи общий кадр на стыке остаётся один
        if now + u64::from(reco_core::RATE) / 50 < was {
            return Err(fault("новый звук короче прежнего, встречи остались как были"));
        }
    }
    Ok(())
}

/// Возвращает встречи, какими они были до правки. Ответ — их имена.
pub fn undo(root: &Path, key: &str) -> io::Result<Vec<String>> {
    let (swap, _) = Swap::read(root, key)?;
    swap.back()?;
    journal::info("meeting.undone", json!({ "why": swap.why, "folder": swap.was.first(), "made": swap.made }));
    Ok(swap.was)
}

/// Какие встречи затронула правка: новые и прежние.
pub fn touched(root: &Path, key: &str) -> Vec<String> {
    Swap::read(root, key).map(|(s, _)| [s.was, s.made].concat()).unwrap_or_default()
}

/// Под какими именами прежние встречи на миг покажутся среди остальных, уходя в корзину.
pub fn leaving(root: &Path, key: &str) -> Vec<String> {
    Swap::read(root, key).map(|(s, _)| s.was.iter().map(|id| s.last_name(id)).collect()).unwrap_or_default()
}

/// Правку уже не вернут: прежние встречи уходят в корзину. Ответ — новые встречи.
pub fn settle(root: &Path, key: &str) -> io::Result<Vec<String>> {
    let (swap, done) = Swap::read(root, key)?;
    if !done {
        return swap.back().map(|()| Vec::new());
    }
    let count = swap.trash()?;
    journal::info("meeting.settled", json!({ "why": swap.why, "folder": swap.was.first(), "count": count }));
    Ok(swap.made)
}

/// Заканчивает правки, о которых окно не сообщило. `all` — программа только запустилась: возвращать
/// их уже некому, а оборванные сбоем отменяются. Ответ — папки новых встреч.
pub fn tidy(root: &Path, all: bool) -> Vec<PathBuf> {
    let mut made = Vec::new();
    for entry in fs::read_dir(root.join(UNDO)).into_iter().flatten().flatten() {
        let key = entry.file_name().to_string_lossy().into_owned();
        let old = key.parse::<u64>().is_ok_and(|t| t + OLD < unix_ms());
        let result = match Swap::read(root, &key) {
            Ok((swap, false)) if all => {
                journal::warn("meeting.swap_broken", json!({ "why": swap.why, "folder": swap.was.first() }));
                swap.back()
            }
            Ok((_, true)) if all || old => {
                settle(root, &key).map(|ids| made.extend(ids.iter().map(|id| root.join(id))))
            }
            _ => Ok(()),
        };
        if let Err(e) = result {
            journal::warn("meeting.settle_failed", json!({ "key": key, "text": e.to_string() }));
        }
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("reco-swap-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(dir: &Path, text: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("meta.json"), text).unwrap();
    }

    /// Что лежит в папке встреч: имя и содержимое.
    fn seen(root: &Path) -> Vec<(String, String)> {
        let list = fs::read_dir(root).unwrap().map(|e| e.unwrap().path());
        let mut all: Vec<_> =
            list.map(|p| (name_of(&p), fs::read_to_string(p.join("meta.json")).unwrap_or_default())).collect();
        all.sort();
        all
    }

    fn list(all: &[(&str, &str)]) -> Vec<(String, String)> {
        all.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
    }

    #[test]
    fn правка_и_возврат() {
        let root = root("undo");
        put(&root.join("a"), "прежняя");
        let swap = Swap::plan(&root, "split", &["a"], &["a", "b"]).unwrap();
        put(&swap.fresh("a"), "первая");
        put(&swap.fresh("b"), "вторая");
        swap.go().unwrap();
        assert_eq!(seen(&root)[1..], list(&[("a", "первая"), ("b", "вторая")]));
        let key = swap.key();
        assert_eq!(touched(&root, &key), ["a", "a", "b"]);
        assert_eq!(leaving(&root, &key), ["a до разделения"]);
        assert_eq!(undo(&root, &key).unwrap(), ["a"]);
        assert_eq!(seen(&root), list(&[("a", "прежняя")]), "следов правки не осталось");
        assert!(undo(&root, &key).is_err(), "второй раз возвращать нечего");
        for bad in ["", "..", "../a", "a"] {
            assert!(undo(&root, bad).is_err() && settle(&root, bad).is_err(), "{bad}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn оборванная_правка_отменяется_с_любого_места() {
        // соединение: две прежние папки, одна новая с именем первой
        for step in 0..=3 {
            let root = root(&format!("broken{step}"));
            put(&root.join("a"), "первая");
            put(&root.join("b"), "вторая");
            let swap = Swap::plan(&root, "merge", &["a", "b"], &["a"]).unwrap();
            put(&swap.fresh("a"), "вместе");
            let was = |id: &str| (root.join(id), swap.home.join("was").join(id));
            let moves = [was("a"), was("b"), (swap.fresh("a"), root.join("a"))];
            moves.iter().take(step).for_each(|(from, to)| fs::rename(from, to).unwrap());
            assert!(tidy(&root, true).is_empty());
            assert_eq!(seen(&root), list(&[("a", "первая"), ("b", "вторая")]), "обрыв после шага {step}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn занятое_имя_не_портит_чужую_встречу() {
        let root = root("taken");
        put(&root.join("a"), "прежняя");
        let swap = Swap::plan(&root, "split", &["a"], &["a", "b"]).unwrap();
        put(&swap.fresh("a"), "первая");
        put(&swap.fresh("b"), "вторая");
        // пока готовили деление, началась запись с тем же именем
        put(&root.join("b"), "чужая");
        assert!(swap.go().is_err());
        assert_eq!(seen(&root), list(&[("a", "прежняя"), ("b", "чужая")]));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn недавнюю_правку_уборка_не_трогает() {
        let root = root("young");
        put(&root.join("a"), "прежняя");
        let swap = Swap::plan(&root, "split", &["a"], &["a"]).unwrap();
        put(&swap.fresh("a"), "новая");
        swap.go().unwrap();
        assert!(tidy(&root, false).is_empty());
        assert_eq!(undo(&root, &swap.key()).unwrap(), ["a"]);
        fs::remove_dir_all(root).unwrap();
    }
}
