//! Папка встречи. Имена файлов и поля — как у Amanu для Windows: их читают внешние программы.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use reco_core::stages::{FILE, MARK, TRACKS};
use reco_core::{TICKS_PER_SEC, files, journal, library, opus_file};
use reco_win::system::{Local, now, unix_ms};
use serde_json::{Value, json};

use crate::say;

pub struct Folder {
    pub path: PathBuf,
    /// Открыт без общего доступа: другой экземпляр видит, что запись живая.
    mark: Option<File>,
    info: Value,
    /// На сколько часы системы впереди счётчика времени, мс. Их могут перевести посреди встречи,
    /// и тогда она закончилась бы раньше, чем началась.
    clock_ms: i64,
}

const MS: i64 = TICKS_PER_SEC / 1000;

fn exclusive(path: &Path, create: bool) -> io::Result<File> {
    OpenOptions::new().read(true).write(true).create_new(create).share_mode(0).open(path)
}

impl Folder {
    /// `app` — программа созвона, `None` — запись вручную. `at` — когда началась встреча, мс Unix.
    pub fn create(out: &Path, app: Option<&str>, at: u64) -> io::Result<Self> {
        fs::create_dir_all(out)?;
        let started = Local::from_unix_ms(at);
        let name = started.folder();
        let mut path = out.join(&name);
        let mut n = 2;
        while let Err(e) = fs::create_dir(&path) {
            if e.kind() != io::ErrorKind::AlreadyExists {
                return Err(e);
            }
            path = out.join(format!("{name}-{n}"));
            n += 1;
        }
        let info = json!({
            "started": started.iso(), "started_unix_ms": at, "process_family": app,
            "trigger": if app.is_some() { "mic-activity" } else { "manual" },
        });
        let mark = exclusive(&path.join(MARK), true).and_then(|mut mark| {
            mark.write_all(info.to_string().as_bytes())?;
            mark.sync_all()?;
            Ok(mark)
        });
        match mark {
            Ok(mark) => Ok(Self { path, mark: Some(mark), info, clock_ms: unix_ms() as i64 - now() / MS }),
            Err(e) => {
                // попытки повторяются, пока диск полон, и каждая оставляла бы пустую папку
                let _ = clear(&path);
                Err(e)
            }
        }
    }

    /// Момент по часам, какими они были в начале встречи, мс Unix.
    pub fn wall_ms(&self, time: i64) -> u64 {
        (self.clock_ms + time / MS).max(0) as u64
    }

    /// `ended` — когда встреча закончилась, мс Unix.
    pub fn commit(mut self, ended: u64, length: Length, reason: &str, source: &str, details: Value) -> io::Result<()> {
        write_meta(&self.path, &self.info, &Local::from_unix_ms(ended).iso(), length, reason, source, details)?;
        self.mark = None;
        files::remove(&self.path.join(MARK))
    }

    /// Удаляет запись. Не вышло сразу — метка скажет, что её надо удалить, а не спасать.
    pub fn discard(mut self) -> io::Result<()> {
        if let Some(mut mark) = self.mark.take() {
            self.info[UNWANTED] = true.into();
            let text = self.info.to_string();
            let _ = mark.rewind().and_then(|()| mark.write_all(text.as_bytes())).and_then(|()| mark.sync_all());
        }
        clear(&self.path)
    }
}

/// Стоит в метке записи, которую человек попросил не сохранять.
const UNWANTED: &str = "unwanted";

/// Удаляет только то, что создала сама запись. Метка уходит последней: пока она есть, удаление повторится.
fn clear(dir: &Path) -> io::Result<()> {
    for name in TRACKS.iter().chain([&FILE, &"meta.json.tmp", &MARK]) {
        files::remove(&dir.join(name))?;
    }
    files::patiently(|| fs::remove_dir(dir))
}

/// Длина записи. Пауза в неё входит: на дорожках в это время тишина.
#[derive(Clone, Copy)]
pub struct Length {
    pub ms: u64,
    pub paused_ms: u64,
}

