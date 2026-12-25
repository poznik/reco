//! Цикл автозаписи: сам начинает и заканчивает записи, выполняет просьбы из трея.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use reco_core::detect::{Action, CallWatch, Closing, Rules};
use reco_core::journal::{self, json};
use reco_core::seam::{Choice, Cut, Decision, Habits, Seams, Window};
use reco_core::settings::{Calendar, Sound};
use reco_core::silence::AUDIBLE_PEAK;
use reco_core::topic::Topic;
use reco_core::{calendar, library, topic};
use reco_win::process::{Alive, App};
use reco_win::sessions::{MicUse, MicWatch, OutputMeter, default_endpoints, device_name, is_active};
use reco_win::system::{
    Com, Local, Signal, free_mb, now, quit_requested, slept_ms, unix_ms, unix_now, usage, windows_build,
};
use reco_win::titles::Titles;

use crate::recorder::{Ended, Live, Options, Recording, Target};
use crate::store::{self, name_of};
use crate::{BUILD, Res, naming, say, wincal};

/// Раз в столько в журнал идёт отметка «жив»: по ней видно и расход, и внезапную смерть.
const PULSE_MS: u32 = 600_000;
/// Раз в столько микрофоны сверяются с Windows заново: её события иногда не приходят.
const RECHECK_MS: u32 = 10_000;
/// То же во время созвона. Об отпущенном микрофоне Windows иногда молчит, примерно раз на сто:
/// без частой сверки запись закрывалась бы на 10 секунд позже. Стоит 0,1 % ядра.
const RECHECK_CALL_MS: u32 = 2_000;
/// Как часто слушать созвон, который не записываем, когда он отпустил микрофон. Раз в секунду мало:
/// короткий звук каждый раз приходился на промежуток, и созвон считался законченным.
const LISTEN_MS: u64 = 70;
/// Больше строк о сменах окон одного созвона в журнал не пишем.
const WINDOW_LINES: u32 = 200;
/// Полсуток: столько событий календаря вокруг стыка хватает с запасом.
const HALF_DAY: u64 = 12 * 3_600_000;
/// Номер записи, начатой вручную. У процессов Windows такого не бывает.
pub const MANUAL: u32 = 0;
/// Запись прожила столько — прошлый сбой позади.
const HEALTHY_MS: u64 = 15_000;

#[derive(Clone)]
pub struct Config {
    /// Кто работает: `reco` или `reco-probe`.
    pub program: &'static str,
    pub apps: Vec<String>,
    pub out: PathBuf,
    pub rules: Rules,
    pub sound: Sound,
    /// У кого спросить, не началась ли следующая встреча.
    pub calendar: Calendar,
    pub options: Options,
    /// Остановиться через столько секунд: для проверок.
    pub seconds: Option<u64>,
    /// До этого времени (секунды Unix) не записывать.
    pub quiet_until: Option<u64>,
}

/// Просьба пользователя.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Записать сейчас: пропущенный созвон, а если его нет — всё, что слышно.
    Record,
    Stop(u32),
    /// Остановить и удалить.
    Discard(u32),
    Pause(u32, bool),
    /// Не записывать созвоны, которые начнутся до этого времени. `None` — снова записывать.
    Quiet(Option<u64>),
    Apps(Vec<String>),
    /// Как писать следующие записи, когда считать созвон законченным и какие календари спрашивать.
    Tune(Sound, Rules, Calendar),
    /// Куда складывать следующие записи.
    Out(PathBuf),
    /// Закрыть записи и выйти. Причина попадёт в `meta.json`.
    Quit(&'static str),
}

/// Что показывать в трее.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub calls: Vec<CallState>,
    /// Созвоны, которые идут, но не записываются.
    pub skipped: Vec<String>,
    pub quiet_until: Option<u64>,
    pub problem: Option<String>,
    /// Кто сейчас держит микрофон.
    pub using_mic: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CallState {
    pub id: u32,
    pub name: String,
    pub started: Instant,
    pub paused: bool,
    /// С какого мига запись точно сохранится: короче Reco не хранит. `None` — сохранится любая.
    pub keeps: Option<Instant>,
    pub closing: Option<Countdown>,
}

/// Созвон закончился, запись ждёт тишины.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Countdown {
    /// Когда созвон затих.
    pub ended: Instant,
    /// Когда запись закроется.
    pub closes: Instant,
}

impl Countdown {
    /// Сколько секунд осталось и какая это часть всего ожидания.
    pub fn left(&self) -> (u64, f64) {
        let left = self.closes.saturating_duration_since(Instant::now());
        let whole = self.closes.duration_since(self.ended).as_secs_f64();
        (left.as_millis().div_ceil(1000) as u64, if whole > 0.0 { left.as_secs_f64() / whole } else { 0.0 })
    }
}

impl CallState {
    /// Сколько длится созвон. Когда он закончился, время стоит: тишина после него в запись не войдёт.
    pub fn seconds(&self) -> u64 {
        let end = self.closing.map_or_else(Instant::now, |c| c.ended);
        end.saturating_duration_since(self.started).as_secs()
    }

    /// Когда кончится отсчёт начала. `None` — запись уже не пропадёт.
    pub fn starting(&self) -> Option<Instant> {
        self.keeps.filter(|k| *k > Instant::now())
    }
}

/// Уведомление. Приходит, только когда без человека не обойтись.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub text: String,
}

/// Запись началась (`recording.started`) или закрыта (`recording.stopped`).
#[derive(Clone, Debug)]
pub struct Event {
    pub name: &'static str,
    pub folder: PathBuf,
    /// Программа созвона. `None` — запись вручную.
    pub app: Option<String>,
    /// Тема из окна созвона (`recording.topic`) и начало записи, мс Unix: её узнают уже во время записи.
    pub topic: Option<(Topic, u64)>,
}

