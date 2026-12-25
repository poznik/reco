//! Что осталось сделать со встречей. Решает содержимое папки, поэтому ничего не теряется
//! ни при выключении, ни при сбое.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use serde_json::{Map, Value, json};

use crate::{files, library, people};

/// Неудачи обработки. Файл служебный, внешние программы его не читают.
pub const FILE: &str = ".reco.json";
pub const MARK: &str = ".recording.json";
pub const TRACKS: [&str; 2] = ["mic.opus", "call.opus"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    Text,
    /// Отпечатки голосов и узнавание.
    Voices,
    Summary,
}

impl Task {
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Voices => "voices",
            Self::Summary => "summary",
        }
    }
}

/// Чем кончилась последняя попытка.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trouble {
    pub tries: u32,
    /// Когда пробовать снова, секунды Unix. `None` — без человека не выйдет.
    pub next: Option<u64>,
    pub kind: String,
    pub text: String,
}

impl Trouble {
    /// Делать нечего, и это не сбой: во встрече никто не говорил.
    pub fn is_quiet(&self) -> bool {
        self.kind == "empty"
    }
}

/// Следующий шаг со встречей.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Всё готово, или это не встреча, или она ещё пишется.
    Nothing,
    Do(Task),
    Wait(Task, Trouble),
    Stuck(Task, Trouble),
}

