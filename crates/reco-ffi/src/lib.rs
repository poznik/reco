//! Всё, что окно делает само, без просьбы к `reco.exe`: читает встречи, ищет, проигрывает.
//! Файлы встреч и настройки отсюда не меняются.
//!
//! Наружу смотрит одна функция: строка JSON с полем `do` на входе, строка JSON на выходе.

mod deck;
mod hearing;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use reco_core::journal::{self, Value, json};
use reco_core::opus_file::Contents;
use reco_core::settings::Settings;
use reco_core::stages::TRACKS;
use reco_core::{library, models, people, summary};
use reco_win::system::{Com, Local, free_mb};
use reco_win::{pipe, registry, secrets, sessions, shell, tray};

use deck::{Deck, Order};

struct Window {
    home: PathBuf,
    deck: Deck,
    test: hearing::Test,
}

static WINDOW: OnceLock<Window> = OnceLock::new();

type Answer = Result<Value, String>;

/// # Safety
/// `text` указывает на `len` байт UTF-8. Ответ освобождает [`reco_free`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn reco_call(text: *const u8, len: usize, out: *mut usize) -> *mut u8 {
    let question = unsafe { std::slice::from_raw_parts(text, len) };
    let question: Value = serde_json::from_slice(question).unwrap_or_default();
    let answer = match obey(&question) {
        Ok(v) => json!({ "ok": v }),
        Err(e) => json!({ "error": e }),
    };
    let bytes = answer.to_string().into_bytes().into_boxed_slice();
    unsafe { *out = bytes.len() };
    Box::into_raw(bytes).cast()
}

