//! Настройки: файл `settings.json`. Меняет его только `reco`, окно просит об этом по каналу.
//!
//! Записываются только изменённые значения: смена умолчания в новой версии дойдёт
//! до всех, кто его не трогал. Незнакомые ключи сохраняются.

use std::io;
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::detect::Rules;
use crate::journal::{DEFAULT_LEVEL, Level};
use crate::models;
use crate::update::{Every, Plan};

pub struct Settings {
    path: PathBuf,
    values: Map<String, Value>,
}

impl Settings {
    /// Читает файл. Испорченный откладывает в сторону и возвращает причину вторым значением.
    pub fn load(path: PathBuf) -> io::Result<(Self, Option<String>)> {
        // не текст, а чужие байты — тоже испорченный файл: программа должна запуститься
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Self { path, values: Map::new() }, None)),
            Err(e) => return Err(e),
        };
        match serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes)) {
            Ok(values) => Ok((Self { path, values }, None)),
            Err(e) => {
                std::fs::rename(&path, path.with_extension("broken.json"))?;
                Ok((Self { path, values: Map::new() }, Some(e.to_string())))
            }
        }
    }

    /// Читает, ничего не исправляя: для программ, которым файл не принадлежит.
    pub fn peek(path: PathBuf) -> Self {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let values = serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or_default();
        Self { path, values }
    }

    fn set(&mut self, key: &str, value: Value) -> io::Result<()> {
        self.values.insert(key.into(), value);
        self.save()
    }

    /// Меняет несколько настроек сразу. При ошибке в любой не меняет ни одной.
    pub fn change(&mut self, values: &Map<String, Value>) -> Result<(), String> {
        for (key, value) in values {
            check(key, value).map_err(|e| format!("{key}: {e}"))?;
        }
        let before = self.values.clone();
        self.values.extend(values.clone());
        self.save().map_err(|e| {
            self.values = before;
            format!("настройки не сохранились: {e}")
        })
    }

    fn save(&self) -> io::Result<()> {
        let temp = self.path.with_extension("tmp");
        std::fs::write(&temp, serde_json::to_vec_pretty(&self.values)?)?;
        crate::files::replace(&temp, &self.path)
    }

    /// Действующие значения всех настроек, которые показывает окно.
    pub fn view(&self) -> Value {
        let (rules, p, sound, calendar) = (self.rules(), self.processing(), self.sound(), self.calendar());
        let hooks: Vec<Value> = p.hooks.iter().map(|h| json!({ "event": h.event, "run": h.run })).collect();
        json!({
            "apps": self.apps(), "meetings": self.meetings(), "tail_seconds": rules.tail_ms / 1000,
            "min_seconds": rules.min_ms / 1000, "mic": sound.mic, "capture": if sound.everything { "all" } else { "app" },
            "quality": if sound.high { "high" } else { "normal" }, "process": p.on, "user_name": p.me, "model": p.model,
            "voices": p.voices, "know": p.know, "threads": p.threads, "summary": p.summary, "summary_backup": p.backup,
            "summary_template": p.template, "keep_audio_days": p.keep_days, "hooks": hooks, "hook_seconds": p.hook_seconds,
            "calendar": calendar.on, "calendars": calendar.only, "setup_done": self.setup_done(), "widget": self.widget(),
            "update_auto": self.updates().auto, "update_every": self.values.get("update_every").unwrap_or(&json!("day")),
        })
    }

    /// Закончена ли первая настройка. У того, кто уже выбрал программы в меню, она не нужна.
    pub fn setup_done(&self) -> bool {
        self.values.get("setup_done").and_then(Value::as_bool).unwrap_or(!self.apps().is_empty())
    }

    /// Показывать ли виджет.
    pub fn widget(&self) -> bool {
        self.values.get("widget").and_then(Value::as_bool).unwrap_or(true)
    }

    pub fn sound(&self) -> Sound {
        let is = |key: &str, value: &str| self.values.get(key).and_then(Value::as_str) == Some(value);
        let mic = self.values.get("mic").and_then(Value::as_str).filter(|m| !m.is_empty());
        Sound { mic: mic.map(str::to_owned), everything: is("capture", "all"), high: is("quality", "high") }
    }

    pub fn calendar(&self) -> Calendar {
        let list = self.values.get("calendars").and_then(Value::as_array);
        let only = list.map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        Calendar { on: self.values.get("calendar").and_then(Value::as_bool).unwrap_or(true), only }
    }

    /// Как обновляться.
    pub fn updates(&self) -> Plan {
        let every = self.values.get("update_every").and_then(Value::as_str).and_then(Every::of);
        Plan {
            auto: self.values.get("update_auto").and_then(Value::as_bool).unwrap_or(true),
            every: every.unwrap_or(Every::Day),
        }
    }

    /// Программы, созвоны в которых записываем.
    pub fn apps(&self) -> Vec<String> {
        let list = self.values.get("apps").and_then(Value::as_array);
        list.into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
    }

    pub fn set_apps(&mut self, apps: &[String]) -> io::Result<()> {
        self.set("apps", json!(apps))
    }

    /// Папка встреч. По умолчанию рядом с настройками.
    pub fn meetings(&self) -> PathBuf {
        let own = self.values.get("meetings").and_then(Value::as_str).filter(|p| !p.is_empty());
        own.map_or_else(|| self.path.with_file_name("meetings"), Into::into)
    }

    pub fn rules(&self) -> Rules {
        // файл правят и руками: с негодным числом созвон не закончился бы никогда
        let fits = |key: &str| self.values.get(key).filter(|v| check(key, v).is_ok()).and_then(Value::as_u64);
        let ms = |key: &str, default| fits(key).map_or(default, |s| s * 1000);
        let d = Rules::default();
        Rules { tail_ms: ms("tail_seconds", d.tail_ms), min_ms: ms("min_seconds", d.min_ms) }
    }

    pub fn log(&self) -> Level {
        self.values.get("log").and_then(Value::as_str).and_then(|s| s.parse().ok()).unwrap_or(DEFAULT_LEVEL)
    }

    /// До какого времени (секунды Unix) не записывать.
    pub fn quiet_until(&self) -> Option<u64> {
        self.values.get("quiet_until").and_then(Value::as_u64)
    }

    pub fn set_quiet_until(&mut self, until: Option<u64>) -> io::Result<()> {
        self.set("quiet_until", json!(until))
    }

    /// Как обрабатывать записанные встречи.
    pub fn processing(&self) -> Processing {
        let get = |key: &str| self.values.get(key).unwrap_or(&Value::Null);
        let text = |key: &str| get(key).as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let hook = |v: &Value| Some(Hook { event: v["event"].as_str()?.into(), run: v["run"].as_str()?.into() });
        Processing {
            on: get("process").as_bool().unwrap_or(true),
            model: text("model").unwrap_or_else(|| models::TEXT[0].id.into()),
            voices: get("voices").as_bool().unwrap_or(true),
            know: get("know").as_bool().unwrap_or(true),
            threads: get("threads").as_u64().unwrap_or(4).clamp(1, 32) as u32,
            me: text("user_name"),
            summary: get("summary").clone(),
            backup: get("summary_backup").clone(),
            template: text("summary_template"),
            // null — хранить всегда
            keep_days: self
                .values
                .get("keep_audio_days")
                .map_or(Some(14), |v| v.as_u64().filter(|_| check("keep_audio_days", v).is_ok())),
            hooks: get("hooks").as_array().into_iter().flatten().filter_map(hook).collect(),
            hook_seconds: get("hook_seconds").as_u64().unwrap_or(60).clamp(1, 3_600),
        }
    }

    /// Кто готовит итоги: `codex`, `deepseek` и так далее. `None` — никто.
    pub fn set_summary(&mut self, via: Option<&str>) -> io::Result<()> {
        self.set("summary", via.map_or(Value::Null, |v| json!({ "via": v })))
    }
}

