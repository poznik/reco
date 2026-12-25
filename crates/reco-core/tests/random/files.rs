//! Повреждённые файлы встреч и настроек.
//!
//! Питание пропало на середине записи, диск отдал чужие байты, файл поправили руками. Программа
//! не должна от этого падать: в сборке для людей любая паника закрывает её вместе с идущей записью.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::OnceLock;

use reco_core::calendar::{self, Event};
use reco_core::opus_file::{self, Contents, NORMAL, TrackReader, TrackWriter};
use reco_core::settings::Settings;
use reco_core::stages::{self, TRACKS, Task, Want};
use reco_core::{library, parts, people, talk, update};
use serde_json::{Value, json};

use crate::{Dice, Folder, chains};

type Files = Vec<(&'static str, Vec<u8>)>;

/// Файлы целой встречи: с голосами, отпечатками, календарём, неудачей этапа и просьбой повторить.
fn whole() -> &'static Files {
    static FILES: OnceLock<Files> = OnceLock::new();
    FILES.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("reco-whole-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for (n, name) in TRACKS.iter().enumerate() {
            let mut w = TrackWriter::create(&dir.join(name), 1, NORMAL).unwrap();
            let tone = |i: usize| ((i as f32 * 0.1).sin() * 8_000.0) as i16;
            w.write(&(0..16_000 * (9 + n)).map(tone).collect::<Vec<_>>()).unwrap();
            w.finish().unwrap();
        }
        let text = |v: &Value| serde_json::to_vec_pretty(v).unwrap();
        let line = |a: u64, b: u64, who: &str, voice: Option<u32>, text: &str| json!({ "start_ms": a, "end_ms": b, "speaker": who, "voice": voice, "text": text });
        let print = |k: f32| people::pack(&(0..people::SIZE).map(|i| (i as f32 * k).sin()).collect::<Vec<_>>(), 30.0).unwrap();
        let mut state = json!({ "prints": { "by": "ecapa-voxceleb", "voices": { "1": print(0.3), "2": print(0.7) } },
            "like": { "2": "Борис" }, "not": { "1": ["Вера"] }, "again": { "summary": { "via": "codex" } },
            "text": { "tries": 2, "next": 5, "kind": "offline", "text": "нет сети" }, "calendar_checked": true, "picked": true,
            "title": "Черновик" });
        state["calendar"] = json!({ "title": "Планёрка", "event_title": "Планёрка", "start": 1_797_939_000_000u64, "attendees": ["Анна", { "name": "Борис" }] });
        let files = vec![
            ("mic.opus", fs::read(dir.join(TRACKS[0])).unwrap()),
            ("call.opus", fs::read(dir.join(TRACKS[1])).unwrap()),
            (
                "meta.json",
                text(&json!({ "started": "2026-12-22T15:30:00.000+04:00", "ended": "2026-12-22T15:30:10.000+04:00",
                    "duration_seconds": 10, "title": null, "trigger": "auto", "stop_reason": "mic-released", "paused_seconds": 1,
                    "process_family": "a.exe", "start_offset_ms": { "mic": 0, "system": 0 },
                    "calendar": { "title": "Планёрка", "event_title": "Планёрка", "start": 1_797_939_000_000u64, "attendees": ["Анна", { "name": "Борис" }], "link": "https://example.com" },
                    "reco": { "events": [{ "at_ms": 2000, "event": "paused" }, { "at_ms": 3000, "event": "resumed" }],
                        "warnings": ["одно"], "heard_seconds": { "mic": 5, "call": 9 }, "other_event": { "title": "Х", "start": 1_797_939_000_000u64 },
                        "mic": { "file": { "duration_ms": 9000 } }, "call": { "file": { "duration_ms": 10_000 } } } })),
            ),
            (
                "speakers.json",
                text(&json!({ "names": { "me": "Мира" }, "sources": { "me": "settings", "voices": { "2": "voice" } }, "voices": { "1": "Анна", "2": "Борис" } })),
            ),
            (
                "transcript.json",
                text(&json!({ "engine": "движок", "model": "gigaam-v4", "created": "сейчас", "segments": [
                    line(500, 2000, "them", Some(1), "Привет."), line(2100, 4000, "me", None, "Здравствуй."),
                    line(5000, 7000, "them", Some(2), "Начнём."), line(7100, 9500, "them", Some(1), "Да, начнём.")] })),
            ),
            ("transcript.md", "# Встреча\n\n**[0:00] Анна:** Привет.\n".into()),
            ("summary.md", "## Решения\n- Начать.\n\n## Задачи\nНет.\n".into()),
            (".reco.json", text(&state)),
        ];
        fs::remove_dir_all(dir).unwrap();
        files
    })
}