/// Связь цикла с треем.
pub struct Control {
    signal: Arc<Signal>,
    commands: Mutex<Vec<Command>>,
    state: Mutex<State>,
    notices: Mutex<Vec<Notice>>,
    events: Mutex<Vec<Event>>,
    live: Mutex<Vec<(u32, Live)>>,
    changed: Box<dyn Fn() + Send + Sync>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Control {
    /// `changed` вызывается из потока цикла, когда есть что показать.
    pub fn new(changed: impl Fn() + Send + Sync + 'static) -> Res<Arc<Self>> {
        Ok(Arc::new(Self {
            signal: Arc::new(Signal::new()?),
            commands: Mutex::default(),
            state: Mutex::default(),
            notices: Mutex::default(),
            events: Mutex::default(),
            live: Mutex::default(),
            changed: Box::new(changed),
        }))
    }

    pub fn signal(&self) -> &Arc<Signal> {
        &self.signal
    }

    pub fn send(&self, command: Command) {
        lock(&self.commands).push(command);
        self.signal.set();
    }

    pub fn state(&self) -> State {
        lock(&self.state).clone()
    }

    /// Идущие записи: номер и показания.
    pub fn live(&self) -> Vec<(u32, Live)> {
        lock(&self.live).clone()
    }

    pub fn take_notices(&self) -> Vec<Notice> {
        std::mem::take(&mut lock(&self.notices))
    }

    pub fn take_events(&self) -> Vec<Event> {
        std::mem::take(&mut lock(&self.events))
    }

    fn happened(&self, name: &'static str, folder: PathBuf, app: Option<&str>) {
        lock(&self.events).push(Event { name, folder, app: app.map(str::to_owned), topic: None });
        (self.changed)();
    }

    fn learned(&self, folder: PathBuf, app: &str, topic: (Topic, u64)) {
        lock(&self.events).push(Event {
            name: "recording.topic",
            folder,
            app: Some(app.to_owned()),
            topic: Some(topic),
        });
        (self.changed)();
    }

    /// Цикл не работает. Показываем причину вместо молчания, но одну и ту же не повторяем каждую минуту.
    pub fn broken(&self, text: &str) {
        let now = State { problem: Some(text.to_owned()), ..State::default() };
        if std::mem::replace(&mut *lock(&self.state), now.clone()) != now {
            self.notify("Reco не записывает", text);
        }
    }

    /// Ждёт перед новой попыткой. Новая просьба человека прерывает ожидание. `false` — просят выйти.
    pub fn rest(&self, wait: Duration) -> bool {
        let (started, before) = (Instant::now(), lock(&self.commands).len());
        loop {
            let commands = lock(&self.commands);
            if quit_requested() || commands.iter().any(|c| matches!(c, Command::Quit(_))) {
                return false;
            }
            let left = wait.saturating_sub(started.elapsed());
            if left.is_zero() || commands.len() > before {
                return true;
            }
            drop(commands);
            self.signal.wait(Some(left.as_millis().min(1_000) as u32));
        }
    }

    fn notify(&self, title: &str, text: &str) {
        journal::warn("notice", json!({ "title": title, "text": text }));
        lock(&self.notices).push(Notice { title: title.into(), text: text.into() });
        (self.changed)();
    }
}

struct Call {
    target: Target,
    alive: Option<Alive>,
    /// Держит ли программа микрофон.
    held: bool,
    rules: CallWatch,
    recording: Recording,
    started: Instant,
    /// Окна программы. У записи вручную их нет.
    watch: Option<Watch>,
    /// Тема из окна, о которой уже сказали.
    topic: Option<Topic>,
    /// О записи всего устройства уже предупредили.
    warned: bool,
    /// О микрофоне, который не открывается, уже сказали.
    mic_warned: bool,
    /// Отсчёт до закрытия, который сейчас видит человек.
    closing: Option<Closing>,
}

impl Call {
    /// Отсчёт начался, сдвинулся или отменён.
    fn count_down(&mut self, now: Option<Closing>, ms: u64) {
        // время последнего звука пересчитывается на каждом шаге и дрожит на миллисекунду
        let same = match (self.closing, now) {
            (Some(a), Some(b)) => a.end_ms.abs_diff(b.end_ms) < 500,
            (a, b) => a.is_none() && b.is_none(),
        };
        if !same {
            self.closing = now;
            let left = now.map(|c| c.at_ms.saturating_sub(ms));
            journal::debug("call.closing", json!({ "app": self.target.exe(), "left_ms": left }));
        }
    }
}

/// Записи, которые не закрылись: диск заполнен, папка пропала.
#[derive(Default)]
struct Rescue {
    /// Когда пробовать. `None` — все записи закрыты.
    at_ms: Option<u64>,
    count: u32,
    failed: Vec<(String, String)>,
    told: bool,
}

/// Созвон, который просили не записывать. Следим за ним, чтобы не начать запись,
/// когда программа отпустит и снова займёт микрофон посреди того же разговора.
struct Skipped {
    app: App,
    mic: String,
    /// `quiet`, `stopped` или `discarded`.
    why: &'static str,
    held: bool,
    alive: Option<Alive>,
    rules: CallWatch,
    watch: Watch,
    meter: Option<(Instant, OutputMeter)>,
    last_sound: Option<u64>,
}

/// Тема из окон и как её выбирали.
type Named = (Option<Topic>, Choice);

/// Следит за окнами программы, пока идёт её созвон: по ним видно, что началась следующая встреча.
struct Watch {
    app: App,
    titles: Titles,
    seams: Seams,
    held: bool,
    lines: u32,
    asked: Option<Receiver<Option<bool>>>,
    /// На окна посмотрели, а тему по ним ещё не выбирали.
    fresh: bool,
}

impl Watch {
    fn new(app: &App, seams: Seams, held: bool) -> Self {
        let seams = seams.tabs(topic::is_browser(&app.exe));
        Self { app: app.clone(), titles: Titles::new(app.root), seams, held, lines: 0, asked: None, fresh: false }
    }

    fn windows(&mut self) -> Vec<Window> {
        let shown = self.titles.read().into_iter();
        shown.map(|w| Window { id: w.id, title: w.title, service: w.service }).collect()
    }

    fn holds(&mut self, ms: u64, held: bool) {
        if held != self.held {
            self.held = held;
            self.seams.mic(ms, held);
        }
    }

    /// Шаг раз в секунду. `sound` — когда программа последний раз звучала.
    fn step(&mut self, ms: u64, held: bool, sound: Option<u64>, calendar: &Calendar) -> Option<Decision> {
        self.holds(ms, held);
        if self.seams.is_due(ms) {
            self.fresh = true;
            let windows = self.windows();
            if self.seams.look(ms, windows) && self.lines < WINDOW_LINES {
                self.lines += 1;
                // заголовок — это тема встречи или имя собеседника, поэтому в журнале только номера
                journal::debug(
                    "call.windows",
                    json!({ "app": self.app.exe, "held": held, "list": self.seams.numbers() }),
                );
            }
            if self.seams.slipped(ms) {
                journal::info("call.slipped", json!({ "app": self.app.exe }));
            }
        }
        if let Some((from, at)) = self.seams.asks(ms)
            && calendar.on
        {
            self.asked = Some(ask_calendar(&self.app, calendar.only.clone(), ms, from, at));
        }
        if let Some(answer) = self.asked.as_ref().and_then(|a| a.try_recv().ok()) {
            self.asked = None;
            if let Some(next) = answer {
                self.seams.answer(next);
            }
        }
        let decision = self.seams.decide(ms, sound, false)?;
        if let Decision::Same { by } = decision {
            journal::info("call.seam", json!({ "app": self.app.exe, "next": false, "by": by }));
        }
        Some(decision)
    }

