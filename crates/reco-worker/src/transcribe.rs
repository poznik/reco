//! Расшифровка: речь на дорожках → голоса → слова → файлы встречи.
//!
//! Звук читается с диска по мере надобности, модели загружаются по очереди: так память
//! не зависит от длины встречи.

use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Instant;

use reco_core::journal::{self, Value, json};
use reco_core::opus_file::TrackReader;
use reco_core::speech::{self, Chunk};
use reco_core::talk::{self, Names, Turn, Word};
use reco_core::{RATE, models};
use reco_win::system::{Local, usage};
use transcribe_cpp::{
    Backend, DiarizeSessionOptions, Model, ModelOptions, RunOptions, SessionOptions, TimestampKind, VadSessionOptions,
};

use crate::{Fault, Progress, Res, save};

/// Столько звука читаем за раз.
const BLOCK: u64 = 30 * RATE as u64;

pub struct Job {
    pub folder: PathBuf,
    pub models: PathBuf,
    pub model: String,
    pub threads: i32,
    pub voices: bool,
    /// Как подписать хозяина микрофона.
    pub me: Option<String>,
}

pub fn load(model: &models::Model, dir: &Path) -> Res<Model> {
    let options = ModelOptions { backend: Backend::Cpu, ..Default::default() };
    Model::load_with(model.path(dir), &options)
        .map_err(|e| Fault::fatal("model", format!("модель {} не загрузилась: {e}", model.name)))
}

pub fn engine(e: transcribe_cpp::Error) -> Fault {
    Fault::again("engine", format!("движок расшифровки: {e}"))
}

/// Что нашлось на дорожке до распознавания.
#[derive(Default)]
struct Heard {
    length: u64,
    phrases: Vec<Range<u64>>,
    turns: Vec<Turn>,
}

/// Находит речь, а на дорожке звонка и голоса.
fn listen(path: &Path, job: &Job, vad: &Model, voices: Option<&Model>, tick: &mut dyn FnMut(f64)) -> Res<Heard> {
    let started = Instant::now();
    let mut track = TrackReader::open(path)?;
    let length = fs::metadata(path)?.len().max(1);
    let mut speech = vad.vad_session_with(&VadSessionOptions { n_threads: 1 }).map_err(engine)?;
    let frame = vad.vad_info().map_err(engine)?.frame_samples as u64;
    let options = DiarizeSessionOptions { n_threads: job.threads };
    let mut diarizer = voices.map(|m| m.diarize_session_with(&options)).transpose().map_err(engine)?;
    let mut stream = diarizer.as_mut().map(|d| d.stream(&Default::default())).transpose().map_err(engine)?;
    let (mut probs, mut at, mut block, mut peak) = (Vec::new(), 0, Vec::new(), 0f32);
    loop {
        block.clear();
        track.read(at..at + BLOCK, &mut block);
        if block.is_empty() {
            break;
        }
        at += block.len() as u64;
        peak = block.iter().fold(peak, |p, x| p.max(x.abs()));
        probs.extend(speech.stream_feed(&block).map_err(engine)?.probs);
        if let Some(s) = &mut stream {
            s.feed(&block).map_err(engine)?;
        }
        // длину дорожки заранее не знаем, место в файле говорит о ней достаточно точно
        tick((track.position() as f64 / length as f64).min(1.0));
    }
    probs.extend(speech.stream_flush().map_err(engine)?.probs);
    let turns = match &mut stream {
        Some(s) => s.flush().map_err(engine)?.segments,
        None => Vec::new(),
    };
    let time = |ms: i64| ms.max(0) as u64;
    let mut turns: Vec<Turn> =
        turns.iter().map(|t| Turn { start: time(t.t0_ms), end: time(t.t1_ms), voice: t.speaker_id }).collect();
    turns.sort_by_key(|t| t.start);
    let phrases = speech::phrases(&probs, frame);
    let mut talked = std::collections::BTreeMap::<String, u64>::new();
    turns.iter().for_each(|t| *talked.entry(t.voice.to_string()).or_default() += (t.end - t.start) / 100);
    journal::info(
        "text.listened",
        json!({ "track": track_name(path), "length_s": at / u64::from(RATE), "speech_s": speech::seconds(&phrases),
            "phrases": phrases.len(), "peak": (peak * 1000.0).round() / 1000.0, "bad_frames": track.bad,
            "voices_ds": talked, "turns": turns.len(), "ms": started.elapsed().as_millis() as u64 }),
    );
    Ok(Heard { length: at, phrases, turns })
}

