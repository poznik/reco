//! Очередь обработки: расшифровка, итоги, хуки и удаление старого звука.
//!
//! Очереди в памяти нет: что делать дальше, видно по папкам встреч (`reco_core::stages`).
//! Тяжёлую работу делает `reco-worker`, он запускается только на время обработки.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use reco_core::calendar::{self, Event as Meeting};
use reco_core::journal::{self, Value, json};
use reco_core::parts::Found;
use reco_core::settings::{Processing, Settings};
use reco_core::stages::{self, Step, Task, Want};
use reco_core::{library, models, people};
use reco_win::child::Family;
use reco_win::system::{Local, Waited, unix_ms, unix_now};

use crate::autopilot::Event;
use crate::naming;
use crate::parts::{self, Done};
use crate::store::name_of;
use crate::wincal;

/// Раз в столько смотрим, не пора ли удалить звук.
const SWEEP: Duration = Duration::from_secs(6 * 3600);
/// Сутки в миллисекундах.
const DAY: u64 = 86_400_000;
/// Через столько снова спросим календарь, если он не ответил.
const CALENDAR_RETRY_S: u64 = 600;
/// Больше вывода хуков не храним: прежний файл заменяется.
const HOOK_LOG: u64 = 1_000_000;

pub enum Order {
    /// Идёт ли запись. Пока идёт, расшифровка ждёт.
    Recording(bool),
    /// Запись началась или закрыта.
    Event(Event),
    /// Изменились настройки.
    Look,
    /// Повторить всё, что не вышло.
    Retry,
    /// Заново поискать встречу в календаре.
    Calendar(PathBuf),
    /// Человек поправил тему, имена или итоги.
    Updated(PathBuf),
    Quit,
}

/// Что показывать в трее.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Work {
    pub now: Option<Now>,
    /// Встречи, которые ждут своей очереди.
    pub waiting: usize,
    /// Сколько из них ждут расшифровки: только им нужны модели.
    pub texts: usize,
    /// Почему повторим позже.
    pub later: Option<String>,
    /// Без человека не выйдет: какая встреча и почему.
    pub stuck: Option<(String, String)>,
    /// Сколько мегабайт моделей не скачано.
    pub lacking_mb: u64,
    /// Сколько из них нужно, чтобы узнавать знакомые голоса. Расшифровка идёт и без этого.
    pub people_mb: u64,
    pub fetch: Fetch,
    /// Перенос записей: сколько готово и сколько всего.
    pub import: Option<(usize, usize)>,
}

/// Скачивание моделей. Идёт отдельно от обработки: одно другому не мешает.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fetch {
    /// Очередь, первая скачивается сейчас.
    pub ids: Vec<String>,
    /// Готовая часть первой, от 0 до 1.
    pub part: f64,
    /// Связь прервалась, следующая попытка скоро.
    pub waiting: bool,
    /// Что не скачалось и почему.
    pub failed: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Now {
    pub what: What,
    /// Имя папки встречи.
    pub folder: String,
    pub started: Instant,
    pub part: f64,
    /// Растёт, пока работа идёт: по нему вращается значок.
    pub beat: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Text,
    Voices,
    Summary,
}

/// Уведомление.
#[derive(Clone, Debug, Default)]
pub struct News {
    pub title: String,
    pub text: String,
    /// Встреча, которую откроет щелчок. Её тема есть в `text`, и в журнал он не попадёт.
    pub folder: Option<String>,
    /// Что-то не вышло.
    pub warning: bool,
}

struct Shared {
    settings: Arc<Mutex<Settings>>,
    /// Папка с настройками, журналом и моделями.
    home: PathBuf,
    worker: PathBuf,
    work: Mutex<Work>,
    news: Mutex<Vec<News>>,
    /// Встречи, которые сейчас делят, соединяют или возвращают: очередь их не трогает.
    held: Mutex<Vec<String>>,
    /// Правки, которые касаются нескольких встреч, идут по одной.
    swaps: Mutex<()>,
    /// Пора заново сверить голоса. Внутри — имена, которые человек снял.
    people: Mutex<Option<BTreeSet<String>>>,
    /// Попросили остановить скачивание.
    cancel: AtomicBool,
    quit: AtomicBool,
    changed: Box<dyn Fn() + Send + Sync>,
}

pub struct Queue {
    orders: Sender<Order>,
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Shared {
    fn show(&self, change: impl FnOnce(&mut Work)) {
        let mut own = guard(&self.work);
        let before = own.clone();
        change(&mut own);
        if *own != before {
            drop(own);
            (self.changed)();
        }
    }

    fn news(&self, news: News) {
        guard(&self.news).push(news);
        (self.changed)();
    }

    fn warn(&self, title: &str, text: &str) {
        self.news(News { title: title.into(), text: text.into(), warning: true, ..News::default() });
    }

    fn models(&self) -> PathBuf {
        self.home.join("models")
    }

    /// Какие этапы сейчас возможны, кроме расшифровки.
    fn want(&self, plan: &Processing) -> Want {
        let voices = plan.know && plan.voices && models::PEOPLE.is_ready(&self.models());
        Want { voices, summary: plan.summary_via().is_some() }
    }

    /// Сверяет голоса всех встреч с теми, кого назвал человек. Зовут под замком `swaps`.
    /// `running` — встреча, которую сейчас обрабатывает помощник.
    fn recognize(&self, why: &str, dropped: BTreeSet<String>, running: Option<String>) -> people::Report {
        let started = Instant::now();
        let (root, plan) = {
            let settings = guard(&self.settings);
            (settings.meetings(), settings.processing())
        };
        if !(plan.know && plan.voices) {
            return people::Report::default();
        }
        let mut held = guard(&self.held).clone();
        held.extend(running);
        let report = people::recognize(&root, &|id| held.iter().any(|h| h == id), &dropped);
        let changed: Vec<&String> = report.changed.iter().map(|c| &c.id).collect();
        journal::info(
            "voices.matched",
            json!({ "why": why, "known": report.known, "voices": report.voices, "changed": changed,
                "skipped": report.skipped, "judged": report.judged, "ms": started.elapsed().as_millis() as u64 }),
        );
        for (folder, text) in &report.failed {
            journal::error("voices.match_failed", json!({ "folder": folder, "text": text }));
        }
        if report.skipped > 0 {
            // занятую встречу очередь сверит, когда освободится
            guard(&self.people).get_or_insert_default().extend(dropped);
        }
        report
    }

    /// Задание для `reco-worker`.
    fn job(&self, task: &str, plan: &Processing, more: Value) -> Value {
        let level = match guard(&self.settings).log() {
            journal::Level::Off => "off",
            journal::Level::Info => "info",
            journal::Level::Debug => "debug",
        };
        let mut job = json!({
            "task": task, "models": self.models(), "model": plan.model, "threads": plan.threads, "voices": plan.voices,
            "me": plan.me, "summary": plan.summary, "backup": plan.backup, "template": plan.template,
            "logs": self.home.join("logs"), "log": level,
        });
        if let (Some(job), Some(more)) = (job.as_object_mut(), more.as_object()) {
            job.extend(more.clone());
        }
        job
    }
}

fn guard<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Пока живёт, очередь не берётся за эти встречи.
struct Hold<'a> {
    queue: &'a Queue,
    ids: Vec<String>,
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        guard(&self.queue.shared.held).retain(|id| !self.ids.contains(id));
        self.queue.send(Order::Look);
    }
}

