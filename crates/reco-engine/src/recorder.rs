//! Запись одного созвона: две дорожки на общей шкале времени.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use reco_core::call::{CallTrack, Choice};
use reco_core::follow::{self, Follow};
use reco_core::journal;
use reco_core::opus_file::{self, Fork, TrackWriter};
use reco_core::pause::Pauses;
use reco_core::settings::Sound;
use reco_core::silence::{AUDIBLE_PEAK, Meter};
use reco_core::stages::TRACKS;
use reco_core::timeline::{Stats, Timeline};
use reco_core::{RATE, TICKS_PER_SEC};
use reco_win::capture::{Source, Stream};
use reco_win::process::App;
use reco_win::sessions::{OutputMeter, OutputWatch, default_endpoints, device_name, output_named};
use reco_win::system::{Com, Signal, now, unix_ms, usage};
use serde_json::{Value, json};

use crate::Res;
use crate::live::{Feed, Packet};
use crate::store::{Folder, Length, name_of};

const MS: i64 = TICKS_PER_SEC / 1000;
/// Как часто забираем и кодируем звук. Буфер Windows для микрофона вмещает секунду.
const STEP_MS: u32 = 100;
/// Устройство молчит дольше — дополняем дорожку тишиной.
const STALL: i64 = 500 * MS;
const MARGIN: i64 = 300 * MS;
/// Дольше этого ждать диск или Windows — повод для записи в журнал.
const SLOW: i64 = 500 * MS;
/// Столько микрофон не открывается, прежде чем сказать об этом человеку: смена гарнитуры короче.
const MIC_DOWN: i64 = 3_000 * MS;
/// Вставка тишины длиннее — потеря звука, а не начало дорожки.
const GAP: u64 = RATE as u64 / 10;

const _: () = assert!(RATE == reco_win::capture::RATE);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub step_ms: u32,
    /// Вместо микрофона писать устройство вывода: проверка расхождения без звука комнаты.
    pub mic_from_output: bool,
    /// Вместо микрофона писать устройство вывода с таким именем: на нём играет голос хозяина ПК.
    pub mic_from: Option<&'static str>,
    /// Нарочно не слышать событий Windows о микрофонах: проверка, что созвон найдёт сверка.
    pub deaf: bool,
    /// Нарочно слушать не ту программу: проверка перехода на устройство вывода.
    pub break_capture: bool,
    /// Замереть на столько на 6-й секунде: проверка, что зависший диск не теряет звук.
    pub stall_ms: u64,
    /// Оборвать запись ошибкой на этой секунде, 0 — никогда: проверка, что она начнётся снова.
    pub fail_at: u32,
    /// Предупреждать, когда свободного места меньше.
    pub min_free_mb: u64,
    /// Перерыв в работе дольше этого — компьютер спал, и встреча на нём кончается.
    ///
    /// Короткий сон остаётся в записи тишиной. Долгий ею не закрыть: 8 часов тишины заняли бы 14 ГБ памяти,
    /// а сервер созвона к этому времени участника уже отключил.
    pub asleep_ms: u64,
    /// Микрофон отпущен, а программа столько времени только слушает чужой звук: созвон кончился.
    pub listens_ms: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            step_ms: STEP_MS,
            mic_from_output: false,
            mic_from: None,
            deaf: false,
            break_capture: false,
            stall_ms: 0,
            fail_at: 0,
            min_free_mb: 500,
            asleep_ms: 120_000,
            listens_ms: 60_000,
        }
    }
}

/// Что записываем.
#[derive(Clone, Debug)]
pub enum Target {
    /// Созвон программы.
    App(App),
    /// Микрофон по умолчанию и всё, что играет устройство вывода: запись вручную.
    Everything,
}

impl Target {
    pub fn id(&self) -> u32 {
        self.app().map_or(0, |a| a.root)
    }

    pub fn app(&self) -> Option<&App> {
        if let Self::App(app) = self { Some(app) } else { None }
    }

    pub fn exe(&self) -> Option<&str> {
        self.app().map(|a| a.exe.as_str())
    }

    pub fn name(&self) -> String {
        self.exe().unwrap_or("Запись вручную").to_owned()
    }
}

struct Shared {
    stop: AtomicBool,
    wake: Signal,
    mic: Mutex<String>,
    /// Часы системы, когда программа последний раз звучала; 0 — ни разу.
    last_sound: AtomicI64,
    /// Часы системы в моменты нажатий: пауза, продолжить, пауза…
    pauses: Mutex<Vec<i64>>,
    /// Пишем устройство целиком: Windows не показывает вывод программы.
    blind: AtomicBool,
    /// Программа отпустила микрофон. После созвона она закрывает и вывод, и это не сбой.
    away: AtomicBool,
    /// Микрофон не открывается дольше [`MIC_DOWN`]: твоего голоса в записи нет.
    mic_down: AtomicBool,
    /// Самый громкий отсчёт с прошлого вопроса окна: микрофон и звонок.
    levels: [AtomicU32; 2],
    /// Когда началась запись, часы системы.
    origin: i64,
    /// Просьба разделить запись.
    split: Mutex<Option<Split>>,
    /// Кому отдавать звук для живого текста.
    feed: Mutex<Option<Feed>>,
}

/// Прежняя встреча кончается в `end`, следующая начинается в `start`, по часам системы.
struct Split {
    out: PathBuf,
    end: i64,
    start: i64,
    reply: Sender<Res2<(Finished, PathBuf)>>,
}

/// Момент по часам системы в миллисекундах Unix.
fn wall_ms(time: i64) -> u64 {
    (unix_ms() as i64 - (now() - time) / MS).max(0) as u64
}

/// Что происходит в записи прямо сейчас: для окна, без ожидания потока записи.
#[derive(Clone)]
pub struct Live {
    shared: Arc<Shared>,
    pub folder: String,
}

impl Live {
    /// Уровни микрофона и звонка с прошлого вопроса, от 0 до 1.
    pub fn levels(&self) -> [f32; 2] {
        [0, 1].map(|i| self.shared.levels[i].swap(0, Ordering::Relaxed) as f32 / 32768.0)
    }

    /// Сколько секунд звонок молчит.
    pub fn silent_s(&self) -> u64 {
        let last = self.shared.last_sound.load(Ordering::Relaxed);
        ((now() - if last == 0 { self.shared.origin } else { last }) / TICKS_PER_SEC).max(0) as u64
    }