    /// Запись закрывается: последний шанс заметить, что в ней две встречи.
    fn hurry(&mut self, ms: u64, sound: Option<u64>) -> Option<Cut> {
        let windows = self.windows();
        self.seams.look(ms, windows);
        match self.seams.decide(ms, sound, true)? {
            Decision::Next { cut, .. } => Some(cut),
            Decision::Same { .. } => None,
        }
    }

    /// Тема созвона, если она уже видна в окне. `None` — окна те же, что в прошлый раз.
    fn topic(&mut self) -> Option<Named> {
        let fresh = std::mem::take(&mut self.fresh);
        fresh.then(|| self.read(self.seams.topic(&|t| topic::of_title(t, &self.app.exe), None)))
    }

    /// Тема встречи, которая кончилась на стыке.
    fn past_topic(&mut self) -> Named {
        let exe = self.app.exe.clone();
        let past = self.seams.past_topic(&|t| topic::of_title(t, &exe));
        self.read(past)
    }

    fn read(&self, choice: Choice) -> Named {
        let names = !topic::is_browser(&self.app.exe);
        (choice.topic.clone().map(|text| Topic { text, names }), choice)
    }

    /// `over` — созвон закончился сам, и окно встречи уже закрыто.
    fn finish(mut self, over: bool) -> (String, Habits, Named) {
        let left = over.then(|| self.windows());
        let topic = self.read(self.seams.topic(&|t| topic::of_title(t, &self.app.exe), left.as_deref()));
        (self.app.exe, self.seams.finish(left), topic)
    }
}

/// Спрашивает календарь, не началась ли в `at` другая встреча. Время — от начала работы, как `ms`.
fn ask_calendar(app: &App, only: Option<Vec<String>>, ms: u64, from: u64, at: u64) -> Receiver<Option<bool>> {
    let (send, answer) = channel();
    let (exe, now) = (app.exe.clone(), unix_ms());
    let (from, at) = (now - (ms - from), now - (ms - at));
    // WinCal отвечает до пяти секунд, запись его не ждёт
    std::thread::spawn(move || {
        let events = wincal::ask(&json!({ "get": "events", "from": from - HALF_DAY, "to": at + HALF_DAY }));
        let list = events.as_ref().ok().and_then(|a| a["events"].as_array());
        let list: Option<Vec<_>> = list.map(|l| l.iter().filter_map(calendar::Event::read).collect());
        let next = list.map(|l| calendar::is_next(&l, only.as_deref(), Some(&exe), from, at));
        journal::info("call.seam_asked", json!({ "app": exe, "next": next, "error": events.err() }));
        let _ = send.send(next);
    });
    answer
}

/// Окончательная тема: на первом созвоне программы только в его конце видно, какое окно у неё главное.
/// Из служебного файла её заберёт `meta.json`. Темы нет — значит, и та, что узнали по ходу, была ошибкой.
fn keep_topic(folder: &Path, app: &str, when: &str, (topic, choice): Named) {
    naming::by_window(folder, app, when, &choice, topic.as_ref());
    let kept = naming::change(folder, if topic.is_some() { "window" } else { "dropped" }, || match &topic {
        Some(topic) => library::set_topic(folder, topic),
        None => library::drop_topic(folder),
    });
    if let Err(e) = kept {
        journal::error("call.topic_failed", json!({ "folder": name_of(folder), "text": e.to_string() }));
    }
}

/// Запись не идёт: когда пробовать снова.
struct Trouble {
    count: u32,
    retry_ms: u64,
}

/// Запись, которая закрывается. Диск бывает занят секундами, и остальные созвоны этого не ждут.
struct Parting {
    name: String,
    app: Option<String>,
    folder: PathBuf,
    keep: bool,
    work: JoinHandle<Result<Ended, String>>,
}

struct Ending {
    id: u32,
    tail_ms: u64,
    keep: bool,
    reason: &'static str,
}

struct Autopilot<'a> {
    config: Config,
    control: &'a Control,
    zero: Instant,
    uses: Vec<MicUse>,
    calls: HashMap<u32, Call>,
    partings: Vec<Parting>,
    skipped: HashMap<u32, Skipped>,
    trouble: HashMap<u32, Trouble>,
    /// Что известно об окнах программ по прошлым созвонам.
    habits: HashMap<String, Habits>,
    problems: BTreeMap<&'static str, String>,
    rescue: Rescue,
    seen: Seen,
    quit: Option<&'static str>,
}

/// Работает до `Command::Quit`, Ctrl+C или конца `config.seconds`.
pub fn run(config: Config, control: &Control) -> Res<()> {
    let u = &config;
    journal::info(
        "app.started",
        json!({
            "program": u.program, "version": env!("CARGO_PKG_VERSION"), "build": BUILD, "windows": windows_build(),
            "pid": std::process::id(), "apps": u.apps, "tail_ms": u.rules.tail_ms, "min_ms": u.rules.min_ms,
            "quiet_until": u.quiet_until, "test": u.options != Options::default() || u.seconds.is_some(),
        }),
    );
    std::fs::create_dir_all(&config.out)?;

    let _com = Com::init()?;
    // глухой проверке события приходят в сигнал, которого никто не ждёт
    let events = if config.options.deaf { Arc::new(Signal::new()?) } else { control.signal.clone() };
    let mut mics = MicWatch::new(&events)?;
    let (mut checked, mut errors) = (Instant::now(), Vec::new());
    let mut wakes = 0u32;
    let mut changed = true;
    say(format!("Жду созвон: {}. Записи: {}", config.apps.join(", "), config.out.display()));
    let mut pilot = Autopilot {
        config,
        control,
        zero: Instant::now(),
        uses: Vec::new(),
        calls: HashMap::new(),
        partings: Vec::new(),
        skipped: HashMap::new(),
        trouble: HashMap::new(),
        habits: HashMap::new(),
        problems: BTreeMap::new(),
        rescue: Rescue { at_ms: Some(0), ..Rescue::default() },
        seen: Seen::default(),
        quit: None,
    };
    loop {
        wakes += 1;
        // обход стоит миллисекунды: делаем его, только когда Windows сообщила о перемене
        if changed {
            match mics.scan() {
                Ok(now) => pilot.uses = now,
                Err(e) => {
                    journal::error("mic.scan_failed", json!({ "text": e.to_string() }));
                    say(format!("Не удалось опросить микрофоны: {e}"));
                }
            }
            let now = mics.take_errors();
            if errors != now {
                now.iter().for_each(|e| journal::error("mic.scan_failed", json!({ "text": e })));
                errors = now;
            }
        }
        pilot.step(changed);
        if let Some(reason) = pilot.quit {
            pilot.stopped(reason, wakes);
            return Ok(());
        }
        changed = control.signal.wait(Some(pilot.pause_ms()));
        if !changed && checked.elapsed().as_millis() + 500 >= pilot.recheck_ms().into() {
            checked = Instant::now();
            // событие могло прийти прямо сейчас, тогда это не пропуск
            if let Ok(Some(_)) = mics.missed() {
                changed = control.signal.wait(Some(300));
                if !changed && let Ok(Some(m)) = mics.missed() {
                    journal::warn("mic.missed", json!({ "came": m.came, "gone": m.gone, "blind": m.blind }));
                    if m.blind
                        && let Ok(fresh) = MicWatch::new(&events)
                    {
                        mics = fresh;
                    }
                    changed = true;
                }
            }
        }
    }
}

