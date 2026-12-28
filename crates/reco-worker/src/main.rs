//! `reco-worker`: обработка одной встречи, живой текст созвона, скачивание моделей и обновлений.
//!
//! Запускает его Reco, задание приходит строкой JSON на стандартный ввод. Ход работы и итог
//! уходят строками JSON на стандартный вывод, подробности — в общий журнал.

mod catalog;
mod convert;
mod fetch;
mod live;
mod net;
mod prints;
mod summary;
mod transcribe;
mod update;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use reco_core::journal::{self, Level, Value, json};
use reco_win::secrets;
use reco_win::system::{Local, usage};

/// Почему не вышло.
#[derive(Debug)]
pub struct Fault {
    /// Короткий код: по нему Reco решает, что сказать.
    pub kind: &'static str,
    pub text: String,
    /// Есть ли смысл повторять без человека.
    pub retry: bool,
}

impl Fault {
    pub fn again(kind: &'static str, text: impl Into<String>) -> Self {
        Self { kind, text: text.into(), retry: true }
    }

    pub fn fatal(kind: &'static str, text: impl Into<String>) -> Self {
        Self { kind, text: text.into(), retry: false }
    }
}

impl From<std::io::Error> for Fault {
    fn from(e: std::io::Error) -> Self {
        Self::again("disk", e.to_string())
    }
}

pub type Res<T> = Result<T, Fault>;

fn tell(value: &Value) {
    let mut out = std::io::stdout().lock();
    // Reco закрылся — работу заканчивает вместе с ним Windows
    let _ = writeln!(out, "{value}").and_then(|()| out.flush());
}

/// Сообщает о ходе работы, но не чаще раза в секунду.
#[derive(Default)]
pub struct Progress {
    last: Option<Instant>,
    stage: &'static str,
}

impl Progress {
    pub fn stage(&mut self, name: &'static str) {
        self.stage = name;
    }

    pub fn at(&mut self, part: f64) {
        if self.last.is_none_or(|t| t.elapsed().as_millis() >= 1_000) {
            self.last = Some(Instant::now());
            tell(&json!({ "stage": self.stage, "part": (part * 1000.0).round() / 1000.0 }));
        }
    }
}

/// Записывает файл встречи целиком: недописанный никто не прочитает.
pub fn save(folder: &Path, name: &str, text: &str) -> std::io::Result<()> {
    let temp = folder.join(format!("{name}.tmp"));
    let mut file = std::fs::File::create(&temp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    reco_core::files::replace(&temp, &folder.join(name))
}

fn text_of(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn work(job: &Value) -> Res<Value> {
    let mut progress = Progress::default();
    let path =
        |key: &str| text_of(&job[key]).map(PathBuf::from).ok_or_else(|| Fault::fatal("job", format!("нет {key}")));
    match job["task"].as_str() {
        Some("transcribe") => transcribe::run(
            &transcribe::Job {
                folder: path("folder")?,
                models: path("models")?,
                model: text_of(&job["model"]).unwrap_or_default(),
                threads: job["threads"].as_i64().unwrap_or(4).clamp(1, 32) as i32,
                voices: job["voices"].as_bool().unwrap_or(true),
                me: text_of(&job["me"]),
            },
            &mut progress,
        ),
        Some("live") => live::run(&path("models")?),
        Some("prints") => {
            let threads = job["threads"].as_i64().unwrap_or(4).clamp(1, 32) as i32;
            prints::run(&prints::Job { folder: path("folder")?, models: path("models")?, threads }, &mut progress)
        }
        Some("summary") => {
            progress.stage("summary");
            progress.at(0.0);
            summary::run(&path("folder")?, job)
        }
        Some("fetch") => {
            progress.stage("fetch");
            let ids = job["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>();
            fetch::run(&path("models")?, &ids, &mut progress)
        }
        Some("check") => summary::check(job),
        Some("summary_models") => catalog::run(job),
        Some("update_check") => update::check(job),
        Some("update_download") => {
            progress.stage("update");
            update::download(job, &mut progress)
        }
        Some("update_prepare") => update::prepare(job),
        other => Err(Fault::fatal("job", format!("незнакомое задание {other:?}"))),
    }
}

fn run_job() -> i32 {
    let mut line = String::new();
    let job: Value = match std::io::stdin().read_line(&mut line).map(|_| serde_json::from_str(&line)) {
        Ok(Ok(job)) => job,
        _ => {
            tell(&json!({ "failed": { "kind": "job", "text": "задание не читается", "retry": false } }));
            return 2;
        }
    };
    let level = job["log"].as_str().and_then(|s| s.parse().ok()).unwrap_or(Level::Off);
    if let Some(dir) = text_of(&job["logs"]) {
        let _ = journal::open(Path::new(&dir), level, || Local::now().iso());
    }
    transcribe_cpp::disable_logging();
    let started = Instant::now();
    let task = job["task"].as_str().unwrap_or("?").to_owned();
    let folder = text_of(&job["folder"]).map(|f| Path::new(&f).file_name().map(|n| n.to_string_lossy().into_owned()));
    journal::info("worker.started", json!({ "task": task, "folder": folder, "threads": job["threads"] }));
    let result = work(&job);
    let u = usage();
    let spent = json!({ "ms": started.elapsed().as_millis() as u64, "cpu_ms": u.cpu_ms, "peak_mb": u.peak_mb });
    let code = match result {
        Ok(done) => {
            journal::info("worker.stopped", json!({ "task": task, "folder": folder, "spent": spent }));
            tell(&json!({ "done": done }));
            0
        }
        Err(f) => {
            let data = json!({ "task": task, "folder": folder, "kind": f.kind, "text": f.text, "retry": f.retry,
                "spent": spent });
            journal::warn("worker.failed", data);
            tell(&json!({ "failed": { "kind": f.kind, "text": f.text, "retry": f.retry } }));
            1
        }
    };
    journal::flush();
    code
}

/// `reco-worker key deepseek` спрашивает ключ и кладёт его в хранилище Windows.
fn key(name: &str, remove: bool) -> Result<(), String> {
    if !summary::KEYS.contains(&name) {
        return Err(format!("ключ бывает у сервисов: {}", summary::KEYS.join(", ")));
    }
    if remove {
        secrets::write(name, None).map_err(|e| e.to_string())?;
        println!("Ключ {name} удалён.");
        return Ok(());
    }
    let key =
        secrets::ask(&format!("Ключ {name} (набранное не видно, Enter — готово): ")).map_err(|e| e.to_string())?;
    if key.is_empty() {
        return Err("ключ пустой, ничего не изменил".into());
    }
    secrets::write(name, Some(&key)).map_err(|e| e.to_string())?;
    println!("Ключ {name} сохранён в хранилище учётных данных Windows.");
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["job"] => run_job(),
        ["key", name, rest @ ..] => match key(name, rest == ["--remove"]) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        _ => {
            eprintln!("reco-worker запускает сам Reco. Вручную: reco-worker key СЕРВИС [--remove]");
            2
        }
    };
    std::process::exit(code);
}