impl Queue {
    /// `changed` вызывается из потока очереди, когда есть что показать.
    pub fn start(
        settings: Arc<Mutex<Settings>>,
        home: PathBuf,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let (orders, inbox) = channel();
        let worker = std::env::current_exe()?.with_file_name("reco-worker.exe");
        let shared = Arc::new(Shared {
            settings,
            home,
            worker,
            work: Mutex::default(),
            news: Mutex::default(),
            held: Mutex::default(),
            swaps: Mutex::default(),
            people: Mutex::default(),
            cancel: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            changed: Box::new(changed),
        });
        let theirs = shared.clone();
        let thread = std::thread::Builder::new().name("обработка".into()).stack_size(512 * 1024).spawn(move || {
            let (hooks, list) = channel();
            let runner = theirs.clone();
            let spawned = std::thread::Builder::new()
                .name("хуки".into())
                .stack_size(256 * 1024)
                .spawn(move || run_hooks(&runner, &list));
            if let Err(e) = spawned {
                journal::error("hook.failed", json!({ "text": e.to_string() }));
            }
            let (recording, asked_models) = (false, false);
            Loop { shared: &theirs, inbox, hooks, recording, asked_models, told: String::new(), calendar_at: None }
                .run();
        })?;
        Ok(Self { orders, shared, thread: Mutex::new(Some(thread)) })
    }

    pub fn send(&self, order: Order) {
        // очередь закрывается только вместе с программой
        let _ = self.orders.send(order);
    }

    pub fn work(&self) -> Work {
        guard(&self.shared.work).clone()
    }

    pub fn take_news(&self) -> Vec<News> {
        std::mem::take(&mut guard(&self.shared.news))
    }