    pub fn is_blind(&self) -> bool {
        self.shared.blind.load(Ordering::Relaxed)
    }

    pub fn mic_down(&self) -> bool {
        self.shared.mic_down.load(Ordering::Relaxed)
    }

    /// Отдавать звук для живого текста. `None` — больше не нужно.
    pub fn hear(&self, feed: Option<Feed>) {
        *self.shared.feed.lock().expect("живой текст") = feed;
    }
}

/// Запоминает самый громкий отсчёт.
fn raise(level: &AtomicU32, pcm: &[i16]) {
    let peak = pcm.iter().map(|s| u32::from(s.unsigned_abs())).max().unwrap_or(0);
    level.fetch_max(peak, Ordering::Relaxed);
}

impl Shared {
    fn pauses(&self, line: &Timeline) -> Pauses {
        let moments = self.pauses.lock().expect("пауза");
        Pauses::new(&moments.iter().map(|&t| line.index(t).max(0) as u64).collect::<Vec<_>>())
    }

    fn is_paused(&self) -> bool {
        self.pauses.lock().expect("пауза").len() % 2 == 1
    }
}

pub struct Recording {
    path: PathBuf,
    shared: Arc<Shared>,
    thread: JoinHandle<Res2<Finished>>,
}

/// Закрытая запись.
pub struct Ended {
    pub text: String,
    /// На дорожке собеседников нет ни звука.
    pub call_dead: bool,
    /// Папка встречи, если запись сохранена.
    pub folder: Option<PathBuf>,
    /// Закрыть не вышло, запись осталась с меткой.
    pub unsaved: bool,
}

type Res2<T> = Result<T, String>;

struct Finished {
    folder: Folder,
    /// Когда закончилась, мс Unix.
    ended: u64,
    length_ms: u64,
    paused_ms: u64,
    source: String,
    details: Value,
    warnings: Vec<String>,
    call_dead: bool,
    /// Закончилась сама: компьютер уснул.
    slept: bool,
}

fn announce(target: &Target, mic: &str, folder: &Path, sound: &Sound) {
    journal::info(
        "call.started",
        json!({ "app": target.name(), "root": target.id(), "mic": device_name(mic), "folder": name_of(folder),
            "own_mic": sound.mic.is_some(), "everything": sound.everything, "high": sound.high }),
    );
}

/// Сохраняет закрытую запись или удаляет её.
fn save(f: Finished, tail_ms: u64, keep: bool, reason: &str) -> Res<Ended> {
    // тишину после созвона считали по часам, и сон попал бы в неё целиком
    let (tail_ms, reason) = if f.slept { (0, "computer-slept") } else { (tail_ms, reason) };
    let duration = f.length_ms.saturating_sub(tail_ms);
    journal::info(
        "call.ended",
        json!({ "folder": name_of(&f.folder.path), "reason": reason, "keep": keep, "duration_ms": duration,
            "paused_ms": f.paused_ms, "tail_ms": tail_ms, "source": f.source, "details": f.details }),
    );
    if !keep {
        f.folder.discard()?;
        let text = if reason == "discarded" {
            "не сохранена, запись удалена"
        } else {
            "слишком коротко, запись удалена"
        };
        return Ok(Ended { text: text.into(), call_dead: f.call_dead, folder: None, unsaved: false });
    }
    let path = f.folder.path.clone();
    let mut text = format!("{:.1} с, {}", duration as f64 / 1000.0, path.display());
    for w in &f.warnings {
        text.push_str(&format!("\n          ! {w}"));
    }
    f.folder.commit(f.ended, Length { ms: duration, paused_ms: f.paused_ms }, reason, &f.source, f.details)?;
    Ok(Ended { text, call_dead: f.call_dead, folder: Some(path), unsaved: false })
}