fn write_meta(
    dir: &Path,
    info: &Value,
    ended: &str,
    length: Length,
    reason: &str,
    source: &str,
    details: Value,
) -> io::Result<()> {
    let mut meta = json!({
        "started": info["started"],
        "ended": ended,
        "duration_seconds": length.ms / 1000,
        "title": null,
        "trigger": info["trigger"],
        "stop_reason": reason,
        "paused_seconds": length.paused_ms / 1000,
        "platform": "windows",
        "process_family": info["process_family"],
        "system_audio": source,
        "files": { "mic": TRACKS[0], "system": TRACKS[1] },
        "start_offset_ms": { "mic": 0, "system": 0 },
        "reco": details,
    });
    library::in_turn(|| {
        // тему и встречу календаря узнают ещё во время записи
        if let Err(e) = library::take_draft(dir, &mut meta) {
            journal::error("meeting.draft_failed", json!({ "folder": name_of(dir), "text": e.to_string() }));
        }
        let temp = dir.join("meta.json.tmp");
        let mut f = File::create(&temp)?;
        f.write_all(serde_json::to_string_pretty(&meta)?.as_bytes())?;
        f.sync_all()?;
        drop(f);
        files::replace(&temp, &dir.join("meta.json"))
    })
}

/// Имя папки без пути: путь выдаёт имя пользователя.
pub fn name_of(dir: &Path) -> String {
    dir.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Чем кончилось спасение оборванных записей.
#[derive(Debug, Default)]
pub struct Rescued {
    /// Спасённые встречи и программы, в которых они шли.
    pub saved: Vec<(PathBuf, Option<String>)>,
    /// Папки, которые не поддались, и почему.
    pub failed: Vec<(String, String)>,
    /// Записи, которые кто-то держит: они идут прямо сейчас.
    pub live: Vec<PathBuf>,
}

enum Fate {
    Live,
    /// В записи ничего нет или её просили не сохранять.
    Cleared,
    /// Программа созвона. `None` — запись вручную.
    Saved(Option<String>),
}

/// Короче этого спасать нечего: встреча в ноль секунд только мешает в списке.
const SHORTEST_MS: u64 = 1_000;

/// Закрывает записи, оборванные сбоем. Живые записи другого экземпляра пропускает.
///
/// Папка, которая не поддалась, остаётся с меткой до следующего раза и другим не мешает: из-за неё
/// раньше не запускалась вся автозапись.
pub fn recover_all(out: &Path, except: &[&Path]) -> io::Result<Rescued> {
    let mut rescued = Rescued::default();
    for entry in fs::read_dir(out)? {
        let Ok(dir) = entry.map(|e| e.path()) else { continue };
        if except.contains(&dir.as_path()) || !dir.join(MARK).is_file() {
            continue;
        }
        match recover(&dir) {
            Ok(Fate::Live) => rescued.live.push(dir),
            Ok(Fate::Cleared) => {}
            Ok(Fate::Saved(app)) => rescued.saved.push((dir, app)),
            Err(e) => {
                say(format!("Запись {} не восстановлена: {e}", dir.display()));
                rescued.failed.push((name_of(&dir), e.to_string()));
            }
        }
    }
    Ok(rescued)
}

/// Метка записи, в которой точно есть время начала. Если питание пропало вместе с её содержимым, время даёт
/// дата создания самого файла: без начала встречу не примут внешние программы и нельзя разделить.
fn began(mark: &File, read: Value) -> Value {
    let mut info = if read.is_object() { read } else { json!({}) };
    let known = info["started"].is_string() && info["started_unix_ms"].as_u64().is_some_and(|ms| ms <= unix_ms());
    if !known && let Ok(made) = mark.metadata().and_then(|m| m.created()) {
        let ms = made.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        info["started"] = Local::from_unix_ms(ms).iso().into();
        info["started_unix_ms"] = ms.into();
    }
    if !info["trigger"].is_string() {
        info["trigger"] = "mic-activity".into();
    }
    info
}

fn recover(dir: &Path) -> io::Result<Fate> {
    let mark_path = dir.join(MARK);
    let Ok(mark) = exclusive(&mark_path, false) else { return Ok(Fate::Live) };
    let read: Value = serde_json::from_reader(&mark).unwrap_or_default();
    let unwanted = read[UNWANTED] == true;
    let info = began(&mark, read);
    let app = info["process_family"].as_str();
    if library::read_json(&dir.join("meta.json")).is_some_and(|m| m["ended"].is_string()) && !unwanted {
        // встреча сохранена целиком, не удалилась только метка
        drop(mark);
        files::remove(&mark_path)?;
        return Ok(Fate::Saved(app.map(str::to_owned)));
    }
    let mut longest = 0;
    let mut tracks = Vec::new();
    // дорожка с байтами, которые не читаются, — не пустая: её может разобрать человек
    let mut empty = true;
    for name in TRACKS {
        let path = dir.join(name);
        let bytes = path.metadata().map_or(0, |m| m.len());
        let track = if unwanted { Err(io::ErrorKind::NotFound.into()) } else { opus_file::recover(&path) };
        empty &= unwanted || bytes == 0 || track.as_ref().is_ok_and(|t| t.duration_ms < SHORTEST_MS);
        match track {
            Ok(r) => {
                longest = longest.max(r.duration_ms);
                tracks.push(json!({ "file": name, "duration_ms": r.duration_ms, "cut_bytes": r.cut_bytes }));
            }
            Err(e) => tracks.push(json!({ "file": name, "error": e.to_string() })),
        }
    }
    if empty {
        drop(mark);
        clear(dir)?;
        journal::info("recording.cleared", json!({ "folder": name_of(dir), "unwanted": unwanted }));
        return Ok(Fate::Cleared);
    }
    let source = app.map_or("all".into(), |a| format!("app: {a}"));
    // без времени конца внешние программы встречу не примут
    let ended = info["started_unix_ms"].as_u64().map(|t| Local::from_unix_ms(t + longest).iso());
    let ended = ended.as_deref().or(info["started"].as_str()).unwrap_or_default();
    let details = json!({ "tracks": tracks });
    let length = Length { ms: longest, paused_ms: 0 };
    write_meta(dir, &info, ended, length, "recovered", &source, details.clone())?;
    journal::warn("recording.recovered", json!({ "folder": name_of(dir), "app": app, "tracks": details["tracks"] }));
    drop(mark);
    files::remove(&mark_path)?;
    say(format!("Восстановлена запись {}: {:.1} с", dir.display(), longest as f64 / 1000.0));
    Ok(Fate::Saved(app.map(str::to_owned)))
}

/// Копирует папку встречи. Пока копия неполная, её имя начинается с точки, и её никто не видит.
/// `finish` дописывает своё до того, как встреча появится в списке.
pub fn copy_folder(from: &Path, to: &Path, finish: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let temp = to.with_file_name(format!(".{}", name_of(to)));
    if temp.exists() {
        fs::remove_dir_all(&temp)?;
    }
    fs::create_dir_all(&temp)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            fs::copy(entry.path(), temp.join(entry.file_name()))?;
        }
    }
    finish(&temp)?;
    files::replace(&temp, to)
}