    /// Останавливает обработку. Недоделанное продолжится при следующем запуске.
    pub fn quit(&self) {
        self.shared.quit.store(true, Ordering::SeqCst);
        self.send(Order::Quit);
        let Some(thread) = guard(&self.thread).take() else { return };
        let started = Instant::now();
        while !thread.is_finished() && started.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Просит очередь не трогать встречи. `stop` — работу над ними прервать, иначе занятая встреча — ошибка.
    fn hold(&self, ids: Vec<String>, stop: bool) -> Result<Hold<'_>, String> {
        guard(&self.shared.held).extend(ids.iter().cloned());
        let hold = Hold { queue: self, ids };
        let started = Instant::now();
        while self.work().now.is_some_and(|n| hold.ids.contains(&n.folder)) {
            if !stop || started.elapsed() > Duration::from_secs(10) {
                return Err("эта встреча сейчас обрабатывается, попробуй через минуту".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(hold)
    }

    /// Настройки для правки деления: где встречи, готовятся ли итоги.
    fn ground(&self) -> (PathBuf, bool, reco_core::settings::Calendar) {
        let settings = guard(&self.shared.settings);
        let plan = settings.processing();
        (settings.meetings(), plan.on && plan.summary_via().is_some(), settings.calendar())
    }

    /// Что показать до деления: место и темы.
    pub fn split_hint(&self, id: &str, line: Option<usize>) -> Result<Value, String> {
        let (root, _, calendar) = self.ground();
        parts::hint(&root, id, line, &calendar).map_err(|e| e.to_string())
    }

    /// Делит встречу перед репликой: `place` — её номер и время.
    pub fn split(&self, id: &str, place: (usize, u64), title: Option<&str>) -> Result<Done, String> {
        let _one = guard(&self.shared.swaps);
        let (root, summary, calendar) = self.ground();
        let _hold = self.hold(vec![id.into()], false)?;
        parts::split(&root, id, place, title, summary, &calendar).map_err(|e| e.to_string())
    }

    /// Соединяет встречу с предыдущей.
    pub fn merge(&self, first: &str, second: &str) -> Result<Done, String> {
        let _one = guard(&self.shared.swaps);
        let (root, summary, _) = self.ground();
        let _hold = self.hold(vec![first.into(), second.into()], false)?;
        parts::merge(&root, first, second, summary).map_err(|e| e.to_string())
    }

    /// Возвращает встречи, какими они были до правки. Ответ — их имена.
    pub fn undo(&self, key: &str) -> Result<Vec<String>, String> {
        let _one = guard(&self.shared.swaps);
        let root = self.ground().0;
        let _hold = self.hold(parts::touched(&root, key), true)?;
        parts::undo(&root, key).map_err(|e| e.to_string())
    }

    /// Правку уже не вернут.
    pub fn settle(&self, key: &str) -> Result<(), String> {
        let _one = guard(&self.shared.swaps);
        let root = self.ground().0;
        let _hold = self.hold(parts::leaving(&root, key), false)?;
        let made = parts::settle(&root, key).map_err(|e| {
            journal::warn("meeting.settle_failed", json!({ "key": key, "text": e.to_string() }));
            e.to_string()
        })?;
        made.iter().for_each(|id| self.send(Order::Updated(root.join(id))));
        Ok(())
    }

    /// Заканчивает все правки, например перед сменой папки встреч.
    pub fn settle_all(&self) {
        let _one = guard(&self.shared.swaps);
        parts::tidy(&self.ground().0, true);
    }

    fn recognize(&self, why: &str, dropped: BTreeSet<String>) -> people::Report {
        self.shared.recognize(why, dropped, self.work().now.map(|n| n.folder))
    }

    /// Человек назвал собеседника. `who` — голос или несколько через запятую, когда это один человек.
    /// Ответ — прежние файлы встречи, а в `more` — другие встречи, которые изменились вслед за ней.
    pub fn name(&self, folder: &Path, who: &str, name: Option<&str>) -> Result<Value, String> {
        let _one = guard(&self.shared.swaps);
        let mut undo = json!({});
        let mut dropped = BTreeSet::new();
        for who in who.split(',') {
            let was = library::name_of(folder, who);
            match library::set_name(folder, who, name) {
                Ok(old) => earlier(&mut undo, &old),
                Err(e) => {
                    // назвать половину голосов человека хуже, чем ни одного
                    library::restore(folder, &undo).map_err(|e| e.to_string())?;
                    return Err(e.to_string());
                }
            }
            dropped.extend(was.filter(|was| Some(was.as_str()) != name));
        }
        let report = self.recognize("name", dropped);
        let id = name_of(folder);
        let mut more = Vec::new();
        for change in report.changed {
            if change.id == id {
                // в этой же встрече узнался ещё один голос
                earlier(&mut undo, &change.files);
            } else {
                self.send(Order::Updated(folder.with_file_name(&change.id)));
                more.push(json!({ "id": change.id, "files": change.files }));
            }
        }
        if !more.is_empty() {
            undo["more"] = more.into();
        }
        Ok(undo)
    }

    /// Отменяет [`Queue::name`] и другие правки встречи.
    pub fn restore(&self, folder: &Path, undo: &Value) -> Result<(), String> {
        let _one = guard(&self.shared.swaps);
        let text = |e: std::io::Error| e.to_string();
        let mut own = undo.clone();
        let more = own.as_object_mut().and_then(|m| m.remove("more")).unwrap_or_default();
        let voices = own.get("speakers.json").is_some();
        let was = library::names_of(folder);
        library::restore(folder, &own).map_err(text)?;
        let root = folder.parent().unwrap_or(folder);
        for id in people::restore(root, &more).map_err(text)? {
            self.send(Order::Updated(root.join(id)));
        }
        if voices {
            let dropped = &was - &library::names_of(folder);
            for change in self.recognize("restore", dropped).changed {
                self.send(Order::Updated(root.join(change.id)));
            }
        }
        Ok(())
    }

    /// «Нет» на вопрос о голосе. `on: false` возвращает вопрос.
    pub fn refuse(&self, folder: &Path, voice: &str, name: &str, on: bool) -> Result<(), String> {
        let _one = guard(&self.shared.swaps);
        people::refuse(folder, voice, name, on).map_err(|e| e.to_string())?;
        for change in self.recognize("refuse", BTreeSet::new()).changed {
            self.send(Order::Updated(folder.with_file_name(&change.id)));
        }
        Ok(())
    }

    /// Меняет имя человека во всех встречах. Ответ: сколько их и что вернёт [`Queue::restore_voice`].
    pub fn rename_voice(&self, old: &str, new: &str) -> Result<Value, String> {
        let _one = guard(&self.shared.swaps);
        let new = new.split_whitespace().collect::<Vec<_>>().join(" ");
        if new.is_empty() {
            return Err("имя пустое".into());
        }
        let started = Instant::now();
        let root = self.ground().0;
        let mut all = people::rename(&root, old, &new).map_err(|e| e.to_string())?;
        let count = all.iter().filter(|c| c.files.get("speakers.json").is_some()).count();
        people::join(&mut all, self.recognize("rename", BTreeSet::from([old.to_owned()])).changed);
        journal::info(
            "voices.renamed",
            json!({ "meetings": count, "touched": all.len(), "ms": started.elapsed().as_millis() as u64 }),
        );
        all.iter().for_each(|c| self.send(Order::Updated(root.join(&c.id))));
        Ok(json!({ "name": new, "meetings": count, "was": all.iter().map(people::Change::json).collect::<Vec<_>>() }))
    }

    /// Отменяет [`Queue::rename_voice`]. `name` — имя, которое тогда поставили.
    pub fn restore_voice(&self, was: &Value, name: &str) -> Result<(), String> {
        let _one = guard(&self.shared.swaps);
        let root = self.ground().0;
        let mut ids: BTreeSet<String> = people::restore(&root, was).map_err(|e| e.to_string())?.into_iter().collect();
        journal::info("voices.rename_undone", json!({ "meetings": ids.len() }));
        ids.extend(self.recognize("restore", BTreeSet::from([name.to_owned()])).changed.into_iter().map(|c| c.id));
        ids.iter().for_each(|id| self.send(Order::Updated(root.join(id))));
        Ok(())
    }

    /// Забывает голос человека. Ответ возвращает его через [`Queue::remember`].
    pub fn forget_voice(&self, name: &str) -> Result<Value, String> {
        let _one = guard(&self.shared.swaps);
        let removed = people::forget(&self.ground().0, name).map_err(|e| e.to_string())?;
        journal::info("voices.forgotten", json!({ "prints": removed.as_array().map(Vec::len) }));
        self.recognize("forget", BTreeSet::new());
        Ok(removed)
    }

    pub fn remember(&self, removed: &Value) -> Result<(), String> {
        let _one = guard(&self.shared.swaps);
        people::remember(&self.ground().0, removed).map_err(|e| e.to_string())?;
        journal::info("voices.remembered", json!({ "prints": removed.as_array().map(Vec::len) }));
        for change in self.recognize("remember", BTreeSet::new()).changed {
            self.send(Order::Updated(self.ground().0.join(change.id)));
        }
        Ok(())
    }

    /// Ставит модели в очередь на скачивание. Без списка — всё, чего не хватает для работы.
    pub fn fetch(&self, ids: Option<Vec<String>>) {
        let plan = guard(&self.shared.settings).processing();
        let mut wanted = ids.unwrap_or_default();
        let text = wanted.iter().find(|id| models::TEXT.iter().any(|m| m.id == **id)).cloned();
        // без поиска речи и голосов модель текста бесполезна
        for m in models::missing(&self.shared.models(), text.as_deref().unwrap_or(&plan.model), plan.voices) {
            if !wanted.iter().any(|id| id == m.id) {
                wanted.push(m.id.into());
            }
        }
        let people = &models::PEOPLE;
        if plan.know
            && plan.voices
            && !people.is_ready(&self.shared.models())
            && !wanted.iter().any(|id| id == people.id)
        {
            wanted.push(people.id.into());
        }
        self.shared.cancel.store(false, Ordering::SeqCst);
        let mut idle = false;
        self.shared.show(|work| {
            idle = work.fetch.ids.is_empty();
            work.fetch.failed = None;
            for id in wanted {
                if !work.fetch.ids.contains(&id) {
                    work.fetch.ids.push(id);
                }
            }
        });
        if !idle {
            return;
        }
        let (shared, orders) = (self.shared.clone(), self.orders.clone());
        let work = move || fetch(&shared, &orders);
        if let Err(e) = std::thread::Builder::new().name("скачивание".into()).stack_size(256 * 1024).spawn(work)
        {
            self.shared.show(|work| work.fetch.ids.clear());
            journal::error("model.failed", json!({ "text": e.to_string() }));
        }
    }

    /// Останавливает скачивание. Скачанное остаётся и пригодится в следующий раз.
    pub fn cancel_fetch(&self) {
        self.shared.cancel.store(true, Ordering::SeqCst);
    }

    /// Удаляет модель, если она сейчас не нужна.
    pub fn forget_model(&self, id: &str) -> Result<(), String> {
        let plan = guard(&self.shared.settings).processing();
        let model = models::TEXT.iter().find(|m| m.id == id).ok_or("такой модели нет")?;
        if plan.model == id {
            return Err("эта модель выбрана для расшифровки, сначала выбери другую".into());
        }
        if self.work().fetch.ids.iter().any(|i| i == id) {
            return Err("эта модель сейчас скачивается".into());
        }
        let path = model.path(&self.shared.models());
        for path in [path.with_extension("part"), path] {
            match fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
                _ => {}
            }
        }
        journal::info("model.deleted", json!({ "id": id }));
        Ok(())
    }

    /// Настоящий короткий запрос к тому, кто готовит итоги. Ответ — за сколько миллисекунд ответил.
    pub fn check(&self, backup: bool) -> Result<u64, String> {
        let mut plan = guard(&self.shared.settings).processing();
        if backup {
            plan.summary = plan.backup.clone();
        }
        plan.backup = Value::Null;
        if plan.summary_via().is_none() {
            return Err("не выбрано, кто готовит итоги".into());
        }
        let started = Instant::now();
        let job = self.shared.job("check", &plan, Value::Null);
        let quit = || !self.shared.quit.load(Ordering::SeqCst);
        match call(&self.shared, &job, Duration::from_secs(300), &mut |_| quit()) {
            End::Done(_) => {
                self.send(Order::Look);
                Ok(started.elapsed().as_millis() as u64)
            }
            End::Failed { text, .. } => Err(text),
            End::Dropped => Err("Reco закрывается".into()),
        }
    }

    /// Модели сервиса и их уровни рассуждений. `service` — как в настройке `summary`.
    pub fn summary_models(&self, service: &Value) -> Result<Value, String> {
        let quit = || !self.shared.quit.load(Ordering::SeqCst);
        // выполняется долго только у Ollama с десятками моделей
        let patience = Duration::from_secs(90);
        self.worker("summary_models", json!({ "summary": service }), patience, &mut |_| quit())
            .map_err(|(_, text)| text)
    }

    /// Задание помощнику не о встречах. `tick` получает готовую часть и отвечает, продолжать ли.
    /// Ошибка — код и пояснение.
    pub fn worker(
        &self,
        task: &str,
        more: Value,
        patience: Duration,
        tick: &mut dyn FnMut(Option<f64>) -> bool,
    ) -> Result<Value, (String, String)> {
        let plan = guard(&self.shared.settings).processing();
        match call(&self.shared, &self.shared.job(task, &plan, more), patience, tick) {
            End::Done(v) => Ok(v),
            End::Failed { kind, text, .. } => Err((kind, text)),
            End::Dropped => Err(("stopped".into(), "Reco закрывается".into())),
        }
    }

    /// Проверка после выбора в меню: говорит о результате уведомлением.
    pub fn check_and_tell(self: &Arc<Self>) {
        let queue = self.clone();
        std::thread::spawn(move || match queue.check(false) {
            Ok(_) => {
                queue.send(Order::Retry);
                queue.shared.news(News {
                    title: "Итоги включены".into(),
                    text: "Проверочный запрос прошёл, итоги встреч будут готовиться сами.".into(),
                    ..News::default()
                });
            }
            Err(text) => {
                queue.shared.warn("Итоги пока не получаются", &format!("Проверочный запрос не прошёл: {text}."));
            }
        });
    }

    /// Запускает команду хука на встрече и возвращает код и вывод.
    pub fn try_hook(&self, event: &str, run: &str, folder: &Path) -> Result<(i32, String, u64), String> {
        let limit = Duration::from_secs(guard(&self.shared.settings).processing().hook_seconds);
        let data = json!({ "event": event, "session": folder, "folder": name_of(folder), "at": Local::now().iso(), "test": true });
        let started = Instant::now();
        let logs = self.shared.home.join("logs");
        fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
        // вывод показываем в окне, поэтому он нужен отдельно от остальных
        let path = logs.join(format!("hook-{}.txt", std::process::id()));
        let result = run_hook(&path, &self.shared.home, run, folder, &data, limit, || ());
        let output = String::from_utf8_lossy(&fs::read(&path).unwrap_or_default()).into_owned();
        let _ = fs::remove_file(&path);
        let ms = started.elapsed().as_millis() as u64;
        journal::info("hook.tried", json!({ "event": event, "code": result.as_ref().ok(), "ms": ms }));
        let output = output.split_once('\n').map_or("", |(_, rest)| rest.split_once('\n').map_or("", |(_, r)| r));
        Ok((result?, output.chars().take(4_000).collect(), ms))
    }

    /// Переносит записи Amanu. Возвращает, сколько перенесено и сколько пропущено.
    pub fn import(&self, from: &Path) -> Result<(usize, usize), String> {
        let mut busy = false;
        self.shared.show(|work| {
            busy = work.import.is_some();
            work.import.get_or_insert((0, 0));
        });
        if busy {
            return Err("перенос уже идёт".into());
        }
        let to = guard(&self.shared.settings).meetings();
        let done = crate::import::run(from, &to, &mut |n, all| self.shared.show(|w| w.import = Some((n, all))));
        self.shared.show(|work| work.import = None);
        self.send(Order::Look);
        done.map_err(|e| e.to_string())
    }
}

struct Loop<'a> {
    shared: &'a Arc<Shared>,
    inbox: Receiver<Order>,
    hooks: Sender<Occasion>,
    recording: bool,
    /// О том, что модели не скачаны, уже сказали.
    asked_models: bool,
    /// О какой неудаче сказали последней.
    told: String,
    /// Когда снова спросить календарь, секунды Unix. `None` — искать нечего.
    calendar_at: Option<u64>,
}

/// Чем кончилась работа помощника.
enum End {
    Done(Value),
    Failed {
        kind: String,
        text: String,
        retry: bool,
    },
    /// Прервали сами: началась запись или закрывается программа.
    Dropped,
}

/// Ближайшее дело и что показать.
#[derive(Default)]
struct Look {
    next: Option<(PathBuf, Task)>,
    work: Work,
    /// Когда проснуться ради повтора, секунды Unix.
    wake: Option<u64>,
}

impl Loop<'_> {
    fn run(mut self) {
        let (mut swept, mut known): (Option<Instant>, Option<Processing>) = (None, None);
        self.owed_hooks();
        while !self.shared.quit.load(Ordering::SeqCst) {
            let plan = self.plan();
            if known.as_ref() != Some(&plan) {
                let hooks: Vec<&str> = plan.hooks.iter().map(|h| h.event.as_str()).collect();
                journal::info(
                    "process.settings",
                    json!({ "on": plan.on, "model": plan.model, "voices": plan.voices, "threads": plan.threads,
                        "know": plan.know, "summary": plan.summary["via"], "backup": plan.backup["via"], "keep_days": plan.keep_days,
                        "hooks": hooks, "own_template": plan.template.is_some() }),
                );
                if plan.know && plan.voices {
                    // человек мог включить узнавание, а встречи — прийти с другого компьютера
                    guard(&self.shared.people).get_or_insert_default();
                } else if let Err(e) = people::hush(&self.meetings()) {
                    journal::error("voices.match_failed", json!({ "text": e.to_string() }));
                }
                known = Some(plan.clone());
            }
            if swept.is_none_or(|t| t.elapsed() >= SWEEP) {
                // идёт правка: она может ждать, пока очередь отпустит встречу, поэтому здесь не ждём
                if let Ok(_one) = self.shared.swaps.try_lock() {
                    for folder in parts::tidy(&self.meetings(), swept.is_none()) {
                        self.hook("meeting.updated", &folder, None);
                    }
                    swept = Some(Instant::now());
                    sweep(&self.meetings(), &plan, self.shared.want(&plan));
                }
            }
            self.know();
            self.catch_up();
            let look = self.look(&plan);
            self.show(look.work.clone());
            if let Some((folder, task)) = look.next {
                self.process(&folder, task, &plan);
                continue;
            }
            let wake = [look.wake, self.calendar_at].into_iter().flatten().min();
            let until = wake.map(|t| Duration::from_secs(t.saturating_sub(unix_now()).max(1)));
            let limit = until.unwrap_or(SWEEP).min(SWEEP);
            match self.inbox.recv_timeout(limit) {
                Ok(order) => self.obey(order),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Сверяет голоса, если с прошлого раза что-то изменилось.
    fn know(&mut self) {
        // правку из окна не ждём: она сама разбудит очередь
        let Ok(_one) = self.shared.swaps.try_lock() else { return };
        let Some(dropped) = guard(&self.shared.people).take() else { return };
        for change in self.shared.recognize("queue", dropped, None).changed {
            self.hook("meeting.updated", &self.meetings().join(change.id), None);
        }
    }

    fn plan(&self) -> Processing {
        guard(&self.shared.settings).processing()
    }

    fn meetings(&self) -> PathBuf {
        guard(&self.shared.settings).meetings()
    }

    /// Показывает очередь. О скачивании и переносе здесь ничего не известно.
    fn show(&self, new: Work) {
        self.shared.show(|work| {
            let (fetch, import) = (std::mem::take(&mut work.fetch), work.import);
            *work = Work { fetch, import, ..new };
        });
    }

    fn hook(&self, event: &'static str, folder: &Path, more: Option<Value>) {
        // начало записи не повторяем: после запуска оно уже никому не нужно
        if event != "recording.started" && folder.is_dir() && self.plan().hooks.iter().any(|h| h.event == event) {
            let owed = json!({ "event": event, "more": more });
            let kept = stages::update(folder, |all| {
                let list = all.entry(OWED).or_insert_with(|| json!([]));
                if let Some(list) = list.as_array_mut().filter(|l| !l.contains(&owed)) {
                    list.push(owed);
                }
            });
            if let Err(e) = kept {
                journal::error(
                    "hook.failed",
                    json!({ "event": event, "folder": name_of(folder), "text": e.to_string() }),
                );
            }
        }
        let _ = self.hooks.send(Occasion { event: event.into(), folder: folder.to_owned(), more, from: 0 });
    }

    /// Хуки, до которых не дошла очередь в прошлый раз: Reco закрыли или он погиб.
    fn owed_hooks(&self) {
        for entry in fs::read_dir(self.meetings()).into_iter().flatten().flatten() {
            let folder = entry.path();
            for owed in stages::state(&folder)[OWED].as_array().into_iter().flatten() {
                let Some(event) = owed["event"].as_str() else { continue };
                journal::info("hook.again", json!({ "event": event, "folder": name_of(&folder) }));
                let more = Some(owed["more"].clone()).filter(Value::is_object);
                let from = owed["from"].as_u64().unwrap_or(0) as usize;
                let _ = self.hooks.send(Occasion { event: event.to_owned(), folder: folder.clone(), more, from });
            }
        }
    }

    fn obey(&mut self, order: Order) {
        match order {
            Order::Recording(on) => self.recording = on,
            Order::Event(e) => {
                let mut live = (e.name != "recording.stopped").then(unix_ms);
                if let Some((topic, began)) = &e.topic {
                    live = Some(*began);
                    match naming::change(&e.folder, "window", || library::set_topic(&e.folder, topic)) {
                        Ok(true) => (self.shared.changed)(),
                        // запись уже закрыта, со своей темой её разберёт `recording.stopped`
                        Ok(false) => return,
                        Err(error) => {
                            let line = json!({ "folder": name_of(&e.folder), "text": error.to_string() });
                            return journal::error("call.topic_failed", line);
                        }
                    }
                } else {
                    self.hook(e.name, &e.folder, None);
                }
                self.recognize(&e.folder, e.app.as_deref(), live);
            }
            Order::Look | Order::Quit => {}
            Order::Retry => self.retry(),
            Order::Calendar(folder) => self.recognize(&folder, None, None),
            Order::Updated(folder) => self.hook("meeting.updated", &folder, None),
        }
    }

    /// Новые встречи раньше старых: их ждут.
    fn folders(&self) -> Vec<PathBuf> {
        let (root, held) = (self.meetings(), guard(&self.shared.held).clone());
        let free = library::ids(&root).into_iter().filter(|id| !held.contains(id));
        free.map(|id| root.join(id)).filter(|p| p.is_dir()).collect()
    }

    fn look(&mut self, plan: &Processing) -> Look {
        let mut look = Look::default();
        let lacking = models::missing(&self.shared.models(), &plan.model, plan.voices);
        if !plan.on {
            return look;
        }
        let megabytes = |bytes: u64| bytes.div_ceil(1_000_000);
        let want = self.shared.want(plan);
        let people = if plan.know && plan.voices && !want.voices { models::PEOPLE.load() } else { 0 };
        look.work.people_mb = megabytes(people);
        if !lacking.is_empty() {
            look.work.lacking_mb = megabytes(lacking.iter().map(|m| m.load()).sum::<u64>() + people);
        }
        let now = unix_now();
        for folder in self.folders() {
            match stages::step(&folder, want, now) {
                Step::Nothing => {}
                // голоса прошлых встреч узнаются между делом, человек их не ждёт
                Step::Do(Task::Voices) => {
                    if look.next.is_none() && !self.recording {
                        look.next = Some((folder, Task::Voices));
                    }
                }
                Step::Do(task) => {
                    let own = stages::again(&folder, task).and_then(|a| a["model"].as_str().map(str::to_owned));
                    let lacks = match own.filter(|_| task == Task::Text) {
                        Some(id) => !models::missing(&self.shared.models(), &id, plan.voices).is_empty(),
                        None => !lacking.is_empty(),
                    };
                    let blocked = task == Task::Text && (self.recording || lacks);
                    if look.next.is_none() && !blocked {
                        look.next = Some((folder, task));
                    } else {
                        look.work.waiting += 1;
                        look.work.texts += usize::from(task == Task::Text);
                    }
                }
                Step::Wait(task, t) => {
                    look.work.waiting += 1;
                    look.work.texts += usize::from(task == Task::Text);
                    look.wake = Some(look.wake.map_or(t.next.unwrap_or(now), |w| w.min(t.next.unwrap_or(now))));
                    look.work.later.get_or_insert(t.text);
                }
                Step::Stuck(_, t) => {
                    look.work.stuck.get_or_insert((name_of(&folder), t.text));
                }
            }
        }
        if look.work.texts > 0 && !lacking.is_empty() && !self.recording && !self.asked_models {
            self.asked_models = true;
            let mb = look.work.lacking_mb;
            journal::warn("process.no_models", json!({ "waiting": look.work.texts, "mb": mb }));
            self.shared.warn(
                "Встреча записана, расшифровать нечем",
                &format!("Щёлкни значок Reco и выбери «Скачать модели расшифровки», {mb} МБ."),
            );
        }
        look
    }

    fn process(&mut self, folder: &Path, task: Task, plan: &Processing) {
        let mut plan = plan.clone();
        let again = stages::again(folder, task);
        if let Some(with) = &again {
            if let Some(model) = with["model"].as_str().filter(|_| task == Task::Text) {
                plan.model = model.into();
            }
            plan.voices = with["voices"].as_bool().unwrap_or(plan.voices);
            if with["summary"].is_object() {
                (plan.summary, plan.backup) = (with["summary"].clone(), Value::Null);
            }
        }
        let plan = &plan;
        let (name, what) = match task {
            Task::Text => ("transcribe", What::Text),
            Task::Voices => ("prints", What::Voices),
            Task::Summary => ("summary", What::Summary),
        };
        let started = Instant::now();
        let data = json!({ "folder": name_of(folder), "stage": task.name(),
            "via": if task == Task::Summary { plan.summary_via() } else { None }, "again": again.is_some() });
        journal::info("process.started", data.clone());
        let end = self.call(name, what, folder, plan);
        let ms = started.elapsed().as_millis() as u64;
        let with = |more: Value| {
            let mut all = data.clone();
            if let (Some(all), Some(more)) = (all.as_object_mut(), more.as_object()) {
                all.extend(more.clone());
            }
            all
        };
        let saved = match end {
            End::Done(result) if task == Task::Voices => {
                // сами отпечатки в журнал не идут
                journal::info("process.done", with(json!({ "ms": ms })));
                let saved = people::store(folder, &result["voices"]).and_then(|()| stages::done(folder, task));
                guard(&self.shared.people).get_or_insert_default();
                self.spare(folder, plan);
                saved
            }
            End::Done(result) => {
                let kept = result["kept"] == true;
                journal::info("process.done", with(json!({ "ms": ms, "result": result })));
                self.hook(if task == Task::Text { "transcript.ready" } else { "summary.ready" }, folder, None);
                let cleared = stages::done(folder, task);
                if task == Task::Summary || plan.summary_via().is_none() {
                    let title = if task == Task::Text {
                        "Расшифровка готова"
                    } else if kept {
                        "Итоги не заменены: ты их исправил"
                    } else {
                        "Итоги готовы"
                    };
                    let id = name_of(folder);
                    let text = library::title(folder).unwrap_or_else(|| human(folder));
                    self.shared.news(News { title: title.into(), text, folder: Some(id), warning: false });
                }
                if task == Task::Text {
                    self.spare(folder, plan);
                }
                cleared
            }
            End::Dropped => {
                journal::info("process.dropped", with(json!({ "ms": ms, "recording": self.recording })));
                Ok(())
            }
            End::Failed { kind, text, retry } => stages::fail(folder, task, &kind, &text, retry, unix_now()).map(|t| {
                let data = with(json!({ "ms": ms, "kind": kind, "text": text, "tries": t.tries,
                    "retry_in_s": t.next.map(|n| n.saturating_sub(unix_now())) }));
                if t.is_quiet() {
                    journal::info("process.empty", data);
                } else {
                    journal::warn("process.failed", data);
                }
                // без имён встреча всё равно готова, поэтому о голосах не сообщаем
                if t.next.is_none() && task == Task::Voices {
                    self.spare(folder, plan);
                } else if t.next.is_none() && !t.is_quiet() {
                    let title = if task == Task::Text {
                        "Встреча не расшифрована"
                    } else {
                        "Итоги не готовы"
                    };
                    self.hook("meeting.failed", folder, Some(json!({ "stage": task.name(), "text": text })));
                    // неверный ключ остановит все встречи сразу, а сказать о нём нужно один раз
                    if self.told != text {
                        self.shared.news(News {
                            title: title.into(),
                            text: format!("{}: {text}", human(folder)),
                            folder: Some(name_of(folder)),
                            warning: true,
                        });
                        self.told = text;
                    }
                }
            }),
        };
        if let Err(e) = saved {
            // без отметки о неудаче очередь взялась бы за встречу снова немедленно
            journal::error("process.mark_failed", with(json!({ "text": e.to_string() })));
            self.pause(Duration::from_secs(60));
        }
    }

    /// Удаляет звук сразу, если хранить его не велено и он уже не нужен.
    fn spare(&self, folder: &Path, plan: &Processing) {
        if plan.keep_days == Some(0) {
            forget(folder, 0, self.shared.want(plan));
        }
    }

    /// Ждёт, но слушает просьбы.
    fn pause(&mut self, limit: Duration) {
        let started = Instant::now();
        while let Some(rest) = limit.checked_sub(started.elapsed()).filter(|_| !self.shared.quit.load(Ordering::SeqCst))
        {
            match self.inbox.recv_timeout(rest) {
                Ok(order) => self.obey(order),
                Err(_) => return,
            }
        }
    }

    fn retry(&mut self) {
        self.told.clear();
        let want = self.shared.want(&self.plan());
        for folder in self.folders() {
            if stages::failure(&folder, Task::Voices).is_some()
                && let Err(e) = stages::clear(&folder, Task::Voices)
            {
                journal::error("process.mark_failed", json!({ "text": e.to_string() }));
            }
            if let Step::Wait(task, _) | Step::Stuck(task, _) = stages::step(&folder, want, unix_now()) {
                journal::info("process.retry", json!({ "folder": name_of(&folder), "stage": task.name() }));
                if let Err(e) = stages::clear(&folder, task) {
                    journal::error("process.mark_failed", json!({ "text": e.to_string() }));
                }
            }
        }
    }

    /// Запускает `reco-worker` и ждёт его, продолжая слушать просьбы.
    fn call(&mut self, task: &str, what: What, folder: &Path, plan: &Processing) -> End {
        let job = self.shared.job(task, plan, json!({ "folder": folder }));
        // сколько молчания — уже зависание
        let patience = Duration::from_secs(if what == What::Summary { 3_600 } else { 300 });
        let mut now = Now { what, folder: name_of(folder), started: Instant::now(), part: 0.0, beat: 0 };
        let before = guard(&self.shared.work).clone();
        self.show(Work { now: Some(now.clone()), ..before.clone() });
        let shared = self.shared.clone();
        call(&shared, &job, patience, &mut |part| {
            while let Ok(order) = self.inbox.try_recv() {
                self.obey(order);
            }
            let held = guard(&shared.held).contains(&now.folder);
            if held || shared.quit.load(Ordering::SeqCst) || (self.recording && what != What::Summary) {
                return false;
            }
            if let Some(part) = part {
                now.part = part;
            }
            now.beat = now.beat.wrapping_add(1);
            self.show(Work { now: Some(now.clone()), ..before.clone() });
            true
        })
    }

    // ---------- календарь ----------

    /// Ищет встречу для записи. `live` — она ещё идёт и началась в это время.
    fn recognize(&mut self, folder: &Path, app: Option<&str>, live: Option<u64>) {
        let calendar = guard(&self.shared.settings).calendar();
        if !folder.is_dir() {
            return;
        }
        let skip = if calendar.on { library::is_picked(folder).then_some("picked") } else { Some("off") };
        if let Some(why) = skip {
            return journal::info("calendar.skipped", json!({ "folder": name_of(folder), "why": why }));
        }
        let now = unix_ms();
        let live = live.map(|start| (app.map(str::to_owned), start, None));
        let Some((app, start, end)) = live.or_else(|| times(folder)) else {
            return;
        };
        match wincal::events(start - DAY / 2, end.unwrap_or(now) + DAY / 2) {
            Some((events, all)) => {
                let held = guard(&self.shared.held);
                if held.contains(&name_of(folder)) {
                    return;
                }
                let found = attach(folder, &events, all, calendar.only.as_deref(), app.as_deref(), start, end);
                drop(held);
                if !found && !all {
                    self.calendar_at = Some(unix_now() + CALENDAR_RETRY_S);
                }
                self.renamed(folder, found);
            }
            // WinCal не запущен: спросим позже
            None => self.calendar_at = Some(unix_now() + CALENDAR_RETRY_S),
        }
    }

    /// Находит в календаре встречи, которые записались без него.
    fn catch_up(&mut self) {
        if self.calendar_at.is_some_and(|t| unix_now() < t) {
            return;
        }
        self.calendar_at = None;
        let calendar = guard(&self.shared.settings).calendar();
        if !calendar.on {
            return;
        }
        let now = unix_ms();
        let mut pending = Vec::new();
        for folder in self.folders().into_iter().take(200) {
            if !library::needs_event(&folder) {
                continue;
            }
            if let Some((app, start, end)) = times(&folder).filter(|(_, start, _)| start + 14 * DAY > now) {
                pending.push((folder, app, start, end));
            }
        }
        let Some(from) = pending.iter().map(|p| p.2).min() else { return };
        let Some((events, all)) = wincal::events(from - DAY / 2, now + DAY / 2) else {
            self.calendar_at = Some(unix_now() + CALENDAR_RETRY_S);
            return;
        };
        for (folder, app, start, end) in pending {
            let held = guard(&self.shared.held);
            if held.contains(&name_of(&folder)) {
                continue;
            }
            let found = attach(&folder, &events, all, calendar.only.as_deref(), app.as_deref(), start, end);
            drop(held);
            if !found && !all {
                self.calendar_at = Some(unix_now() + CALENDAR_RETRY_S);
            }
            self.renamed(&folder, found);
        }
    }

    /// Встреча уже расшифрована, а тема нашлась только сейчас: об этом узнают хуки.
    fn renamed(&mut self, folder: &Path, found: bool) {
        if found && folder.join("transcript.json").is_file() {
            self.hook("meeting.updated", folder, None);
        }
    }
}

/// Программа, начало и конец законченной записи.
fn times(folder: &Path) -> Option<(Option<String>, u64, Option<u64>)> {
    let meta = library::read_json(&folder.join("meta.json"))?;
    let start = calendar::unix_ms(meta["started"].as_str()?)?;
    let length = meta["duration_seconds"].as_u64()? * 1000;
    Some((meta["process_family"].as_str().map(str::to_owned), start, Some(start + length)))
}

/// Записывает найденную встречу. Возвращает, нашлась ли она. `all` — ответили все ящики: тогда
/// записывается и то, что встречи в календаре нет.
fn attach(
    folder: &Path,
    events: &[Meeting],
    all: bool,
    only: Option<&[String]>,
    app: Option<&str>,
    start: u64,
    end: Option<u64>,
) -> bool {
    let topic = library::topic(folder);
    let weighed = calendar::weigh(events, only, app, topic.as_ref(), start, end);
    let taken = calendar::taken(&weighed);
    let found = taken.0.is_some();
    naming::change(folder, naming::why(&weighed, topic.as_ref()), || {
        set_event(folder, &taken, all);
        // о находке говорим, когда она уже в файле
        naming::by_calendar(folder, &weighed, topic.as_ref(), start, end.is_none());
    });
    found
}

/// Записывает встречу календаря, а если ответили все ящики — и то, что её нет.
pub(crate) fn set_event(folder: &Path, (best, other): &Found, all: bool) {
    if (best.is_some() || all)
        && let Err(e) = library::set_event(folder, best.as_ref(), other.as_ref())
    {
        journal::error("calendar.save_failed", json!({ "folder": name_of(folder), "text": e.to_string() }));
    }
}

/// Скачивает модели по очереди. Обрыв посреди скачивания — обычное дело: продолжаем с того же места.
fn fetch(shared: &Arc<Shared>, orders: &Sender<Order>) {
    let plan = guard(&shared.settings).processing();
    let stop = || shared.cancel.load(Ordering::SeqCst) || shared.quit.load(Ordering::SeqCst);
    let mut waits = [5, 30, 120].into_iter();
    let mut texts = false;
    loop {
        // отдельной строкой: в условии `while let` замок держался бы весь виток
        let next = guard(&shared.work).fetch.ids.first().cloned();
        let Some(id) = next else { break };
        texts |= id != models::PEOPLE.id;
        let job = shared.job("fetch", &plan, json!({ "ids": [id] }));
        let end = call(shared, &job, Duration::from_secs(300), &mut |part| {
            shared.show(|w| w.fetch.part = part.unwrap_or(w.fetch.part));
            !stop()
        });
        match end {
            End::Done(_) => shared.show(|w| {
                w.fetch.ids.retain(|i| *i != id);
                w.fetch.part = 0.0;
            }),
            End::Failed { text, retry, .. } => {
                let wait = waits.next().filter(|_| retry);
                journal::warn("model.failed", json!({ "id": id, "text": text, "wait_s": wait }));
                let Some(wait) = wait else {
                    shared.show(|w| w.fetch = Fetch { failed: Some((id, text.clone())), ..Fetch::default() });
                    shared.warn("Модели не скачались", &format!("{text}. Скачанное сохранено, попробуй ещё раз."));
                    return;
                };
                shared.show(|w| w.fetch.waiting = true);
                let started = Instant::now();
                while started.elapsed() < Duration::from_secs(wait) && !stop() {
                    std::thread::sleep(Duration::from_millis(200));
                }
                shared.show(|w| w.fetch.waiting = false);
            }
            End::Dropped => {}
        }
        if stop() {
            journal::info("model.cancelled", json!({ "id": id }));
            return shared.show(|w| w.fetch = Fetch::default());
        }
    }
    let (title, text) = if texts {
        ("Модели скачаны", "Записанные встречи расшифруются сами.")
    } else {
        ("Модель голосов скачана", "Reco узнает знакомых и в прошлых встречах.")
    };
    shared.news(News { title: title.into(), text: text.into(), ..News::default() });
    let _ = orders.send(Order::Look);
}

/// Запускает `reco-worker` и ждёт его. `tick` получает готовую часть, если она изменилась,
/// и отвечает, продолжать ли. Зовётся не реже раза в секунду.
fn call(shared: &Shared, job: &Value, patience: Duration, tick: &mut dyn FnMut(Option<f64>) -> bool) -> End {
    let broken = |text: String| End::Failed { kind: "worker".into(), text, retry: true };
    let mut command = Command::new(&shared.worker);
    command.arg("job").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut family = match Family::spawn(&mut command, true, true) {
        Ok(family) => family,
        Err(e) => return broken(format!("reco-worker не запустился: {e}")),
    };
    let sent = family.child.stdin.take().map(|mut input| writeln!(input, "{job}"));
    if !matches!(sent, Some(Ok(()))) {
        family.kill();
        return broken("reco-worker не принял задание".into());
    }
    let (say, lines) = channel();
    let output = family.child.stdout.take().expect("вывод подключён");
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            let _ = say.send(serde_json::from_str::<Value>(&line).unwrap_or_default());
        }
    });
    let mut silent = Waited::new();
    let mut part = None;
    loop {
        if !tick(part.take()) {
            family.kill();
            return End::Dropped;
        }
        match lines.recv_timeout(Duration::from_secs(1)) {
            Ok(v) => {
                silent = Waited::new();
                if v.get("done").is_some() {
                    let _ = family.child.wait();
                    return End::Done(v["done"].clone());
                }
                if let Some(f) = v.get("failed") {
                    let _ = family.child.wait();
                    let text = |key: &str| f[key].as_str().unwrap_or_default().to_owned();
                    let retry = f["retry"].as_bool().unwrap_or(true);
                    return End::Failed { kind: text("kind"), text: text("text"), retry };
                }
                part = v["part"].as_f64();
            }
            Err(RecvTimeoutError::Timeout) if silent.step() < patience => {}
            Err(RecvTimeoutError::Timeout) => {
                family.kill();
                return broken(format!("обработка зависла: молчала {} с", patience.as_secs()));
            }
            Err(RecvTimeoutError::Disconnected) => {
                let code = family.child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
                return broken(format!("обработка оборвалась, код {code:#x}"));
            }
        }
    }
}