impl Autopilot<'_> {
    fn ms(&self) -> u64 {
        self.zero.elapsed().as_millis() as u64
    }

    fn step(&mut self, changed: bool) {
        for command in std::mem::take(&mut *lock(&self.control.commands)) {
            self.obey(command);
        }
        if quit_requested() {
            self.quit = Some("manual");
        } else if self.config.seconds.is_some_and(|n| self.ms() >= n * 1000) {
            self.quit = Some("time");
        }
        if changed {
            self.seen.users(&self.uses, &self.config.apps);
        }
        if self.seen.pulse(self.calls.len()) {
            self.check_space();
        }
        if self.config.quiet_until.is_some_and(|t| unix_now() >= t) {
            self.config.quiet_until = None;
            journal::info("quiet", json!({ "until": null, "why": "срок вышел" }));
        }
        self.part(false);
        self.rescue();
        self.follow_skipped();
        if self.quit.is_none() {
            self.begin();
        }
        self.follow_calls();
        if self.quit.is_some() {
            self.part(true);
        }
        self.publish();
    }

    /// Как часто сверять микрофоны без события.
    fn recheck_ms(&self) -> u32 {
        if self.calls.is_empty() && self.skipped.is_empty() { RECHECK_MS } else { RECHECK_CALL_MS }
    }

    /// Сколько спать до следующего шага, если ничего не случится.
    fn pause_ms(&self) -> u32 {
        let listening = self.skipped.values().any(|s| !s.held);
        let busy = !self.calls.is_empty() || !self.trouble.is_empty();
        let left = self.config.seconds.map(|n| (n * 1000).saturating_sub(self.ms()));
        let quiet = self.config.quiet_until.map(|t| t.saturating_sub(unix_now()) * 1000 + 200);
        // запись закрывается ровно тогда, когда отсчёт дошёл до нуля
        let closing = self.calls.values().filter_map(|c| c.closing).map(|c| c.at_ms.saturating_sub(self.ms()).max(50));
        let closing = closing.min();
        let tick = if listening { LISTEN_MS } else { u64::from(if busy { 1000 } else { self.recheck_ms() }) };
        // сигнал о закрытой записи приходит за миг до конца её потока
        let tick = if self.partings.is_empty() { tick } else { tick.min(100) };
        let rescue = self.rescue.at_ms.map(|at| at.saturating_sub(self.ms()).max(50));
        [left, quiet, closing, rescue].into_iter().flatten().fold(tick, u64::min) as u32
    }

    fn obey(&mut self, command: Command) {
        // в номерах календарей бывает почта
        let text = match &command {
            Command::Tune(sound, rules, calendar) => format!("Tune({sound:?}, {rules:?}, календарь: {})", calendar.on),
            other => format!("{other:?}"),
        };
        journal::info("user.command", json!({ "text": text }));
        match command {
            Command::Record => {
                self.config.quiet_until = None;
                if !self.resume(|_| true) && !self.calls.contains_key(&MANUAL) {
                    self.start(Target::Everything, self.seen.default_mic(), true);
                }
            }
            Command::Quiet(until) => {
                self.config.quiet_until = until;
                journal::info("quiet", json!({ "until": until }));
                if until.is_none() {
                    self.resume(|s| s.why == "quiet");
                }
            }
            Command::Stop(id) => self.end_by_user(id, true, "manual", "stopped"),
            Command::Discard(id) => self.end_by_user(id, false, "discarded", "discarded"),
            Command::Pause(id, on) => {
                if let Some(call) = self.calls.get(&id) {
                    call.recording.pause(on);
                    journal::info("call.paused", json!({ "app": call.target.exe(), "on": on }));
                    say(format!("{}: {}", call.target.name(), if on { "пауза" } else { "пишу дальше" }));
                }
            }
            Command::Apps(apps) => {
                journal::info("settings.apps", json!({ "apps": apps }));
                self.config.apps = apps;
                self.seen.users.clear();
                self.seen.users(&self.uses, &self.config.apps);
            }
            Command::Tune(sound, rules, calendar) => {
                self.config.sound = sound;
                self.config.calendar = calendar;
                self.config.rules = rules;
            }
            Command::Out(out) => {
                if let Err(e) = std::fs::create_dir_all(&out) {
                    journal::error("settings.folder", json!({ "text": e.to_string() }));
                }
                self.config.out = out;
            }
            Command::Quit(reason) => self.quit = Some(reason),
        }
    }

    fn end_by_user(&mut self, id: u32, keep: bool, reason: &'static str, why: &'static str) {
        if !self.calls.contains_key(&id) {
            // созвон закончился, пока человек отвечал на вопрос
            journal::warn("call.gone", json!({ "id": id, "asked": reason }));
            if !keep {
                self.control.notify(
                    "Встреча уже сохранена",
                    "Созвон закончился раньше. Удалить запись можно из папки записей.",
                );
            }
            return;
        }
        // «Не сохранять» относится к той встрече, которая идёт сейчас, а не к прошлой
        let parted = self.settle(id) && (keep || self.spare(id));
        if !keep && !parted {
            self.control.notify(
                "Запись не удалена",
                "В ней две встречи, и разделить их не вышло. Лишнее можно удалить из списка встреч.",
            );
        }
        let (keep, reason) = if parted { (keep, reason) } else { (true, "manual") };
        let Some(call) = self.calls.get(&id) else { return };
        let closing = call.closing;
        if let Target::App(app) = call.target.clone() {
            let (mic, held) = (call.recording.mic(), call.held);
            self.skip(app, mic, held, why);
            // отсчёт уже шёл: этот созвон закончится тогда же, а не через новые двадцать секунд
            if let (Some(c), Some(s)) = (closing, self.skipped.get_mut(&id)) {
                s.rules.mic(c.end_ms, false);
            }
        }
        self.finish(Ending { id, tail_ms: self.silence(id), keep, reason });
    }

    /// Сколько тишины накопилось после созвона, если отсчёт уже идёт.
    fn silence(&self, id: u32) -> u64 {
        let closing = self.calls.get(&id).and_then(|c| c.closing);
        closing.map_or(0, |c| self.ms().saturating_sub(c.end_ms))
    }

    fn skip(&mut self, app: App, mic: String, held: bool, why: &'static str) {
        journal::info("call.skipped", json!({ "app": app.exe, "root": app.root, "why": why }));
        say(format!("{}: этот созвон не записываю", app.exe));
        let mut rules = CallWatch::new(self.config.rules);
        rules.mic(self.ms(), true);
        let alive = Alive::open(app.root).ok();
        let watch = Watch::new(&app, Seams::new(self.ms(), self.known(&app)).deaf(), held);
        self.skipped
            .insert(app.root, Skipped { app, mic, why, held, alive, rules, watch, meter: None, last_sound: None });
    }

    /// Начинает писать пропущенные созвоны. `false` — таких нет.
    fn resume(&mut self, which: impl Fn(&Skipped) -> bool) -> bool {
        let ids: Vec<u32> = self.skipped.iter().filter(|(_, s)| which(s)).map(|(&id, _)| id).collect();
        for id in &ids {
            let s = self.skipped.remove(id).expect("созвон из списка");
            journal::info("call.skip_ended", json!({ "app": s.app.exe, "why": "user" }));
            self.start(Target::App(s.app), Some(s.mic), s.held);
        }
        !ids.is_empty()
    }

    fn follow_skipped(&mut self) {
        let ms = self.ms();
        let (uses, calendar) = (&self.uses, &self.config.calendar);
        self.skipped.retain(|&root, s| {
            s.held = uses.iter().any(|u| u.app.root == root);
            s.rules.mic(ms, s.held);
            // просьба не записывать касалась прошлой встречи
            if let Some(Decision::Next { by, .. }) = s.watch.step(ms, s.held, s.last_sound, calendar) {
                journal::info("call.skip_ended", json!({ "app": s.app.exe, "why": "next-call", "by": by }));
                return false;
            }
            if s.held {
                s.meter = None;
                return true;
            }
            if s.meter.as_ref().is_none_or(|(at, _)| at.elapsed().as_secs() >= 5) {
                s.meter = OutputMeter::open(Some(root)).ok().map(|m| (Instant::now(), m));
            }
            if s.meter.as_ref().is_some_and(|(_, m)| m.peak() >= AUDIBLE_PEAK) {
                s.last_sound = Some(ms);
            }
            let gone = s.alive.as_ref().is_some_and(|a| !a.check());
            let ended = if gone { s.rules.app_exited(ms, s.last_sound) } else { s.rules.tick(ms, s.last_sound) };
            if ended.is_some() {
                journal::info(
                    "call.skip_ended",
                    json!({ "app": s.app.exe, "why": if gone { "app-exited" } else { "call-ended" } }),
                );
            }
            ended.is_none()
        });
    }

    /// Начинает записи созвонов, которых ещё нет в списке.
    fn begin(&mut self) {
        let wanted = |u: &&MicUse| self.config.apps.iter().any(|a| a.eq_ignore_ascii_case(&u.app.exe));
        for u in self.uses.iter().filter(wanted).cloned().collect::<Vec<_>>() {
            let id = u.app.root;
            if self.calls.contains_key(&id) || self.skipped.contains_key(&id) {
                continue;
            }
            if self.config.quiet_until.is_some() {
                self.skip(u.app, u.endpoint, true, "quiet");
            } else if self.trouble.get(&id).is_none_or(|t| self.ms() >= t.retry_ms) {
                self.start(Target::App(u.app), Some(u.endpoint), true);
            }
        }
        if self.trouble.get(&MANUAL).is_some_and(|t| self.ms() >= t.retry_ms) && !self.calls.contains_key(&MANUAL) {
            self.start(Target::Everything, self.seen.default_mic(), true);
        }
        let (uses, calls) = (&self.uses, &self.calls);
        self.trouble.retain(|id, _| *id == MANUAL || calls.contains_key(id) || uses.iter().any(|u| u.app.root == *id));
        if self.trouble.is_empty() {
            self.problems.remove("start");
        }
    }

    fn start(&mut self, target: Target, mic: Option<String>, held: bool) {
        self.check_space();
        let Some(mic) = self.wanted_mic(mic) else {
            return self.failed(target.id(), &target.name(), "микрофон не найден");
        };
        let mut rules = CallWatch::new(self.config.rules);
        rules.mic(self.ms(), true);
        let watch = target.app().map(|a| Watch::new(a, Seams::new(self.ms(), self.known(a)), held));
        match Recording::start(&self.config.out, &target, &mic, &self.config.sound, self.config.options) {
            Ok(recording) => {
                recording.held(held);
                // папка снова доступна: незакрытому тоже пора
                self.rescue.at_ms = self.rescue.at_ms.map(|_| 0);
                self.control.happened("recording.started", recording.folder().to_owned(), target.exe());
                say(format!("● Запись: {} | {}", target.name(), device_name(&mic)));
                let alive = if let Target::App(app) = &target { Alive::open(app.root).ok() } else { None };
                let started = Instant::now();
                self.calls.insert(
                    target.id(),
                    Call {
                        target,
                        alive,
                        held,
                        rules,
                        recording,
                        started,
                        watch,
                        topic: None,
                        warned: false,
                        mic_warned: false,
                        closing: None,
                    },
                );
            }
            Err(e) => {
                journal::error("call.start_failed", json!({ "app": target.exe(), "text": e.to_string() }));
                self.failed(target.id(), &target.name(), &e.to_string());
            }
        }
    }

    /// Что известно об окнах этой программы.
    fn known(&self, app: &App) -> Habits {
        self.habits.get(&app.exe).cloned().unwrap_or_default()
    }

    /// Микрофон из настроек, пока он включён, иначе тот, что в программе.
    fn wanted_mic(&self, heard: Option<String>) -> Option<String> {
        self.config.sound.mic.clone().filter(|m| is_active(m)).or(heard)
    }

    /// Запись не началась или прервалась. Пробуем снова, всё реже.
    fn failed(&mut self, id: u32, name: &str, text: &str) {
        let now = self.ms();
        let trouble = self.trouble.entry(id).or_insert(Trouble { count: 0, retry_ms: 0 });
        trouble.count += 1;
        let wait_s = (5 * u64::from(trouble.count)).min(60);
        trouble.retry_ms = now + wait_s * 1000;
        let first = trouble.count == 1;
        journal::warn("call.retry", json!({ "app": name, "count": trouble.count, "wait_s": wait_s }));
        say(format!("Запись {name} не идёт: {text}. Повторю через {wait_s} с"));
        self.problems.insert("start", format!("{name} не записывается: {text}"));
        if first {
            self.control.notify("Запись прервалась", &format!("{name}: {text}. Пробую снова."));
        }
    }

    fn follow_calls(&mut self) {
        let (ms, zero) = (self.ms(), self.zero);
        let own_mic = self.wanted_mic(None);
        let (mut endings, mut cuts) = (Vec::new(), Vec::new());
        let (mut blind, mut deaf) = (Vec::new(), Vec::new());
        for (&id, call) in &mut self.calls {
            if call.recording.failed() {
                endings.push(Ending { id, tail_ms: 0, keep: true, reason: "failed" });
                continue;
            }
            if call.started.elapsed().as_millis() as u64 > HEALTHY_MS {
                self.trouble.remove(&id);
            }
            if call.recording.is_blind() && !std::mem::replace(&mut call.warned, true) {
                blind.push(call.target.name());
            }
            if call.recording.mic_down() && !std::mem::replace(&mut call.mic_warned, true) {
                deaf.push(call.target.name());
            }
            let Target::App(app) = &call.target else {
                let mic = own_mic.clone().or_else(|| self.seen.default_mic());
                if let Some(mic) = mic.filter(|m| !call.recording.uses_mic(m)) {
                    say(format!("Микрофон сменился: {}", device_name(&mic)));
                    call.recording.switch_mic(&mic);
                }
                continue;
            };
            let held: Vec<&MicUse> = self.uses.iter().filter(|u| u.app.root == id).collect();
            if let Some(mic) = &own_mic {
                if !call.recording.uses_mic(mic) {
                    say(format!("{}: снова микрофон из настроек, {}", app.exe, device_name(mic)));
                    call.recording.switch_mic(mic);
                }
            } else if !held.is_empty() && !held.iter().any(|u| call.recording.uses_mic(&u.endpoint)) {
                say(format!("{}: другой микрофон, {}", app.exe, device_name(&held[0].endpoint)));
                call.recording.switch_mic(&held[0].endpoint);
            }
            if call.held == held.is_empty() {
                call.held = !call.held;
                call.recording.held(call.held);
                let text = if call.held {
                    "микрофон снова занят"
                } else {
                    "микрофон отпущен, жду, пока стихнет звук"
                };
                say(format!("{}: {text}", app.exe));
                journal::info("call.mic", json!({ "app": app.exe, "root": id, "held": call.held }));
            }
            call.rules.mic(ms, !held.is_empty());
            let gone = call.alive.as_ref().is_some_and(|a| !a.check());
            let sound = call.recording.last_sound(zero);
            let step = call.watch.as_mut().and_then(|w| w.step(ms, !held.is_empty(), sound, &self.config.calendar));
            if step.is_none()
                && let Some((Some(topic), choice)) = call.watch.as_mut().and_then(Watch::topic)
                && call.topic.as_ref() != Some(&topic)
            {
                naming::by_window(call.recording.folder(), &app.exe, "live", &choice, Some(&topic));
                call.topic = Some(topic.clone());
                let began = unix_ms() - call.started.elapsed().as_millis() as u64;
                self.control.learned(call.recording.folder().to_owned(), &app.exe, (topic, began));
            }
            if let Some(Decision::Next { by, cut }) = step {
                cuts.push((id, by, cut));
                continue;
            }
            let action = if gone { call.rules.app_exited(ms, sound) } else { call.rules.tick(ms, sound) };
            if let Some(Action::Stop { end_ms, keep }) = action {
                // вторую встречу закроет следующий шаг, уже по её собственному началу
                if let Some(cut) = call.watch.as_mut().and_then(|w| w.hurry(ms, sound)) {
                    cuts.push((id, "title", cut));
                    continue;
                }
                let reason = if gone { "app-exited" } else { "call-ended" };
                endings.push(Ending { id, tail_ms: ms.saturating_sub(end_ms), keep, reason });
                continue;
            }
            call.count_down(call.rules.closing(ms, sound), ms);
        }
        for name in blind {
            let text = format!(
                "{name} не отдаёт звук. Пишу всё, что слышно в наушниках: музыка и уведомления тоже попадут в запись."
            );
            self.control.notify("Записываю весь звук", &text);
        }
        for name in deaf {
            let text = format!(
                "{name}: микрофон не открывается, похоже, его целиком заняла программа. Собеседники пишутся, твой голос добавится, когда микрофон освободится."
            );
            self.control.notify("Твоего голоса нет в записи", &text);
        }
        for (id, by, cut) in cuts {
            self.cut(id, by, cut);
        }
        endings.into_iter().for_each(|e| self.finish(e));
        if let Some(reason) = self.quit {
            for id in self.calls.keys().copied().collect::<Vec<_>>() {
                self.settle(id);
                self.finish(Ending { id, tail_ms: self.silence(id), keep: true, reason });
            }
        }
    }

    /// Запись сейчас закроют или удалят. Если в ней уже началась следующая встреча, сначала делит.
    /// `false` — разделить не вышло.
    fn settle(&mut self, id: u32) -> bool {
        let (ms, zero) = (self.ms(), self.zero);
        let Some(call) = self.calls.get_mut(&id) else { return true };
        let sound = call.recording.last_sound(zero);
        let cut = call.watch.as_mut().and_then(|w| w.hurry(ms, sound));
        cut.is_none_or(|cut| self.cut(id, "title", cut).is_some())
    }

    /// Запись удаляют, а в ней стык, о котором ещё не решено: всё, что до него, остаётся.
    /// `false` — разделить не вышло.
    fn spare(&mut self, id: u32) -> bool {
        let ms = self.ms();
        let held = self.uses.iter().any(|u| u.app.root == id);
        let Some(watch) = self.calls.get_mut(&id).and_then(|c| c.watch.as_mut()) else { return true };
        // микрофон могли занять снова в этот самый миг
        watch.holds(ms, held);
        let Some(cut) = watch.seams.doubt() else { return true };
        let kept = self.cut(id, "user", cut);
        if kept == Some(true) {
            self.control.notify(
                "Удалена только последняя встреча",
                "Программа только что заново начала созвон. Всё, что было до этого, сохранено отдельной записью.",
            );
        }
        kept.is_some()
    }

    /// Прежняя встреча сохраняется, запись идёт дальше как новая. Отвечает, осталась ли прежняя: короткая
    /// удаляется. `None` — разделить не вышло, запись идёт дальше целиком.
    fn cut(&mut self, id: u32, by: &'static str, cut: Cut) -> Option<bool> {
        let ms = self.ms();
        let call = self.calls.get_mut(&id)?;
        let began = ms.saturating_sub(call.started.elapsed().as_millis() as u64);
        let clock = now();
        // единица часов системы — 100 нс
        let time = |at: u64| clock - ms.saturating_sub(at) as i64 * 10_000;
        let keep = cut.end.saturating_sub(began) >= self.config.rules.min_ms;
        let name = call.target.name();
        journal::info(
            "call.seam",
            json!({ "app": name, "next": true, "by": by, "end_ms": cut.end.saturating_sub(began),
                "start_ms": cut.start.saturating_sub(began), "late_ms": ms.saturating_sub(cut.start), "keep": keep }),
        );
        let between = (time(cut.end), time(cut.start));
        call.topic = None;
        let past = call.watch.as_mut().map(Watch::past_topic).unwrap_or_default();
        keep_topic(call.recording.folder(), &name, "seam", past);
        match call.recording.split(&self.config.out, &call.target, &self.config.sound, between, keep) {
            Ok(done) => {
                call.started = Instant::now() - Duration::from_millis(ms.saturating_sub(cut.start));
                call.rules = CallWatch::new(self.config.rules);
                call.rules.mic(cut.start, true);
                if !call.held {
                    call.rules.mic(cut.start, false);
                }
                call.closing = None;
                let (exe, folder) = (call.target.exe().map(str::to_owned), call.recording.folder().to_owned());
                self.closed(&name, exe.as_deref(), keep, done);
                self.control.happened("recording.started", folder, exe.as_deref());
                say(format!("● {name}: началась следующая встреча"));
                Some(keep)
            }
            Err(e) => {
                journal::error("call.split_failed", json!({ "app": name, "text": e.to_string() }));
                say(format!("{name}: не удалось разделить встречи: {e}"));
                None
            }
        }
    }

    /// Запись сохранена или удалена.
    fn closed(&mut self, name: &str, app: Option<&str>, keep: bool, done: Ended) {
        say(format!("■ {name}: {}", done.text));
        if let Some(folder) = done.folder {
            self.control.happened("recording.stopped", folder, app);
        }
        if done.unsaved {
            self.rescue.at_ms = Some(0);
        }
        if done.call_dead && keep {
            let text =
                format!("{name}: собеседников на записи нет, полная тишина. Проверь, куда программа выводит звук.");
            self.control.notify("Запись без голосов", &text);
        }
    }

    fn finish(&mut self, e: Ending) {
        let Some(mut call) = self.calls.remove(&e.id) else { return };
        let name = call.target.name();
        if let Some(watch) = call.watch.take() {
            let (exe, habits, topic) = watch.finish(e.reason == "call-ended");
            keep_topic(call.recording.folder(), &exe, "end", topic);
            self.habits.insert(exe, habits);
        }
        let (app, recording) = (call.target.exe().map(str::to_owned), call.recording);
        if e.reason != "failed" {
            self.trouble.remove(&e.id);
            let (folder, keep, signal) = (recording.folder().to_owned(), e.keep, self.control.signal.clone());
            // поток может и не запуститься, а писать дальше уже нельзя
            recording.stop();
            let work = move || {
                let done = recording.finish(e.tail_ms, e.keep, e.reason).map_err(|e| e.to_string());
                signal.set();
                done
            };
            let work = std::thread::Builder::new().name("закрытие".into()).stack_size(256 * 1024).spawn(work);
            match work {
                Ok(work) => self.partings.push(Parting { name, app, folder, keep, work }),
                // файлы дочитает спасение: метка в папке осталась
                Err(error) => self.lost(&name, &error.to_string(), false),
            }
            return;
        }
        // поток записи уже остановился сам, ждать нечего
        match recording.finish(e.tail_ms, e.keep, e.reason) {
            Ok(done) => {
                self.trouble.remove(&e.id);
                self.closed(&name, app.as_deref(), e.keep, done);
                // закончилась сама и без ошибки: компьютер спал
                if app.is_none() {
                    self.control.notify("Запись закончена", "Компьютер спал. Записанное до сна сохранено.");
                }
                // созвон мог пережить сон: сверяем микрофоны сразу и пишем его новой встречей
                self.control.signal.set();
            }
            Err(error) => {
                // о сбое посреди созвона скажет `failed`, второе уведомление о том же ни к чему
                self.lost(&name, &error.to_string(), true);
                self.failed(e.id, &name, &error.to_string());
            }
        }
    }

    /// Подводит итог записям, которые закрылись. `wait` — программа выходит, дождаться всех.
    fn part(&mut self, wait: bool) {
        let (done, rest) = std::mem::take(&mut self.partings).into_iter().partition(|p| wait || p.work.is_finished());
        self.partings = rest;
        for p in done {
            let Parting { name, app, keep, work, .. } = p;
            match work.join().unwrap_or_else(|_| Err("поток закрытия упал".into())) {
                Ok(done) => self.closed(&name, app.as_deref(), keep, done),
                Err(error) => self.lost(&name, &error, false),
            }
        }
    }

    /// Запись закрылась с ошибкой: записанное спасаем сразу, не дожидаясь перезапуска. `told` — о сбое скажут без нас.
    fn lost(&mut self, name: &str, error: &str, told: bool) {
        journal::error("call.failed", json!({ "app": name, "text": error }));
        say(format!("■ {name}: запись закрыта с ошибкой: {error}"));
        self.rescue.at_ms = Some(0);
        self.rescue.told |= told;
        self.rescue();
        self.config.options.fail_at = 0;
    }

    /// Закрывает записи, оборванные сбоем. Что не поддалось, пробует снова: место на диске появится,
    /// папка вернётся, а ждать ради этого перезапуска незачем.
    fn rescue(&mut self) {
        let now = self.ms();
        if self.rescue.at_ms.is_none_or(|at| now < at) {
            return;
        }
        // эти закроются сами
        let closing: Vec<&Path> = self.partings.iter().map(|p| p.folder.as_path()).collect();
        let mut found = store::recover_all(&self.config.out, &closing).unwrap_or_else(|e| store::Rescued {
            failed: vec![(name_of(&self.config.out), e.to_string())],
            ..Default::default()
        });
        found.live.retain(|dir| self.calls.values().all(|c| c.recording.folder() != dir.as_path()));
        for (folder, app) in found.saved {
            self.control.happened("recording.stopped", folder, app.as_deref());
        }
        if found.failed.is_empty() && found.live.is_empty() {
            let past = std::mem::take(&mut self.rescue);
            if past.told && past.count > 0 {
                self.control.notify("Запись сохранена", "Всё, что было записано до сбоя, на месте.");
            }
            return;
        }
        let r = &mut self.rescue;
        r.count += 1;
        let wait_s = if r.count < 12 { 5 * u64::from(r.count) } else { 600 };
        r.at_ms = Some(now + wait_s * 1000);
        if r.failed != found.failed {
            for (folder, text) in &found.failed {
                journal::error("recording.recover_failed", json!({ "folder": folder, "text": text, "wait_s": wait_s }));
            }
            r.failed = found.failed;
        }
        if let Some((folder, text)) = r.failed.first().filter(|_| !r.told) {
            r.told = true;
            let more = if r.failed.len() > 1 {
                format!(" Всего таких записей: {}.", r.failed.len())
            } else {
                String::new()
            };
            self.control.notify("Запись не закрыта", &format!("{folder}: {text}.{more} Попробую снова сам."));
        }
    }

    fn check_space(&mut self) {
        let free = free_mb(&self.config.out);
        let low = free.is_some_and(|mb| mb < self.config.options.min_free_mb);
        if !low {
            self.problems.remove("space");
            return;
        }
        let mb = free.unwrap_or_default();
        let text = format!("на диске с записями осталось {mb} МБ");
        if self.problems.insert("space", text.clone()).is_none() {
            journal::warn("disk.low", json!({ "free_mb": mb, "folder": name_of(&self.config.out) }));
            self.control.notify("Мало места", &format!("Освободи место: {text}. Час записи занимает около 30 МБ."));
        }
    }

    fn publish(&self) {
        let mut calls: Vec<CallState> = self
            .calls
            .iter()
            .map(|(&id, c)| CallState {
                id,
                name: c.target.name(),
                started: c.started,
                paused: c.recording.is_paused(),
                // запись вручную закрывает человек, и она остаётся любой длины
                keeps: c.target.exe().map(|_| c.started + Duration::from_millis(self.config.rules.min_ms)),
                closing: c.closing.map(|c| Countdown {
                    ended: self.zero + Duration::from_millis(c.end_ms),
                    closes: self.zero + Duration::from_millis(c.at_ms),
                }),
            })
            .collect();
        calls.sort_by_key(|c| c.started);
        *lock(&self.control.live) = self.calls.iter().map(|(&id, c)| (id, c.recording.live())).collect();
        let mut using_mic: Vec<String> = self.uses.iter().map(|u| u.app.exe.clone()).collect();
        using_mic.sort();
        using_mic.dedup();
        let mut skipped: Vec<String> = self.skipped.values().map(|s| s.app.exe.clone()).collect();
        skipped.sort();
        let state = State {
            calls,
            skipped,
            quiet_until: self.config.quiet_until,
            problem: self.problems.values().next().cloned(),
            using_mic,
        };
        let mut old = lock(&self.control.state);
        if *old != state {
            *old = state;
            drop(old);
            (self.control.changed)();
        }
    }

    fn stopped(&self, reason: &str, wakes: u32) {
        let (u, secs) = (usage(), self.zero.elapsed().as_secs_f64());
        journal::info(
            "app.stopped",
            json!({ "reason": reason, "seconds": secs as u64, "cpu_ms": u.cpu_ms, "in_ram_mb": u.in_ram_mb,
                "private_mb": u.private_mb, "wakes": wakes }),
        );
        say(format!(
            "Итог за {secs:.0} с: процессор {:.0} мс ({:.2} % одного ядра), память {:.1} МБ в ОЗУ, {:.1} МБ выделено, пробуждений {wakes}",
            u.cpu_ms,
            u.cpu_ms / secs / 10.0,
            u.in_ram_mb,
            u.private_mb
        ));
    }
}