impl Recording {
    pub fn start(out: &Path, target: &Target, mic: &str, sound: &Sound, options: Options) -> Res<Self> {
        let folder = Folder::create(out, target.exe(), unix_ms())?;
        announce(target, mic, &folder.path, sound);
        let path = folder.path.clone();
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            wake: Signal::new()?,
            mic: Mutex::new(mic.to_owned()),
            last_sound: AtomicI64::new(0),
            pauses: Mutex::default(),
            blind: AtomicBool::new(false),
            away: AtomicBool::new(false),
            mic_down: AtomicBool::new(false),
            levels: Default::default(),
            origin: now(),
            split: Mutex::default(),
            feed: Mutex::default(),
        });
        let sound = sound.clone();
        let (target, theirs) = (target.clone(), shared.clone());
        let thread = std::thread::Builder::new()
            .name("запись".into())
            .stack_size(256 * 1024)
            .spawn(move || run(folder, &target, &theirs, &sound, options).map_err(|e| e.to_string()))?;
        Ok(Self { path, shared, thread })
    }

    pub fn folder(&self) -> &Path {
        &self.path
    }

    pub fn live(&self) -> Live {
        Live { shared: self.shared.clone(), folder: name_of(&self.path) }
    }

    pub fn mic(&self) -> String {
        self.shared.mic.lock().expect("микрофон").clone()
    }

    /// Пауза действует с момента вызова: звук после него на дорожки не попадёт.
    pub fn pause(&self, on: bool) {
        let mut moments = self.shared.pauses.lock().expect("пауза");
        if (moments.len() % 2 == 1) != on {
            moments.push(now());
        }
    }

    pub fn is_paused(&self) -> bool {
        self.shared.is_paused()
    }

    pub fn is_blind(&self) -> bool {
        self.shared.blind.load(Ordering::Relaxed)
    }

    pub fn mic_down(&self) -> bool {
        self.shared.mic_down.load(Ordering::Relaxed)
    }

    /// Держит ли программа микрофон.
    pub fn held(&self, on: bool) {
        self.shared.away.store(!on, Ordering::Relaxed);
    }

    /// Поток записи остановился сам: случилась ошибка или компьютер спал.
    pub fn failed(&self) -> bool {
        self.thread.is_finished()
    }

    pub fn uses_mic(&self, endpoint: &str) -> bool {
        *self.shared.mic.lock().expect("микрофон") == endpoint
    }

    pub fn switch_mic(&self, endpoint: &str) {
        endpoint.clone_into(&mut self.shared.mic.lock().expect("микрофон"));
        self.shared.wake.set();
    }

    /// Когда программа последний раз звучала, в миллисекундах от `zero`.
    pub fn last_sound(&self, zero: Instant) -> Option<u64> {
        let at = self.shared.last_sound.load(Ordering::Relaxed);
        let ago = ((now() - at) / MS).max(0) as u64;
        (at != 0).then(|| (zero.elapsed().as_millis() as u64).saturating_sub(ago))
    }

    /// Заканчивает встречу в `end` и продолжает ту же запись новой встречей с `start`. Захват при этом
    /// не прерывается. При ошибке запись идёт дальше одним файлом.
    pub fn split(
        &mut self,
        out: &Path,
        target: &Target,
        sound: &Sound,
        (end, start): (i64, i64),
        keep: bool,
    ) -> Res<Ended> {
        let (reply, answer) = channel();
        *self.shared.split.lock().expect("деление") = Some(Split { out: out.to_owned(), end, start, reply });
        self.shared.wake.set();
        // дорожка звонка пишется с отставанием в две секунды, а диск бывает занят
        let mut waited = 0;
        let (before, path) = loop {
            match answer.recv_timeout(Duration::from_millis(250)) {
                Ok(done) => break done?,
                Err(_) if waited >= 80 || self.thread.is_finished() => {
                    // просьбу, за которую уже взялись, не забрать: тогда ждём ответа
                    let taken = self.shared.split.lock().expect("деление").take().is_none();
                    let last = if taken { answer.recv().ok() } else { None };
                    break last.ok_or("запись не ответила на просьбу разделить")??;
                }
                Err(_) => waited += 1,
            }
        };
        self.path = path;
        let ended = save(before, 0, keep, "next-call").unwrap_or_else(|e| {
            journal::error("call.failed", json!({ "app": target.name(), "text": e.to_string() }));
            let text = format!("встреча закрыта с ошибкой: {e}");
            Ended { text, call_dead: false, folder: None, unsaved: true }
        });
        announce(target, &self.mic(), &self.path, sound);
        Ok(ended)
    }

    /// Больше не писать. Файлы закроет `finish`.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.wake.set();
    }

    pub fn finish(self, tail_ms: u64, keep: bool, reason: &str) -> Res<Ended> {
        self.stop();
        let f = self.thread.join().map_err(|_| "поток записи упал")??;
        save(f, tail_ms, keep, reason)
    }
}

/// Захват одного источника, приведённый к общей шкале времени.
struct Capture {
    /// Имя для журнала.
    name: &'static str,
    source: Source,
    stream: Option<Stream>,
    /// Открылся, и об этом ещё не сообщили сверке.
    opened: bool,
    line: Timeline,
    retry_at: i64,
    /// Когда попросили открыть устройство.
    asked: i64,
    /// Устройство перестало присылать звук, и в журнале это есть.
    silent: bool,
    last_packet: i64,
    glitches: u32,
    failures: u32,
    /// С какого времени устройство не открывается.
    down: Option<i64>,
    /// Сколько всего было недоступно.
    down_total: i64,
    /// Счётчики на начало этой встречи: при делении записи захват продолжается.
    before: Counts,
    buf: Vec<i16>,
    /// После дорожки такой перерыв, что тишиной его не закрываем: компьютер спал.
    asleep: bool,
}

#[derive(Clone, Default)]
struct Counts {
    stats: Stats,
    glitches: u32,
    failures: u32,
    down: i64,
}

impl Capture {
    fn new(name: &'static str, source: Source, origin: i64) -> Self {
        Self {
            name,
            asked: 0,
            silent: false,
            source,
            stream: None,
            opened: false,
            line: Timeline::new(origin),
            retry_at: 0,
            last_packet: origin,
            glitches: 0,
            failures: 0,
            down: None,
            down_total: 0,
            before: Counts::default(),
            buf: Vec::with_capacity(RATE as usize / 2),
            asleep: false,
        }
    }

    fn switch(&mut self, source: Source) {
        self.source = source;
        journal::info("capture.switched", json!({ "track": self.name, "to": self.device() }));
        self.stream = None;
        self.retry_at = 0;
    }

    fn device(&self) -> String {
        match &self.source {
            Source::App { root } => format!("программа {root}"),
            Source::Mic { endpoint } | Source::Output { endpoint } => device_name(endpoint),
        }
    }

    fn open(&mut self) {
        let time = now();
        if self.stream.is_none() && time >= self.retry_at {
            self.asked = time;
            match Stream::open(&self.source) {
                Ok(s) => self.stream = Some(s),
                Err(e) => self.fail(time, &e),
            }
        }
    }

    /// Забирает накопленный звук. Сбой устройства дорожку не обрывает.
    ///
    /// Звук, который отстоит от `near` больше чем на `limit`, не берёт; `None` — от конца этой же дорожки.
    /// Пока поток записи ждёт диск, захват идёт, и такого перерыва в звуке микрофона нет: он бывает только
    /// после сна. Остальные дорожки сверяются с микрофоном.
    fn step(&mut self, near: Option<i64>, limit: i64) -> &[i16] {
        self.open();
        self.line.take_holes();
        let time = now();
        let (before, started, glitches_before) = (self.line.stats().clone(), self.line.written(), self.glitches);
        let mut opened = false;
        self.buf.clear();
        if let Some(stream) = &mut self.stream {
            let (line, buf, last, glitches) =
                (&mut self.line, &mut self.buf, &mut self.last_packet, &mut self.glitches);
            let asleep = &mut self.asleep;
            opened = stream.opened();
            self.opened |= opened;
            let result = stream.drain(|p| {
                *glitches += u32::from(p.discontinuity);
                *last = time;
                let start = p.time.unwrap_or_else(|| line.end());
                *asleep |= start - near.unwrap_or_else(|| line.end()) > limit;
                if !*asleep {
                    line.push(start, p.pcm, buf);
                }
            });
            if let Err(e) = result {
                self.stream = None;
                self.fail(time, &e);
            }
        }
        if opened {
            self.down_total += self.down.take().map_or(0, |since| time - since);
            let took = (time - self.asked) / MS;
            journal::info("capture.opened", json!({ "track": self.name, "device": self.device(), "took_ms": took }));
        }
        if self.line.stats().jumps > before.jumps {
            journal::warn(
                "capture.gap",
                json!({ "track": self.name, "at_ms": samples_ms(started), "filled_ms": samples_ms(self.line.stats().filled - before.filled),
                    "dropped_ms": samples_ms(self.line.stats().dropped - before.dropped) }),
            );
        } else if started == 0 && self.line.stats().filled > GAP {
            journal::debug(
                "capture.late",
                json!({ "track": self.name, "filled_ms": samples_ms(self.line.stats().filled) }),
            );
        }
        if self.glitches > glitches_before {
            journal::debug(
                "capture.glitch",
                json!({ "track": self.name, "at_ms": samples_ms(started), "count": self.glitches }),
            );
        }
        let silent = time - self.last_packet > STALL;
        if silent != self.silent {
            self.silent = silent;
            journal::debug(
                "capture.packets",
                json!({ "track": self.name, "coming": !silent, "at_ms": samples_ms(started) }),
            );
        }
        self.asleep |= silent && time - MARGIN - near.unwrap_or_else(|| self.line.end()) > limit;
        if silent && !self.asleep {
            self.line.fill_to(time - MARGIN, &mut self.buf);
        }
        &self.buf
    }