fn put(dir: &Path, files: &Files) {
    fs::create_dir_all(dir).unwrap();
    for (name, bytes) in files {
        fs::write(dir.join(name), bytes).unwrap();
    }
}

/// Значение не того вида или с числом на краю.
fn odd(d: &mut Dice) -> Value {
    let far = [0u64, 1, u64::MAX, i64::MAX as u64, 1 << 53, 4_000_000_000_000_000_000];
    match d.of(0, 11) {
        0 => Value::Null,
        1 => json!(d.chance(50)),
        2 => json!(d.pick(&far)),
        3 => json!(-(d.of(1, 1 << 40) as i64)),
        4 => json!(1.0e300),
        5 => json!(0.5),
        6 => json!(""),
        7 => json!("я\u{0}\u{feff}🙂 ../..\\:"),
        8 => json!([]),
        9 => json!({}),
        10 => json!([null, {}, "а", 7, []]),
        _ => json!({ "1": null, "voices": 3, "title": [], "name": {} }),
    }
}

/// Все места в JSON.
fn places(v: &Value, here: &mut Vec<String>, out: &mut Vec<String>) {
    out.push(here.concat());
    let mut step = |key: String, v: &Value| {
        here.push(format!("/{}", key.replace('~', "~0").replace('/', "~1")));
        places(v, here, out);
        here.pop();
    };
    match v {
        Value::Object(m) => m.iter().for_each(|(k, v)| step(k.clone(), v)),
        Value::Array(a) => a.iter().enumerate().for_each(|(i, v)| step(i.to_string(), v)),
        _ => {}
    }
}

/// Портит один файл и говорит, как.
fn spoil(d: &mut Dice, bytes: &mut Vec<u8>, json: bool) -> &'static str {
    if json && d.chance(70) {
        let Ok(mut v) = serde_json::from_slice::<Value>(bytes) else { return "уже испорчен" };
        for _ in 0..d.of(1, 3) {
            let mut all = Vec::new();
            places(&v, &mut Vec::new(), &mut all);
            // весь файл целиком меняется реже, чем его части
            let place = if d.chance(5) { String::new() } else { d.pick(&all).clone() };
            let new = odd(d);
            *v.pointer_mut(&place).unwrap() = new;
        }
        *bytes = serde_json::to_vec(&v).unwrap();
        return "не то значение";
    }
    let len = bytes.len();
    if len == 0 {
        return "уже пуст";
    }
    match d.of(0, 5) {
        0 => {
            bytes.truncate(d.index(len));
            "обрезан"
        }
        1 => {
            bytes.fill(0);
            "одни нули"
        }
        2 => {
            // хвост не успел попасть на диск
            let from = d.index(len);
            bytes[from..].fill(0);
            "хвост из нулей"
        }
        3 => {
            for _ in 0..d.of(1, 30) {
                let i = d.index(len);
                bytes[i] = d.roll() as u8;
            }
            "случайные байты"
        }
        4 => {
            let (from, n) = (d.index(len), d.of(1, 4_000) as usize);
            let piece = bytes[from..(from + n).min(len)].to_vec();
            let to = d.index(len);
            bytes.splice(to..to, piece);
            "кусок повторён"
        }
        _ => {
            for b in bytes.iter_mut() {
                *b = d.roll() as u8;
            }
            "чужие байты"
        }
    }
}

fn iso(ms: u64) -> String {
    format!("2026-12-22T15:30:{:02}.{:03}+04:00", ms / 1000 % 60, ms % 1000)
}

