#![windows_subsystem = "windows"]
//! Reco: значок в трее и автозапись.

mod float;
mod icon;
mod install;
mod server;
mod update;
mod watch;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use reco_core::journal::{self, json};
use reco_core::settings::Settings;
use reco_core::update::Look;
use reco_engine::Res;
use reco_engine::autopilot::{self, CallState, Command, Config, Control, State};
use reco_engine::live::{Desk, Going};
use reco_engine::processing::{self, News, Order, Queue, What, Work};
use reco_engine::recorder::Options;
use reco_win::bubbles;
use reco_win::registry;
use reco_win::system::{Com, Local, unix_ms, unix_now};
use reco_win::tray::{self, App, Item, Single, Tray};
use reco_win::widget::Owner;

use icon::Icon;
use server::Core;
use update::Updates;

/// Ответы на просьбу второго запуска, они же коды возврата.
const DONE: u32 = 1;
const NO_SUCH: u32 = 2;
const BUSY: u32 = 3;
/// Просьба закрыться, если ничего не записывается. Её шлёт установщик, в том числе новый старой версии:
/// менять эти слова нельзя.
const QUIT_IF_IDLE: &str = "закрыться-если-свободен";
/// Проверка, что значок и меню отвечают.
const PING: &str = "работаешь?";
/// Что открыть по щелчку на уведомлении о новой версии.
const UPDATE: &str = "update";

pub struct Args {
    /// Папка с настройками, журналом и встречами.
    home: PathBuf,
    apps: Option<Vec<String>>,
    /// Страж обновления: номер процесса установщика и папка программы.
    guard: Option<(u32, PathBuf)>,
    /// Поздороваться после установки.
    hello: bool,
    /// Открыть окно: Reco запустили из меню «Пуск».
    main: bool,
    send: Option<String>,
    seconds: Option<u64>,
    options: Options,
}

impl Args {
    fn default_home() -> PathBuf {
        Path::new(&reco_engine::home()).join("Reco")
    }

    fn is_test(&self) -> bool {
        // переменная доходит и до копий, которые запускает установщик
        self.options != Options::default() || self.seconds.is_some() || std::env::var_os("RECO_QUIET").is_some()
    }

    /// Чем запустить программу с той же папкой. У обычной папки — ничем.
    fn home_key(&self) -> String {
        if self.home == Self::default_home() { String::new() } else { format!(" --home \"{}\"", self.home.display()) }
    }
}

fn parse() -> Res<Args> {
    let mut a = Args {
        home: Args::default_home(),
        apps: None,
        guard: None,
        hello: false,
        main: false,
        send: None,
        seconds: None,
        options: Options::default(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(key) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("после {key} нужно значение"));
        match key.as_str() {
            "--guard" => a.guard = Some((value()?.parse()?, PathBuf::new())),
            "--bin" => {
                let bin = PathBuf::from(value()?);
                a.guard = a.guard.map(|(setup, _)| (setup, bin));
            }
            "--hello" => a.hello = true,
            "--main" => a.main = true,
            "--apps" => {
                let list = value()?;
                a.apps = Some(list.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect());
            }
            "--home" => a.home = std::path::absolute(value()?)?,
            "--send" => a.send = Some(value()?),
            "--seconds" => a.seconds = Some(value()?.parse()?),
            "--mic-from-output" => a.options.mic_from_output = true,
            "--mic-from" => a.options.mic_from = Some(value()?.leak()),
            "--fail-at" => a.options.fail_at = value()?.parse()?,
            "--asleep" => a.options.asleep_ms = value()?.parse::<u64>()? * 1000,
            "--listens" => a.options.listens_ms = value()?.parse::<u64>()? * 1000,
            "--stall" => a.options.stall_ms = value()?.parse()?,
            "--min-free" => a.options.min_free_mb = value()?.parse()?,
            _ => return Err(format!("неизвестный параметр {key}").into()),
        }
    }
    Ok(a)
}

