//! Отпечатки голосов встречи: по ним человек узнаётся в других встречах.
//!
//! Чья реплика, уже записано в расшифровке. Здесь по каждому голосу набирается звук, в котором
//! говорит только он, паузы вырезаются, а отпечатки кусков усредняются. Сами отпечатки уходят Reco
//! и ложатся в служебный файл встречи. В журнал они не попадают.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;
use std::time::Instant;

use reco_core::journal::{self, Value, json};
use reco_core::library::read_json;
use reco_core::opus_file::TrackReader;
use reco_core::people::{LEAST_S, SIZE, pack};
use reco_core::talk::{self, Segment};
use reco_core::{RATE, models};
use reco_win::system::usage;
use transcribe_cpp::{LangIdSession, LangIdSessionOptions};

use crate::transcribe::{engine, load};
use crate::{Fault, Progress, Res};

/// Столько речи каждого голоса берём: дальше отпечаток почти не меняется, мс.
const ENOUGH: u64 = 60_000;
/// Реплика короче — чаще всего «да» и «угу» поверх чужой речи, мс.
const SHORT: u64 = 700;
/// Отпечаток снимается с кусков такой длины, отсчёты.
const PIECE: usize = 10 * RATE as usize;
/// По столько отсчётов меряем громкость.
const FRAME: usize = RATE as usize * 30 / 1000;

pub struct Job {
    pub folder: PathBuf,
    pub models: PathBuf,
    pub threads: i32,
}

/// Где на дорожке звонка говорит только этот голос: самые длинные места, по порядку времени.
#[allow(clippy::single_range_in_vec_init)] // нужен список отрезков, а не их содержимое
fn alone(segments: &[Segment], voice: u32) -> Vec<Range<u64>> {
    let theirs = || segments.iter().filter(|s| !s.me);
    let mut out: Vec<Range<u64>> = Vec::new();
    for s in theirs().filter(|s| s.voice == Some(voice)) {
        let mut free = vec![s.start..s.end];
        for o in theirs().filter(|o| o.voice != Some(voice) && o.start < s.end && s.start < o.end) {
            free = free.into_iter().flat_map(|r| [r.start..r.end.min(o.start), r.start.max(o.end)..r.end]).collect();
            free.retain(|r| r.start < r.end);
        }
        out.extend(free.into_iter().filter(|r| r.end - r.start >= SHORT));
    }
    out.sort_by_key(|r| std::cmp::Reverse(r.end - r.start));
    let mut left = ENOUGH;
    out.retain_mut(|r| {
        r.end = r.end.min(r.start + left);
        left -= r.end - r.start;
        r.start < r.end
    });
    out.sort_by_key(|r| r.start);
    out
}

/// Вырезает паузы: тишина делает разные голоса похожими.
fn speech(sound: &[f32]) -> Vec<f32> {
    let power = |f: &[f32]| f.iter().map(|x| x * x).sum::<f32>() / FRAME as f32;
    let levels: Vec<f32> = sound.as_chunks::<FRAME>().0.iter().map(|f| power(f)).collect();
    let mut sorted = levels.clone();
    sorted.sort_by(f32::total_cmp);
    // тише громкой речи на 30 дБ, но не тише −52 дБ
    let gate = sorted.get(sorted.len() * 95 / 100).map_or(0.0, |loud| (loud * 1e-3).max(6.3e-6));
    let loud =
        |i: usize| levels[i.saturating_sub(4)..(i + 5).min(levels.len())].iter().filter(|l| **l > gate).count() > 2;
    let frames = sound.as_chunks::<FRAME>().0.iter().enumerate();
    frames.filter(|(i, _)| loud(*i)).flat_map(|(_, f)| f.iter().copied()).collect()
}

/// Средний отпечаток речи.
fn print(session: &mut LangIdSession, speech: &[f32]) -> Res<Vec<f32>> {
    let mut sum = vec![0f32; SIZE];
    let size = speech.len().div_ceil(speech.len().div_ceil(PIECE));
    for piece in speech.chunks(size) {
        let mut one = vec![0f32; SIZE];
        for c in session.run(piece, &Default::default()).map_err(engine)?.candidates {
            *one.get_mut(c.index as usize).ok_or_else(|| Fault::fatal("model", "модель голосов не та"))? = c.logit;
        }
        let long = one.iter().map(|x| x * x).sum::<f32>().sqrt().max(f32::MIN_POSITIVE);
        sum.iter_mut().zip(&one).for_each(|(s, x)| *s += x / long);
    }
    Ok(sum)
}