/// # Safety
/// Только ответ [`reco_call`] и его длина, один раз.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn reco_free(at: *mut u8, len: usize) {
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(at, len)) });
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn obey(q: &Value) -> Answer {
    let need = |key: &str| q[key].as_str().ok_or_else(|| format!("не указано {key}"));
    let what = need("do")?;
    if what == "open" {
        return open(Path::new(need("home")?));
    }
    let w = WINDOW.get().ok_or("библиотека не открыта")?;
    let done = Ok(Value::Bool(true));
    let play = |order: Order| {
        w.deck.send(order);
        Ok(Value::Bool(true))
    };
    match what {
        "root" => Ok(json!(w.root())),
        "list" => Ok(library::newest(&w.root(), q["first"].as_u64().map_or(usize::MAX, |n| n as usize)).into()),
        "meeting" => library::meeting(&w.root(), need("id")?).map_err(text),
        "search" => Ok(match q["person"].as_str() {
            Some(person) => library::said(&w.root(), person, need("q")?),
            None => library::search(&w.root(), need("q")?),
        }
        .into()),
        "speech" => Ok(library::speech(&w.root(), need("name")?).into()),
        "alike" => Ok(json!(people::alike(&w.root(), need("id")?, need("who")?))),
        "export" => {
            let on = |key: &str| q[key].as_bool().unwrap_or(false);
            library::export(&w.root(), need("id")?, on("summary"), on("transcript"), on("markdown"))
                .map(Value::String)
                .map_err(text)
        }
        "wave" => wave(&w.folder(need("id")?)?, q["n"].as_u64().unwrap_or(600).clamp(1, 4_000) as usize),
        "load" => {
            let id = need("id")?;
            let (folder, at) = (w.folder(id)?, q["at"].as_f64().unwrap_or(0.0));
            play(Order::Load { id: id.into(), folder, at })
        }
        "play" => play(Order::Play(q["on"].as_bool().unwrap_or(true))),
        "seek" => play(Order::Seek(q["at"].as_f64().unwrap_or(0.0))),
        "rate" => play(Order::Rate(q["rate"].as_f64().unwrap_or(1.0) as f32)),
        "close" => play(Order::Close),
        "deck" => {
            let s = w.deck.shown();
            Ok(json!({ "id": s.id, "at": s.at, "total": s.total, "on": s.on, "rate": s.rate, "error": s.error }))
        }
        "test_start" => {
            journal::info("window.sound_test", json!({ "own_mic": q["mic"].is_string() }));
            w.test.start(q["mic"].as_str().map(str::to_owned));
            done
        }
        "test" => {
            let s = w.test.shown();
            Ok(json!({ "running": s.running, "levels": s.levels, "heard": s.heard, "done": s.done, "error": s.error }))
        }
        "test_play" => play(Order::Sound(w.test.sound())),
        "mics" => {
            let _com = Com::init().map_err(text)?;
            let list = sessions::mics().map_err(text)?;
            Ok(list.into_iter().map(|(id, name)| json!({ "id": id, "name": name })).collect())
        }
        "history" => Ok(history()),
        "programs" => {
            let _com = Com::for_windows().map_err(text)?;
            let list = shell::programs().map_err(text)?;
            Ok(list.into_iter().map(|p| json!({ "name": p.name, "path": p.path })).collect())
        }
        "icon" => {
            let _com = Com::for_windows().map_err(text)?;
            let size = q["size"].as_u64().unwrap_or(32).clamp(16, 256) as u32;
            shell::icon(Path::new(need("path")?), size).map(|b| base64(&b).into()).map_err(text)
        }
        "models" => Ok(model_list(&w.home.join("models"))),
        "template" => Ok(json!({ "text": summary::TEMPLATE })),
        "key" => {
            let name = need("name")?;
            if let Some(key) = q["value"].as_str() {
                let key = key.trim();
                secrets::write(name, (!key.is_empty()).then_some(key)).map_err(text)?;
                journal::info("window.key", json!({ "service": name, "saved": !key.is_empty() }));
            }
            Ok(secrets::read(name).is_some().into())
        }
        "disk" => Ok(disk(w)),
        "ask" => {
            let line = pipe::ask(&pipe::of_home(&w.home), &q["text"].to_string()).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound { "Reco не запущен".to_owned() } else { text(e) }
            })?;
            let answer: Value = serde_json::from_str(&line).map_err(text)?;
            answer["error"].as_str().map_or(Ok(answer["ok"].clone()), |e| Err(e.to_owned()))
        }
        "show" => {
            let path = match q["id"].as_str() {
                Some(id) => w.folder(id)?,
                None => PathBuf::from(need("path")?),
            };
            if tray::open_path(&path) { done } else { Err("Windows не открыла папку".into()) }
        }
        "start" => {
            let reco = std::env::current_exe().map_err(text)?.parent().map(|p| p.with_file_name("reco.exe"));
            let reco = reco.filter(|r| r.is_file()).ok_or("рядом с окном нет reco.exe")?;
            let args = format!("--home \"{}\"", w.home.display());
            if tray::start(&reco, &args) { done } else { Err("Reco не запустился".into()) }
        }
        "log" => {
            let (event, data) = (format!("window.{}", need("event")?), q["data"].clone());
            match q["level"].as_str() {
                Some("error") => journal::error(&event, data),
                Some("debug") => journal::debug(&event, data),
                _ => journal::info(&event, data),
            }
            done
        }
        "flush" => {
            journal::flush();
            done
        }
        _ => Err("такой просьбы библиотека не знает".into()),
    }
}

impl Window {
    /// Папка встреч могла смениться, пока окно открыто.
    fn root(&self) -> PathBuf {
        Settings::peek(self.home.join("settings.json")).meetings()
    }

    fn folder(&self, id: &str) -> Result<PathBuf, String> {
        library::folder(&self.root(), id).map_err(text)
    }
}

fn open(home: &Path) -> Answer {
    WINDOW.get_or_init(|| Window { home: home.to_owned(), deck: Deck::start(), test: hearing::Test::default() });
    let level = Settings::peek(home.join("settings.json")).log();
    let _ = journal::open(&home.join("logs"), level, || Local::now().iso());
    Ok(Value::Bool(true))
}

fn wave(folder: &Path, n: usize) -> Answer {
    let tracks = TRACKS.map(|name| Contents::read(&folder.join(name)).ok());
    let total = tracks.iter().flatten().map(Contents::samples).max().unwrap_or(0);
    let lines = tracks.map(|t| t.map(|t| t.outline(n).iter().map(|v| (v * 100.0).round() as u8).collect::<Vec<_>>()));
    Ok(json!({ "seconds": total as f64 / f64::from(reco_core::RATE), "tracks": lines }))
}

/// Программы, которые занимали микрофон.
fn history() -> Value {
    let list = registry::mic_history().into_iter().filter(|p| Path::new(&p.path).is_file());
    list.map(|p| json!({ "exe": p.exe, "path": p.path, "used": p.used, "name": shell::title(&p.path) })).collect()
}

