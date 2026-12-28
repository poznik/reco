//! Живой текст во время созвона: звук из записи уходит в `reco-worker`, слова возвращаются сюда.
//!
//! Запись важнее текста. Поток записи отдаёт звук в очередь и никогда её не ждёт: если счёт отстал,
//! лишнее пропадает. Упавшую рабочую программу запускаем снова, запись этого не замечает.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use reco_core::RATE;
use reco_core::journal::{self, Level, Value, json};
use reco_core::live::{Phrase, Said};
use reco_core::models;
use reco_win::child::Family;
use reco_win::system::unix_ms;

use crate::recorder;

/// Сколько кусков звука ждут счёта: дорожек две, кусков в секунду десять, выходит шесть секунд.
const QUEUE: usize = 120;
/// Рабочая программа не берёт звук столько — она зависла.
const STUCK: Duration = Duration::from_secs(20);
/// Через сколько запускать её снова, секунды. Дальше живого текста у созвона не будет.
const AGAIN: [u64; 3] = [2, 10, 30];
/// Проработала столько — прошлый сбой позади.
const HEALTHY: Duration = Duration::from_secs(300);

/// Что поток записи отдаёт на счёт.
pub enum Packet {
    /// Дорожка (0 — микрофон, 1 — звонок) и её звук.
    Sound(u8, Vec<i16>),
    /// Пауза: договорённое закончить.
    Break,
}

/// Конец очереди, который держит запись.
#[derive(Clone)]
pub struct Feed {
    to: SyncSender<Packet>,
    /// Сколько отсчётов не поместилось в очередь.
    lost: Arc<AtomicU64>,
}