/// «23.12 в 10:05» из имени папки «2026.12.23-1005».
pub fn human(folder: &Path) -> String {
    let name = name_of(folder);
    let part = |r: std::ops::Range<usize>| name.get(r).filter(|s| s.chars().all(|c| c.is_ascii_digit()));
    match (part(5..7), part(8..10), part(11..13), part(13..15)) {
        (Some(month), Some(day), Some(h), Some(m)) => format!("Встреча {day}.{month} в {h}:{m}"),
        _ => format!("Встреча {name}"),
    }
}

fn sweep(meetings: &Path, plan: &Processing, want: Want) {
    let Some(days) = plan.keep_days else { return };
    for entry in fs::read_dir(meetings).into_iter().flatten().flatten() {
        forget(&entry.path(), days, want);
    }
}

fn forget(folder: &Path, days: u64, want: Want) {
    // по этому звуку ещё узнавать голоса
    if days == 0 && stages::step(folder, want, unix_now()) == Step::Do(Task::Voices) {
        return;
    }
    match stages::forget_audio(folder, days, SystemTime::now()) {
        Ok((names, _)) if names.is_empty() => {}
        Ok((names, bytes)) => journal::info(
            "audio.deleted",
            json!({ "folder": name_of(folder), "files": names, "kb": bytes / 1000, "keep_days": days }),
        ),
        Err(e) => journal::error("audio.delete_failed", json!({ "folder": name_of(folder), "text": e.to_string() })),
    }
}

