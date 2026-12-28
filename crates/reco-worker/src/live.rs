//! Живой текст: звук двух дорожек приходит по ходу созвона, слова уходят обратно сразу.
//!
//! Звук приходит на стандартный ввод после строки задания: байт дорожки ([`MIC`], [`CALL`] или [`BREAK`]),
//! длина в байтах (u32, младший байт первым) и отсчёты i16. Конец ввода — конец созвона. В ответ идут строки
//! `{"me": …, "age": …, "parts": […]}`: чьи слова, сколько миллисекунд назад они прозвучали и сами части слов.
//!
//! Одна модель считает обе дорожки по очереди. Безопасная обвязка движка пускает на модель один поток
//! за раз, поэтому здесь вызовы C напрямую.

use std::ffi::{CStr, CString, c_char, c_int};
use std::io::Read;
use std::path::Path;
use std::time::Instant;

use reco_core::journal::{self, Value, json};
use reco_core::live::{Ear, Heard, Own, Part, words};
use reco_core::talk::Word;
use reco_core::{RATE, models};
use reco_win::system::usage;
use transcribe_cpp::{VadSession, VadSessionOptions, sys};

use crate::transcribe::{engine, load};
use crate::{Fault, Res, tell};

const MIC: u8 = 0;
const CALL: u8 = 1;
/// Пауза или другая встреча: договорённое закончить, дальше начать заново.
const BREAK: u8 = 2;
/// Больше секунды звука за раз не приходит.
const MOST: usize = 2 * RATE as usize * 2;
/// Поток длиннее начинаем заново в ближайшей тишине: движок хранит все его слова, мс.
const FRESH: u64 = 120_000;
/// Столько слов звонка помним, чтобы узнать их в микрофоне, мс.
const MEMORY: u64 = 30_000;
/// Как часто писать в журнал о ходе, мс звука.
const PACE: u64 = 60_000;

unsafe extern "C" {
    /// Переменные среды, которые видит движок: `std::env::set_var` до них не достаёт.
    fn _putenv_s(name: *const c_char, value: *const c_char) -> c_int;
}

fn check(status: sys::transcribe_status, what: &str) -> Res<()> {
    if status == sys::transcribe_status::TRANSCRIBE_OK {
        return Ok(());
    }
    let text = unsafe { CStr::from_ptr(sys::transcribe_status_string(status.0 as c_int)) };
    Err(Fault::again("engine", format!("движок живого текста, {what}: {}", text.to_string_lossy())))
}

struct Model(*mut sys::transcribe_model);

impl Model {
    fn load(path: &Path) -> Res<Self> {
        // сколько будущего ждёт модель: 320 мс — почти вся точность при задержке меньше полсекунды
        for (name, value) in [(c"TRANSCRIBE_GIGAAM_STREAM_V4", c"1"), (c"TRANSCRIBE_GIGAAM_STREAM_CONTEXT_MS", c"320")]
        {
            unsafe { _putenv_s(name.as_ptr(), value.as_ptr()) };
        }
        let name = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| Fault::fatal("model", "путь модели"))?;
        let mut model = std::ptr::null_mut();
        unsafe {
            let mut params: sys::transcribe_model_load_params = std::mem::zeroed();
            sys::transcribe_model_load_params_init(&mut params);
            params.backend = sys::transcribe_backend_request::TRANSCRIBE_BACKEND_CPU;
            check(sys::transcribe_model_load_file(name.as_ptr(), &params, &mut model), "загрузка модели")?;
        }
        Ok(Self(model))
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        unsafe { sys::transcribe_model_free(self.0) };
    }
}

/// Поток распознавания одной дорожки. Живёт не дольше модели.
struct Stream<'a> {
    session: *mut sys::transcribe_session,
    _model: &'a Model,
    /// Сколько частей слов уже забрали и сколько отсчётов отдали.
    taken: c_int,
    fed: u64,
    began: bool,
}

impl<'a> Stream<'a> {
    fn new(model: &'a Model) -> Res<Self> {
        let mut session = std::ptr::null_mut();
        unsafe {
            let mut params: sys::transcribe_session_params = std::mem::zeroed();
            sys::transcribe_session_params_init(&mut params);
            params.n_threads = 1;
            check(sys::transcribe_session_init(model.0, &params, &mut session), "сеанс")?;
        }
        Ok(Self { session, _model: model, taken: 0, fed: 0, began: false })
    }