impl Feed {
    /// Не ждёт никогда. `false` — слушать больше некому.
    pub fn send(&self, packet: Packet) -> bool {
        match self.to.try_send(packet) {
            Ok(()) => true,
            Err(TrySendError::Full(packet)) => {
                if let Packet::Sound(1, pcm) = packet {
                    self.lost.fetch_add(pcm.len() as u64, Ordering::Relaxed);
                }
                true
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    /// Модель загружается.
    #[default]
    Starting,
    Working,
    /// Прервался, скоро начнётся снова.
    Again,
    /// Не будет до конца созвона.
    Failed(String),
    /// Нечем: модель не скачана.
    NoModels,
}

impl Stage {
    pub fn word(&self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Working => "on",
            Self::Again => "again",
            Self::Failed(_) => "failed",
            Self::NoModels => "no-models",
        }
    }
}

#[derive(Default)]
struct Text {
    said: Said,
    stage: Stage,
    /// Почему счёт закончился: для журнала.
    why: &'static str,
}

struct One {
    folder: String,
    /// `None` — счёт не начат: нет модели.
    feed: Option<Feed>,
    text: Arc<Mutex<Text>>,
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Живой текст всех идущих созвонов.
pub struct Desk {
    /// Папка с журналом и моделями.
    home: PathBuf,
    calls: Mutex<BTreeMap<u32, One>>,
    /// Пришли новые слова.
    heard: Arc<dyn Fn() + Send + Sync>,
    /// Потоки счёта, которые ещё не договорили. Каждый держит свою копию.
    busy: Arc<()>,
}

/// Созвон, который идёт сейчас: номер, запись и её начало, мс Unix.
pub type Going = (u32, recorder::Live, u64);

impl Desk {
    pub fn new(home: PathBuf, heard: impl Fn() + Send + Sync + 'static) -> Self {
        Self { home, calls: Mutex::default(), heard: Arc::new(heard), busy: Arc::default() }
    }

    /// Начинает и заканчивает счёт вслед за созвонами и настройкой. Зовут при каждой перемене.
    pub fn sync(&self, on: bool, going: &[Going], level: Level) {
        let mut calls = guard(&self.calls);
        calls.retain(|id, one| {
            let live = going.iter().find(|(i, ..)| i == id).filter(|_| on);
            if live.is_none() {
                guard(&one.text).why = if on { "call-ended" } else { "off" };
                // запись могла ещё не закрыться, а текст уже выключили
                if let Some((_, live, _)) = going.iter().find(|(i, ..)| i == id) {
                    live.hear(None);
                }
            }
            live.is_some()
        });
        for (id, live, began) in going.iter().filter(|_| on) {
            if let Some(one) = calls.get_mut(id) {
                if one.folder != live.folder {
                    // запись поделили: следующая встреча начинается с чистой ленты
                    one.folder.clone_from(&live.folder);
                    guard(&one.text).said.cut(*began);
                }
                if one.feed.is_some() || !models::missing_live(&self.home.join("models")).is_empty() {
                    continue;
                }
            }
            let one = self.begin(live, level);
            live.hear(one.feed.clone());
            calls.insert(*id, one);
        }
    }

    /// Reco закрывается: договорить и записать итог в журнал, но не дольше `limit`.
    pub fn close(&self, limit: Duration) {
        for one in std::mem::take(&mut *guard(&self.calls)).into_values() {
            let mut text = guard(&one.text);
            if text.why.is_empty() {
                text.why = "quit";
            }
        }
        let started = Instant::now();
        while Arc::strong_count(&self.busy) > 1 && started.elapsed() < limit {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn begin(&self, live: &recorder::Live, level: Level) -> One {
        let lacking: Vec<&str> = models::missing_live(&self.home.join("models")).iter().map(|m| m.id).collect();
        let text = Arc::new(Mutex::new(Text::default()));
        let folder = live.folder.clone();
        if !lacking.is_empty() {
            journal::warn("live.blocked", json!({ "folder": folder, "why": "no-models", "models": lacking }));
            guard(&text).stage = Stage::NoModels;
            return One { folder, feed: None, text };
        }
        let (to, sound) = sync_channel(QUEUE);
        let feed = Feed { to, lost: Arc::default() };
        let job = json!({
            "task": "live", "models": self.home.join("models"), "folder": folder,
            "logs": self.home.join("logs"), "log": match level {
                Level::Off => "off",
                Level::Info => "info",
                Level::Debug => "debug",
            },
        });
        let work = Work { job, sound, lost: feed.lost.clone(), text: text.clone(), heard: self.heard.clone() };
        journal::info("live.started", json!({ "folder": folder }));
        let (name, busy) = (folder.clone(), self.busy.clone());
        let work = move || {
            work.run(&name);
            drop(busy);
        };
        let spawned = std::thread::Builder::new().name("живой текст".into()).stack_size(256 * 1024).spawn(work);
        if let Err(e) = spawned {
            journal::error("live.failed", json!({ "folder": folder, "text": e.to_string() }));
            guard(&text).stage = Stage::Failed("не хватило памяти".into());
        }
        One { folder, feed: Some(feed), text }
    }

    /// Состояние и фразы созвона начиная с номера `from`. `None` — живого текста у него нет.
    pub fn read(&self, id: u32, from: u64) -> Option<(Stage, Vec<Phrase>)> {
        let text = guard(&self.calls).get(&id)?.text.clone();
        let text = guard(&text);
        Some((text.stage.clone(), text.said.from(from).cloned().collect()))
    }

    /// Последние фразы созвона, не больше `count`, старые первыми. `me` — нужны ли мои.
    pub fn latest(&self, id: u32, count: usize, me: bool) -> Vec<Phrase> {
        let Some(text) = guard(&self.calls).get(&id).map(|one| one.text.clone()) else { return Vec::new() };
        let text = guard(&text);
        let mut last: Vec<Phrase> = text.said.latest().filter(|p| me || !p.me).take(count).cloned().collect();
        last.reverse();
        last
    }
}

/// Счёт одного созвона от начала до конца.
struct Work {
    job: Value,
    sound: Receiver<Packet>,
    lost: Arc<AtomicU64>,
    text: Arc<Mutex<Text>>,
    heard: Arc<dyn Fn() + Send + Sync>,
}

/// Чем кончился один запуск рабочей программы.
struct Broken {
    text: String,
    /// Есть ли смысл пробовать снова.
    retry: bool,
}

impl Work {
    fn run(mut self, folder: &str) {
        let (began, mut tries, mut restarts) = (Instant::now(), 0, 0);
        loop {
            let from = Instant::now();
            let Err(broken) = self.once() else { break };
            if from.elapsed() > HEALTHY {
                tries = 0;
            }
            let wait = AGAIN.get(tries).copied().filter(|_| broken.retry);
            journal::error("live.failed", json!({ "folder": folder, "text": broken.text, "wait_s": wait }));
            let Some(wait) = wait else {
                self.show(Stage::Failed(broken.text));
                break;
            };
            self.show(Stage::Again);
            (tries, restarts) = (tries + 1, restarts + 1);
            // пока ждём, звук уходит в никуда: очередь не должна отдать новой программе старое
            if !self.skip(Duration::from_secs(wait)) {
                break;
            }
        }
        let text = guard(&self.text);
        journal::info(
            "live.stopped",
            json!({ "folder": folder, "why": if text.why.is_empty() { "failed" } else { text.why },
                "seconds": began.elapsed().as_secs(), "words": text.said.words(), "phrases": text.said.len(),
                "restarts": restarts, "lost_ms": self.lost_ms() }),
        );
    }

    fn lost_ms(&self) -> u64 {
        self.lost.load(Ordering::Relaxed) * 1000 / u64::from(RATE)
    }

    fn show(&self, stage: Stage) {
        guard(&self.text).stage = stage;
        (self.heard)();
    }

    /// `false` — созвон закончился.
    fn skip(&self, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            if matches!(self.sound.recv_timeout(left), Err(RecvTimeoutError::Disconnected)) {
                return false;
            }
        }
        true
    }

    /// Один запуск. `Ok` — созвон закончился и всё договорено.
    fn once(&mut self) -> Result<(), Broken> {
        let again = |text: String| Broken { text, retry: true };
        let worker = std::env::current_exe().map_err(|e| again(e.to_string()))?.with_file_name("reco-worker.exe");
        let mut command = Command::new(worker);
        command.arg("job").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut family =
            Family::spawn(&mut command, true, true).map_err(|e| again(format!("reco-worker не запустился: {e}")))?;
        let mut input = family.child.stdin.take().expect("ввод подключён");
        let output = family.child.stdout.take().expect("вывод подключён");
        if let Err(e) = writeln!(input, "{}", self.job) {
            family.kill();
            return Err(again(format!("reco-worker не принял задание: {e}")));
        }
        let zero = Instant::now();
        // с какого мига рабочая программа не берёт звук, мс от начала плюс один; 0 — берёт
        let waits = AtomicU64::new(0);
        let (text, heard, lost) = (self.text.clone(), self.heard.clone(), self.lost.clone());
        let sound = &mut self.sound;
        std::thread::scope(|scope| {
            let small = || std::thread::Builder::new().stack_size(256 * 1024);
            let writer =
                small().name("звук живого текста".into()).spawn_scoped(scope, || pump(sound, input, zero, &waits));
            let reader = small().name("слова".into()).spawn_scoped(scope, || listen(output, &text, &*heard));
            let (Ok(writer), Ok(reader)) = (writer, reader) else {
                family.kill();
                return Err(again("не хватило памяти".into()));
            };
            let (mut told, mut closed) = (0, None);
            while !reader.is_finished() {
                std::thread::park_timeout(Duration::from_millis(500));
                let since = waits.load(Ordering::Relaxed);
                let stuck =
                    since > 0 && zero.elapsed() + Duration::from_millis(1) > Duration::from_millis(since) + STUCK;
                // после конца созвона остаётся договорить последнее слово
                let closing = writer.is_finished() && closed.get_or_insert_with(Instant::now).elapsed() > STUCK;
                if stuck || closing {
                    family.kill();
                    break;
                }
                let now = lost.load(Ordering::Relaxed);
                if told == 0 && now > 0 {
                    told = now;
                    journal::warn("live.behind", json!({ "at_s": zero.elapsed().as_secs(), "queue": QUEUE }));
                }
            }
            let said = reader.join().unwrap_or(None);
            // рабочая программа ушла сама: писать ей больше нечего, поток проснётся на ближайшем куске звука
            let code = family.child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
            let over = writer.join().unwrap_or(false);
            match said {
                Some(Ok(())) if over => Ok(()),
                Some(Err(broken)) => Err(broken),
                _ => Err(again(format!("счёт оборвался, код {code:#x}"))),
            }
        })
    }
}

/// Отдаёт звук рабочей программе. `true` — созвон закончился, `false` — отдавать некому.
fn pump(sound: &mut Receiver<Packet>, mut input: ChildStdin, zero: Instant, waits: &AtomicU64) -> bool {
    let mut block = Vec::with_capacity(4096);
    while let Ok(packet) = sound.recv() {
        block.clear();
        let (kind, pcm) = match packet {
            Packet::Sound(track, pcm) => (track, pcm),
            Packet::Break => (2, Vec::new()),
        };
        block.push(kind);
        block.extend((pcm.len() as u32 * 2).to_le_bytes());
        block.extend(pcm.iter().flat_map(|s| s.to_le_bytes()));
        waits.store(zero.elapsed().as_millis() as u64 + 1, Ordering::Relaxed);
        let sent = input.write_all(&block);
        waits.store(0, Ordering::Relaxed);
        if sent.is_err() {
            return false;
        }
    }
    true
}

/// Складывает слова. `None` — вывод оборвался без итога.
fn listen(output: impl std::io::Read, text: &Mutex<Text>, heard: &dyn Fn()) -> Option<Result<(), Broken>> {
    for line in BufReader::new(output).lines().map_while(Result::ok) {
        let v: Value = serde_json::from_str(&line).unwrap_or_default();
        if let Some(parts) = v["parts"].as_array() {
            let (me, now) = (v["me"].as_bool().unwrap_or(false), unix_ms());
            let mut text = guard(text);
            for part in parts {
                let at = now.saturating_add_signed(-part[0].as_i64().unwrap_or(0));
                text.said.add(me, at, part[1].as_str().unwrap_or_default(), now);
            }
        } else if v.get("ready").is_some() {
            guard(text).stage = Stage::Working;
        } else if let Some(f) = v.get("failed") {
            let said = f["text"].as_str().unwrap_or_default().to_owned();
            return Some(Err(Broken { text: said, retry: f["retry"].as_bool().unwrap_or(true) }));
        } else if v.get("done").is_some() {
            return Some(Ok(()));
        }
        heard();
    }
    None
}

/// Модели живого текста на месте.
pub fn ready(home: &Path) -> bool {
    models::missing_live(&home.join("models")).is_empty()
}

/// Каких моделей не хватает и сколько скачивать.
pub fn lacks(home: &Path) -> Value {
    let list = models::missing_live(&home.join("models"));
    let ids: Vec<&str> = list.iter().map(|m| m.id).collect();
    json!({ "ids": ids, "mb": list.iter().map(|m| m.load()).sum::<u64>().div_ceil(1_000_000) })
}