    fn fail(&mut self, time: i64, error: &reco_win::Error) {
        self.failures += 1;
        self.down.get_or_insert(time);
        self.retry_at = time + 1_000 * MS;
        journal::warn(
            "capture.failed",
            json!({ "track": self.name, "device": self.device(), "code": format!("{:#010x}", error.code().0), "text": error.message(),
                "count": self.failures }),
        );
        if self.failures <= 3 {
            crate::say(format!("Захват {:?}: {error}, повторю через секунду", self.source));
        }
    }

    /// Останавливает захват и доводит его тишиной до `end`.
    fn finish(&mut self, end: i64) -> &[i16] {
        self.stream = None;
        self.down_total += self.down.take().map_or(0, |since| now() - since);
        self.buf.clear();
        self.line.fill_to(end, &mut self.buf);
        &self.buf
    }

    fn counts(&self) -> Counts {
        Counts {
            stats: self.line.stats().clone(),
            glitches: self.glitches,
            failures: self.failures,
            down: self.down_total,
        }
    }

    fn details(&self) -> Value {
        let (stats, old) = (self.line.stats(), &self.before);
        json!({
            "filled_ms": samples_ms(stats.filled - old.stats.filled),
            "dropped_ms": samples_ms(stats.dropped - old.stats.dropped),
            "jumps": stats.jumps - old.stats.jumps,
            "drift_samples": stats.drift - old.stats.drift,
            "glitches": self.glitches - old.glitches,
            "failures": self.failures - old.failures,
            "down_ms": (self.down_total - old.down) / MS,
        })
    }
}

/// Отдаёт звук для живого текста. Ничего не ждёт: запись важнее.
#[derive(Default)]
struct Tap {
    paused: bool,
    /// Когда программа последний раз звучала.
    sounded: i64,
}

impl Tap {
    /// Дорожка собеседников на диск идёт с отставанием в две секунды, поэтому звук берём прямо из захвата.
    fn give(
        &mut self,
        shared: &Shared,
        mic: &[i16],
        (call, choice, peak): (&Capture, Choice, f32),
        pauses: &Pauses,
        paused: bool,
    ) {
        let mut place = shared.feed.lock().expect("живой текст");
        let Some(feed) = &*place else { return };
        let mut alive = true;
        if paused {
            if !std::mem::replace(&mut self.paused, true) {
                alive = feed.send(Packet::Break);
            }
        } else {
            self.paused = false;
            let mut theirs = call.buf.clone();
            let end = call.line.index(call.line.end()).max(0) as u64;
            pauses.mute(end.saturating_sub(theirs.len() as u64), &mut theirs);
            let time = now();
            if peak >= AUDIBLE_PEAK {
                self.sounded = time;
            }
            // на устройстве слышны и чужие программы: берём его, только пока звучит сама программа
            if choice == Choice::Output && time - self.sounded > STALL {
                theirs.fill(0);
            }
            // после обрыва устройства сюда приходит вся его тишина сразу, хватит и последних секунд
            let last = |pcm: &[i16]| pcm[pcm.len().saturating_sub(5 * RATE as usize)..].to_vec();
            for (track, pcm) in [(0, last(mic)), (1, last(&theirs))] {
                for part in pcm.chunks(RATE as usize) {
                    alive &= feed.send(Packet::Sound(track, part.to_vec()));
                }
            }
        }
        if !alive {
            *place = None;
        }
    }
}

/// Как часто пишем в журнал уровни и расход.
const LEVELS_S: u32 = 10;

/// Уровень в децибелах с десятыми; `None` — тишина.
fn db(peak: f32) -> Option<f64> {
    (peak > 0.0).then(|| (f64::from(peak).log10() * 200.0).round() / 10.0)
}

fn samples_ms(n: u64) -> u64 {
    n * 1000 / u64::from(RATE)
}

struct Track {
    /// Сколько отсчётов прошло с начала захвата.
    written: u64,
    /// С какого из них начинается этот файл.
    from: u64,
    file: TrackWriter,
    meter: Meter,
}

impl Track {
    fn create(path: &Path, serial: u32, bitrate: i32) -> std::io::Result<Self> {
        Ok(Self { written: 0, from: 0, file: TrackWriter::create(path, serial, bitrate)?, meter: Meter::default() })
    }

    fn write(&mut self, pcm: &mut [i16], pauses: &Pauses) -> std::io::Result<()> {
        pauses.mute(self.written, pcm);
        self.written += pcm.len() as u64;
        self.meter.push(pcm);
        self.file.write(pcm)
    }

    fn close(self) -> std::io::Result<Closed> {
        Ok(Closed { ms: samples_ms(self.file.finish()?), meter: self.meter })
    }

    /// Новый файл, который начнётся с отсчёта `start` от начала захвата.
    fn fork(&mut self, path: &Path, start: u64) -> std::io::Result<Fork> {
        self.file.fork(path, start.saturating_sub(self.from))
    }

