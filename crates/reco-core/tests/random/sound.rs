//! Шкала времени, дорожка собеседников, пауза и файлы дорожек.

use std::path::Path;

use reco_core::call::{BLOCK, CallTrack, Choice};
use reco_core::opus_file::{self, Contents, NORMAL, TrackReader, TrackWriter};
use reco_core::pause::Pauses;
use reco_core::timeline::Timeline;
use reco_core::{RATE, TICKS_PER_SEC};

use crate::{Folder, chains};

const TICK: i64 = TICKS_PER_SEC / RATE as i64;

/// Звук, по которому видно место: номер отсчёта по кругу. Нуля в нём нет, ноль — это тишина.
fn mark(i: i64) -> i16 {
    (i.rem_euclid(30_000) + 1) as i16
}

/// Часы устройства спешат или отстают, пакеты теряются, приходят дважды и опаздывают.
/// Каждый отсчёт всё равно стоит на своём месте, а тишина — только там, где звука не было.
#[test]
fn звук_стоит_на_своём_месте() {
    chains(300, |d| {
        let origin = d.of(0, 1 << 50) as i64;
        let ppm = d.of(0, 600) as i64 - 300;
        let size = *d.pick(&[80usize, 160, 441, 1024]);
        let mut line = Timeline::new(origin);
        let (mut out, mut lines) = (Vec::new(), Vec::new());
        // номер отсчёта по часам устройства
        let mut at: i64 = d.of(0, 8_000) as i64;
        for _ in 0..d.of(50, 1_500) {
            match d.of(1, 200) {
                1 => at += d.of(1, 80_000) as i64,             // потеря
                2 => at = (at - d.of(1, 3_000) as i64).max(0), // те же места ещё раз
                3 => {
                    // устройство замолчало, дорожку доводят тишиной
                    at += d.of(1, 40_000) as i64;
                    line.fill_to(origin + at * TICK, &mut out);
                }
                _ => {}
            }
            // место по часам системы
            let place = at + at * ppm / 1_000_000;
            let late = d.of(0, 20) as i64 - 10;
            let pcm: Vec<i16> = (0..size as i64).map(|i| mark(place + i)).collect();
            line.push(origin + place * TICK + late * TICK, &pcm, &mut out);
            at += size as i64;
            lines.extend(line.take_holes());
            assert_eq!(line.written(), out.len() as u64);
        }
        assert_eq!(lines.iter().map(|h| h.end - h.start).sum::<u64>(), line.stats().filled);
        let mut inside = vec![false; out.len()];
        for h in &lines {
            for i in h.clone() {
                assert!(!std::mem::replace(&mut inside[i as usize], true), "дыра {h:?} названа дважды");
            }
        }
        for (i, &s) in out.iter().enumerate() {
            assert_eq!(s == 0, inside[i], "отсчёт {i}: тишина не там, где дыра");
            if s != 0 {
                let away = (i64::from(s) - i64::from(mark(i as i64))).rem_euclid(30_000);
                let away = away.min(30_000 - away);
                // 40 мс — порог, после которого разрыв закрывают, плюс опоздание пакета
                assert!(away <= 640 + 32, "отсчёт {i} сдвинут на {away}, часы {ppm}");
            }
        }
    });
}

/// Из двух захватов получается одна дорожка: ничего не пропало, не повторилось и не сдвинулось.
#[test]
fn дорожка_собеседников_цела() {
    chains(300, |d| {
        let (app, output) = (|i: usize| 2 * (i % 7_000) as i16 + 1_001, |i: usize| 2 * (i % 6_500) as i16 + 1_000);
        let own = d.chance(90);
        let mut track = if own { CallTrack::default() } else { CallTrack::everything() };
        let total = d.of(1, 400) as usize * 1_600 / 3;
        let (mut given, mut out, mut patched) = ([0usize; 2], Vec::new(), 0);
        let mut holes: Vec<std::ops::Range<u64>> = Vec::new();
        // программа не слышна в захвате, хотя Windows показывает её звук
        let deaf = d.chance(25);
        let visible = d.chance(85);
        let mut loud = d.chance(70);
        // сколько отсчётов Windows ещё не отдаст: до секунды
        let mut away = 0;
        let mut now = 0;
        while now < total {
            now = (now + d.of(400, 2_400) as usize).min(total);
            for (n, given) in given.iter_mut().enumerate() {
                // захват отдаёт звук с опозданием, но не позже чем через 0,3 с
                let to = if now == total { total } else { now - (d.of(0, 4_800) as usize).min(now - *given) };
                if to <= *given {
                    continue;
                }
                let mut pcm: Vec<i16> = (*given..to).map(|i| if n == 0 { app(i) } else { output(i) }).collect();
                if n == 0 && deaf {
                    pcm.fill(0);
                } else if n == 0 && (away > 0 || d.chance(3)) {
                    // Windows на миг перестала отдавать звук программы
                    let from = if away > 0 { 0 } else { d.index(pcm.len()) };
                    away = if away > 0 { away } else { d.of(1, 16_000) as usize };
                    let end = (from + away).min(pcm.len());
                    pcm[from..end].fill(0);
                    away -= end - from;
                    let hole = (*given + from) as u64..(*given + end) as u64;
                    holes.push(hole.clone());
                    track.app_missed(std::iter::once(hole).collect());
                }
                if n == 0 {
                    track.push_app(&pcm)
                } else {
                    track.push_output(&pcm)
                }
                *given = to;
            }
            if d.chance(10) {
                loud = !loud;
            }
            if d.chance(1) {
                track.app_opened(now as u64);
            }
            track.heard(now as u64, if loud && visible { 0.2 } else { 0.0 }, visible);
            patched += track.take_patched();
            let before = out.len();
            track.commit(now as u64, &mut out);
            assert!(out.len() - before <= now && out.len() <= now, "отдано больше, чем записано");
        }
        if own && visible && !deaf {
            assert_eq!(track.choice(), Choice::App, "захват программы слышит её, а запись от него ушла");
        }
        track.finish(&mut out);
        patched += track.take_patched();
        assert_eq!(out.len(), total, "длина дорожки");
        let mut from_output = 0;
        for (i, &s) in out.iter().enumerate() {
            let in_hole = holes.iter().any(|h| h.contains(&(i as u64)));
            if s == output(i) && in_hole {
                from_output += 1;
            }
            let edge = i % BLOCK < 160 || i % BLOCK >= BLOCK - 160 || i + 160 >= total;
            let own = s == 0 || s == app(i) || s == output(i);
            assert!(own || edge && s > 0 && s <= app(i).max(output(i)), "отсчёт {i}: {s}");
        }
        assert!(patched <= holes.iter().map(|h| h.end - h.start).sum::<u64>());
        // начало дорожки открывается плавно
        assert!(from_output + 160 >= patched, "закрыто {patched}, на дорожке {from_output}");
    });
}