/// Что уже записано в журнал о микрофонах, устройствах и сне.
#[derive(Default)]
struct Seen {
    users: Vec<MicUse>,
    defaults: Option<(String, String)>,
    slept: Option<u64>,
    pulse: Option<Instant>,
}

impl Seen {
    fn default_mic(&self) -> Option<String> {
        self.defaults.as_ref().map(|d| d.0.clone())
    }

    /// Кто держит микрофон: и выбранные программы, и остальные, чтобы найти пропущенный созвон.
    fn users(&mut self, uses: &[MicUse], apps: &[String]) {
        if self.users != uses {
            let list: Vec<_> = uses
                .iter()
                .map(|u| {
                    let wanted = apps.iter().any(|a| a.eq_ignore_ascii_case(&u.app.exe));
                    json!({ "app": u.app.exe, "root": u.app.root, "pid": u.pid, "device": device_name(&u.endpoint), "wanted": wanted })
                })
                .collect();
            journal::info("mic.users", json!({ "list": list }));
            uses.clone_into(&mut self.users);
        }
        let defaults = default_endpoints().ok();
        if self.defaults != defaults {
            let name = |id: Option<&String>| id.map(|id| device_name(id));
            let (mic, output) = (defaults.as_ref().map(|d| &d.0), defaults.as_ref().map(|d| &d.1));
            journal::info("device.defaults", json!({ "mic": name(mic), "output": name(output) }));
            self.defaults = defaults;
        }
    }

    /// Отмечает сон и раз в [`PULSE_MS`] расход. Возвращает, пришло ли время отметки.
    fn pulse(&mut self, calls: usize) -> bool {
        let slept = slept_ms();
        if let Some(before) = self.slept.replace(slept)
            && slept > before + 2_000
        {
            journal::warn("system.slept", json!({ "ms": slept - before, "calls": calls }));
        }
        let due = self.pulse.is_none_or(|t| t.elapsed().as_millis() + 1_000 >= PULSE_MS.into());
        if due {
            self.pulse = Some(Instant::now());
            let u = usage();
            // по этой отметке разбор журнала видит и зависание, и утечку, поэтому она есть и в обычном журнале
            journal::info(
                "app.alive",
                json!({ "calls": calls, "cpu_ms": u.cpu_ms, "in_ram_mb": u.in_ram_mb, "private_mb": u.private_mb }),
            );
        }
        due
    }
}

/// Открывает журнал в папке `logs` рядом с записями или настройками.
pub fn open_journal(dir: &std::path::Path, level: journal::Level) -> std::io::Result<()> {
    journal::open(&dir.join("logs"), level, || Local::now().iso())
}