fn track_name(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// Слова дорожки со временем от начала записи.
fn read_words(path: &Path, chunks: &[Chunk], job: &Job, model: &Model, tick: &mut dyn FnMut(u64)) -> Res<Vec<Word>> {
    let started = Instant::now();
    let mut words: Vec<Word> = Vec::new();
    if chunks.is_empty() {
        return Ok(words);
    }
    let mut track = TrackReader::open(path)?;
    let options = SessionOptions { n_threads: job.threads, ..Default::default() };
    let mut session = model.session_with(&options).map_err(engine)?;
    let run = RunOptions { timestamps: TimestampKind::Token, ..Default::default() };
    let (mut silent, mut slowest) = (0u32, 0u64);
    for chunk in chunks {
        let from = Instant::now();
        let sound = chunk.sound(|range, out| track.read(range, out));
        let said = session.run(&sound, &run).map_err(engine)?;
        let before = words.len();
        for (text, start, end) in talk::words(said.tokens.iter().map(|t| (t.text.as_str(), t.t0_ms, t.t1_ms))) {
            // после сжатой тишины время не должно пойти назад
            let start = chunk.time(start).max(words.last().map_or(0, |w| w.start));
            words.push(Word { start, end: chunk.time(end).max(start + 40), text });
        }
        silent += u32::from(words.len() == before);
        slowest = slowest.max(from.elapsed().as_millis() as u64);
        tick(chunk.len);
    }
    let sound_s = chunks.iter().map(|c| c.len).sum::<u64>() as f64 / f64::from(RATE);
    let took = started.elapsed().as_secs_f64();
    journal::info(
        "text.read",
        json!({ "track": track_name(path), "chunks": chunks.len(), "silent_chunks": silent, "words": words.len(),
            "sound_s": sound_s.round(), "speed": (sound_s / took * 10.0).round() / 10.0, "slowest_ms": slowest,
            "ms": (took * 1000.0) as u64 }),
    );
    Ok(words)
}

pub fn run(job: &Job, progress: &mut Progress) -> Res<Value> {
    let started = Instant::now();
    let lacking = models::missing(&job.models, &job.model, job.voices);
    if !lacking.is_empty() {
        let names: Vec<_> = lacking.iter().map(|m| m.id).collect();
        return Err(Fault::fatal("no-models", format!("не скачаны модели: {}", names.join(", "))));
    }
    let model = models::text(&job.model);
    let [mic, call] = ["mic.opus", "call.opus"].map(|n| Some(job.folder.join(n)).filter(|p| p.is_file()));
    if mic.is_none() && call.is_none() {
        return Err(Fault::fatal("no-sound", "в папке нет ни одной дорожки"));
    }

    // разделение голосов считает весь звук звонка и занимает примерно треть времени
    progress.stage("voices");
    let (mut mine, mut theirs) = (Heard::default(), Heard::default());
    {
        let vad = load(&models::SPEECH, &job.models)?;
        if let Some(path) = &mic {
            mine = listen(path, job, &vad, None, &mut |part| progress.at(part * 0.05))?;
        }
        if let Some(path) = &call {
            let voices = job.voices.then(|| load(&models::VOICES, &job.models)).transpose()?;
            theirs = listen(path, job, &vad, voices.as_ref(), &mut |part| progress.at(0.05 + part * 0.25))?;
        }
    }

    progress.stage("text");
    let chunks = [&mine, &theirs].map(|h| speech::pack(&h.phrases, speech::MAX));
    let all = chunks.iter().flatten().map(|c| c.len).sum::<u64>().max(1) as f64;
    let (mut mic_words, mut call_words) = (Vec::new(), Vec::new());
    if chunks.iter().any(|c| !c.is_empty()) {
        let engine = load(model, &job.models)?;
        let mut done = 0;
        let mut tick = |n: u64| {
            done += n;
            progress.at(0.3 + 0.7 * done as f64 / all);
        };
        if let Some(path) = &mic {
            mic_words = read_words(path, &chunks[0], job, &engine, &mut tick)?;
        }
        if let Some(path) = &call {
            call_words = read_words(path, &chunks[1], job, &engine, &mut tick)?;
        }
    }

    let echo = talk::echo(&mic_words, &call_words);
    let removed = echo.iter().filter(|e| **e).count();
    let mut keep = echo.iter().map(|e| !e);
    mic_words.retain(|_| keep.next().unwrap_or(true));
    let voices = talk::voices(&call_words, &theirs.turns);
    let people = voices.iter().flatten().max().copied().unwrap_or(0);
    let segments = talk::merge(
        talk::segments(&mic_words, &vec![None; mic_words.len()], true),
        talk::segments(&call_words, &voices, false),
    );

    let created = Local::now().iso();
    let folder = job.folder.file_name().unwrap_or_default().to_string_lossy();
    let engine = format!("transcribe.cpp {}", transcribe_cpp::version());
    let me = job.me.as_deref();
    let pretty = |v: &Value| serde_json::to_string_pretty(v).unwrap_or_default();
    // номера голосов при повторе бывают другими, поэтому прежние имена не годятся
    save(&job.folder, "speakers.json", &pretty(&talk::speakers(me)))?;
    let names = Names { me: me.map(str::to_owned), ..Names::default() };
    let text = talk::markdown(&folder, &segments, &names, model.name, &created);
    save(&job.folder, "transcript.md", &text)?;
    // по этому файлу видно, что расшифровка готова, поэтому он последний
    save(&job.folder, "transcript.json", &pretty(&talk::transcript(&segments, &engine, model.id, &created)))?;

    let u = usage();
    let length_s = mine.length.max(theirs.length) / u64::from(RATE);
    let took = started.elapsed();
    let result = json!({
        "folder": folder, "model": model.id, "length_s": length_s, "mic_words": mic_words.len(),
        "call_words": call_words.len(), "echo_words": removed, "voices": people, "segments": segments.len(),
        "ms": took.as_millis() as u64, "cpu_ms": u.cpu_ms, "peak_mb": u.peak_mb, "threads": job.threads,
    });
    journal::info("text.ready", result.clone());
    Ok(result)
}