/// Повод для хука.
struct Occasion {
    event: String,
    folder: PathBuf,
    /// Подробности для самого хука.
    more: Option<Value>,
    /// С какого хука продолжать: прежние запущены до перезапуска Reco.
    from: usize,
}

/// Поле служебного файла: события, хуки которых ещё не запущены.
const OWED: &str = "hooks";

impl Occasion {
    /// Запущено `count` хуков из `total`. Начатый хук закончит и без Reco, поэтому повторять его не нужно.
    fn begun(&self, count: usize, total: usize) {
        if stages::state(&self.folder)[OWED].is_null() {
            return;
        }
        let is_this = |o: &Value| o["event"] == *self.event && o["more"] == json!(self.more);
        let done = stages::update(&self.folder, |all| {
            let Some(list) = all.get_mut(OWED).and_then(Value::as_array_mut) else { return };
            if count < total {
                list.iter_mut().filter(|o| is_this(o)).for_each(|o| o["from"] = count.into());
            } else {
                list.retain(|o| !is_this(o));
            }
            if list.is_empty() {
                all.remove(OWED);
            }
        });
        if let Err(e) = done {
            let line = json!({ "event": self.event, "folder": name_of(&self.folder), "text": e.to_string() });
            journal::error("hook.failed", line);
        }
    }
}