    /// Новые части слов, время от начала потока.
    fn feed(&mut self, pcm: &[f32]) -> Res<Vec<Part>> {
        unsafe {
            if !self.began {
                let mut run: sys::transcribe_run_params = std::mem::zeroed();
                let mut stream: sys::transcribe_stream_params = std::mem::zeroed();
                sys::transcribe_run_params_init(&mut run);
                sys::transcribe_stream_params_init(&mut stream);
                check(sys::transcribe_stream_begin(self.session, &run, &stream), "начало потока")?;
                (self.began, self.taken, self.fed) = (true, 0, 0);
            }
            let mut update: sys::transcribe_stream_update = std::mem::zeroed();
            sys::transcribe_stream_update_init(&mut update);
            check(sys::transcribe_stream_feed(self.session, pcm.as_ptr(), pcm.len() as c_int, &mut update), "счёт")?;
        }
        self.fed += pcm.len() as u64;
        self.take()
    }

    /// Договаривает последнее и закрывает поток.
    fn finish(&mut self) -> Res<Vec<Part>> {
        if !std::mem::take(&mut self.began) {
            return Ok(Vec::new());
        }
        unsafe {
            let mut update: sys::transcribe_stream_update = std::mem::zeroed();
            sys::transcribe_stream_update_init(&mut update);
            check(sys::transcribe_stream_finalize(self.session, &mut update), "конец потока")?;
        }
        let last = self.take();
        unsafe { sys::transcribe_stream_reset(self.session) };
        last
    }

    fn take(&mut self) -> Res<Vec<Part>> {
        let mut out = Vec::new();
        unsafe {
            for n in self.taken..sys::transcribe_n_tokens(self.session) {
                let mut token: sys::transcribe_token = std::mem::zeroed();
                sys::transcribe_token_init(&mut token);
                check(sys::transcribe_get_token(self.session, n, &mut token), "слово")?;
                if !token.text.is_null() {
                    let text = CStr::from_ptr(token.text).to_string_lossy().into_owned();
                    out.push((text, token.t0_ms, token.t1_ms));
                }
                self.taken = n + 1;
            }
        }
        Ok(out)
    }
}

impl Drop for Stream<'_> {
    fn drop(&mut self) {
        unsafe { sys::transcribe_session_free(self.session) };
    }
}

struct Track<'a> {
    stream: Stream<'a>,
    vad: VadSession,
    ear: Ear,
    /// Сколько звука пришло и сколько из него посчитано, отсчёты.
    came: u64,
    counted: u64,
    /// Место начала потока на дорожке за вычетом пропущенной тишины, мс.
    shift: i64,
    pcm: Vec<f32>,
}

fn ms(samples: u64) -> u64 {
    samples * 1000 / u64::from(RATE)
}

impl Track<'_> {
    /// Части слов со временем от начала дорожки.
    fn hear(&mut self, pcm: &[u8]) -> Res<Vec<Part>> {
        self.pcm.clear();
        self.pcm.extend(pcm.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0));
        self.came += self.pcm.len() as u64;
        // полная тишина бывает целыми минутами, детектору её слушать незачем
        let speech = if self.pcm.iter().all(|s| *s == 0.0) && !self.ear.is_open() {
            0.0
        } else {
            let heard = self.vad.stream_feed(&self.pcm).map_err(engine)?;
            heard.probs.iter().copied().fold(0.0, f32::max)
        };
        match self.ear.hear(&self.pcm, speech) {
            Heard::Feed(pcm) if pcm.is_empty() => Ok(Vec::new()),
            Heard::Feed(pcm) => self.count(&pcm),
            Heard::Last(pcm) => {
                let mut out = self.count(&pcm)?;
                if ms(self.stream.fed) > FRESH {
                    out.extend(self.finish()?);
                }
                Ok(out)
            }
        }
    }

    fn count(&mut self, pcm: &[f32]) -> Res<Vec<Part>> {
        self.counted += pcm.len() as u64;
        let parts = self.stream.feed(pcm)?;
        // тишина пропускается, поэтому время потока отстаёт от времени дорожки
        self.shift = ms(self.came) as i64 - ms(self.stream.fed) as i64;
        Ok(self.placed(parts))
    }

    fn finish(&mut self) -> Res<Vec<Part>> {
        let parts = self.stream.finish()?;
        Ok(self.placed(parts))
    }

    fn placed(&self, mut parts: Vec<Part>) -> Vec<Part> {
        parts.iter_mut().for_each(|p| (p.1, p.2) = (p.1 + self.shift, p.2 + self.shift));
        parts
    }
}