    /// Дальше пишет в новый файл, прежний кончается на отсчёте `end`. Измерения прежнего захватывают
    /// и несколько секунд после стыка: для вывода «дорожка пуста» это не важно.
    fn switch(&mut self, fork: Fork, (end, start): (u64, u64)) -> Closed {
        let length = end.saturating_sub(self.from);
        if let Err(e) = self.file.switch(fork, length) {
            // звук цел, прежний файл просто длиннее
            journal::error("call.cut_failed", json!({ "text": e.to_string() }));
        }
        self.from = start;
        Closed { ms: samples_ms(length), meter: std::mem::take(&mut self.meter) }
    }
}

/// Законченная дорожка.
struct Closed {
    ms: u64,
    meter: Meter,
}

impl Closed {
    fn details(&self) -> Value {
        json!({
            "duration_ms": self.ms,
            "peak_db": (!self.meter.is_dead()).then(|| (self.meter.peak_db() * 10.0).round() / 10.0),
            "sounding_share": self.meter.sounding_share(),
        })
    }
}

/// Самое долгое ожидание диска и ответа Windows о громкости. Звук при этом копится в памяти.
#[derive(Default)]
struct Slow {
    disk: i64,
    windows: i64,
}

impl Slow {
    fn disk(&mut self, since: &mut i64) {
        let took = lap(since);
        report_slow("disk", took);
        self.disk = self.disk.max(took);
    }

    fn windows(&mut self, since: &mut i64) {
        let took = lap(since);
        report_slow("windows", took);
        self.windows = self.windows.max(took);
    }
}

fn report_slow(what: &str, took: i64) {
    if took > SLOW {
        journal::warn("recorder.slow", json!({ "what": what, "ms": took / MS }));
    }
}

/// Сколько прошло с `since`; отсчёт начинается заново.
fn lap(since: &mut i64) -> i64 {
    let time = now();
    time - std::mem::replace(since, time)
}

/// Кто звучал по данным Windows.
#[derive(Default)]
struct Heard {
    app_s: u32,
    others_s: BTreeMap<String, u32>,
    /// Самый громкий звук программы с прошлой строки уровней в журнале.
    recent: f32,
    /// Устройства, на которых программа звучала.
    places: Vec<Place>,
    /// Самый громкий посторонний за текущую секунду.
    other: (f32, String),
    /// За прошлую секунду программа звучала сама, а не повторяла чужой звук.
    spoke: bool,
}

/// Устройство за текущую секунду.
struct Place {
    endpoint: String,
    /// Программа в этот миг и громче всего.
    now: f32,
    app: f32,
    /// Все остальные вместе: в этот миг и громче всего.
    others_now: f32,
    others: f32,
    /// Громче всего за прошлую секунду: эхо приходит чуть позже самого звука.
    others_before: f32,
    /// Самый громкий из остальных за эту секунду и за прошлую.
    loudest: f32,
    loudest_before: f32,
    /// Об эхе на этом устройстве журнал уже знает.
    echoed: bool,
}

impl Heard {
    /// Возвращает громкость программы. Пишем с устройства `here`; то, что похоже на эхо чужого
    /// звука на другом устройстве, не в счёт.
    fn sample(&mut self, outputs: &OutputMeter, here: &str) -> f32 {
        for p in &mut self.places {
            (p.now, p.others_now) = (0.0, 0.0);
        }
        let mut loudest = 0.0f32;
        for (peak, endpoint) in outputs.all_own() {
            match self.places.iter_mut().find(|p| p.endpoint == endpoint) {
                Some(p) => p.now = p.now.max(peak),
                None if peak >= AUDIBLE_PEAK => self.places.push(Place {
                    endpoint: endpoint.to_owned(),
                    now: peak,
                    app: 0.0,
                    others_now: 0.0,
                    others: 0.0,
                    others_before: 0.0,
                    loudest: 0.0,
                    loudest_before: 0.0,
                    echoed: false,
                }),
                None => loudest = loudest.max(peak),
            }
        }
        for (peak, exe, endpoint) in outputs.others() {
            if peak > self.other.0 {
                self.other = (peak, exe.to_owned());
            }
            if let Some(p) = self.places.iter_mut().find(|p| p.endpoint == endpoint) {
                p.others_now += peak;
                p.loudest = p.loudest.max(peak);
            }
        }
        for p in &mut self.places {
            (p.app, p.others) = (p.app.max(p.now), p.others.max(p.others_now));
            if p.endpoint == here || follow::sure(p.now, p.others.max(p.others_before)) {
                loudest = loudest.max(p.now);
            }
        }
        self.recent = self.recent.max(loudest);
        loudest
    }

    /// Закрывает секунду и возвращает устройства, на которых звучала программа, громкое первым.
    fn second(&mut self, here: &str) -> Vec<follow::Sound> {
        let other = std::mem::take(&mut self.other);
        self.places.sort_by(|a, b| b.app.total_cmp(&a.app));
        let mut sounded = Vec::new();
        self.spoke = false;
        for p in &mut self.places {
            let (app, now) = (std::mem::take(&mut p.app), std::mem::take(&mut p.others));
            let others = now.max(std::mem::replace(&mut p.others_before, now));
            let one = std::mem::take(&mut p.loudest);
            let loudest = one.max(std::mem::replace(&mut p.loudest_before, one));
            if app < AUDIBLE_PEAK {
                continue;
            }
            let sure = follow::sure(app, others);
            self.spoke |= !follow::listens(app, others, loudest);
            if !sure && p.endpoint != here && !std::mem::replace(&mut p.echoed, true) {
                journal::info(
                    "call.echo",
                    json!({ "device": device_name(&p.endpoint), "app_db": db(app), "others_db": db(others), "loudest": other.1 }),
                );
            }
            sounded.push(follow::Sound { endpoint: p.endpoint.clone(), sure });
        }
        if other.0 >= AUDIBLE_PEAK {
            *self.others_s.entry(other.1).or_default() += 1;
        }
        self.app_s += u32::from(sounded.iter().any(|s| s.sure || s.endpoint == here));
        sounded
    }

    fn others(&self) -> String {
        self.others_s.iter().map(|(exe, n)| format!("{exe} {n} с")).collect::<Vec<_>>().join(", ")
    }