/// Выполняет хуки по одному, в порядке событий.
fn run_hooks(shared: &Shared, list: &Receiver<Occasion>) {
    while let Ok(occasion) = list.recv() {
        let Occasion { event, folder, more, from } = &occasion;
        let plan = guard(&shared.settings).processing();
        let own: Vec<_> = plan.hooks.iter().filter(|h| h.event == *event).collect();
        for (n, hook) in own.iter().enumerate().skip(*from) {
            let mut data =
                json!({ "event": event, "session": folder, "folder": name_of(folder), "at": Local::now().iso() });
            if let (Some(data), Some(more)) = (data.as_object_mut(), more.as_ref().and_then(Value::as_object)) {
                data.extend(more.clone());
            }
            let started = Instant::now();
            let path = shared.home.join("logs").join("hooks.txt");
            let result =
                run_hook(&path, &shared.home, &hook.run, folder, &data, Duration::from_secs(plan.hook_seconds), || {
                    occasion.begun(n + 1, own.len());
                });
            let mut line =
                json!({ "event": event, "folder": name_of(folder), "ms": started.elapsed().as_millis() as u64 });
            match result {
                Ok(code) => {
                    line["code"] = code.into();
                    if code == 0 { journal::info("hook.done", line) } else { journal::warn("hook.failed", line) }
                }
                Err(e) => {
                    line["text"] = e.into();
                    journal::warn("hook.failed", line);
                }
            }
        }
        // хук мог и не запуститься
        occasion.begun(own.len(), own.len());
    }
}

