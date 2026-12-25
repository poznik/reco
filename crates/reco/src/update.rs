//! Обновление работающей программы: проверка, скачивание, тихая установка и что было после неё.
//!
//! Правила — в `reco_core::update`, сеть и копирование — в `reco-worker`: в самой программе нет
//! ни того, ни другого, и в ожидании она занимает столько же памяти, сколько без обновлений.
//! Файлы лежат в `updates` рядом с настройками:
//!
//! - `state.json` — что известно о новой версии;
//! - `Reco-<версия>-setup.exe` — скачанный установщик, `install.log` — его журнал;
//! - `installing.json` — метка начатой установки, её читает следующий запуск;
//! - `previous` — прежняя версия, пока новая не показала, что работает. Из неё же работает страж, `watch.rs`.

use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use reco_core::journal::{self, Value, json};
use reco_core::update::{Act, Look, Release, Update};
use reco_engine::processing::News;
use reco_win::registry::Installed;
use reco_win::system::unix_ms;
use reco_win::{process, shell, tray};

use crate::server::Core;
use crate::{DONE, PING, watch};

/// Первая проверка не мешает запуску Windows.
const FIRST: Duration = Duration::from_secs(60);
/// Столько новая версия должна проработать, чтобы страж ушёл.
const SETTLED: Duration = Duration::from_secs(5);
/// Windows не пускает неподписанные программы (Smart App Control, правила организации).
const BLOCKED: [i32; 2] = [4551, 1260];

/// Заголовок окна. С него же начинается заголовок панели: «Reco: панель».
const WINDOW: &str = "Reco";

/// Где что лежит.
#[derive(Clone)]
pub struct Place {
    /// Папка установленной программы.
    pub bin: PathBuf,
    pub updates: PathBuf,
}

impl Place {
    pub fn of(home: &Path, bin: PathBuf) -> Self {
        Self { bin, updates: home.join("updates") }
    }

    pub fn previous(&self) -> PathBuf {
        self.updates.join("previous")
    }

    pub fn alive(&self) -> PathBuf {
        self.updates.join("alive")
    }

    fn mark(&self) -> PathBuf {
        self.updates.join("installing.json")
    }
}

/// Метка начатой установки.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub version: String,
    pub was: String,
    /// Окно Reco было открыто: новая версия откроет его снова.
    pub window: bool,
    /// Страж вернул прежнюю версию.
    pub returned: bool,
}

impl Mark {
    pub fn read(place: &Place) -> Option<Self> {
        let v: Value = serde_json::from_str(&fs::read_to_string(place.mark()).ok()?).ok()?;
        Some(Self {
            version: v["version"].as_str()?.into(),
            was: v["was"].as_str()?.into(),
            window: v["window"] == true,
            returned: v["returned"] == true,
        })
    }

    pub fn write(&self, place: &Place) -> std::io::Result<()> {
        let v = json!({ "version": self.version, "was": self.was, "window": self.window, "returned": self.returned });
        fs::write(place.mark(), v.to_string())
    }
}

enum Word {
    Press,
    /// «Проверить сейчас».
    Check,
    /// Изменились настройки обновления.
    Plan,
    Quit,
}

/// То, что видно значку и окну.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    pub look: Look,
    /// Скачанная часть, от 0 до 1.
    pub part: f64,
    /// Когда канал ответил в последний раз.
    checked: Option<u64>,
    /// Последняя проверка не удалась.
    missed: bool,
    /// Человек попросил проверить и ждёт ответа.
    asking: bool,
}

#[derive(Default)]
pub struct Updates {
    /// Версия этой программы.
    version: OnceLock<String>,
    shown: Mutex<Shown>,
    say: Mutex<Option<Sender<Word>>>,
    news: Mutex<Vec<News>>,
    /// Новая версия просит открыть окно, которое закрыла установка.
    reopen: AtomicBool,
    quit: AtomicBool,
}

/// Папка, из которой обновления берут проверки. Переменная доходит и до копии, которую запускает установщик.
fn local() -> Option<PathBuf> {
    std::env::var_os("RECO_UPDATES").map(PathBuf::from)
}