/// Что и как писать на дорожки.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sound {
    /// Свой микрофон. `None` — тот же, что в программе.
    pub mic: Option<String>,
    /// Писать всё, что слышно, а не только программу.
    pub everything: bool,
    pub high: bool,
}

/// Откуда брать тему и участников.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Calendar {
    pub on: bool,
    /// Выбранные календари. `None` — все.
    pub only: Option<Vec<String>>,
}

/// События, на которые вешают хуки.
pub const EVENTS: [&str; 6] = [
    "recording.started",
    "recording.stopped",
    "transcript.ready",
    "summary.ready",
    "meeting.updated",
    "meeting.failed",
];

/// Кто умеет готовить итоги.
pub const SUMMARY: [&str; 6] = ["codex", "claude", "deepseek", "openai", "anthropic", "ollama"];

/// Годится ли значение. Просьба приходит от другой программы, поэтому проверяется каждое.
fn check(key: &str, v: &Value) -> Result<(), &'static str> {
    let whole = |from: u64, to: u64| v.as_u64().is_some_and(|n| (from..=to).contains(&n));
    let text = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
    let list = |v: &Value| v.as_array().is_some_and(|a| a.iter().all(text));
    let provider = |v: &Value| {
        let via = v["via"].as_str().is_some_and(|via| SUMMARY.contains(&via));
        via && ["model", "url", "effort"].iter().all(|k| v[k].is_null() || v[k].is_string())
    };
    let hook = |h: &Value| h["event"].as_str().is_some_and(|e| EVENTS.contains(&e)) && text(&h["run"]);
    let fits = match key {
        "apps" => list(v),
        "calendars" => v.is_null() || list(v),
        "meetings" => v.as_str().is_some_and(|p| std::path::Path::new(p).is_absolute()),
        "tail_seconds" | "hook_seconds" => whole(1, 3_600),
        "min_seconds" => whole(0, 3_600),
        "threads" => whole(1, 32),
        "keep_audio_days" => v.is_null() || whole(0, 3_650),
        "process" | "voices" | "know" | "calendar" | "setup_done" | "update_auto" | "widget" => v.is_boolean(),
        "update_every" => v.as_str().is_some_and(|s| Every::of(s).is_some()),
        "mic" | "user_name" | "summary_template" => v.is_null() || v.is_string(),
        "capture" => v == "app" || v == "all",
        "quality" => v == "normal" || v == "high",
        "model" => v.as_str().is_some_and(|id| models::TEXT.iter().any(|m| m.id == id)),
        "summary" | "summary_backup" => v.is_null() || provider(v),
        "hooks" => v.as_array().is_some_and(|a| a.iter().all(hook)),
        _ => return Err("такой настройки нет"),
    };
    if fits { Ok(()) } else { Err("такое значение не подходит") }
}