fn main() {
    let result = parse().and_then(|args| {
        let name = args.home.to_string_lossy().into_owned();
        if let Some(text) = &args.send {
            let answer = tray::ask(&name, text);
            if answer.is_none() && text == QUIT_IF_IDLE {
                // сам Reco не работает, а его окно открыто и держит файлы
                update::close_window(&args.home);
            }
            std::process::exit(answer.map_or(4, |code| if code == DONE { 0 } else { code as i32 }));
        }
        if let Some((setup, bin)) = &args.guard {
            // окно с ошибкой некому закрыть, всё сказано в журнале
            if let Err(e) = watch::run(&args, *setup, bin) {
                journal::error("guard.failed", json!({ "what": "guard", "text": e.to_string() }));
                journal::flush();
                std::process::exit(1);
            }
            return Ok(());
        }
        work(args, &name)
    });
    if let Err(e) = &result {
        journal::error("app.failed", json!({ "text": e.to_string() }));
    }
    journal::flush();
    if let Err(e) = result {
        tray::alert(&format!("Reco не запустился: {e}"));
        std::process::exit(1);
    }
}

fn work(args: Args, name: &str) -> Res<()> {
    let Some(_single) = Single::take(name) else {
        // окно открываем сами: Windows выведет его вперёд, только если просит программа, которую запустил человек
        if !args.main || !window(&args.home, "--main") {
            tray::ask(name, "");
        }
        return Ok(());
    };
    let _com = Com::for_windows()?;
    std::fs::create_dir_all(&args.home)?;
    let (mut settings, broken) = Settings::load(args.home.join("settings.json"))?;
    autopilot::open_journal(&args.home, settings.log())?;
    if let Some(text) = &broken {
        journal::error("settings.broken", json!({ "text": text }));
    }
    if let Some(apps) = &args.apps {
        settings.set_apps(apps)?;
    }
    let (hello, main) = (args.hello, args.main);
    let new = !settings.setup_done();
    let mut program = None;
    let tray = Tray::new(name, |poke| {
        let control = Control::new(move || poke.poke()).map_err(|_| reco_win::Error::from_thread())?;
        let settings = Arc::new(Mutex::new(settings));
        let queue = Arc::new(Queue::start(settings.clone(), args.home.clone(), move || poke.poke())?);
        let core = Arc::new(Core {
            live: Desk::new(args.home.clone(), bubbles::nudge),
            args,
            settings,
            control,
            queue,
            updates: Updates::default(),
            poke,
        });
        let own = Rc::new(Program {
            float: Rc::new(float::Float::new(core.clone())),
            speech: Rc::new(float::Speech::new(core.clone())),
            core,
            engine_done: Arc::default(),
            recording: Cell::new(false),
            engine: RefCell::new(None),
            picks: RefCell::default(),
            icon_seen: Cell::new(false),
            told: RefCell::default(),
        });
        program = Some(own.clone());
        Ok(own)
    })?;
    let program = program.expect("программа создана вместе со значком");
    program.begin();
    server::start(program.core.clone());
    float::refresh(&program.core, &program.float, &program.speech);
    update::start(program.core.clone());
    if broken.is_some() {
        program.tell(
            &tray,
            "Настройки не читаются",
            "Испорченный файл отложен как settings.broken.json. Щёлкни значок и отметь программы заново.",
        );
    } else if new && !program.args.is_test() && program.window("--setup") {
        journal::info("window.opened", json!({ "what": "setup" }));
    } else if new {
        program.tell(&tray, "Какие созвоны записывать?", "Щёлкни значок Reco и отметь программы.");
    } else if main {
        program.window("--main");
    } else if hello {
        program.tell(
            &tray,
            "Reco работает",
            "Созвоны в выбранных программах запишутся сами. Управление — по щелчку на значке.",
        );
    }
    tray.run();
    Ok(())
}

/// Открывает окно Reco. `false` — его рядом нет.
fn window(home: &Path, args: &str) -> bool {
    let exe = std::env::current_exe().map(|e| e.with_file_name("ui").join("reco-ui.exe"));
    exe.is_ok_and(|exe| exe.is_file() && tray::start(&exe, &format!("{args} --home \"{}\"", home.display())))
}