fn model_list(dir: &Path) -> Value {
    let one = |m: &models::Model| {
        let half = m.loaded(dir).with_extension("part").metadata().map_or(0, |f| f.len());
        let ready = m.is_ready(dir);
        // пока не скачана, важнее, сколько скачивать
        let bytes = if ready { m.bytes } else { m.load() };
        json!({ "id": m.id, "name": m.name, "about": m.about, "bytes": bytes, "ready": ready, "half": half })
    };
    json!({ "text": models::TEXT.iter().map(one).collect::<Vec<_>>(), "speech": one(&models::SPEECH),
        "voices": one(&models::VOICES), "people": one(&models::PEOPLE) })
}

/// Сколько места занято: звук, модели и остальное.
fn disk(w: &Window) -> Value {
    let size = |p: &Path| p.metadata().map_or(0, |m| m.len());
    let files = |dir: &Path| {
        let list = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
        list.filter(|p| p.is_file()).collect::<Vec<_>>()
    };
    let root = w.root();
    let (mut audio, mut texts, mut seconds) = (0, 0, 0);
    for id in library::ids(&root) {
        for file in files(&root.join(&id)) {
            let sound = file.extension().is_some_and(|e| e == "opus" || e == "m4a");
            if sound { audio += size(&file) } else { texts += size(&file) }
        }
    }
    // сколько звука появляется за день: по встречам последних двух недель
    let recent = library::newest(&root, 200).into_iter();
    let from = Local::from_unix_ms(reco_win::system::unix_ms() - 14 * 86_400_000).iso();
    for m in recent.filter(|m| m["started"].as_str().is_some_and(|s| s[..10] >= from[..10])) {
        seconds += m["seconds"].as_u64().unwrap_or(0);
    }
    let models: u64 = files(&w.home.join("models")).iter().map(|f| size(f)).sum();
    json!({ "audio": audio, "texts": texts, "models": models, "free_mb": free_mb(&root), "seconds_per_day": seconds / 14 })
}

fn base64(bytes: &[u8]) -> String {
    const SIGNS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for part in bytes.chunks(3) {
        let n = part.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - part.len()));
        for i in 0..4 {
            out.push(if i > part.len() { '=' } else { SIGNS[(n >> (18 - 6 * i)) as usize & 63] as char });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn вызов_через_c() {
        let ask = |v: Value| {
            let (q, mut len) = (v.to_string(), 0);
            unsafe {
                let at = reco_call(q.as_ptr(), q.len(), &mut len);
                let answer = serde_json::from_slice::<Value>(std::slice::from_raw_parts(at, len)).unwrap();
                reco_free(at, len);
                answer
            }
        };
        let home = std::env::temp_dir().join(format!("reco-ffi-{}", std::process::id()));
        std::fs::create_dir_all(home.join("meetings/2026.12.23-1000")).unwrap();
        std::fs::write(home.join("settings.json"), r#"{"log": "off"}"#).unwrap();
        std::fs::write(home.join("meetings/2026.12.23-1000/meta.json"), r#"{"title": "Тема"}"#).unwrap();
        assert_eq!(ask(json!({ "do": "list" }))["error"], "библиотека не открыта");
        assert_eq!(ask(json!({ "do": "open", "home": home }))["ok"], true);
        assert_eq!(ask(json!({ "do": "list" }))["ok"][0]["title"], "Тема");
        assert_eq!(ask(json!({ "do": "list", "first": 0 }))["ok"], json!([]));
        assert_eq!(ask(json!({ "do": "search", "q": "тем" }))["ok"][0]["title"], true);
        assert_eq!(ask(json!({ "do": "ask", "text": { "do": "state" } }))["error"], "Reco не запущен");
        assert!(ask(json!({ "do": "meeting", "id": "../.." }))["error"].is_string());
        assert_eq!(ask(json!({ "do": "models" }))["ok"]["text"][0]["ready"], false);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn кодировка_значка() {
        for (bytes, text) in [(&b""[..], ""), (b"f", "Zg=="), (b"fo", "Zm8="), (b"foo", "Zm9v"), (b"foob", "Zm9vYg==")]
        {
            assert_eq!(base64(bytes), text);
        }
    }
}