    fn describe(&self, mic: &Track, call: &Track) -> String {
        let mut text = format!(
            "звук на дорожках: микрофон {} с, звонок {} с; по данным Windows программа звучала {} с",
            mic.meter.sound_s(),
            call.meter.sound_s(),
            self.app_s
        );
        if !self.others_s.is_empty() {
            text += &format!(", другие: {}", self.others());
        }
        text
    }

    /// Почему на дорожке звонка тихо.
    fn blame(&self) -> String {
        if self.app_s > 0 {
            format!("программа при этом звучала {} с, захват не сработал", self.app_s)
        } else if self.others_s.is_empty() {
            "программа по данным Windows тоже молчала".into()
        } else {
            format!("программа по данным Windows молчала, звучали другие: {}", self.others())
        }
    }
}

/// Одна встреча в записи. При делении захват продолжается, а встреча начинается новая.
struct Part {
    folder: Folder,
    /// Когда началась, часы системы.
    origin: i64,
    heard: Heard,
    events: Vec<(i64, &'static str)>,
    warnings: Vec<String>,
    slow: Slow,
}

impl Part {
    fn new(folder: Folder, origin: i64) -> Self {
        let (heard, slow) = (Heard::default(), Slow::default());
        Self { folder, origin, heard, events: Vec::new(), warnings: Vec::new(), slow }
    }

    fn event(&mut self, name: &'static str) {
        self.events.push((now(), name));
    }
}

/// Чем был занят захват, пока шла встреча.
struct Taken<'a> {
    mic: &'a Capture,
    program: &'a Capture,
    output: &'a Capture,
    choice: Choice,
    /// Сколько пропаж в захвате программы закрыто звуком устройства, отсчётов.
    patched: u64,
    /// Пишем звук программы, а не всё подряд.
    own: bool,
    name: &'a str,
}

/// Подводит итог встречи, дорожки которой уже закрыты. `end` — её конец по часам системы.
fn conclude(part: Part, taken: &Taken, shared: &Shared, end: i64, mic: &Closed, call: &Closed) -> Finished {
    let Part { folder, origin, heard, events, mut warnings, slow } = part;
    let line = &taken.mic.line;
    let (pauses, from) = (shared.pauses(line), line.index(origin).max(0) as u64);
    let paused_ms = samples_ms(pauses.total(line.index(end).max(0) as u64) - pauses.total(from));
    let moments = shared.pauses.lock().expect("пауза").clone();
    let pressed = moments.iter().enumerate().map(|(i, &t)| (t, if i % 2 == 0 { "paused" } else { "resumed" }));
    let events: Vec<Value> = events
        .into_iter()
        .chain(pressed)
        .filter(|(t, _)| (origin..=end).contains(t))
        .map(|(t, name)| json!({ "at_ms": (t - origin) / MS, "event": name }))
        .collect();

    let down = taken.mic.down_total - taken.mic.before.down;
    if down > 1_000 * MS {
        warnings.push(format!("микрофон не открывался, твоего голоса нет {} с", down / TICKS_PER_SEC));
    } else if mic.meter.is_dead() {
        warnings.push("микрофон: полная тишина за всю запись".into());
    }
    let call_dead = call.meter.is_dead();
    if call_dead {
        warnings.push(format!("звонок: полная тишина за всю запись; {}", heard.blame()));
    }
    // по имени программы внешние программы ищут встречу в календаре
    let name = taken.name;
    let (source, from) = match taken.choice {
        Choice::App => (format!("app: {name}"), "app"),
        Choice::Output => (format!("app: {name}"), "output"),
        Choice::OutputBlind if !taken.own => ("all".into(), "everything"),
        Choice::OutputBlind => ("all".into(), "output-blind"),
    };
    let u = usage();
    let seconds = json!({ "mic": mic.meter.sound_s(), "call": call.meter.sound_s(), "app": heard.app_s, "others": heard.others_s });
    let details = json!({
        "mic": { "file": mic.details(), "capture": taken.mic.details() },
        "call": { "file": call.details(), "source": from, "app": taken.program.details(), "output": taken.output.details(),
            "patched_ms": samples_ms(taken.patched) },
        "events": events, "warnings": warnings, "heard_seconds": seconds,
        "slowest_ms": { "disk": slow.disk / MS, "windows": slow.windows / MS },
        "process": { "cpu_ms": u.cpu_ms, "in_ram_mb": u.in_ram_mb, "private_mb": u.private_mb },
    });
    let slept = taken.mic.asleep;
    Finished {
        ended: folder.wall_ms(end),
        folder,
        length_ms: mic.ms,
        paused_ms,
        source,
        details,
        warnings,
        call_dead,
        slept,
    }
}

