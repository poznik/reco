//! Журнал работы: одна строка JSON на событие, файл на каждый день.
//!
//! По журналу разбирают сбои за прошедшие дни (`tools/analyze.py`), поэтому в нём
//! записано каждое решение и то, на чём оно основано. Слов, тем встреч и имён
//! участников здесь быть не должно: журнал можно показать другому человеку.
//!
//! Пишет отдельный поток: занятый диск не задерживает того, кто сообщает о событии.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::time::Duration;

pub use serde_json::{Value, json};

/// Подробность по умолчанию. Перед первым выпуском для других станет `Info`.
pub const DEFAULT_LEVEL: Level = Level::Info;
/// Сколько файлов храним: по одному на день.
const KEEP_DAYS: usize = 30;
/// Защита от сбоя, который пишет без остановки.
const MAX_FILE: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Off,
    /// Сбои, предупреждения и главные события.
    Info,
    /// Всё, включая уровни звука и расход.
    Debug,
}

impl std::str::FromStr for Level {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "off" => Ok(Self::Off),
            "info" => Ok(Self::Info),
            "debug" => Ok(Self::Debug),
            _ => Err(format!("журнал: off, info или debug, а не {s}")),
        }
    }
}

enum Message {
    /// Время и готовая строка.
    Line(String, String),
    Flush(SyncSender<()>),
}

struct Journal {
    level: Level,
    /// Местное время с миллисекундами, ISO 8601.
    clock: fn() -> String,
    /// Отличает запуски друг от друга.
    run: String,
    send: Sender<Message>,
}

static JOURNAL: OnceLock<Journal> = OnceLock::new();

/// Начинает журнал в папке `dir`. До вызова события никуда не пишутся.
pub fn open(dir: &Path, level: Level, clock: fn() -> String) -> std::io::Result<()> {
    if level == Level::Off || JOURNAL.get().is_some() {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    let (send, receive) = channel();
    let mut files = Files { dir: dir.to_owned(), day: String::new(), file: None, size: 0 };
    std::thread::Builder::new()
        .name("журнал".into())
        .stack_size(128 * 1024)
        .spawn(move || write_all(&receive, &mut files))?;
    let started = clock();
    let run = format!("{}-{}", started.get(..19).unwrap_or(&started).replace(['-', ':'], ""), std::process::id());
    let _ = JOURNAL.set(Journal { level, clock, run, send });
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("?").to_owned();
        error("app.panic", json!({ "thread": thread, "text": info.to_string() }));
        flush();
        before(info);
    }));
    Ok(())
}

pub fn error(event: &str, data: Value) {
    push("error", Level::Info, event, &data);
}

pub fn warn(event: &str, data: Value) {
    push("warn", Level::Info, event, &data);
}

pub fn info(event: &str, data: Value) {
    push("info", Level::Info, event, &data);
}

pub fn debug(event: &str, data: Value) {
    push("debug", Level::Debug, event, &data);
}

fn push(severity: &str, needs: Level, event: &str, data: &Value) {
    if let Some(j) = JOURNAL.get()
        && j.level >= needs
    {
        let time = (j.clock)();
        let line = line(&time, &j.run, severity, event, data);
        let _ = j.send.send(Message::Line(time, line));
    }
}

fn line(time: &str, run: &str, severity: &str, event: &str, data: &Value) -> String {
    format!("{{\"t\":\"{time}\",\"run\":\"{run}\",\"lvl\":\"{severity}\",\"ev\":\"{event}\",\"d\":{data}}}\n")
}

/// Ждёт, пока всё сказанное окажется в файле, но не дольше двух секунд.
pub fn flush() {
    if let Some(j) = JOURNAL.get() {
        let (done, wait) = sync_channel(1);
        if j.send.send(Message::Flush(done)).is_ok() {
            let _ = wait.recv_timeout(Duration::from_secs(2));
        }
    }
}