fn guard_of<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Updates {
    pub fn shown(&self) -> Shown {
        guard_of(&self.shown).clone()
    }

    /// Для окна. `on` — эта копия умеет обновляться.
    pub fn view(&self) -> Value {
        let shown = self.shown();
        let release = match &shown.look {
            Look::None => None,
            Look::Offer(r) | Look::Downloading(r) | Look::Ready(r) | Look::Waiting(r) | Look::Installing(r) => Some(r),
            Look::Failed(r, _) => Some(r),
        };
        let code = if let Look::Failed(_, code) = &shown.look { Some(code.as_str()) } else { None };
        json!({
            "running": self.version.get(), "on": guard_of(&self.say).is_some(), "look": name(&shown.look),
            "version": release.map(|r| &r.version), "mb": release.map(|r| megabytes(r.size)), "part": shown.part,
            "code": code, "why": code.map(why), "checked": shown.checked, "missed": shown.missed, "asking": shown.asking,
        })
    }

    pub fn press(&self) -> bool {
        self.say(Word::Press)
    }

    pub fn check(&self) -> bool {
        guard_of(&self.shown).asking = true;
        let heard = self.say(Word::Check);
        if !heard {
            guard_of(&self.shown).asking = false;
        }
        heard
    }

    pub fn plan(&self) {
        self.say(Word::Plan);
    }

    /// `false` — обновлений у этой копии нет, слушать некому.
    fn say(&self, word: Word) -> bool {
        guard_of(&self.say).as_ref().is_some_and(|say| say.send(word).is_ok())
    }

    pub fn take_news(&self) -> Vec<News> {
        std::mem::take(&mut guard_of(&self.news))
    }

    pub fn take_reopen(&self) -> bool {
        self.reopen.swap(false, Ordering::SeqCst)
    }

    pub fn quit(&self) {
        self.quit.store(true, Ordering::SeqCst);
        self.say(Word::Quit);
    }
}

pub fn megabytes(size: u64) -> u64 {
    size.div_ceil(1_000_000)
}

/// Причина неудачи словами.
pub fn why(code: &str) -> &'static str {
    match code {
        "offline" | "service" | "answer" | "worker" => "Нет связи с сервером обновлений.",
        "sum" => "Скачанный файл не прошёл проверку.",
        "space" | "disk" => "Не хватает места или диск не отвечает.",
        "broken" => "Новая версия не запустилась, работает прежняя.",
        "blocked" => "Windows не разрешила запустить установщик.",
        _ => "Установщик не справился.",
    }
}

/// Программа из папки сборки и скопированная руками не обновляется: ставить поверх неё нечего.
pub fn start(core: Arc<Core>) {
    let Ok(exe) = std::env::current_exe() else { return };
    let bin = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let version = shell::version(&exe).unwrap_or_else(|| env!("CARGO_PKG_VERSION").into());
    let _ = core.updates.version.set(version.clone());
    if Installed::at(&bin).is_none() {
        return journal::info("update.off", json!({ "why": "not-installed" }));
    }
    let place = Place::of(&core.args.home, bin);
    let (say, words) = channel();
    *guard_of(&core.updates.say) = Some(say);
    let work = move || {
        let saved = fs::read_to_string(place.updates.join("state.json")).unwrap_or_default();
        let rules = Update::new(&version, &serde_json::from_str(&saved).unwrap_or_default());
        Loop { saved: rules.save(), core, place, version, rules, words, spare: None }.run();
    };
    if let Err(e) = std::thread::Builder::new().name("обновление".into()).stack_size(256 * 1024).spawn(work) {
        journal::error("update.off", json!({ "why": e.to_string() }));
    }
}

struct Loop {
    core: Arc<Core>,
    place: Place,
    version: String,
    rules: Update,
    /// Что лежит в `state.json`.
    saved: Value,
    words: Receiver<Word>,
    /// С какого времени прежняя версия больше не нужна.
    spare: Option<Instant>,
}