/// Что сделает пункт меню.
#[derive(Clone, Debug)]
enum Pick {
    Record,
    Stop(u32),
    Pause(u32, bool),
    Discard(u32),
    QuietUntil(u64),
    EndQuiet,
    App(String, bool),
    Autostart(bool),
    /// Кто готовит итоги.
    Summary(Option<&'static str>),
    Fetch,
    Retry,
    /// Поставить новую версию.
    Update,
    /// Окно со встречами или настройками.
    Window(&'static str),
    Folder,
    Quit,
}

/// Кто может готовить итоги: имя в настройках и название в меню.
const SUMMARY: [(&str, &str); 6] = [
    ("codex", "ChatGPT, подписка (Codex)"),
    ("claude", "Claude, подписка (Claude Code)"),
    ("deepseek", "DeepSeek, по ключу"),
    ("openai", "OpenAI, по ключу"),
    ("anthropic", "Anthropic, по ключу"),
    ("ollama", "Ollama, на этом ПК"),
];

struct Program {
    core: Arc<Core>,
    /// Виджет в панели задач.
    float: Rc<dyn Owner>,
    /// Облачка с живым текстом над ним.
    speech: Rc<dyn bubbles::Owner>,
    engine: RefCell<Option<JoinHandle<()>>>,
    /// Что очередь обработки знает о записи.
    recording: Cell<bool>,
    /// Действия последнего построенного меню, номер пункта — место в списке плюс один.
    picks: RefCell<Vec<(String, Pick)>>,
    engine_done: Arc<AtomicBool>,
    /// В журнале уже есть запись о том, что значок появился.
    icon_seen: Cell<bool>,
    /// Что открыть по щелчку на последнем уведомлении.
    told: RefCell<String>,
}

impl std::ops::Deref for Program {
    type Target = Core;

    fn deref(&self) -> &Core {
        &self.core
    }
}

/// Цикл автозаписи. После ошибки начинает снова: молча не работать ему нельзя.
fn engine(settings: &Mutex<Settings>, control: &Control, options: Options, seconds: Option<u64>) {
    let mut wait_s = 5;
    loop {
        let config = {
            let s = guard(settings);
            Config {
                program: "reco",
                apps: s.apps(),
                out: s.meetings(),
                rules: s.rules(),
                sound: s.sound(),
                calendar: s.calendar(),
                options,
                seconds,
                quiet_until: s.quiet_until(),
            }
        };
        match autopilot::run(config, control) {
            Ok(()) => return,
            Err(e) => {
                journal::error("app.engine_failed", json!({ "text": e.to_string(), "wait_s": wait_s }));
                control.broken(&format!("{e}. Пробую снова."));
                if !control.rest(Duration::from_secs(wait_s)) {
                    return;
                }
                wait_s = (wait_s * 2).min(60);
            }
        }
    }
}

fn guard(settings: &Mutex<Settings>) -> MutexGuard<'_, Settings> {
    settings.lock().unwrap_or_else(PoisonError::into_inner)
}

fn clock(s: u64) -> String {
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// Время по часам, а если это уже другой день — «завтра».
fn until(unix: u64) -> String {
    let (then, now) = (Local::from_unix_ms(unix * 1000), Local::now());
    if then.time.wDay == now.time.wDay { then.clock()[..5].to_owned() } else { "завтра".into() }
}

impl Program {
    /// Уведомление Windows. При проверках остаётся только в журнале.
    fn tell(&self, tray: &Tray, title: &str, text: &str) {
        journal::info("tray.notice", json!({ "title": title, "text": text }));
        self.told.borrow_mut().clear();
        if !self.args.is_test() {
            tray.notify(title, text, !matches!(self.look(), Icon::Idle));
        }
    }

    /// Открывает окно Reco. `false` — его рядом нет.
    fn window(&self, args: &str) -> bool {
        window(&self.args.home, args)
    }

    fn state(&self) -> State {
        self.control.state()
    }

    /// Список программ: отмеченные, те, что держат микрофон сейчас, и недавние.
    fn known(&self, state: &State) -> Vec<(String, bool)> {
        let mut list: Vec<(String, bool)> = guard(&self.settings).apps().into_iter().map(|a| (a, true)).collect();
        for exe in state.using_mic.iter().cloned().chain(registry::mic_history().into_iter().map(|p| p.exe)) {
            if list.len() < 15 && !list.iter().any(|(a, _)| a.eq_ignore_ascii_case(&exe)) {
                list.push((exe, false));
            }
        }
        list
    }

    fn build(&self) -> Vec<Item> {
        let state = self.state();
        let mut picks: Vec<(String, Pick)> = Vec::new();
        let mut pick = |text: &str, checked: bool, what: Pick| {
            picks.push((text.to_owned(), what));
            Item::Pick { id: picks.len() as u32, text: text.to_owned(), checked }
        };
        let mut items = Vec::new();
        let mut one = |c: &CallState| {
            vec![
                pick("Остановить запись", false, Pick::Stop(c.id)),
                pick(if c.paused { "Продолжить" } else { "Пауза" }, false, Pick::Pause(c.id, !c.paused)),
                pick("Не сохранять эту встречу…", false, Pick::Discard(c.id)),
            ]
        };
        let status = |c: &CallState| {
            let what = match c.closing {
                Some(closing) => format!("Закрою через {} с", closing.left().0),
                None => if c.paused { "Пауза" } else { "Пишу" }.into(),
            };
            format!("{what}: {}, {}", c.name, clock(c.seconds()))
        };
        if let Some(problem) = &state.problem {
            items.extend([Item::Label(format!("Нужна помощь: {problem}")), Item::Line]);
        }
        match state.calls.as_slice() {
            [] => {
                let apps = guard(&self.settings).apps();
                let label = match state.quiet_until {
                    Some(t) => format!("Не записываю до {}", until(t)),
                    None if apps.is_empty() => "Отметь программы, в которых вести запись".into(),
                    None => "Жду созвон".into(),
                };
                items.push(Item::Label(label));
                items.extend(state.skipped.iter().map(|a| Item::Label(format!("Не записываю созвон: {a}"))));
                items.push(Item::Line);
                if state.quiet_until.is_some() {
                    items.push(pick("Включить запись сейчас", false, Pick::EndQuiet));
                } else {
                    items.push(pick("Записать сейчас", false, Pick::Record));
                    let (now, t) = (unix_now(), Local::now().time);
                    let midnight =
                        now + 86_400 - u64::from(t.wHour) * 3600 - u64::from(t.wMinute) * 60 - u64::from(t.wSecond);
                    let choices = [("30 минут", now + 1800), ("1 час", now + 3600)]
                        .map(|(hint, t)| pick(&format!("{}\t{hint}", until(t)), false, Pick::QuietUntil(t)));
                    let mut choices = choices.to_vec();
                    choices.push(pick("До конца дня", false, Pick::QuietUntil(midnight)));
                    items.push(Item::Menu("Не записывать до…".into(), choices));
                }
            }
            [call] => {
                items.extend([Item::Label(status(call)), Item::Line]);
                items.extend(one(call));
            }
            many => items.extend(many.iter().map(|c| Item::Menu(status(c), one(c)))),
        }
        items.push(Item::Line);
        let work = self.work();
        let before = items.len();
        items.extend(work_labels(&work).into_iter().map(Item::Label));
        if work.lacking_mb > 0 && work.fetch.ids.is_empty() {
            let text = format!("Скачать модели расшифровки ({} МБ)", work.lacking_mb);
            items.push(pick(&text, false, Pick::Fetch));
        } else if work.people_mb > 0 && work.fetch.ids.is_empty() {
            let text = format!("Скачать модель, чтобы узнавать голоса ({} МБ)", work.people_mb);
            items.push(pick(&text, false, Pick::Fetch));
        }
        if work.stuck.is_some() || work.later.is_some() {
            items.push(pick("Повторить обработку", false, Pick::Retry));
        }
        if items.len() > before {
            items.push(Item::Line);
        }
        if let Some((text, active)) = update_line(&self.updates.shown()) {
            items.push(if active { pick(&text, false, Pick::Update) } else { Item::Label(text) });
            items.push(Item::Line);
        }
        let apps = self.known(&state).into_iter();
        let apps = apps.map(|(exe, on)| pick(&exe, on, Pick::App(exe.clone(), !on))).collect::<Vec<_>>();
        items.push(Item::Menu("Программы для записи".into(), apps));
        let processing = guard(&self.settings).processing();
        let via = processing.summary_via();
        let mut choices = vec![pick("Не готовить", via.is_none(), Pick::Summary(None))];
        // модели OpenAI и совместимых сервисов называют в настройках, из меню такой выбор не заработал бы
        let shown = SUMMARY.iter().filter(|(id, _)| *id != "openai" || via == Some(id));
        choices.extend(shown.map(|&(id, name)| pick(name, via == Some(id), Pick::Summary(Some(id)))));
        items.push(Item::Menu("Итоги встреч".into(), choices));
        let auto = registry::autostart(&install::autostart_name(&self.args)).is_some();
        items.push(pick("Запускать вместе с Windows", auto, Pick::Autostart(!auto)));
        items.push(pick("Все записи", false, Pick::Window("--main")));
        items.push(pick("Настройки", false, Pick::Window("--settings")));
        items.push(pick("Папка записей", false, Pick::Folder));
        items.extend([Item::Line, pick("Выйти", false, Pick::Quit)]);
        self.picks.replace(picks);
        items
    }

    fn act(&self, tray: &Tray, what: Pick, confirmed: bool) {
        journal::info("user.pick", json!({ "what": format!("{what:?}"), "confirmed": confirmed }));
        let send = |command| self.control.send(command);
        match what {
            Pick::Record => send(Command::Record),
            Pick::Stop(id) => send(Command::Stop(id)),
            Pick::Pause(id, on) => send(Command::Pause(id, on)),
            Pick::Discard(id) => {
                let ask = || {
                    tray.confirm(
                        "Удалить запись без возможности вернуть?",
                        "Созвон не сохранится.",
                        "Удалить",
                        "Писать дальше",
                    )
                };
                if confirmed || ask() {
                    send(Command::Discard(id));
                } else {
                    journal::info("user.refused", json!({ "what": "discard" }));
                }
            }
            Pick::QuietUntil(t) => self.quiet(tray, Some(t)),
            Pick::EndQuiet => self.quiet(tray, None),
            Pick::App(exe, on) => {
                let mut settings = guard(&self.settings);
                let mut apps = settings.apps();
                apps.retain(|a| !a.eq_ignore_ascii_case(&exe));
                if on {
                    apps.push(exe);
                }
                let saved = settings.set_apps(&apps);
                drop(settings);
                self.saved(tray, saved);
                send(Command::Apps(apps));
                tray.refresh();
            }
            Pick::Autostart(on) => {
                let done =
                    install::autostart(&self.args, on.then(|| std::env::current_exe().ok()).flatten().as_deref());
                if let Err(e) = done {
                    self.tell(tray, "Автозапуск не изменён", &e.to_string());
                }
            }
            Pick::Summary(via) => {
                // повторный выбор не стирает указанные в настройках модель и адрес
                let same = guard(&self.settings).processing().summary_via() == via;
                if !same {
                    let saved = guard(&self.settings).set_summary(via);
                    self.saved(tray, saved);
                }
                if via.is_some() {
                    self.queue.check_and_tell();
                } else {
                    self.order(Order::Look);
                }
            }
            Pick::Fetch => self.queue.fetch(None),
            Pick::Retry => self.order(Order::Retry),
            Pick::Update => {
                self.updates.press();
            }
            Pick::Window(what) => {
                if !self.window(what) {
                    self.tell(tray, "Окна Reco нет рядом с программой", "Установи Reco заново.");
                }
            }
            Pick::Folder => {
                let folder = guard(&self.settings).meetings();
                let ok = std::fs::create_dir_all(&folder).is_ok() && tray::open_path(&folder);
                journal::debug("folder.opened", json!({ "ok": ok }));
            }
            Pick::Quit => {
                let ask = || {
                    tray.confirm(
                        "Идёт запись",
                        "Сохранить её и выйти? Остаток созвона не запишется.",
                        "Сохранить и выйти",
                        "Писать дальше",
                    )
                };
                if confirmed || self.state().calls.is_empty() || ask() {
                    self.finish("manual", Duration::from_secs(30));
                    tray.quit();
                }
            }
        }
    }

    fn quiet(&self, tray: &Tray, until: Option<u64>) {
        let saved = guard(&self.settings).set_quiet_until(until);
        self.saved(tray, saved);
        self.control.send(Command::Quiet(until));
    }

    fn saved(&self, tray: &Tray, result: std::io::Result<()>) {
        if let Err(e) = result {
            journal::error("settings.save_failed", json!({ "text": e.to_string() }));
            self.tell(tray, "Настройки не сохранились", &e.to_string());
        }
    }

    fn work(&self) -> Work {
        self.queue.work()
    }

    fn order(&self, order: Order) {
        self.queue.send(order);
    }

    /// Закрывает записи. Ждёт не дольше `limit`: при выключении Windows времени мало.
    fn finish(&self, reason: &'static str, limit: Duration) {
        // обработка продолжится при следующем запуске, а запись повторить нельзя: сначала она
        self.recording.set(true);
        self.order(Order::Recording(true));
        self.updates.quit();
        let Some(engine) = self.engine.take() else { return };
        self.control.send(Command::Quit(reason));
        let started = Instant::now();
        while !engine.is_finished() && started.elapsed() < limit {
            std::thread::sleep(Duration::from_millis(20));
        }
        if !engine.is_finished() {
            journal::error("app.quit_timeout", json!({ "reason": reason, "waited_ms": limit.as_millis() as u64 }));
        }
        self.pass_events();
        self.queue.quit();
        self.core.live.close(Duration::from_millis(1_000));
        journal::flush();
    }

    /// Передаёт очереди обработки, что случилось с записями.
    fn pass_events(&self) {
        let events = self.control.take_events();
        let recording = !self.state().calls.is_empty();
        if self.recording.replace(recording) != recording {
            self.order(Order::Recording(recording));
        }
        events.into_iter().for_each(|e| self.order(Order::Event(e)));
    }

    fn begin(&self) {
        let (settings, control) = (self.settings.clone(), self.control.clone());
        let (options, seconds) = (self.args.options, self.args.seconds);
        let thread = std::thread::Builder::new().name("автозапись".into());
        let (done, poke) = (self.engine_done.clone(), self.poke);
        let work = move || {
            engine(&settings, &control, options, seconds);
            done.store(true, Ordering::SeqCst);
            poke.poke();
        };
        match thread.spawn(work) {
            Ok(handle) => *self.engine.borrow_mut() = Some(handle),
            Err(e) => self.control.broken(&e.to_string()),
        }
    }
}

impl App for Program {
    fn draw(&self, size: u32, light: bool) -> Vec<u8> {
        icon::draw(self.look(), size, light, self.turn())
    }

    fn icon(&self) -> u32 {
        self.look() as u32 + 16 * self.turn()
    }

    fn tip(&self) -> String {
        let state = self.state();
        if let Some(call) = state.calls.first() {
            let more =
                if state.calls.len() > 1 { format!(", записей {}", state.calls.len()) } else { String::new() };
            if let Some(closing) = call.closing {
                return format!("Reco закроет запись через {} с{more}", closing.left().0);
            }
            let what = if call.paused { "пауза" } else { "пишет" };
            return format!("Reco {what}: {}{more}", clock(call.seconds()));
        }
        let work = self.work();
        if state.problem.is_none()
            && let Some(now) = &work.now
        {
            let part = (now.part * 100.0) as u32;
            return match now.what {
                What::Text => format!("Reco расшифровывает: {part} %"),
                What::Voices => "Reco узнаёт голоса".into(),
                What::Summary => "Reco готовит итоги".into(),
            };
        }
        if state.problem.is_none() && !work.fetch.ids.is_empty() {
            return format!("Reco скачивает модели: {} %", (work.fetch.part * 100.0) as u32);
        }
        match (&state.problem, state.quiet_until) {
            (Some(problem), _) => format!("Reco: {problem}"),
            _ if work.stuck.is_some() => "Reco: встреча не обработана, щёлкни".into(),
            _ if work.lacking_mb > 0 && work.texts > 0 => "Reco: скачай модели расшифровки".into(),
            (_, Some(t)) => format!("Reco не записывает до {}", until(t)),
            _ if guard(&self.settings).apps().is_empty() => "Reco: отметь программы для записи".into(),
            _ => "Reco ждёт созвон".into(),
        }
    }

    fn menu(&self) -> Vec<Item> {
        let items = self.build();
        journal::debug("menu.shown", json!({ "tip": self.tip(), "items": format!("{items:?}") }));
        items
    }

    fn pick(&self, tray: &Tray, id: u32) {
        let found = self.picks.borrow().get(id as usize - 1).cloned();
        if let Some((_, what)) = found {
            self.act(tray, what, false);
        }
    }

    fn click(&self, _tray: &Tray, (x, y): (i32, i32)) -> bool {
        self.window(&format!("--panel {x},{y}"))
    }

    fn notice(&self, _tray: &Tray) -> bool {
        let what = self.told.borrow().clone();
        journal::info("tray.notice_clicked", json!({}));
        if what == UPDATE {
            self.updates.press();
            return true;
        }
        self.window(if what.is_empty() { "--main" } else { &what })
    }

    fn message(&self, tray: &Tray, text: &str) -> u32 {
        if text == PING {
            return DONE;
        }
        journal::info("app.asked", json!({ "text": text }));
        match text {
            "" => {
                self.tell(tray, "Reco уже работает", &self.tip());
                return DONE;
            }
            QUIT_IF_IDLE => {
                if !self.state().calls.is_empty() {
                    return BUSY;
                }
                update::close_window(&self.args.home);
                self.act(tray, Pick::Quit, true);
                return DONE;
            }
            _ => {}
        }
        // «?» в начале — переспросить, как при нажатии в меню
        let (text, confirmed) = text.strip_prefix('?').map_or((text, true), |t| (t, false));
        // пункт ищем в том же меню, которое увидел бы человек
        self.menu();
        let found = self.picks.borrow().iter().find(|(name, _)| name.contains(text)).cloned();
        let Some((_, what)) = found else { return NO_SUCH };
        self.act(tray, what, confirmed);
        DONE
    }

    fn changed(&self, tray: &Tray) {
        for notice in self.control.take_notices() {
            self.tell(tray, &notice.title, &notice.text);
        }
        self.queue.take_news().into_iter().for_each(|n| self.news(tray, n));
        for n in self.updates.take_news() {
            self.news(tray, n);
            if matches!(self.updates.shown().look, Look::Ready(_)) {
                self.told.replace(UPDATE.into());
            }
        }
        if self.updates.take_reopen() {
            self.window("--main");
        }
        self.pass_events();
        tray.refresh();
        self.listen();
        float::refresh(&self.core, &self.float, &self.speech);
        if tray.is_added() && !self.icon_seen.replace(true) {
            journal::info("tray.added", json!({}));
        }
        // проверка со временем: цикл закончился сам
        if self.engine_done.load(Ordering::SeqCst) && self.engine.take().is_some() {
            tray.quit();
        }
    }

    fn ending(&self) {
        journal::info("system.ending", json!({ "calls": self.state().calls.len() }));
        self.finish("shutdown", Duration::from_millis(4_500));
    }
}

impl Program {
    /// Живой текст идёт вслед за созвонами и настройкой.
    fn listen(&self) {
        let (on, level) = {
            let settings = guard(&self.settings);
            (settings.live(), settings.log())
        };
        let live = self.control.live();
        let going = |c: CallState| -> Option<Going> {
            let (_, live) = live.iter().find(|(id, _)| *id == c.id)?;
            Some((c.id, live.clone(), unix_ms().saturating_sub(c.started.elapsed().as_millis() as u64)))
        };
        let going: Vec<Going> = self.state().calls.into_iter().filter_map(going).collect();
        self.core.live.sync(on, &going, level);
    }

    /// Новость о встрече. Её тема в журнал не попадает.
    fn news(&self, tray: &Tray, n: News) {
        let shown = if n.folder.is_some() { "" } else { &n.text };
        journal::info("tray.notice", json!({ "title": n.title, "text": shown, "folder": n.folder }));
        self.told.replace(n.folder.map(|f| format!("--meeting \"{f}\"")).unwrap_or_default());
        if !self.args.is_test() {
            tray.notify(&n.title, &n.text, n.warning);
        }
    }

    fn look(&self) -> Icon {
        let state = self.state();
        if state.calls.iter().any(|c| !c.paused) {
            Icon::Rec
        } else if state.problem.is_some() || guard(&self.settings).apps().is_empty() {
            Icon::Help
        } else {
            let work = self.work();
            if work.now.is_some() || !work.fetch.ids.is_empty() {
                Icon::Work
            } else if work.stuck.is_some() || (work.lacking_mb > 0 && work.texts > 0) {
                Icon::Help
            } else {
                Icon::Idle
            }
        }
    }

    /// Положение кольца на значке «обрабатывает».
    fn turn(&self) -> u32 {
        let work = self.work();
        work.now.map_or((work.fetch.part * 200.0) as u32, |n| n.beat) % icon::TURNS
    }
}

/// Строка меню о новой версии и можно ли её нажать.
fn update_line(shown: &update::Shown) -> Option<(String, bool)> {
    Some(match &shown.look {
        Look::None => return None,
        Look::Offer(r) => (format!("Обновить до {} ({} МБ)", r.version, update::megabytes(r.size)), true),
        Look::Downloading(r) => (format!("Скачиваю версию {}: {} %", r.version, (shown.part * 100.0) as u32), false),
        Look::Ready(r) => (format!("Обновить до {}", r.version), true),
        Look::Waiting(r) => (format!("Версия {} встанет после записи и обработки", r.version), false),
        Look::Installing(r) => (format!("Ставлю версию {}", r.version), false),
        Look::Failed(r, _) => (format!("Обновить до {} ещё раз", r.version), true),
    })
}

/// Строки меню о том, что происходит с записанными встречами.
fn work_labels(work: &Work) -> Vec<String> {
    let mut lines = Vec::new();
    let queue = if work.waiting > 0 { format!(", в очереди ещё {}", work.waiting) } else { String::new() };
    if let Some(now) = &work.now {
        let part = (now.part * 100.0) as u32;
        lines.push(match now.what {
            What::Text => format!("Расшифровываю: {part} %{queue}"),
            What::Voices => format!("Узнаю голоса{queue}"),
            What::Summary => format!("Готовлю итоги{queue}"),
        });
    } else if let Some(why) = &work.later {
        lines.push(format!("Повторю позже: {why}"));
    } else if work.waiting > 0 {
        lines.push(format!("Ждут обработки: {}", work.waiting));
    }
    if !work.fetch.ids.is_empty() {
        let percent = (work.fetch.part * 100.0) as u32;
        let what = if work.fetch.waiting {
            "Скачивание прервалось, пробую снова"
        } else {
            "Скачиваю модели"
        };
        lines.push(format!("{what}: {percent} %"));
    }
    if let Some((folder, why)) = &work.stuck {
        lines.push(format!("{}: {why}", processing::human(Path::new(folder))));
    }
    lines
}