type Job = (&'static str, Box<dyn Fn(&Path, &Path, &mut Dice) + Sync>);

/// Всё, что Reco и окно делают с готовой встречей. `root` — папка записей, `dir` — испорченная встреча.
fn jobs() -> Vec<Job> {
    fn job(name: &'static str, work: impl Fn(&Path, &Path, &mut Dice) + Sync + 'static) -> Job {
        (name, Box::new(work))
    }
    let id = |dir: &Path| dir.file_name().unwrap().to_string_lossy().into_owned();
    let event = || {
        Event::read(
            &json!({ "key": "к", "title": "Обзор", "start": 1_797_939_000_000u64, "end": 1_797_939_900_000u64, "people": ["Анна"] }),
        )
    };
    vec![
        job("список", |root, _, _| {
            // соседняя целая встреча видна, что бы ни случилось с этой
            assert!(library::list(root).iter().any(|c| c["id"] == GOOD), "целая встреча пропала из списка");
        }),
        job("встреча", move |root, dir, _| drop(library::meeting(root, &id(dir)))),
        job("поиск", |root, _, _| {
            assert!(
                library::search(root, "начнём").iter().any(|h| h.to_string().contains(GOOD)),
                "поиск не дошёл до целой"
            );
            library::said(root, "Анна", "привет");
        }),
        job("люди", |root, _, _| {
            people::list(root);
            people::recognize(root, &|_| false, &BTreeSet::new());
        }),
        job("забыть голос", |root, _, _| {
            if let Ok(removed) = people::forget(root, "Анна") {
                let _ = people::remember(root, &removed);
            }
            let _ = people::hush(root);
        }),
        job("отказ от имени", |_, dir, d| drop(people::refuse(dir, "1", "Анна", d.chance(70)))),
        job("отпечатки", |_, dir, _| drop(people::store(dir, &json!({ "1": null })))),
        job("этапы", |_, dir, d| {
            let want = Want { voices: d.chance(50), summary: d.chance(50) };
            stages::step(dir, want, 1_800_000_000);
            for task in [Task::Text, Task::Summary, Task::Voices] {
                stages::again(dir, task);
                let _ = stages::failure(dir, task);
                let _ = stages::fail(dir, task, "offline", "нет сети", true, 1_800_000_000);
                let _ = stages::ask_again(dir, task, json!({}));
                let _ = stages::clear(dir, task);
                let _ = stages::done(dir, task);
            }
        }),
        job("имя встречи", move |_, dir, d| {
            library::name_now(dir);
            library::title(dir);
            library::is_picked(dir);
            library::needs_event(dir);
            let _ = library::set_title(dir, d.chance(50).then_some("Новая тема"));
            let _ = library::set_event(dir, event().as_ref(), None);
            let _ = library::swap_event(dir);
            let _ = library::drop_other(dir);
            let _ = library::choose_title(dir, "Тема");
            if let Ok(was) = library::choose_event(dir, event().map(|e| e.json()).as_ref()) {
                let _ = library::put_back(dir, &was);
            }
            let _ = library::forget_pick(dir);
            let _ = library::take_draft(dir, &mut json!({ "reco": {} }));
        }),
        job("имя собеседника", |_, dir, d| {
            library::names_of(dir);
            library::name_of(dir, "1");
            for who in ["me", "them", "1", "2"] {
                if let Ok(undo) = library::set_name(dir, who, d.chance(70).then_some("Глеб")) {
                    let _ = library::restore(dir, &undo);
                }
            }
        }),
        job("итоги", |_, dir, _| {
            let sections = library::sections(&fs::read_to_string(dir.join("summary.md")).unwrap_or_default());
            let _ = library::set_summary(dir, &sections.into());
        }),
        job("сохранить в файл", move |root, dir, d| {
            let _ = library::export(root, &id(dir), d.chance(80), d.chance(80), d.chance(50));
        }),
        job("деление", |root, dir, d| {
            let to = [root.join(".a"), root.join(".b")];
            let done = parts::split(dir, [&to[0], &to[1]], d.of(0, 5) as usize, Some("Ретро"), d.chance(50), &iso);
            if done.is_ok() {
                let _ = parts::merge([&to[0], &to[1]], &root.join(".c"), true);
            }
        }),
        job("соединение", |root, dir, d| {
            let good = root.join(GOOD);
            let pair = if d.chance(50) { [dir, good.as_path()] } else { [good.as_path(), dir] };
            let _ = parts::merge(pair, &root.join(".d"), d.chance(50));
        }),
        job("место деления", |_, dir, _| {
            let segments =
                library::read_json(&dir.join("transcript.json")).and_then(|t| talk::read(&t)).unwrap_or_default();
            let meta = library::read_json(&dir.join("meta.json")).unwrap_or_default();
            parts::length_ms(&meta);
            if let Ok(began) = parts::began(&meta) {
                parts::guess(&segments, began, &[began + 5_000]);
            }
            for line in 0..=segments.len() {
                let _ = parts::place(&segments, line);
            }
        }),
        job("прослушивание", |_, dir, d| {
            for name in TRACKS {
                let path = dir.join(name);
                let Ok(contents) = Contents::read(&path) else { continue };
                contents.outline(d.of(1, 200) as usize);
                let mut out = Vec::new();
                for at in [0, d.of(0, 200_000), contents.samples()] {
                    if let Ok(mut track) = TrackReader::open_at(&path, &contents, at) {
                        out.clear();
                        track.read(at..at.saturating_add(16_000), &mut out);
                        assert!(out.len() <= 16_000);
                    }
                }
            }
        }),
        job("расшифровка", |_, dir, _| {
            for name in TRACKS {
                let Ok(mut track) = TrackReader::open(&dir.join(name)) else { continue };
                let (mut out, mut at) = (Vec::new(), 0);
                // кусками по секунде, как читает обработка; больше минуты в десяти секундах быть не может
                while at < 60 * 16_000 {
                    out.clear();
                    track.read(at..at + 16_000, &mut out);
                    if out.is_empty() {
                        break;
                    }
                    at += 16_000;
                }
                track.position();
            }
        }),
        job("деление дорожки", |root, dir, d| {
            let to = [root.join(".1.opus"), root.join(".2.opus")];
            for name in TRACKS {
                let _ = opus_file::split(&dir.join(name), [&to[0], &to[1]], d.of(0, 200_000));
                let _ = opus_file::join(
                    &root.join(".3.opus"),
                    Some(&dir.join(name)),
                    Some(&root.join(GOOD).join(name)),
                    d.of(0, 200_000),
                );
            }
        }),
        job("спасение записи", |_, dir, _| {
            for name in TRACKS {
                let path = dir.join(name);
                let before = fs::read(&path).unwrap_or_default();
                let done = opus_file::recover(&path);
                let after = fs::read(&path).unwrap_or_default();
                match done {
                    // целое начало не тронуто, повторная проверка ничего не меняет
                    Ok(r) => {
                        assert_eq!(before.len() as u64, after.len() as u64 + r.cut_bytes);
                        assert!(before.starts_with(&after));
                        assert_eq!(opus_file::recover(&path).unwrap().cut_bytes, 0);
                    }
                    Err(_) => assert_eq!(before, after, "негодный файл изменён"),
                }
            }
        }),
        job("старый звук", |_, dir, _| {
            let later = std::time::SystemTime::now() + std::time::Duration::from_secs(100 * 86_400);
            let _ = stages::forget_audio(dir, 14, later);
        }),
    ]
}

const GOOD: &str = "2026.12.22-1530";
const BAD: &str = "2026.12.22-1600";

#[test]
fn испорченная_встреча_никого_не_роняет() {
    let jobs = jobs();
    chains(600, |d| {
        let root = Folder::make();
        put(&root.0.join(GOOD), whole());
        let mut files = whole().clone();
        let mut story = Vec::new();
        for _ in 0..d.of(1, 2) {
            let n = d.index(files.len());
            let (name, bytes) = &mut files[n];
            let how = spoil(d, bytes, name.ends_with(".json"));
            story.push(format!("{name}: {how}"));
        }
        if d.chance(15) {
            let gone = files.swap_remove(d.index(files.len())).0;
            story.push(format!("{gone}: удалён"));
        }
        let dir = root.0.join(BAD);
        put(&dir, &files);
        let now = Cell::new("");
        // каждое дело — на той же испорченной встрече, но в случайном порядке: одно портит вход другому
        let done = catch_unwind(AssertUnwindSafe(|| {
            for _ in 0..4 {
                let (name, work) = d.pick(&jobs);
                now.set(name);
                work(&root.0, &dir, d);
            }
        }));
        let named: Vec<_> = files
            .iter()
            .filter(|(n, b)| n.ends_with(".json") && b.len() < 3_000)
            .map(|(n, b)| format!("{n} = {}", String::from_utf8_lossy(b)))
            .collect();
        assert!(
            done.is_ok(),
            "упало дело «{}»; {story:?}\n{}",
            now.get(),
            if story.iter().any(|s| s.contains("json")) { named.join("\n") } else { String::new() }
        );
        for (name, bytes) in whole() {
            if name.ends_with(".opus") {
                assert!(
                    fs::read(root.0.join(GOOD).join(name)).is_ok_and(|b| b == *bytes),
                    "звук соседней встречи изменён"
                );
            }
        }
    });
}

#[test]
fn испорченные_настройки_не_мешают_запуску() {
    let full = json!({ "apps": ["a.exe", "b.exe"], "meetings": "C:\\x", "tail_seconds": 20, "min_seconds": 10, "mic": "М", "capture": "app",
        "quality": "high", "process": true, "user_name": "Мира", "model": "gigaam-v4", "voices": true, "know": true, "threads": 4,
        "summary": { "via": "codex", "model": null }, "summary_backup": { "via": "ollama" }, "keep_audio_days": 14,
        "hooks": [{ "event": "summary.ready", "run": "cmd" }], "hook_seconds": 60, "calendar": true, "calendars": ["к"],
        "setup_done": true, "widget": true, "update_auto": true, "update_every": "week", "quiet_until": 5, "log": "debug" });
    chains(1_000, |d| {
        let root = Folder::make();
        let path = root.0.join("settings.json");
        let mut bytes = serde_json::to_vec_pretty(&full).unwrap();
        let how = spoil(d, &mut bytes, true);
        fs::write(&path, &bytes).unwrap();
        let story = format!("{how}: {}", String::from_utf8_lossy(&bytes));
        Settings::peek(path.clone()).view();
        let (mut s, broken) =
            Settings::load(path.clone()).unwrap_or_else(|e| panic!("Reco не запустится: {e}; {story}"));
        if broken.is_some() {
            assert_eq!(
                fs::read(path.with_extension("broken.json")).unwrap(),
                bytes,
                "испорченные настройки не отложены"
            );
        }
        s.view();
        let rules = s.rules();
        assert!(
            rules.tail_ms <= 3_600_000 && rules.min_ms <= 3_600_000,
            "созвон не закончится никогда: {rules:?}; {story}"
        );
        assert!((1..=3_600).contains(&s.processing().hook_seconds), "хук не остановить; {story}");
        assert!(s.processing().keep_days.is_none_or(|n| n <= 3_650), "{story}");
        drop((s.log(), s.quiet_until(), s.sound(), s.calendar(), s.updates(), s.widget(), s.setup_done()));
        s.set_apps(&["c.exe".into()]).unwrap();
        s.change(json!({ "tail_seconds": 7 }).as_object().unwrap()).unwrap();
        let (s, broken) = Settings::load(path).unwrap();
        assert!(broken.is_none() && s.apps() == ["c.exe"] && s.rules().tail_ms == 7_000);
    });
}

#[test]
fn чужие_ответы_не_роняют() {
    let event = json!({ "key": "к", "calendar": "1", "title": "Обзор", "start": 1_797_939_000_000u64, "end": 1_797_939_900_000u64, "people": ["Анна"],
        "link": "https://example.com", "all_day": false, "free": false, "declined": false, "accepted": true });
    let saved = update::Update::new("0.1.9", &Value::Null).save();
    chains(1_000, |d| {
        let mut list = Vec::new();
        for _ in 0..d.of(0, 4) {
            let mut bytes = serde_json::to_vec(&event).unwrap();
            spoil(d, &mut bytes, true);
            list.extend(serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| Event::read(&v)));
        }
        let (start, at) = (1_797_939_000_000, 1_797_939_000_000 + d.of(0, 3_600_000));
        calendar::pick(&list, None, Some("a.exe"), None, at, Some(at + 60_000));
        calendar::pick(&list, None, None, None, at, None);
        calendar::around(&list, None, at);
        calendar::is_next(&list, None, None, start, at);
        parts::starts(&list, None, None, (start, at + 60_000));
        list.iter().for_each(|e| drop(e.json()));
        let mut bytes = serde_json::to_vec(&saved).unwrap();
        spoil(d, &mut bytes, true);
        let mut state = update::Update::new("0.1.9", &serde_json::from_slice(&bytes).unwrap_or_default());
        let manifest = json!({ "version": "0.2.0" });
        let mut bytes = serde_json::to_vec(&manifest).unwrap();
        spoil(d, &mut bytes, true);
        let now = d.of(0, 2_000_000_000);
        state.answered(now, serde_json::from_slice(&bytes).ok().as_ref(), "windows");
        state.next(now, update::Plan { auto: d.chance(50), every: update::Every::Day }, d.chance(50));
        state.wait(now, update::Plan { auto: true, every: update::Every::Day });
        drop((state.look(), state.checked(), state.save()));
        let text: String =
            (0..d.of(0, 30)).map(|_| *d.pick(&['2', '0', '-', ':', 'T', '+', '.', 'я', 'Z', ' '])).collect();
        calendar::unix_ms(&text);
        update::numbers(&text);
        update::Every::of(&text);
    });
}