/// Команда, которую Reco запускает после этапа.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hook {
    pub event: String,
    pub run: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Processing {
    pub on: bool,
    pub model: String,
    pub voices: bool,
    /// Узнавать знакомые голоса.
    pub know: bool,
    pub threads: u32,
    /// Как подписывать хозяина микрофона.
    pub me: Option<String>,
    /// `{"via": …, "model": …, "url": …, "effort": …}` или `null`.
    pub summary: Value,
    pub backup: Value,
    pub template: Option<String>,
    pub keep_days: Option<u64>,
    pub hooks: Vec<Hook>,
    pub hook_seconds: u64,
}

impl Processing {
    pub fn summary_via(&self) -> Option<&str> {
        self.summary["via"].as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("reco-settings-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("settings.json")
    }

    #[test]
    fn умолчания_и_чужие_ключи_не_теряются() {
        let path = temp("keep");
        std::fs::write(&path, "\u{feff}{\"tail_seconds\": 5, \"будущее\": [1]}").unwrap();
        let (mut s, broken) = Settings::load(path.clone()).unwrap();
        assert!(broken.is_none() && s.apps().is_empty());
        assert_eq!(s.rules(), Rules { tail_ms: 5_000, min_ms: 10_000 });
        assert_eq!((s.log(), s.meetings()), (DEFAULT_LEVEL, path.with_file_name("meetings")));
        s.set_apps(&["a.exe".into()]).unwrap();
        s.set_quiet_until(Some(7)).unwrap();
        let (s, _) = Settings::load(path.clone()).unwrap();
        assert_eq!((s.apps(), s.quiet_until()), (vec!["a.exe".to_owned()], Some(7)));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("будущее") && !text.contains("\"log\""), "{text}");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn обработка_по_умолчанию_и_своя() {
        let path = temp("process");
        std::fs::write(&path, "{}").unwrap();
        let (mut s, _) = Settings::load(path.clone()).unwrap();
        let p = s.processing();
        assert!(p.on && p.voices && p.hooks.is_empty() && p.summary_via().is_none());
        assert_eq!((p.keep_days, p.threads, p.model.as_str()), (Some(14), 4, "gigaam-v4"));
        s.set_summary(Some("codex")).unwrap();
        assert_eq!(s.processing().summary_via(), Some("codex"));
        s.set_summary(None).unwrap();
        assert_eq!(s.processing().summary_via(), None);
        let own =
            r#"{"keep_audio_days": null, "hooks": [{"event": "summary.ready", "run": "a {session}"}, {"event": 1}]}"#;
        std::fs::write(&path, own).unwrap();
        let p = Settings::load(path.clone()).unwrap().0.processing();
        assert_eq!(p.keep_days, None);
        assert_eq!(p.hooks, [Hook { event: "summary.ready".into(), run: "a {session}".into() }]);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn окно_меняет_всё_или_ничего() {
        let path = temp("change");
        std::fs::write(&path, r#"{"apps": ["a.exe"], "своё": 1}"#).unwrap();
        let (mut s, _) = Settings::load(path.clone()).unwrap();
        let change = |s: &mut Settings, v: Value| s.change(v.as_object().unwrap());
        for bad in [
            json!({ "tail_seconds": 0 }),
            json!({ "лишнее": 1 }),
            json!({ "model": "нет такой" }),
            json!({ "apps": [""] }),
            json!({ "summary": { "via": "почта" } }),
            json!({ "summary": { "via": "codex", "effort": 3 } }),
            json!({ "hooks": [{ "event": "x", "run": "a" }] }),
            json!({ "voices": false, "meetings": "относительная" }),
        ] {
            assert!(change(&mut s, bad.clone()).is_err(), "{bad}");
        }
        assert!(s.processing().voices && s.setup_done());
        let good = json!({ "voices": false, "keep_audio_days": null, "capture": "all", "quality": "high", "mic": "id",
            "calendars": ["work"], "summary": { "via": "ollama", "model": "m", "effort": "none" }, "tail_seconds": 7, "setup_done": false, "widget": false });
        assert!(s.widget());
        change(&mut s, good.clone()).unwrap();
        let (s, _) = Settings::load(path.clone()).unwrap();
        let view = s.view();
        for (key, value) in good.as_object().unwrap() {
            assert_eq!(&view[key], value, "{key}");
        }
        assert_eq!(s.sound(), Sound { mic: Some("id".into()), everything: true, high: true });
        assert_eq!(s.calendar(), Calendar { on: true, only: Some(vec!["work".into()]) });
        assert!(std::fs::read_to_string(&path).unwrap().contains("своё"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn испорченный_файл_отложен() {
        let path = temp("broken");
        std::fs::write(&path, "{\"apps\": [").unwrap();
        let (s, broken) = Settings::load(path.clone()).unwrap();
        assert!(broken.is_some() && s.apps().is_empty());
        assert!(path.with_extension("broken.json").exists() && !path.exists());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