#[test]
fn пауза_глушит_ровно_своё() {
    chains(500, |d| {
        let mut moments: Vec<u64> = (0..d.of(0, 7)).map(|_| d.of(0, 3_000)).collect();
        moments.sort_unstable();
        let pauses = Pauses::new(&moments);
        let (mut at, mut total) = (0, 0);
        while at < 3_200 {
            let mut pcm = vec![1i16; d.of(1, 700) as usize];
            pauses.mute(at, &mut pcm);
            for (i, &s) in pcm.iter().enumerate() {
                // на паузе, если до этого места нечётное число нажатий
                let paused = moments.iter().filter(|&&m| m <= at + i as u64).count() % 2 == 1;
                assert_eq!(s == 0, paused, "{moments:?}, место {}", at + i as u64);
                total += u64::from(paused);
            }
            at += pcm.len() as u64;
        }
        assert_eq!(pauses.total(at), total, "{moments:?}");
    });
}

fn heard(path: &Path) -> Vec<f32> {
    let (mut out, n) = (Vec::new(), Contents::read(path).unwrap().samples());
    TrackReader::open(path).unwrap().read(0..n, &mut out);
    assert_eq!(out.len() as u64, n, "длина по оглавлению и по звуку");
    out
}

/// Высота меняется, поэтому сдвиг заметен.
fn tone(n: usize) -> Vec<i16> {
    (0..n).map(|i| ((i as f32 * (0.05 + i as f32 * 1e-6)).sin() * 9_000.0) as i16).collect()
}

fn same(a: &[f32], b: &[f32], most: f32, what: &str) {
    // первые 20 мс после места деления кодировщик ещё сходится
    let far = a.iter().zip(b).skip(320).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
    assert!(far <= most, "{what}: расхождение {far}");
}

/// Делим на ходу и готовую, соединяем обратно: в любом месте длины сходятся, а звук прежний.
#[test]
fn дорожка_делится_где_угодно() {
    chains(40, |d| {
        let dir = Folder::make();
        let path = |name: &str| dir.0.join(format!("{name}.opus"));
        let n = d.of(1, 90_000) as usize;
        let sound = tone(n);
        let mut w = TrackWriter::create(&path("whole"), 5, NORMAL).unwrap();
        w.write(&sound).unwrap();
        assert_eq!(w.finish().unwrap(), n as u64);
        let whole = heard(&path("whole"));

        let at = d.of(0, n as u64);
        let [a, b] = opus_file::split(&path("whole"), [&path("one"), &path("two")], at).unwrap();
        assert_eq!([a, b], [at, n as u64 - at], "длина {n}, место {at}");
        same(&heard(&path("one")), &whole, 1e-6, "первая половина");
        let second = path("two").exists().then(|| path("two"));
        assert_eq!(second.is_some(), b > 0);
        if let Some(two) = &second {
            same(&heard(two), &whole[at as usize..], 0.05, "вторая половина");
        }
        let (start, length) = opus_file::join(&path("back"), Some(&path("one")), second.as_deref(), at).unwrap();
        if second.is_some() {
            assert_eq!((start, length), (at, n as u64));
            same(&heard(&path("back")), &whole, 1e-6, "соединённая");
        }

        // то же на ходу: конец первой и начало второй могут не совпадать. Последние 26 мс ещё в кодировщике,
        // но стык всегда старше восьми секунд
        let written = d.of(0, n as u64) as usize;
        let (end, start) = (d.of(0, written.saturating_sub(430) as u64), d.of(0, written as u64));
        let mut w = TrackWriter::create(&path("left"), 6, NORMAL).unwrap();
        for part in sound[..written].chunks(d.of(1, 5_000) as usize) {
            w.write(part).unwrap();
        }
        let fork = w.fork(&path("right"), start).unwrap();
        w.switch(fork, end).unwrap();
        w.write(&sound[written..]).unwrap();
        assert_eq!(w.finish().unwrap(), n as u64 - start);
        let story = format!("длина {n}, записано {written}, конец {end}, начало {start}");
        let (left, right) = (heard(&path("left")), heard(&path("right")));
        assert_eq!((left.len() as u64, right.len() as u64), (end, n as u64 - start), "{story}");
        same(&left, &whole, 1e-6, &story);
        same(&right, &whole[start as usize..], 0.05, &story);
    });
}