fn run(folder: Folder, target: &Target, shared: &Shared, sound: &Sound, options: Options) -> Res<Finished> {
    let _com = Com::init()?;
    // писать всё, что слышно, просят в настройках; запись вручную иначе и не умеет
    let own = target.app().is_some() && !sound.everything;
    let bitrate = if sound.high { opus_file::HIGH } else { opus_file::NORMAL };
    let (name, root) = (target.name(), target.app().map(|a| a.root));
    let origin = now();
    // собеседники уже говорят: их захват открываем раньше всего остального
    let listen = if options.break_capture { std::process::id() } else { target.id() };
    let mut program = Capture::new("app", Source::App { root: listen }, origin);
    if own {
        program.open();
    }
    let mic_source = |endpoint: String| {
        if let Some(name) = options.mic_from {
            output_named(name).map(|endpoint| Source::Output { endpoint })
        } else if options.mic_from_output {
            default_endpoints().map(|(_, output)| Source::Output { endpoint: output })
        } else {
            Ok(Source::Mic { endpoint })
        }
    };
    let mut endpoint = shared.mic.lock().expect("микрофон").clone();
    let mut mic = Capture::new("mic", mic_source(endpoint.clone())?, origin);
    let mut mic_track = Track::create(&folder.path.join(TRACKS[0]), 1, bitrate)?;

    // подписка раньше снимка: перемена между ними не потеряется
    let mut output_watch = OutputWatch::new().ok();
    let mut outputs = OutputMeter::open(root).ok();
    // запись вручную слушает устройство по умолчанию, созвон — то, куда выводит программа
    let active = outputs.as_ref().filter(|_| root.is_some()).and_then(|o| o.active().next().map(str::to_owned));
    let mut output_endpoint = active.or_else(|| Some(default_endpoints().ok()?.1)).unwrap_or_default();
    let mut output = Capture::new("output", Source::Output { endpoint: output_endpoint.clone() }, origin);
    let mut mix = if own { CallTrack::default() } else { CallTrack::everything() };
    let mut ready = Vec::with_capacity(RATE as usize / 2);
    let mut call_track = Track::create(&folder.path.join(TRACKS[1]), 2, bitrate)?;

    let mut part = Part::new(folder, origin);
    let mut follow = Follow::default();
    let mut tap = Tap::default();
    let per_second = 1000 / options.step_ms;
    let mut steps = 0u32;
    let mut stalled = false;
    // секунды считаем по часам: шаг всегда чуть длиннее заданного
    let (mut second, mut second_ends) = (0u32, origin + TICKS_PER_SEC);
    let asleep = options.asleep_ms as i64 * MS;
    // когда программа звучала сама последний раз и что с тех пор она только слушает
    let (mut spoke, mut listens) = (origin, false);

    loop {
        let stopping = shared.stop.load(Ordering::SeqCst);
        let mut clock = now();
        // О переменах сеансов сообщает Windows; снимок по часам — на случай, если она промолчит.
        let visible = outputs.as_ref().is_some_and(|o| o.active().next().is_some());
        let changed = output_watch.as_mut().is_some_and(OutputWatch::changed);
        if changed || steps > 0 && steps.is_multiple_of(if visible { 5 * per_second } else { per_second }) {
            outputs = OutputMeter::open(root).ok();
            if let (Some(watch), Some(seen)) = (&mut output_watch, &outputs) {
                watch.ignore_others(seen);
            }
        }
        part.slow.windows(&mut clock);
        if second == 6 && options.stall_ms > 0 && !stalled {
            stalled = true;
            std::thread::sleep(std::time::Duration::from_millis(options.stall_ms));
        }
        mic.step(None, asleep);
        let mic_down = mic.down.is_some_and(|since| now() - since > MIC_DOWN);
        shared.mic_down.store(mic_down, Ordering::Relaxed);
        // паузы читаем после звука: всё, что старше нажатия, уже в буфере
        let (pauses, paused) = (shared.pauses(&mic.line), shared.is_paused());
        mic_track.write(&mut mic.buf, &pauses)?;
        raise(&shared.levels[0], &mic.buf);
        part.slow.disk(&mut clock);
        if mic.asleep {
            break;
        }
        if mix.choice() == Choice::App {
            mix.push_app(program.step(Some(mic.line.end()), asleep));
            mix.app_missed(program.line.take_holes());
        }
        mix.push_output(output.step(Some(mic.line.end()), asleep));

        clock = now();
        let (peak, visible) = match &outputs {
            Some(o) => {
                let peak = if paused { o.peak() } else { part.heard.sample(o, &output_endpoint) };
                (peak, o.active().next().is_some())
            }
            None => (0.0, false),
        };
        let time = now();
        let captured = program.buf.iter().any(|s| f32::from(*s).abs() / 32768.0 >= AUDIBLE_PEAK);
        // созвон кончился, вывод закрыт: чужой звук на устройстве ещё не значит, что программу не слышно
        let away = shared.away.load(Ordering::Relaxed);
        if captured || paused || !away || std::mem::take(&mut part.heard.spoke) {
            (spoke, listens) = (time, false);
        }
        if peak >= AUDIBLE_PEAK || captured {
            // вышли из созвона, а программа всё слушает колонки: концом был последний её собственный звук
            let only = time - spoke > options.listens_ms as i64 * MS;
            if only && !std::mem::replace(&mut listens, true) {
                journal::info("call.listens", json!({ "app": name, "at_ms": (spoke - part.origin).max(0) / MS }));
            }
            shared.last_sound.store(if only { spoke } else { time }, Ordering::Relaxed);
        }
        let position = program.line.index(time).max(0) as u64;
        if std::mem::take(&mut program.opened) {
            mix.app_opened(position);
        }
        // при записи вручную выбирать не из чего
        let choice = if own { mix.heard(position, peak, visible || away) } else { None };
        if let Some(choice) = choice {
            program.finish(origin);
            journal::info(
                "call.source",
                json!({ "to": format!("{choice:?}"), "at_ms": position * 1000 / u64::from(RATE), "app_peak_db": db(peak), "app_visible": visible }),
            );
            let device = device_name(&output_endpoint);
            if choice == Choice::Output {
                part.event("output-fallback");
                crate::say(format!("{name}: захват программы её не слышит, беру звук с устройства «{device}»"));
            } else {
                part.event("output-blind");
                shared.blind.store(true, Ordering::Relaxed);
                let text = format!("Windows не показывает вывод программы: пишу всё, что играет «{device}»");
                crate::say(format!("{name}: {text}"));
                part.warnings.push(text);
            }
        }
        let theirs = if mix.choice() == Choice::App { &program } else { &output };
        tap.give(shared, &mic.buf, (theirs, mix.choice(), peak), &pauses, paused);
        part.slow.windows(&mut clock);
        ready.clear();
        mix.commit(position, &mut ready);
        call_track.write(&mut ready, &pauses)?;
        raise(&shared.levels[1], &ready);
        part.slow.disk(&mut clock);

        steps += 1;
        if stopping {
            break;
        }
        let new_second = time >= second_ends;
        if changed || new_second {
            let open: Vec<&str> = outputs.iter().flat_map(|o| o.active()).collect();
            let sounded = new_second.then(|| part.heard.second(&output_endpoint));
            let wanted = if root.is_some() {
                follow.next(&output_endpoint, &open, sounded.as_deref())
            } else {
                default_endpoints().ok().map(|d| d.1).filter(|e| *e != output_endpoint)
            };
            if let Some(wanted) = wanted {
                output_endpoint = wanted;
                part.event("output-switched");
                let noticed = if changed { "event" } else { "clock" };
                journal::info(
                    "call.output",
                    json!({ "app": name, "to": device_name(&output_endpoint), "noticed": noticed }),
                );
                output.switch(Source::Output { endpoint: output_endpoint.clone() });
                output.open();
            }
        }
        if new_second {
            // после задержки пропущенные секунды не навёрстываем: иначе «три секунды подряд» прошли бы за три шага
            let passed = 1 + (time - second_ends) / TICKS_PER_SEC;
            second += passed as u32;
            second_ends += passed * TICKS_PER_SEC;
            if options.fail_at > 0 && second >= options.fail_at {
                return Err("нарочный сбой записи".into());
            }
            if second.is_multiple_of(LEVELS_S) {
                let (u, m, o) = (usage(), mic.line.stats(), output.line.stats());
                journal::debug(
                    "call.levels",
                    json!({
                        "app": name, "second": second, "paused": paused,
                        "mic_db": db(mic_track.meter.take_recent()), "call_db": db(call_track.meter.take_recent()),
                        "app_db": db(std::mem::take(&mut part.heard.recent)), "app_visible": visible, "source": format!("{:?}", mix.choice()),
                        "mic_filled_ms": samples_ms(m.filled), "output_filled_ms": samples_ms(o.filled), "others_s": part.heard.others_s,
                        "disk_ms": part.slow.disk / MS, "windows_ms": part.slow.windows / MS,
                        "cpu_ms": u.cpu_ms, "in_ram_mb": u.in_ram_mb, "private_mb": u.private_mb,
                    }),
                );
            }
            if second == 15 || second.is_multiple_of(60) {
                crate::say(format!("{name}: {}", part.heard.describe(&mic_track, &call_track)));
            }
        }
        // обе дорожки должны дойти до стыка
        let ready_to = mic_track.written.min(call_track.written);
        let ask = shared.split.lock().expect("деление").take_if(|s| mic.line.index(s.start) as u64 <= ready_to);
        if let Some(Split { out, end, start, reply }) = ask {
            let at = [end, start].map(|t| mic.line.index(t.max(part.origin)).max(0) as u64);
            let next = Folder::create(&out, target.exe(), wall_ms(start)).map_err(|e| e.to_string()).and_then(|next| {
                let forks = mic_track.fork(&next.path.join(TRACKS[0]), at[1]).and_then(|a| {
                    let b = call_track.fork(&next.path.join(TRACKS[1]), at[1])?;
                    Ok((a, b))
                });
                match forks {
                    Ok(forks) => Ok((next, forks)),
                    Err(e) => {
                        let _ = next.discard();
                        Err(e.to_string())
                    }
                }
            });
            let answer = next.map(|(next, forks)| {
                let path = next.path.clone();
                let mut next = Part::new(next, start);
                next.events = part.events.iter().filter(|(t, _)| *t >= start).copied().collect();
                next.warnings = part.warnings.clone();
                let tracks = (mic_track.switch(forks.0, (at[0], at[1])), call_track.switch(forks.1, (at[0], at[1])));
                let before = std::mem::replace(&mut part, next);
                let (choice, patched) = (mix.choice(), mix.take_patched());
                let taken = Taken { mic: &mic, program: &program, output: &output, choice, patched, own, name: &name };
                let done = conclude(before, &taken, shared, end, &tracks.0, &tracks.1);
                for capture in [&mut mic, &mut program, &mut output] {
                    capture.before = capture.counts();
                }
                second = ((time - start) / TICKS_PER_SEC) as u32;
                (done, path)
            });
            let _ = reply.send(answer);
        }
        let wanted = shared.mic.lock().expect("микрофон").clone();
        if wanted != endpoint {
            endpoint = wanted;
            part.event("mic-switched");
            mic.switch(mic_source(endpoint.clone())?);
        }
        let rest = now();
        shared.wake.wait(Some(options.step_ms));
        // почти всегда сон застаёт запись здесь. Звук после него не трогаем: он уже не этой встречи
        if now() - rest > asleep {
            mic.asleep = true;
            break;
        }
    }

    *shared.feed.lock().expect("живой текст") = None;
    if mic.asleep {
        let (at, gap) = ((mic.line.end() - part.origin) / MS, (now() - mic.line.end()) / MS);
        journal::warn("call.slept", json!({ "app": name, "at_ms": at, "gap_ms": gap }));
        crate::say(format!("{name}: компьютер спал {} с, встреча закончена на этом месте", gap / 1000));
    }
    let used = if mix.choice() == Choice::App { &mut program } else { &mut output };
    let mut end = mic.line.end().max(used.line.end());
    if mic.asleep {
        // в дорожку собеседников мог попасть звук уже после сна
        end = end.min(mic.line.end() + TICKS_PER_SEC);
    }
    if mix.choice() == Choice::App {
        mix.push_app(program.finish(end));
        mix.app_missed(program.line.take_holes());
    }
    mix.push_output(output.finish(end));
    ready.clear();
    mix.finish(&mut ready);
    let pauses = shared.pauses(&mic.line);
    call_track.write(&mut ready, &pauses)?;
    mic.finish(end);
    mic_track.write(&mut mic.buf, &pauses)?;
    let tracks = (mic_track.close()?, call_track.close()?);
    let (choice, patched) = (mix.choice(), mix.take_patched());
    let taken = Taken { mic: &mic, program: &program, output: &output, choice, patched, own, name: &name };
    let over = if mic.asleep { end } else { now() };
    Ok(conclude(part, &taken, shared, over, &tracks.0, &tracks.1))
}

/// Три секунды слушает микрофон и показывает только уровень.
pub fn check_mic(endpoint: &str) -> Res<()> {
    println!("Микрофон: {}", device_name(endpoint));
    let mut stream = Stream::open(&Source::Mic { endpoint: endpoint.to_owned() })?;
    let (origin, mut line, mut meter, mut buf) = (now(), Timeline::new(now()), Meter::default(), Vec::new());
    let (mut packets, mut untimed, mut latest) = (0, 0, 0);
    while now() - origin < 3 * TICKS_PER_SEC {
        std::thread::sleep(std::time::Duration::from_millis(STEP_MS.into()));
        buf.clear();
        stream.drain(|p| {
            packets += 1;
            untimed += u32::from(p.time.is_none());
            line.push(p.time.unwrap_or_else(|| line.end()), p.pcm, &mut buf);
        })?;
        latest = (now() - line.end()) / MS;
        meter.push(&buf);
    }
    println!(
        "пакетов {packets}, без отметки времени {untimed}, пик {:.1} дБ, со звуком {:.0} %, отставание {latest} мс, {:?}",
        meter.peak_db(),
        meter.sounding_share() * 100.0,
        line.stats()
    );
    Ok(())
}
