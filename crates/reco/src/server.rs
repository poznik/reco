//! Просьбы окна. Устройство канала и список просьб: `docs/06-UI.md`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reco_core::journal::{self, Value, json};
use reco_core::settings::Settings;
use reco_core::stages::{self, MARK, TRACKS, Task};
use reco_core::{calendar, library, models, people};
use reco_engine::autopilot::{Command, Control};
use reco_engine::live::{Desk, Stage};
use reco_engine::processing::{Order, Queue, What, Work};
use reco_engine::{import, store, wincal};
use reco_win::system::{Com, unix_ms, unix_now};
use reco_win::tray::Poke;
use reco_win::{pipe, registry, shell};

use crate::update::Updates;
use crate::{Args, guard, install};

/// То, чем пользуются и значок, и окно.
pub struct Core {
    pub args: Args,
    pub settings: Arc<Mutex<Settings>>,
    pub control: Arc<Control>,
    pub queue: Arc<Queue>,
    pub live: Desk,
    pub updates: Updates,
    pub poke: Poke,
}

type Answer = Result<Value, String>;

/// Слушает канал, пока живёт программа. Без него работает всё, кроме окна.
pub fn start(core: Arc<Core>) {
    let mut server = match pipe::Server::open(&pipe::of_home(&core.args.home)) {
        Ok(server) => server,
        Err(e) => return journal::error("window.no_channel", json!({ "text": e.to_string() })),
    };
    let work = move || {
        loop {
            match server.accept() {
                Ok(guest) => {
                    let core = core.clone();
                    let one = move || talk(&core, guest);
                    if let Err(e) = std::thread::Builder::new().name("окно".into()).stack_size(512 * 1024).spawn(one)
                    {
                        journal::error("window.failed", json!({ "text": e.to_string() }));
                    }
                }
                Err(e) => {
                    journal::warn("window.failed", json!({ "text": e.to_string() }));
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
    };
    if let Err(e) = std::thread::Builder::new().name("канал".into()).stack_size(256 * 1024).spawn(work) {
        journal::error("window.no_channel", json!({ "text": e.to_string() }));
    }
}

fn talk(core: &Core, mut guest: pipe::Guest) {
    let Ok(line) = guest.read() else { return };
    let started = Instant::now();
    let question: Value = serde_json::from_str(&line).unwrap_or_default();
    let what = question["do"].as_str().unwrap_or_default();
    let answer = obey(core, what, &question);
    // окно спрашивает состояние несколько раз в секунду, в журнале этому не место
    if what != "state" && what != "live" {
        let ms = started.elapsed().as_millis() as u64;
        journal::info("window.asked", json!({ "do": what, "ms": ms, "error": answer.as_ref().err() }));
    }
    let answer = match answer {
        Ok(v) => json!({ "ok": v }),
        Err(e) => json!({ "error": e }),
    };
    let _ = guest.answer(&answer.to_string());
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn obey(core: &Core, what: &str, q: &Value) -> Answer {
    let string = |key: &str| q[key].as_str();
    let need = |key: &str| q[key].as_str().ok_or_else(|| format!("не указано {key}"));
    let done = Ok(Value::Bool(true));
    let order = |command: Command| {
        core.control.send(command);
        Ok(Value::Bool(true))
    };
    let call = || q["id"].as_u64().map(|id| id as u32).ok_or("не указана запись".to_owned());
    match what {
        "state" => Ok(state(core)),
        "live" => Ok(said(core, call()?, q["from"].as_u64().unwrap_or(0), q["last"].as_u64())),
        "record" => order(Command::Record),
        "stop" => order(Command::Stop(call()?)),
        "pause" => order(Command::Pause(call()?, q["on"].as_bool().unwrap_or(true))),
        "discard" => order(Command::Discard(call()?)),
        "quiet" => {
            let until = q["until"].as_u64();
            guard(&core.settings).set_quiet_until(until).map_err(text)?;
            order(Command::Quiet(until))
        }
        "settings" => Ok(view(core)),
        "set" => set(core, q),
        "folder" => move_to(core, Path::new(need("to")?), q["move"].as_bool().unwrap_or(false)),
        "title" => named(core, q, "own", |f| library::set_title(f, string("title"))),
        "events" => events(core, q),
        "choose" => {
            let event = Some(&q["event"]).filter(|e| e.is_object());
            let how = if string("title").is_some() { "own" } else { event.map_or("none", |_| "event") };
            named(core, q, how, |f| match string("title") {
                Some(title) => library::choose_title(f, title),
                None => library::choose_event(f, event),
            })
        }
        "unchoose" => named(core, q, "back", |f| library::put_back(f, &q["was"]).map(|()| Value::Bool(true))),
        "name" => {
            let folder = folder(core, q)?;
            let undo = core.queue.name(&folder, need("who")?, string("name"))?;
            told(core, folder);
            Ok(undo)
        }
        "refuse" => {
            let on = q["on"].as_bool().unwrap_or(true);
            core.queue.refuse(&folder(core, q)?, need("who")?, need("name")?, on)?;
            done
        }
        "people" => Ok(people::list(&root(core)).into()),
        "rename_voice" => core.queue.rename_voice(need("name")?, need("to")?),
        "restore_voice" => core.queue.restore_voice(&q["was"], need("name")?).map(|()| Value::Bool(true)),
        "forget_voice" => core.queue.forget_voice(need("name")?),
        "remember_voice" => core.queue.remember(&q["prints"]).map(|()| Value::Bool(true)),
        "summary" => edit(core, q, |f| library::set_summary(f, &q["sections"])),
        "swap" => named(core, q, "second", library::swap_event),
        "keep" => edit(core, q, library::drop_other),
        "restore" => {
            let folder = folder(core, q)?;
            core.queue.restore(&folder, &q["files"])?;
            told(core, folder);
            done
        }
        "trash" => trash(core, q),
        "split_hint" => core.queue.split_hint(need("id")?, q["line"].as_u64().map(|n| n as usize)),
        "split" => {
            let (line, start) = q["line"].as_u64().zip(q["start"].as_u64()).ok_or("не указано, где делить")?;
            core.queue.split(need("id")?, (line as usize, start), string("title")).map(|d| d.json())
        }
        "merge" => core.queue.merge(need("first")?, need("id")?).map(|d| d.json()),
        "undo" => core.queue.undo(need("key")?).map(|ids| json!({ "ids": ids })),
        "settle" => core.queue.settle(need("key")?).map(|()| Value::Bool(true)),
        "retry" => retry(core, q),
        "calendar" => {
            let folder = folder(core, q)?;
            library::forget_pick(&folder).map_err(text)?;
            core.queue.send(Order::Calendar(folder));
            done
        }
        "fetch" => {
            let ids = q["ids"].as_array();
            let ids = ids.map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>());
            let known = |id: &String| models::all().any(|m| m.id == id);
            if ids.iter().flatten().any(|id| !known(id)) {
                return Err("такой модели нет".into());
            }
            core.queue.fetch(ids);
            done
        }
        "update" | "update_check" => {
            let heard = if what == "update" { core.updates.press() } else { core.updates.check() };
            if heard { done } else { Err("эта копия Reco сама не обновляется".into()) }
        }
        "cancel" => {
            core.queue.cancel_fetch();
            done
        }
        "forget_model" => core.queue.forget_model(need("id")?).map(|()| Value::Bool(true)),
        "summary_models" => core.queue.summary_models(&json!({ "via": need("via")?, "url": string("url") })),
        "check" => match string("what") {
            Some("summary") => core.queue.check(false).map(|ms| json!({ "ms": ms })),
            Some("backup") => core.queue.check(true).map(|ms| json!({ "ms": ms })),
            Some("calendar") => wincal::ask(&json!({ "get": "calendars" })),
            _ => Err("непонятно, что проверить".into()),
        },
        "hook" => {
            let (code, output, ms) = core.queue.try_hook(need("event")?, need("run")?, &folder(core, q)?)?;
            Ok(json!({ "code": code, "output": output, "ms": ms }))
        }
        "import" => {
            let from = Path::new(need("from")?);
            if q["count"] == true {
                return Ok(json!({ "found": import::count(from) }));
            }
            let (copied, skipped) = core.queue.import(from)?;
            Ok(json!({ "copied": copied, "skipped": skipped }))
        }
        _ => Err("такой просьбы Reco не знает".into()),
    }
}

/// Живой текст созвона с фразы номер `from`. `next` — с какой спросить в следующий раз: раньше неё ничего
/// уже не изменится. `last` — не больше стольких последних. `s` — секунды от начала записи.
fn said(core: &Core, id: u32, from: u64, last: Option<u64>) -> Value {
    let Some((stage, phrases)) = core.live.read(id, from) else { return json!({ "stage": "off" }) };
    let now = unix_ms();
    let extra = last.map_or(0, |n| phrases.len().saturating_sub(n as usize));
    let phrases = &phrases[extra..];
    let calls = core.control.state().calls;
    let began = calls.iter().find(|c| c.id == id).map_or(now, |c| now - c.started.elapsed().as_millis() as u64);
    // точка приходит и к фразе, которая уже считалась законченной
    let growing = phrases.iter().find(|p| p.last + 5_000 > now).map(|p| p.id);
    let next = growing.unwrap_or_else(|| phrases.last().map_or(from, |p| p.id));
    let list: Vec<Value> = phrases
        .iter()
        .map(|p| {
            json!({ "id": p.id, "me": p.me, "s": p.at.saturating_sub(began) / 1000, "text": p.text,
            "going": !p.is_over(now) })
        })
        .collect();
    json!({ "stage": stage.word(), "why": if let Stage::Failed(why) = &stage { Some(why) } else { None }, "next": next,
        "phrases": list })
}

fn state(core: &Core) -> Value {
    let (state, live) = (core.control.state(), core.control.live());
    let calls: Vec<Value> = state
        .calls
        .iter()
        .map(|c| {
            let mut v = json!({ "id": c.id, "app": c.name, "seconds": c.seconds(), "paused": c.paused });
            if let Some((left, part)) = c.closing.map(|c| c.left()) {
                v["closing"] = json!({ "left": left, "part": part });
            }
            if let Some((_, l)) = live.iter().find(|(id, _)| *id == c.id) {
                v["levels"] = json!(l.levels());
                v["silent"] = l.silent_s().into();
                v["blind"] = l.is_blind().into();
                v["mic_down"] = l.mic_down().into();
                v["folder"] = l.folder.as_str().into();
            }
            v
        })
        .collect();
    let apps = guard(&core.settings).apps().len();
    json!({
        "calls": calls, "skipped": state.skipped, "using_mic": state.using_mic, "problem": state.problem,
        "quiet_until": state.quiet_until, "apps": apps, "work": work(&core.queue.work()), "build": reco_engine::BUILD,
        "live_lacks": reco_engine::live::lacks(&core.args.home),
        "update": core.updates.view(),
    })
}

fn work(w: &Work) -> Value {
    let now = w.now.as_ref().map(|n| {
        let what = match n.what {
            What::Text => "text",
            What::Voices => "voices",
            What::Summary => "summary",
        };
        json!({ "what": what, "folder": n.folder, "part": n.part, "seconds": n.started.elapsed().as_secs() })
    });
    json!({
        "now": now, "waiting": w.waiting, "texts": w.texts, "later": w.later, "stuck": w.stuck, "lacking_mb": w.lacking_mb,
        "people_mb": w.people_mb,
        "fetch": { "ids": w.fetch.ids, "part": w.fetch.part, "waiting": w.fetch.waiting, "failed": w.fetch.failed }, "import": w.import,
    })
}

fn view(core: &Core) -> Value {
    let mut all = guard(&core.settings).view();
    all["autostart"] = registry::autostart(&install::autostart_name(&core.args)).is_some().into();
    all
}

/// Меняет настройки и сразу применяет их.
fn set(core: &Core, q: &Value) -> Answer {
    let mut values = q["values"].as_object().cloned().ok_or("не указаны настройки")?;
    if let Some(on) = values.remove("autostart") {
        let exe = std::env::current_exe().map_err(text)?;
        install::autostart(&core.args, on.as_bool().unwrap_or(false).then_some(&*exe)).map_err(text)?;
    }
    if values.contains_key("meetings") {
        return Err("папку встреч меняет отдельная просьба".into());
    }
    if !values.is_empty() {
        change(core, &values)?;
    }
    Ok(view(core))
}

/// Меняет настройки и рассказывает об этом всем, кого они касаются.
pub fn change(core: &Core, values: &serde_json::Map<String, Value>) -> Result<(), String> {
    let keys: Vec<&String> = values.keys().collect();
    journal::info("settings.changed", json!({ "keys": keys }));
    let mut settings = guard(&core.settings);
    settings.change(values)?;
    let (apps, sound, rules) = (settings.apps(), settings.sound(), settings.rules());
    let calendar = settings.calendar();
    drop(settings);
    if values.contains_key("apps") {
        core.control.send(Command::Apps(apps));
    }
    core.control.send(Command::Tune(sound, rules, calendar));
    core.queue.send(Order::Look);
    if values.keys().any(|k| k.starts_with("update_")) {
        core.updates.plan();
    }
    core.poke.poke();
    Ok(())
}

fn root(core: &Core) -> PathBuf {
    guard(&core.settings).meetings()
}

/// Папка встречи из просьбы.
fn folder(core: &Core, q: &Value) -> Result<PathBuf, String> {
    let id = q["id"].as_str().ok_or("не указана встреча")?;
    library::folder(&root(core), id).map_err(text)
}

fn folders(core: &Core, q: &Value) -> Result<Vec<PathBuf>, String> {
    let root = root(core);
    let ids = q["ids"].as_array().ok_or("не указаны встречи")?;
    ids.iter().map(|id| library::folder(&root, id.as_str().unwrap_or_default()).map_err(text)).collect()
}

/// Правка встречи. Ответ — прежнее содержимое файлов, `restore` возвращает его.
fn edit(core: &Core, q: &Value, change: impl FnOnce(&Path) -> std::io::Result<Value>) -> Answer {
    let folder = folder(core, q)?;
    let undo = change(&folder).map_err(text)?;
    told(core, folder);
    Ok(undo)
}

/// Говорит хукам о правке.
fn told(core: &Core, folder: PathBuf) {
    if folder.join("transcript.json").is_file() {
        core.queue.send(Order::Updated(folder));
    }
}

/// Из чего выбрать имя встречи: её нынешнее имя, встречи календаря, которые идут сейчас, и соседние.
/// У законченной записи «сейчас» — её последняя минута. `why` — почему список пуст или неполон.
/// С ключом `brief` календарь не спрашивает.
fn events(core: &Core, q: &Value) -> Answer {
    const HALF_DAY: u64 = 12 * 3_600_000;
    let folder = folder(core, q)?;
    if q["brief"] == true {
        return Ok(json!({ "now": library::name_now(&folder), "live": [], "near": [], "why": "wait" }));
    }
    let calendar = guard(&core.settings).calendar();
    let meta = library::read_json(&folder.join("meta.json")).unwrap_or_default();
    let ended = meta["ended"].as_str().and_then(calendar::unix_ms).map(|t| t.saturating_sub(60_000));
    let at = ended.unwrap_or_else(|| unix_now() * 1000);
    let asked = if calendar.on { wincal::events(at.saturating_sub(HALF_DAY), at + HALF_DAY) } else { None };
    let why = match &asked {
        None if !calendar.on => Some("off"),
        None => Some("silent"),
        Some((_, all)) => (!all).then_some("part"),
    };
    let (live, near) = calendar::around(&asked.unwrap_or_default().0, calendar.only.as_deref(), at);
    let list = |l: Vec<calendar::Event>| l.iter().map(calendar::Event::json).collect::<Vec<_>>();
    let data = json!({ "folder": store::name_of(&folder), "live": live.len(), "near": near.len(), "why": why });
    journal::info("calendar.offered", data);
    Ok(json!({ "now": library::name_now(&folder), "live": list(live), "near": list(near), "why": why }))
}

/// Человек назвал встречу. Само имя в журнал не попадает.
fn named(core: &Core, q: &Value, how: &str, change: impl FnOnce(&Path) -> std::io::Result<Value>) -> Answer {
    let from = || folder(core, q).map(|f| library::name_from(&f).0).ok();
    let was = from();
    let answer = edit(core, q, change);
    journal::info(
        "meeting.named",
        json!({ "folder": q["id"], "how": how, "was": was, "from": from(), "error": answer.as_ref().err() }),
    );
    core.poke.poke();
    answer
}

fn trash(core: &Core, q: &Value) -> Answer {
    let folders = folders(core, q)?;
    if folders.iter().any(|f| f.join(MARK).exists()) {
        return Err("эта встреча ещё записывается".into());
    }
    let busy = core.queue.work().now.map(|n| n.folder);
    if folders.iter().any(|f| Some(store::name_of(f)) == busy) {
        return Err("эта встреча сейчас обрабатывается, удали её через минуту".into());
    }
    let _com = Com::for_windows().map_err(text)?;
    shell::trash(&folders).map_err(text)?;
    journal::info("meeting.trashed", json!({ "count": folders.len() }));
    core.queue.send(Order::Look);
    Ok(folders.len().into())
}

/// Повторяет этап, даже если он уже удался. Прежний результат лежит на месте, пока не готов новый.
fn retry(core: &Core, q: &Value) -> Answer {
    let task = match q["stage"].as_str() {
        Some("text") => Task::Text,
        Some("summary") => Task::Summary,
        _ => return Err("непонятно, что повторить".into()),
    };
    let summary = guard(&core.settings).processing().summary_via().is_some() || q["with"]["summary"].is_object();
    if task == Task::Summary && !summary {
        return Err("не выбрано, кто готовит итоги".into());
    }
    let folders = folders(core, q)?;
    for folder in &folders {
        if task == Task::Text && !TRACKS.iter().any(|t| folder.join(t).is_file()) {
            return Err("звука этой встречи уже нет, расшифровать заново не получится".into());
        }
        if task == Task::Summary && !folder.join("transcript.json").is_file() {
            return Err("расшифровки ещё нет".into());
        }
    }
    let with = if q["with"].is_object() { q["with"].clone() } else { json!({}) };
    for folder in &folders {
        journal::info("process.again", json!({ "folder": store::name_of(folder), "stage": task.name() }));
        stages::ask_again(folder, task, with.clone()).map_err(text)?;
        // прежние итоги написаны по прежней расшифровке
        if task == Task::Text && summary {
            stages::ask_again(folder, Task::Summary, json!({})).map_err(text)?;
        }
    }
    core.queue.send(Order::Look);
    Ok(folders.len().into())
}

/// Меняет папку встреч. На другой диск встречи копируются, прежние остаются на месте.
fn move_to(core: &Core, to: &Path, with_files: bool) -> Answer {
    let from = root(core);
    let same = |a: &Path, b: &Path| a.as_os_str().eq_ignore_ascii_case(b.as_os_str());
    if !to.is_absolute() || same(to, &core.args.home) || to.starts_with(&from) || same(to, &from) {
        return Err("эта папка не подходит, выбери другую".into());
    }
    if !core.control.state().calls.is_empty() {
        return Err("сейчас идёт запись, смени папку после неё".into());
    }
    if core.queue.work().now.is_some() {
        return Err("сейчас обрабатывается встреча, смени папку через несколько минут".into());
    }
    core.queue.settle_all();
    fs::create_dir_all(to).map_err(text)?;
    let probe = to.join(".reco-проверка");
    fs::write(&probe, "")
        .and_then(|()| fs::remove_file(&probe))
        .map_err(|e| format!("в эту папку нельзя писать: {e}"))?;
    let mut values = serde_json::Map::new();
    values.insert("meetings".into(), to.to_string_lossy().into());
    guard(&core.settings).change(&values)?;
    core.control.send(Command::Out(to.to_owned()));
    let (mut moved, mut copied, mut left) = (0, 0, 0);
    for id in if with_files { library::ids(&from) } else { Vec::new() } {
        let (old, new) = (from.join(&id), to.join(&id));
        if !old.join("meta.json").is_file() {
            continue;
        }
        if new.exists() {
            left += 1;
        } else if fs::rename(&old, &new).is_ok() {
            moved += 1;
        } else {
            match store::copy_folder(&old, &new, |_| Ok(())) {
                Ok(()) => copied += 1,
                Err(e) => {
                    journal::warn("meeting.not_moved", json!({ "folder": id, "text": e.to_string() }));
                    left += 1;
                }
            }
        }
    }
    journal::info("settings.folder_changed", json!({ "moved": moved, "copied": copied, "left": left }));
    core.queue.send(Order::Look);
    Ok(json!({ "moved": moved, "copied": copied, "left": left }))
}