/// Служебная запись о встрече целиком.
pub fn state(folder: &Path) -> Value {
    let read = fs::read(folder.join(FILE)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    read.filter(Value::is_object).unwrap_or_else(|| json!({}))
}

/// Меняет служебную запись. Пустую удаляет.
pub fn update(folder: &Path, change: impl FnOnce(&mut Map<String, Value>)) -> io::Result<()> {
    // внутри `reco` запись меняют и очередь, и просьбы окна
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let before = state(folder);
    let mut all = before.clone();
    change(all.as_object_mut().expect("запись — объект"));
    if all == before {
        return Ok(());
    }
    if all == json!({}) {
        return files::remove(&folder.join(FILE));
    }
    let temp = folder.join(".reco.json.tmp");
    fs::write(&temp, all.to_string())?;
    files::replace(&temp, &folder.join(FILE))
}

fn trouble(state: &Value, task: Task) -> Option<Trouble> {
    let v = &state[task.name()];
    Some(Trouble {
        // в испорченном файле может стоять любое число
        tries: v["tries"].as_u64()?.min(1_000) as u32,
        next: v["next"].as_u64(),
        kind: v["kind"].as_str().unwrap_or_default().into(),
        text: v["text"].as_str().unwrap_or_default().into(),
    })
}

fn asked(state: &Value, task: Task) -> Option<&Value> {
    state["again"].get(task.name()).filter(|v| v.is_object())
}

/// Чем повторить этап вместо того, что в настройках: `model`, `via`, `voices`. `None` — повторять не просили.
pub fn again(folder: &Path, task: Task) -> Option<Value> {
    asked(&state(folder), task).cloned()
}

/// Просит повторить готовый этап. Прежний результат остаётся, пока не готов новый.
pub fn ask_again(folder: &Path, task: Task, with: Value) -> io::Result<()> {
    update(folder, |all| {
        all.remove(task.name());
        library::section(all, "again").insert(task.name().into(), with);
    })
}

/// Этап готов: ни неудач, ни просьб о нём больше нет.
pub fn done(folder: &Path, task: Task) -> io::Result<()> {
    update(folder, |all| {
        all.remove(task.name());
        if task == Task::Text {
            // номера голосов теперь другие
            ["prints", "like", "not", Task::Voices.name()].iter().for_each(|key| drop(all.remove(*key)));
        }
        if let Some(list) = all.get_mut("again").and_then(Value::as_object_mut) {
            list.remove(task.name());
            if list.is_empty() {
                all.remove("again");
            }
        }
    })
}

/// Последняя неудача этапа.
pub fn failure(folder: &Path, task: Task) -> Option<Trouble> {
    trouble(&state(folder), task)
}

/// Какие этапы нужны, кроме расшифровки.
#[derive(Clone, Copy, Debug, Default)]
pub struct Want {
    pub voices: bool,
    pub summary: bool,
}

/// Пора ли узнавать голоса. Неудача здесь никого не останавливает: встреча готова и без имён.
fn voices_due(folder: &Path, state: &Value, now: u64) -> bool {
    let rested = trouble(state, Task::Voices).is_none_or(|t| t.next.is_some_and(|at| at <= now));
    people::wanted(state) && rested && folder.join(TRACKS[1]).is_file()
}

/// Что делать дальше. `now` — секунды Unix.
pub fn step(folder: &Path, want: Want, now: u64) -> Step {
    let has = |name: &str| folder.join(name).is_file();
    if has(MARK) || !has("meta.json") {
        return Step::Nothing;
    }
    let state = state(folder);
    let (sound, text) = (TRACKS.iter().any(|t| has(t)), has("transcript.json"));
    let task = if sound && asked(&state, Task::Text).is_some() {
        Task::Text
    } else if text && want.voices && voices_due(folder, &state, now) {
        Task::Voices
    } else if text && asked(&state, Task::Summary).is_some() {
        Task::Summary
    } else if state["imported"].is_string() {
        // перенесённую запись обрабатываем, только когда об этом просят
        return Step::Nothing;
    } else if !text {
        if !sound {
            return Step::Nothing;
        }
        Task::Text
    } else if want.summary && !has("summary.md") {
        Task::Summary
    } else {
        return Step::Nothing;
    };
    match trouble(&state, task) {
        None => Step::Do(task),
        Some(t) if t.is_quiet() => Step::Nothing,
        Some(t) => match t.next {
            None => Step::Stuck(task, t),
            Some(at) if at > now => Step::Wait(task, t),
            Some(_) => Step::Do(task),
        },
    }
}

/// Через сколько секунд повторить. Сеть и лимит ждём сколько нужно, непонятную ошибку — четыре раза.
fn pause(kind: &str, tries: u32) -> Option<u64> {
    const MINUTES: [u64; 4] = [1, 5, 15, 30];
    let step = MINUTES[(tries as usize - 1).min(3)] * 60;
    match kind {
        "limit" => Some(30 * 60),
        "offline" | "service" => Some(step),
        _ => (tries < 4).then_some(step),
    }
}

/// Запоминает неудачу и решает, когда повторить.
pub fn fail(folder: &Path, task: Task, kind: &str, text: &str, retry: bool, now: u64) -> io::Result<Trouble> {
    let tries = failure(folder, task).map_or(0, |t| t.tries) + 1;
    let next = pause(kind, tries).filter(|_| retry).map(|s| now + s);
    let t = Trouble { tries, next, kind: kind.into(), text: text.into() };
    let entry = json!({ "tries": tries, "next": next, "kind": kind, "text": text });
    update(folder, |all| {
        all.insert(task.name().into(), entry);
    })?;
    Ok(t)
}

/// Забывает неудачи: просят попробовать снова.
pub fn clear(folder: &Path, task: Task) -> io::Result<()> {
    update(folder, |all| {
        all.remove(task.name());
    })
}

/// Удаляет звук, который пора удалить. Возвращает имена и общий размер удалённого.
///
/// Без готовой расшифровки звук не трогаем, сколько бы он ни лежал.
pub fn forget_audio(folder: &Path, days: u64, now: std::time::SystemTime) -> io::Result<(Vec<&'static str>, u64)> {
    let ready = fs::read(folder.join("transcript.json")).ok();
    let ready = ready.and_then(|b| serde_json::from_slice::<Value>(&b).ok()).is_some_and(|v| v["segments"].is_array());
    let (mut names, mut bytes) = (Vec::new(), 0);
    let state = state(folder);
    let voices = trouble(&state, Task::Voices).is_some_and(|t| t.next.is_some());
    let wanted = trouble(&state, Task::Text).is_some() || asked(&state, Task::Text).is_some() || voices;
    if !ready || folder.join(MARK).exists() || wanted {
        return Ok((names, bytes));
    }
    for name in TRACKS {
        let path = folder.join(name);
        let Ok(meta) = path.metadata() else { continue };
        let age = now.duration_since(meta.modified()?).unwrap_or_default();
        if age.as_secs() >= days * 86_400 {
            fs::remove_file(&path)?;
            names.push(name);
            bytes += meta.len();
        }
    }
    Ok((names, bytes))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::*;

    const ALL: Want = Want { voices: false, summary: true };

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("reco-stages-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn шаги_встречи_по_порядку() {
        let d = folder("order");
        let put = |name: &str, text: &str| fs::write(d.join(name), text).unwrap();
        assert_eq!(step(&d, ALL, 0), Step::Nothing, "пустая папка");
        put("mic.opus", "звук");
        put(MARK, "");
        put("meta.json", "{}");
        assert_eq!(step(&d, ALL, 0), Step::Nothing, "ещё пишется");
        fs::remove_file(d.join(MARK)).unwrap();
        assert_eq!(step(&d, ALL, 0), Step::Do(Task::Text));
        put("transcript.json", r#"{"segments": []}"#);
        assert_eq!(step(&d, Want::default(), 0), Step::Nothing, "итоги не нужны");
        assert_eq!(step(&d, ALL, 0), Step::Do(Task::Summary));
        put("summary.md", "## ");
        assert_eq!(step(&d, ALL, 0), Step::Nothing);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn повторы_и_сдача() {
        let d = folder("retry");
        fs::write(d.join("meta.json"), "{}").unwrap();
        fs::write(d.join("call.opus"), "звук").unwrap();
        let mut now = 1_000;
        for wait in [60, 300, 900] {
            assert_eq!(fail(&d, Task::Text, "engine", "сбой", true, now).unwrap().next, Some(now + wait));
            assert!(matches!(step(&d, ALL, now), Step::Wait(Task::Text, _)));
            now += wait;
            assert_eq!(step(&d, ALL, now), Step::Do(Task::Text));
        }
        assert_eq!(fail(&d, Task::Text, "engine", "сбой", true, now).unwrap().next, None);
        assert!(matches!(step(&d, ALL, now + 999_999), Step::Stuck(Task::Text, t) if t.tries == 4 && t.text == "сбой"));
        clear(&d, Task::Text).unwrap();
        assert_eq!(step(&d, ALL, now), Step::Do(Task::Text));
        assert!(!d.join(FILE).exists());
        // сети может не быть хоть неделю
        for _ in 0..50 {
            assert!(fail(&d, Task::Text, "offline", "", true, now).unwrap().next.is_some());
        }
        assert_eq!(fail(&d, Task::Text, "key", "", false, now).unwrap().next, None);
        fail(&d, Task::Text, "empty", "", false, now).unwrap();
        assert_eq!(step(&d, ALL, now), Step::Nothing, "молчание — не сбой");
        fs::write(d.join(FILE), format!(r#"{{"text": {{"tries": {}, "kind": "engine"}}}}"#, u64::MAX)).unwrap();
        assert_eq!(fail(&d, Task::Text, "engine", "сбой", true, now).unwrap().next, None, "счётчик испорчен");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn повтор_готового_и_перенесённые() {
        let d = folder("again");
        let put = |name: &str| fs::write(d.join(name), r#"{"segments": []}"#).unwrap();
        ["meta.json", "transcript.json", "summary.md", "mic.opus"].iter().for_each(|n| put(n));
        assert_eq!(step(&d, ALL, 0), Step::Nothing);
        ask_again(&d, Task::Text, json!({ "model": "другая" })).unwrap();
        ask_again(&d, Task::Summary, json!({})).unwrap();
        assert_eq!(step(&d, Want::default(), 0), Step::Do(Task::Text));
        assert_eq!(again(&d, Task::Text).unwrap()["model"], "другая");
        let later = SystemTime::now() + Duration::from_secs(999 * 86_400);
        assert!(forget_audio(&d, 1, later).unwrap().0.is_empty(), "звук нужен для повтора");
        fail(&d, Task::Text, "engine", "сбой", false, 0).unwrap();
        assert!(matches!(step(&d, ALL, 9), Step::Stuck(Task::Text, _)));
        clear(&d, Task::Text).unwrap();
        assert_eq!(step(&d, ALL, 0), Step::Do(Task::Text), "просьба пережила неудачу");
        done(&d, Task::Text).unwrap();
        assert_eq!(step(&d, Want::default(), 0), Step::Do(Task::Summary), "о повторе итогов просили отдельно");
        done(&d, Task::Summary).unwrap();
        assert!(!d.join(FILE).exists());
        fs::remove_file(d.join("summary.md")).unwrap();
        update(&d, |all| drop(all.insert("imported".into(), "amanu".into()))).unwrap();
        assert_eq!(step(&d, ALL, 0), Step::Nothing);
        ask_again(&d, Task::Summary, json!({})).unwrap();
        assert_eq!(step(&d, ALL, 0), Step::Do(Task::Summary));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn звук_удаляется_только_после_расшифровки() {
        let d = folder("audio");
        fs::write(d.join("mic.opus"), "1234").unwrap();
        let later = SystemTime::now() + Duration::from_secs(15 * 86_400);
        let forget = |days, now| forget_audio(&d, days, now).unwrap();
        assert!(forget(14, later).0.is_empty(), "расшифровки нет");
        fs::write(d.join("transcript.json"), "обрыв").unwrap();
        assert!(forget(14, later).0.is_empty(), "расшифровка испорчена");
        fs::write(d.join("transcript.json"), r#"{"segments": []}"#).unwrap();
        assert!(forget(14, SystemTime::now()).0.is_empty(), "ещё рано");
        assert_eq!(forget(14, later), (vec!["mic.opus"], 4));
        fs::remove_dir_all(d).unwrap();
    }
}