pub fn run(job: &Job, progress: &mut Progress) -> Res<Value> {
    let started = Instant::now();
    progress.stage("prints");
    let segments = read_json(&job.folder.join("transcript.json"))
        .and_then(|t| talk::read(&t))
        .ok_or_else(|| Fault::fatal("no-text", "расшифровка не читается"))?;
    let voices: std::collections::BTreeSet<u32> = segments.iter().filter(|s| !s.me).filter_map(|s| s.voice).collect();
    let mut places: Vec<(Range<u64>, u32)> =
        voices.iter().flat_map(|&v| alone(&segments, v).into_iter().map(move |r| (r, v))).collect();
    // дорожка читается только вперёд
    places.sort_by_key(|(r, _)| r.start);
    let mut sounds: BTreeMap<u32, Vec<f32>> = voices.iter().map(|v| (*v, Vec::new())).collect();
    let mut bad = 0;
    if !places.is_empty() {
        let mut track = TrackReader::open(&job.folder.join("call.opus"))?;
        for (n, (r, voice)) in places.iter().enumerate() {
            let at = |ms: u64| ms * u64::from(RATE) / 1000;
            track.read(at(r.start)..at(r.end), sounds.entry(*voice).or_default());
            progress.at(0.5 * n as f64 / places.len() as f64);
        }
        bad = track.bad;
    }
    let read_ms = started.elapsed().as_millis() as u64;

    let mut model = None;
    let (mut out, mut heard) = (serde_json::Map::new(), serde_json::Map::new());
    for (n, (voice, sound)) in std::mem::take(&mut sounds).into_iter().enumerate() {
        let speech = speech(&sound);
        drop(sound);
        let seconds = speech.len() as f64 / f64::from(RATE);
        let short = json!({ "seconds": (seconds * 10.0).round() / 10.0 });
        heard.insert(voice.to_string(), short["seconds"].clone());
        let value = if seconds < LEAST_S {
            short
        } else {
            if model.is_none() {
                model = Some(load(&models::PEOPLE, &job.models)?);
            }
            let options = LangIdSessionOptions { n_threads: job.threads };
            let mut session = model.as_ref().expect("загружена выше").langid_session_with(&options).map_err(engine)?;
            pack(&print(&mut session, &speech)?, seconds).unwrap_or(short)
        };
        out.insert(voice.to_string(), value);
        progress.at(0.5 + 0.5 * (n + 1) as f64 / voices.len() as f64);
    }
    let u = usage();
    let taken = out.values().filter(|v| v["v"].is_string()).count();
    let folder = job.folder.file_name().unwrap_or_default().to_string_lossy();
    journal::info(
        "voices.printed",
        json!({ "folder": folder, "voices": voices.len(), "prints": taken, "speech_s": heard, "pieces": places.len(),
            "bad_frames": bad, "read_ms": read_ms, "ms": started.elapsed().as_millis() as u64, "cpu_ms": u.cpu_ms,
            "peak_mb": u.peak_mb, "threads": job.threads }),
    );
    Ok(json!({ "voices": out }))
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    fn say(start: u64, end: u64, voice: u32) -> Segment {
        Segment { start, end, text: "а".into(), me: false, voice: Some(voice) }
    }

    #[test]
    fn берётся_речь_без_чужих_голосов() {
        let all = [say(0, 5_000, 1), say(4_000, 6_000, 2), say(7_000, 7_500, 1), say(8_000, 100_000, 1)];
        assert_eq!(alone(&all, 1), [8_000..68_000]);
        assert_eq!(alone(&all[..3], 1), [0..4_000]);
        assert_eq!(alone(&all, 2), [5_000..6_000]);
        // чужая реплика внутри своей
        assert_eq!(alone(&[say(0, 10_000, 1), say(3_000, 4_000, 2)], 1), [0..3_000, 4_000..10_000]);
        assert!(alone(&all, 3).is_empty());
        // хозяин микрофона на дорожку звонка не попадает
        let me = Segment { me: true, voice: None, ..say(0, 5_000, 1) };
        assert_eq!(alone(&[me, say(0, 5_000, 1)], 1), [0..5_000]);
    }

    #[test]
    fn паузы_вырезаются() {
        let tone = |n: usize, k: f32| (0..n).map(move |i| (i as f32 * 0.3).sin() * k);
        let sound: Vec<f32> =
            tone(FRAME * 100, 0.2).chain(tone(FRAME * 100, 0.0005)).chain(tone(FRAME * 50, 0.1)).collect();
        let frames = speech(&sound).len() / FRAME;
        assert!((150..=160).contains(&frames), "{frames}");
        assert!(speech(&[]).is_empty() && speech(&vec![0.0; FRAME * 40]).is_empty());
    }
}