impl Loop {
    fn run(mut self) {
        let _ = fs::create_dir_all(&self.place.updates);
        self.land();
        self.show();
        let Some(asked) = self.settle() else { return };
        let mut pause = if asked || local().is_some() { Duration::ZERO } else { FIRST };
        loop {
            if self.hear(pause).is_none() {
                return;
            }
            self.tidy();
            let plan = crate::guard(&self.core.settings).updates();
            // проверка сразу продолжается скачиванием, а скачивание по просьбе — установкой
            loop {
                let act = self.rules.next(unix_ms(), plan, self.busy());
                let last = matches!(act, Act::Wait | Act::Install(_));
                match act {
                    Act::Wait => {}
                    Act::Check => self.check(),
                    Act::Download(release) => self.download(&release),
                    Act::Install(release) => self.install(&release),
                }
                if self.core.updates.quit.load(Ordering::SeqCst) {
                    return;
                }
                self.show();
                if last {
                    break;
                }
            }
            // спящий ПК не считает время ожидания, поэтому сверяемся с часами хотя бы раз в час
            pause = Duration::from_millis(self.rules.wait(unix_ms(), plan));
            if self.spare.is_some() {
                pause = pause.min(Duration::from_secs(60));
            }
        }
    }

    /// Ждёт просьбы. Ответ — была ли она, а `None` — пора закрываться.
    fn hear(&mut self, pause: Duration) -> Option<bool> {
        match self.words.recv_timeout(pause) {
            Ok(Word::Press) => {
                journal::info("update.pressed", json!({ "look": name(&self.rules.look()) }));
                self.rules.press();
            }
            Ok(Word::Check) => self.rules.check_now(),
            Ok(Word::Plan) => {}
            Ok(Word::Quit) | Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) => return Some(false),
        }
        Some(true)
    }

    /// Перезапуск сейчас что-то прервал бы.
    fn busy(&self) -> bool {
        let work = self.core.queue.work();
        !self.core.control.state().calls.is_empty()
            || work.now.is_some()
            || work.import.is_some()
            || !work.fetch.ids.is_empty()
    }

    fn show(&mut self) {
        let changed = {
            let mut now = guard_of(&self.core.updates.shown);
            let (checked, missed, asking) = (self.rules.checked(), self.rules.missed(), now.asking);
            let shown = Shown { look: self.rules.look(), part: 0.0, checked, missed, asking };
            std::mem::replace(&mut *now, shown.clone()) != shown
        };
        if let Some(release) = self.rules.tell() {
            self.news(&format!("Reco {} скачан", release.version), "Щёлкни, чтобы обновить.", false);
        } else if changed {
            self.core.poke.poke();
        }
        let state = self.rules.save();
        if state != self.saved {
            let path = self.place.updates.join("state.json");
            let temp = path.with_extension("tmp");
            let done = fs::write(&temp, state.to_string()).and_then(|()| reco_core::files::replace(&temp, &path));
            if let Err(e) = done {
                journal::warn("update.save_failed", json!({ "text": e.to_string() }));
            }
            self.saved = state;
        }
    }

    fn news(&self, title: &str, text: &str, warning: bool) {
        guard_of(&self.core.updates.news).push(News {
            title: title.into(),
            text: text.into(),
            warning,
            ..News::default()
        });
        self.core.poke.poke();
    }

    /// Чем кончилась установка, начатая прошлым запуском.
    fn land(&mut self) {
        let Some(mark) = Mark::read(&self.place) else { return };
        let _ = fs::remove_file(self.place.mark());
        let data = json!({ "version": mark.version, "was": mark.was, "running": self.version });
        if mark.version == self.version {
            journal::info("update.landed", data);
            self.news("Reco обновлён", &format!("Работает версия {}.", self.version), false);
        } else {
            let code = if mark.returned { "broken" } else { "other" };
            journal::error(if mark.returned { "update.returned" } else { "update.install_failed" }, data);
            self.rules.not_installed(code);
            self.failed(&mark.version, code);
        }
        if mark.window {
            self.core.updates.reopen.store(true, Ordering::SeqCst);
            self.core.poke.poke();
        }
    }

    fn failed(&self, version: &str, code: &str) {
        self.news(&format!("Reco не обновился до {version}"), why(code), true);
    }

    /// Проработал несколько секунд, и окно значка отвечает: страж может уходить. Ответ тот же, что у [`Loop::hear`].
    fn settle(&mut self) -> Option<bool> {
        if !self.place.previous().exists() {
            return Some(false);
        }
        let mut asked = false;
        let started = Instant::now();
        while started.elapsed() < SETTLED {
            asked |= self.hear(SETTLED.saturating_sub(started.elapsed()))?;
        }
        if tray::ask(&self.core.args.home.to_string_lossy(), PING) == Some(DONE) {
            let done = fs::write(self.place.alive(), &self.version);
            journal::info("update.alive", json!({ "error": done.err().map(|e| e.to_string()) }));
        }
        self.spare = Some(Instant::now() + Duration::from_secs(30));
        Some(asked)
    }

    /// Убирает ненужное: чужие установщики и прежнюю версию, когда страж ушёл.
    fn tidy(&mut self) {
        let keep = self.rules.keep().map(Release::file);
        for entry in fs::read_dir(&self.place.updates).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let ours = name.starts_with("Reco-") && (name.ends_with("-setup.exe") || name.ends_with("-setup.part"));
            if ours && keep.as_ref().is_none_or(|k| k.trim_end_matches(".exe") != name.rsplit_once('.').unwrap().0) {
                let _ = fs::remove_file(entry.path());
            }
        }
        if self.spare.is_some_and(|at| at <= Instant::now()) {
            let gone = fs::remove_dir_all(self.place.previous());
            if gone.is_ok() || !self.place.previous().exists() {
                let _ = fs::remove_file(self.place.alive());
                self.spare = None;
            }
        }
        if let Some(release) = self.rules.keep()
            && matches!(self.rules.look(), Look::Ready(_) | Look::Waiting(_))
            && !self.place.updates.join(release.file()).is_file()
        {
            self.rules.dropped();
        }
    }

    /// Задание помощнику. Пока он работает, Reco отвечает на просьбы, а выход его останавливает.
    fn worker(&self, task: &str, release: Option<&Release>, more: Value) -> Result<Value, String> {
        let mut job = json!({ "local": local() });
        if let Some(r) = release {
            let file = self.place.updates.join(r.file());
            job = json!({ "local": local(), "file": file, "url": r.url(), "sha256": r.sha256, "size": r.size });
        }
        if let (Some(job), Some(more)) = (job.as_object_mut(), more.as_object()) {
            job.extend(more.clone());
        }
        let updates = &self.core.updates;
        let done = self.core.queue.worker(task, job, Duration::from_secs(120), &mut |part| {
            if let Some(part) = part {
                guard_of(&updates.shown).part = part;
                self.core.poke.poke();
            }
            !updates.quit.load(Ordering::SeqCst)
        });
        done.map_err(|(kind, text)| {
            journal::warn("update.failed", json!({ "task": task, "kind": kind, "text": text }));
            kind
        })
    }

    fn check(&mut self) {
        let answer = self.worker("update_check", None, json!({}));
        let manifest = answer.as_ref().ok().map(|a| &a["manifest"]);
        let clear = self.rules.answered(unix_ms(), manifest, "windows");
        guard_of(&self.core.updates.shown).asking = false;
        let data =
            json!({ "clear": clear, "look": name(&self.rules.look()), "offer": self.rules.keep().map(|r| &r.version) });
        journal::info("update.checked", data);
    }

    fn download(&mut self, release: &Release) {
        self.show();
        let by_itself = !self.rules.is_wanted();
        match self.worker("update_download", Some(release), json!({ "by_itself": by_itself })) {
            Ok(done) => {
                journal::info("update.downloaded", json!({ "version": release.version, "spent": done }));
                self.rules.downloaded();
            }
            Err(kind) => {
                self.rules.not_downloaded(unix_ms(), &kind);
                // о неудаче без просьбы человеку знать незачем: повторит само
                if !by_itself {
                    self.failed(&release.version, &kind);
                }
            }
        }
    }

    fn install(&mut self, release: &Release) {
        self.show();
        let paths = json!({ "from": self.place.bin, "to": self.place.previous() });
        if let Err(kind) = self.worker("update_prepare", Some(release), paths) {
            if kind == "sum" {
                // скачается заново и поставится: просьба остаётся в силе
                return self.rules.dropped();
            }
            return self.not_installed(release, &kind);
        }
        // пока копировались файлы, мог начаться созвон
        if self.busy() {
            return self.not_installed(release, "busy");
        }
        let mark = Mark { version: release.version.clone(), was: self.version.clone(), window: false, returned: false };
        let _ = fs::remove_file(self.place.alive());
        if let Err(e) = mark.write(&self.place) {
            journal::warn("update.failed", json!({ "task": "mark", "text": e.to_string() }));
            return self.not_installed(release, "disk");
        }
        let log = format!("/LOG=\"{}\"", self.place.updates.join("install.log").display());
        let mut setup = Command::new(self.place.updates.join(release.file()));
        setup.args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"]).raw_arg(log);
        let mut setup = match setup.current_dir(&self.place.updates).spawn() {
            Ok(child) => child,
            Err(e) => {
                journal::warn(
                    "update.failed",
                    json!({ "task": "setup", "code": e.raw_os_error(), "text": e.to_string() }),
                );
                let blocked = e.raw_os_error().is_some_and(|c| BLOCKED.contains(&c));
                return self.not_installed(release, if blocked { "blocked" } else { "other" });
            }
        };
        let guard = watch::launch(&self.core.args, &self.place, setup.id());
        let error = guard.err().map(|e| e.to_string());
        journal::info(
            "update.install_started",
            json!({ "version": release.version, "was": self.version, "guard_error": error }),
        );
        journal::flush();
        // установщик попросит Reco выйти, и этот поток закончится вместе с программой
        loop {
            if self.core.updates.quit.load(Ordering::SeqCst) {
                return;
            }
            match setup.try_wait() {
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                ended => {
                    let code = ended.ok().flatten().and_then(|s| s.code());
                    // 7 — Reco ответил установщику, что идёт запись
                    let kind = if code == Some(7) { "busy" } else { "other" };
                    journal::warn("update.failed", json!({ "task": "setup", "code": code }));
                    return self.not_installed(release, kind);
                }
            }
        }
    }

    fn not_installed(&mut self, release: &Release, kind: &str) {
        let _ = fs::remove_file(self.place.mark());
        self.spare = self.place.previous().exists().then(|| Instant::now() + Duration::from_secs(10));
        self.rules.not_installed(kind);
        if kind == "busy" {
            return journal::info("update.postponed", json!({ "version": release.version }));
        }
        journal::error("update.install_failed", json!({ "version": release.version, "kind": kind }));
        self.failed(&release.version, kind);
    }
}

fn name(look: &Look) -> &'static str {
    match look {
        Look::None => "none",
        Look::Offer(_) => "offer",
        Look::Downloading(_) => "downloading",
        Look::Ready(_) => "ready",
        Look::Waiting(_) => "waiting",
        Look::Installing(_) => "installing",
        Look::Failed(..) => "failed",
    }
}

/// Закрывает окно и панель Reco перед установкой: они держат свои файлы. Возвращает, было ли открыто окно.
/// Панель после установки не возвращается: она и так прячется от любого щелчка мимо.
pub fn close_window(home: &Path) -> bool {
    let Some(bin) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) else { return false };
    let open = process::within(&bin.join("ui"));
    let closed: Vec<String> = open.iter().flat_map(|(pid, _)| process::close_windows(*pid, WINDOW)).collect();
    let window = closed.iter().any(|title| title == WINDOW);
    let started = Instant::now();
    for (pid, _) in &open {
        if let Ok(process) = process::Alive::open(*pid) {
            process.wait(Duration::from_secs(4).saturating_sub(started.elapsed()));
        }
    }
    let place = Place::of(home, bin);
    if window && let Some(mark) = Mark::read(&place) {
        let _ = Mark { window: true, ..mark }.write(&place);
    }
    window
}