fn write_all(receive: &Receiver<Message>, files: &mut Files) {
    while let Ok(message) = receive.recv() {
        match message {
            // сбой журнала не должен мешать записи созвона
            Message::Line(time, line) => drop(files.write(&time, &line)),
            Message::Flush(done) => drop(done.send(())),
        }
    }
}

struct Files {
    dir: PathBuf,
    day: String,
    file: Option<File>,
    size: u64,
}

impl Files {
    fn write(&mut self, time: &str, line: &str) -> std::io::Result<()> {
        let day = time.get(..10).unwrap_or("unknown");
        if self.file.is_none() || self.day != day {
            let path = self.dir.join(format!("reco-{day}.jsonl"));
            let file = OpenOptions::new().create(true).append(true).open(path)?;
            self.size = file.metadata()?.len();
            self.file = Some(file);
            day.clone_into(&mut self.day);
            self.forget_old()?;
        }
        if self.size > MAX_FILE {
            return Ok(());
        }
        self.size += line.len() as u64;
        let Some(file) = &mut self.file else { return Ok(()) };
        if self.size > MAX_FILE {
            file.write_all(self::line(time, "", "error", "journal.full", &json!({ "max_bytes": MAX_FILE })).as_bytes())
        } else {
            // одной записью: строки двух запущенных Reco не перемешаются
            file.write_all(line.as_bytes())
        }
    }

    fn forget_old(&self) -> std::io::Result<()> {
        let ours =
            |n: &String| n.starts_with("reco-") && n.ends_with(".jsonl") && n.len() == "reco-2026-12-23.jsonl".len();
        let mut names: Vec<String> =
            fs::read_dir(&self.dir)?.filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(ours).collect();
        names.sort();
        for name in names.iter().rev().skip(KEEP_DAYS) {
            fs::remove_file(self.dir.join(name))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn строки_по_дням_и_старое_удаляется() {
        let dir = std::env::temp_dir().join(format!("reco-journal-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("заметка.txt"), "не трогать").unwrap();
        for n in 0..40 {
            fs::write(dir.join(format!("reco-2026-{:02}-{:02}.jsonl", 1 + n / 28, 1 + n % 28)), "{}\n").unwrap();
        }
        let mut files = Files { dir: dir.clone(), day: String::new(), file: None, size: 0 };
        for (time, event) in [("2026-12-23T23:59:59.900+04:00", "a"), ("2026-12-24T00:00:00.100+04:00", "b")] {
            files.write(time, &line(time, "r", "info", event, &json!({ "text": "кавычка \" и\nперенос" }))).unwrap();
        }
        let read = |day: &str| fs::read_to_string(dir.join(format!("reco-{day}.jsonl"))).unwrap();
        let (first, second) = (read("2026-12-23"), read("2026-12-24"));
        assert_eq!((first.lines().count(), second.lines().count()), (1, 1));
        let value: Value = serde_json::from_str(second.trim()).unwrap();
        assert_eq!((value["ev"].as_str(), value["d"]["text"].as_str()), (Some("b"), Some("кавычка \" и\nперенос")));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), KEEP_DAYS + 1, "журналы за 30 дней и чужой файл");
        assert!(dir.join("заметка.txt").exists() && !dir.join("reco-2026-01-01.jsonl").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn переполненный_журнал_замолкает_один_раз() {
        let dir = std::env::temp_dir().join(format!("reco-journal-full-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let time = "2026-12-23T10:00:00.000+04:00";
        let mut files = Files { dir: dir.clone(), day: String::new(), file: None, size: 0 };
        files.write(time, "{}\n").unwrap();
        files.size = MAX_FILE;
        for _ in 0..3 {
            files.write(time, "{\"много\":1}\n").unwrap();
        }
        let text = fs::read_to_string(dir.join("reco-2026-12-23.jsonl")).unwrap();
        assert_eq!((text.lines().count(), text.matches("journal.full").count()), (2, 1));
        fs::remove_dir_all(&dir).unwrap();
    }
}
