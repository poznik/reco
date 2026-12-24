//! Папка встречи. Имена файлов и поля — как у Amanu для Windows: их читают внешние программы.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use reco_core::stages::{FILE, MARK, TRACKS};
use reco_core::{journal, library, opus_file};
use reco_win::system::Local;
use serde_json::{Value, json};

use crate::say;

pub struct Folder {
    pub path: PathBuf,
    /// Открыт без общего доступа: другой экземпляр видит, что запись живая.
    mark: Option<File>,
    info: Value,
}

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
        let mut mark = exclusive(&path.join(MARK), true)?;
        mark.write_all(info.to_string().as_bytes())?;
        mark.sync_all()?;
        Ok(Self { path, mark: Some(mark), info })
    }

    /// `ended` — когда встреча закончилась, мс Unix.
    pub fn commit(mut self, ended: u64, length: Length, reason: &str, source: &str, details: Value) -> io::Result<()> {
        write_meta(&self.path, &self.info, &Local::from_unix_ms(ended).iso(), length, reason, source, details)?;
        self.mark = None;
        fs::remove_file(self.path.join(MARK))
    }

    /// Удаляет только то, что создала сама запись.
    pub fn discard(mut self) -> io::Result<()> {
        self.mark = None;
        for name in TRACKS.iter().chain([&MARK, &FILE]) {
            match fs::remove_file(self.path.join(name)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        fs::remove_dir(&self.path)
    }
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
        fs::rename(temp, dir.join("meta.json"))
    })
}

/// Имя папки без пути: путь выдаёт имя пользователя.
pub fn name_of(dir: &Path) -> String {
    dir.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Закрывает записи, оборванные сбоем. Живые записи другого экземпляра пропускает.
pub fn recover_all(out: &Path) -> io::Result<()> {
    for entry in fs::read_dir(out)? {
        let dir = entry?.path();
        let mark_path = dir.join(MARK);
        if !mark_path.is_file() {
            continue;
        }
        let Ok(mark) = exclusive(&mark_path, false) else { continue };
        let info: Value = serde_json::from_reader(&mark).unwrap_or_default();
        let mut longest = 0;
        let mut tracks = Vec::new();
        for name in TRACKS {
            match opus_file::recover(&dir.join(name)) {
                Ok(r) => {
                    longest = longest.max(r.duration_ms);
                    tracks.push(json!({ "file": name, "duration_ms": r.duration_ms, "cut_bytes": r.cut_bytes }));
                }
                Err(e) => tracks.push(json!({ "file": name, "error": e.to_string() })),
            }
        }
        let app = info["process_family"].as_str();
        let source = app.map_or("all".into(), |a| format!("app: {a}"));
        // без времени конца внешние программы встречу не примут
        let ended = info["started_unix_ms"].as_u64().map(|t| Local::from_unix_ms(t + longest).iso());
        let ended = ended.as_deref().or(info["started"].as_str()).unwrap_or_default();
        let details = json!({ "tracks": tracks });
        let length = Length { ms: longest, paused_ms: 0 };
        write_meta(&dir, &info, ended, length, "recovered", &source, details.clone())?;
        journal::warn(
            "recording.recovered",
            json!({ "folder": name_of(&dir), "app": app, "tracks": details["tracks"] }),
        );
        drop(mark);
        fs::remove_file(&mark_path)?;
        say(format!("Восстановлена запись {}: {:.1} с", dir.display(), longest as f64 / 1000.0));
    }
    Ok(())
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
    fs::rename(temp, to)
}