/// Отдаёт слова Reco. `now` — до какого места дослушан звук, мс.
fn say(me: bool, now: u64, parts: &[Part]) {
    if let Some(first) = parts.first() {
        let list: Vec<_> = parts.iter().map(|(text, at, _)| json!([now as i64 - at, text])).collect();
        tell(&json!({ "me": me, "age": now as i64 - first.1, "parts": list }));
    }
}

fn part_of(share: f64, whole: f64) -> f64 {
    if whole > 0.0 { (share / whole * 1000.0).round() / 1000.0 } else { 0.0 }
}

pub fn run(dir: &Path) -> Res<Value> {
    let started = Instant::now();
    let model = models::LIVE;
    for m in [model, &models::SPEECH] {
        if !m.is_ready(dir) {
            return Err(Fault::fatal("no-models", format!("не скачана модель: {}", m.id)));
        }
    }
    let vad = load(&models::SPEECH, dir)?;
    let engine_model = Model::load(&model.path(dir))?;
    let track = || -> Res<Track> {
        let vad = vad.vad_session_with(&VadSessionOptions { n_threads: 1 }).map_err(engine)?;
        let stream = Stream::new(&engine_model)?;
        Ok(Track { stream, vad, ear: Ear::default(), came: 0, counted: 0, shift: 0, pcm: Vec::new() })
    };
    let mut tracks = [track()?, track()?];
    let load_ms = started.elapsed().as_millis() as u64;
    journal::info("live.loaded", json!({ "model": model.id, "ms": load_ms, "private_mb": usage().private_mb }));
    tell(&json!({ "ready": load_ms }));

    let (mut own, mut call): (Own, Vec<Word>) = Default::default();
    let mut call_parts: Vec<Part> = Vec::new();
    let mut input = std::io::stdin().lock();
    let (mut head, mut body) = ([0u8; 5], Vec::new());
    let (mut worst, mut busy, mut echoes, mut breaks, mut told) = (0u64, 0u64, 0usize, 0u32, 0u64);
    let mut count = [0u64; 2];
    let mut open = true;
    while open {
        let kind = if input.read_exact(&mut head).is_ok() { head[0] } else { BREAK + 1 };
        let length = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
        open = kind <= BREAK;
        if open {
            if length > MOST {
                return Err(Fault::again("sound", format!("кусок звука в {length} байт")));
            }
            body.resize(length, 0);
            open = input.read_exact(&mut body).is_ok();
        }
        let from = Instant::now();
        let all = !open || kind == BREAK;
        let (mine, theirs) = if all {
            breaks += u32::from(open);
            (tracks[0].finish()?, tracks[1].finish()?)
        } else if kind == MIC {
            (tracks[0].hear(&body)?, Vec::new())
        } else {
            (Vec::new(), tracks[usize::from(CALL)].hear(&body)?)
        };
        let now = tracks.iter().map(|t| ms(t.came)).max().unwrap_or(0);
        if !theirs.is_empty() {
            count[1] += theirs.iter().filter(|p| p.0.starts_with('▁')).count() as u64;
            say(false, now, &theirs);
            call_parts.extend(theirs);
            call_parts.retain(|p| p.2 + MEMORY as i64 > now as i64);
            call = words(&call_parts);
        }
        own.push(mine);
        if kind == MIC || all {
            // дальше отстающей дорожки ещё ничего не известно
            let heard = tracks.iter().map(|t| ms(t.came)).min().unwrap_or(0);
            let (parts, echo) = own.take(heard, &call, tracks[1].ear.is_open(), all);
            echoes += echo;
            count[0] += parts.iter().filter(|p| p.0.starts_with('▁')).count() as u64;
            say(true, now, &parts);
        }
        let took = from.elapsed().as_millis() as u64;
        (worst, busy) = (worst.max(took), busy + took);
        if now >= told + PACE {
            told = now;
            let u = usage();
            journal::debug(
                "live.pace",
                json!({ "sound_s": now / 1000, "busy_ms": busy, "worst_ms": worst, "words": count, "echo_words": echoes,
                    "cpu_ms": u.cpu_ms, "private_mb": u.private_mb }),
            );
        }
    }
    let whole = tracks.iter().map(|t| t.came).max().unwrap_or(0) as f64;
    let share = [0, 1].map(|i| part_of(tracks[i].counted as f64, whole));
    let u = usage();
    let result = json!({
        "sound_s": ms(whole as u64) / 1000, "counted": share, "words": count, "echo_words": echoes, "breaks": breaks,
        "busy_ms": busy, "worst_ms": worst, "cpu_ms": u.cpu_ms, "peak_mb": u.peak_mb, "private_mb": u.private_mb,
    });
    journal::info("live.summary", result.clone());
    Ok(result)
}