#[cfg(test)]
mod tests {
    use reco_core::opus_file::{NORMAL, TrackWriter};

    use super::*;

    /// Папка оборванной записи с двумя дорожками по `ms` миллисекунд.
    fn torn(root: &Path, id: &str, mark: &str, ms: usize) -> PathBuf {
        let dir = root.join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(MARK), mark).unwrap();
        for name in TRACKS {
            let mut track = TrackWriter::create(&dir.join(name), 1, NORMAL).unwrap();
            track.write(&vec![0i16; 16 * ms]).unwrap();
            track.finish().unwrap();
        }
        dir
    }

    const INFO: &str = r#"{"started":"2026-12-25T09:00:00.000+04:00","started_unix_ms":1798174800000,"process_family":"a.exe","trigger":"mic-activity"}"#;

    #[test]
    fn спасение_повторяется_и_ничего_не_забывает() {
        let root = std::env::temp_dir().join(format!("reco-again-{}", std::process::id()));
        let full = torn(&root, "2026.12.25-0900", INFO, 3_000);
        let short = torn(&root, "2026.12.25-0901", INFO, 200);
        let spoiled = torn(&root, "2026.12.25-0902", INFO, 200);
        fs::write(spoiled.join(TRACKS[0]), "не звук, но и не пусто").unwrap();
        let unwanted = torn(&root, "2026.12.25-0903", &INFO.replace('}', r#","unwanted":true}"#), 3_000);
        let live = torn(&root, "2026.12.25-0904", INFO, 3_000);
        let mark = exclusive(&live.join(MARK), false).unwrap();
        // места нет: итог встречи не записать
        fs::create_dir(full.join("meta.json.tmp")).unwrap();
        let first = recover_all(&root, &[]).unwrap();
        assert_eq!((first.failed.len(), first.live.as_slice()), (1, &[live.clone()][..]), "{first:?}");
        assert_eq!(first.saved, [(spoiled.clone(), Some("a.exe".into()))]);
        assert!(!short.exists() && !unwanted.exists() && full.join(MARK).exists());
        // место появилось, а живая запись закрыта целиком, осталась только метка
        fs::remove_dir(full.join("meta.json.tmp")).unwrap();
        drop(mark);
        fs::write(live.join("meta.json"), r#"{"ended":"2026-12-25T09:05:00.000+04:00","title":"Тема"}"#).unwrap();
        let second = recover_all(&root, &[]).unwrap();
        assert_eq!(second.saved.len(), 2, "{second:?}");
        assert!(second.failed.is_empty() && second.live.is_empty());
        assert_eq!(library::read_json(&live.join("meta.json")).unwrap()["title"], "Тема");
        assert_eq!(library::read_json(&full.join("meta.json")).unwrap()["duration_seconds"], 3);
        assert!([&full, &spoiled, &live].iter().all(|d| !d.join(MARK).exists()));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn перевод_часов_не_ставит_конец_раньше_начала() {
        let root = std::env::temp_dir().join(format!("reco-clock-{}", std::process::id()));
        let mut folder = Folder::create(&root, Some("a.exe"), unix_ms()).unwrap();
        assert!(folder.wall_ms(now()).abs_diff(unix_ms()) < 100);
        // встреча началась, когда часы спешили на час, потом их поправили
        folder.clock_ms += 3_600_000;
        let started = unix_ms() + 3_600_000;
        folder.info["started"] = Local::from_unix_ms(started).iso().into();
        let (dir, ended) = (folder.path.clone(), folder.wall_ms(now() + 60_000 * MS));
        folder.commit(ended, Length { ms: 60_000, paused_ms: 0 }, "call-ended", "app: a.exe", json!({})).unwrap();
        let meta = library::read_json(&dir.join("meta.json")).unwrap();
        fs::remove_dir_all(&root).unwrap();
        let time = |key: &str| meta[key].as_str().and_then(reco_core::calendar::unix_ms).unwrap();
        assert!((time("ended") - time("started")).abs_diff(60_000) < 200, "{meta}");
    }

    #[test]
    fn ненужная_запись_удаляется_и_со_второго_раза() {
        let root = std::env::temp_dir().join(format!("reco-discard-{}", std::process::id()));
        let folder = Folder::create(&root, Some("a.exe"), 1_798_174_800_000).unwrap();
        let (dir, track) = (folder.path.clone(), folder.path.join(TRACKS[0]));
        // файл держат так долго, что сразу его не удалить
        let held = OpenOptions::new().write(true).create_new(true).share_mode(3).open(&track).unwrap();
        assert!(folder.discard().is_err() && dir.join(MARK).exists());
        drop(held);
        let done = recover_all(&root, &[]).unwrap();
        assert!(done.saved.is_empty() && done.failed.is_empty() && !dir.exists(), "{done:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn одна_испорченная_папка_не_мешает_остальным() {
        let root = std::env::temp_dir().join(format!("reco-recover-{}", std::process::id()));
        for id in ["2026.12.25-0900", "2026.12.25-1000"] {
            torn(&root, id, INFO, 2_000);
        }
        // на месте временного файла папка: записать итог этой встречи нельзя
        fs::create_dir(root.join("2026.12.25-0900").join("meta.json.tmp")).unwrap();
        let result = recover_all(&root, &[]).unwrap();
        let saved = |id: &str| root.join(id).join("meta.json").exists();
        let (first, second) = (saved("2026.12.25-0900"), saved("2026.12.25-1000"));
        let kept = root.join("2026.12.25-0900").join(MARK).exists();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!((result.saved.len(), result.failed.len()), (1, 1), "{result:?}");
        assert!(!first && second && kept, "первая {first}, вторая {second}, метка первой цела: {kept}");
    }

    #[test]
    fn время_начала_есть_и_без_метки() {
        let root = std::env::temp_dir().join(format!("reco-mark-{}", std::process::id()));
        let whole = r#"{"started":"2026-12-25T09:00:00.000+04:00","started_unix_ms":1798174800000,"trigger":"manual"}"#;
        let far = r#"{"started":"2026-12-25T09:00:00.000+04:00","started_unix_ms":18446744073709551615}"#;
        let zeros = "\0".repeat(whole.len());
        for (n, text) in [whole, "", &zeros, &whole[..60], "[1]", "7", far, r#"{"started":7}"#].iter().enumerate() {
            let dir = torn(&root, &format!("2026.12.25-09{n:02}"), text, 1_500);
            assert!(recover_all(&root, &[]).unwrap().failed.is_empty(), "{text}");
            let meta = library::read_json(&dir.join("meta.json")).unwrap();
            let time = |key: &str| meta[key].as_str().and_then(reco_core::calendar::unix_ms);
            let (from, to) = (time("started").unwrap_or_default(), time("ended").unwrap_or_default());
            assert!(from > 0 && from <= to && to <= unix_ms() + 1_600, "{text}: {meta}");
            assert_eq!(from == 1_798_174_800_000, n == 0, "{text}");
            assert!(meta["trigger"].is_string() && !dir.join(MARK).exists());
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