/// Команда хука, как она уйдёт в `cmd`. Путь встаёт в кавычках, даже если их забыли.
fn hook_line(run: &str, folder: &Path) -> String {
    let path = format!("\"{}\"", folder.display());
    run.replace("\"{session}\"", "{session}").replace("{session}", &path)
}

/// `path` — файл для вывода: он бывает любым, поэтому лежит отдельно от журнала. `begun` — хук запущен.
fn run_hook(
    path: &Path,
    home: &Path,
    run: &str,
    folder: &Path,
    data: &Value,
    limit: Duration,
    begun: impl FnOnce(),
) -> Result<i32, String> {
    let text = |e: std::io::Error| e.to_string();
    fs::create_dir_all(home.join("logs")).map_err(text)?;
    if path.metadata().is_ok_and(|m| m.len() > HOOK_LOG) {
        fs::rename(path, path.with_file_name("hooks-old.txt")).map_err(text)?;
    }
    let mut log = OpenOptions::new().create(true).append(true).open(path).map_err(text)?;
    let title = format!("\n=== {} {} {}\n", Local::now().iso(), data["event"].as_str().unwrap_or("?"), name_of(folder));
    log.write_all(title.as_bytes()).map_err(text)?;
    let copy = |f: &File| f.try_clone().map(Stdio::from).map_err(text);
    let mut command = Command::new("cmd.exe");
    command.raw_arg(format!("/d /s /c \"{}\"", hook_line(run, folder)));
    command.stdin(Stdio::piped()).stdout(copy(&log)?).stderr(copy(&log)?).current_dir(home);
    // иначе Python пишет в файл кодировкой Windows, и русский вывод не прочитать
    command.env("PYTHONIOENCODING", "utf-8");
    let mut family = Family::spawn(&mut command, true, false).map_err(text)?;
    if let Some(mut input) = family.child.stdin.take() {
        // хук не обязан читать описание события
        let _ = writeln!(input, "{data}");
    }
    begun();
    let mut waited = Waited::new();
    loop {
        if let Some(status) = family.child.try_wait().map_err(text)? {
            return Ok(status.code().unwrap_or(-1));
        }
        if waited.step() > limit {
            family.kill();
            return Err(format!("не уложился в {} с", limit.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Дополняет прежние файлы встречи теми, что изменила следующая правка. Вид до первой правки остаётся.
fn earlier(undo: &mut Value, more: &Value) {
    for (file, old) in more.as_object().into_iter().flatten() {
        if undo.get(file).is_none() {
            undo[file] = old.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn команда_хука_и_имя_встречи() {
        let folder = Path::new(r"C:\Мои записи\2026.12.23-1005");
        let ready = r#"python push.py "C:\Мои записи\2026.12.23-1005" -v"#;
        assert_eq!(hook_line("python push.py {session} -v", folder), ready);
        assert_eq!(hook_line("python push.py \"{session}\" -v", folder), ready);
        assert_eq!(human(folder), "Встреча 23.12 в 10:05");
        assert_eq!(human(Path::new("другая")), "Встреча другая");
    }
}
