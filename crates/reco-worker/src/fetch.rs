//! Скачивание: с докачкой после обрыва и проверкой контрольной суммы.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use reco_core::files;
use reco_core::journal::{self, Value, json};
use reco_core::models::{self, Model};
use reco_win::system::free_mb;
use sha2::{Digest, Sha256};

use crate::{Fault, Progress, Res, convert, net};

/// Столько места должно остаться после скачивания.
const RESERVE_MB: u64 = 1_000;

fn find(id: &str) -> Option<&'static Model> {
    models::all().find(|m| m.id == id)
}

pub fn run(dir: &Path, ids: &[&str], progress: &mut Progress) -> Res<Value> {
    let wanted: Vec<&Model> = ids.iter().filter_map(|id| find(id)).filter(|m| !m.is_ready(dir)).collect();
    fs::create_dir_all(dir)?;
    let total: u64 = wanted.iter().map(|m| m.load()).sum();
    let made: u64 = wanted.iter().filter(|m| m.is_raw()).map(|m| m.bytes).sum();
    let place = (total + made) / 1_000_000 + RESERVE_MB;
    if free_mb(dir).is_some_and(|mb| mb < place) {
        return Err(Fault::fatal("space", format!("на диске мало места: нужно {place} МБ")));
    }
    let agent = net::agent(Duration::from_secs(60));
    let mut before = 0;
    for model in &wanted {
        fetch(&agent, model, dir, &mut |n| progress.at((before + n) as f64 / total as f64))?;
        before += model.load();
    }
    Ok(json!({ "ids": wanted.iter().map(|m| m.id).collect::<Vec<_>>(), "bytes": total }))
}

fn fetch(agent: &ureq::Agent, model: &Model, dir: &Path, tick: &mut dyn FnMut(u64)) -> Res<()> {
    let started = Instant::now();
    let to = model.loaded(dir);
    let size = model.load();
    let file = Wanted { name: model.name, bytes: size, sha256: model.sha256, to: &to, hurry: false };
    let mut open = |from: u64| {
        let answer =
            agent.get(model.url()).header("range", format!("bytes={from}-")).call().map_err(|e| net::offline(&e))?;
        Answer::of(answer, model.name, size)
    };
    // веса могли скачаться в прошлый раз, а перевод прерваться
    let resumed = if model.is_raw() && sum_of(&to).is_ok_and(|s| s == model.sha256) {
        size
    } else {
        pull(&file, &mut open, tick)?
    };
    let loaded_ms = started.elapsed().as_millis() as u64;
    if model.is_raw() {
        make(model, &to, dir)?;
    }
    journal::info(
        "model.ready",
        json!({ "id": model.id, "bytes": size, "resumed_from": resumed, "ms": loaded_ms,
            "made_ms": model.is_raw().then(|| started.elapsed().as_millis() as u64 - loaded_ms) }),
    );
    Ok(())
}

/// Собирает модель из скачанных весов. Сами веса больше не нужны.
fn make(model: &Model, from: &Path, dir: &Path) -> Res<()> {
    let to = model.path(dir);
    let part = to.with_extension("part");
    convert::run(from, &part)?;
    let bytes = part.metadata()?.len();
    if bytes != model.bytes {
        fs::remove_file(&part)?;
        return Err(Fault::fatal("model", format!("{}: собралось {bytes} байт вместо {}", model.name, model.bytes)));
    }
    files::replace(&part, &to)?;
    files::remove(from)?;
    Ok(())
}

/// Что скачать и каким оно должно быть.
pub struct Wanted<'a> {
    pub name: &'a str,
    pub bytes: u64,
    pub sha256: &'a str,
    pub to: &'a Path,
    /// Менять медленное соединение: у GitHub оно таким и остаётся до конца, а соседнее бывает в сотни раз быстрее.
    pub hurry: bool,
}

/// Начало ответа сервера.
pub struct Answer {
    /// Сервер продолжает с просимого байта, а не отдаёт всё сначала.
    pub resumed: bool,
    pub body: Box<dyn Read>,
}

impl Answer {
    pub fn of(answer: ureq::http::Response<ureq::Body>, name: &str, bytes: u64) -> Res<Self> {
        let status = answer.status().as_u16();
        if status != 200 && status != 206 {
            return Err(Fault::again("service", format!("{name}: сервер ответил {status}")));
        }
        let body = answer.into_body().into_with_config().limit(bytes + 1).reader();
        Ok(Self { resumed: status == 206, body: Box::new(body) })
    }
}

/// Скорость, ниже которой соединение стоит сменить: байт в секунду.
const SLOW: u64 = 1_000_000;
const WINDOW: Duration = Duration::from_secs(5);
const SWITCHES: u32 = 20;

/// Скачивает файл через `.part` рядом с ним. Возвращает, с какого байта продолжил прошлую попытку.
pub fn pull(file: &Wanted, open: &mut dyn FnMut(u64) -> Res<Answer>, tick: &mut dyn FnMut(u64)) -> Res<u64> {
    let part = file.to.with_extension("part");
    let mut sum = Sha256::new();
    let mut have = 0;
    if let Ok(mut old) = File::open(&part) {
        have = std::io::copy(&mut old, &mut Hash(&mut sum))?;
    }
    if have > file.bytes {
        have = 0;
    }
    let resumed = have;
    let mut switched = 0;
    let mut buffer = vec![0u8; 256 * 1024];
    'connection: while have < file.bytes {
        let mut answer = open(have)?;
        let mut out = if answer.resumed {
            OpenOptions::new().create(true).append(true).open(&part)?
        } else {
            (have, sum) = (0, Sha256::new());
            File::create(&part)?
        };
        let (mut since, mut before) = (Instant::now(), have);
        loop {
            let n =
                answer.body.read(&mut buffer).map_err(|e| Fault::again("offline", format!("связь прервалась: {e}")))?;
            if n == 0 {
                break;
            }
            out.write_all(&buffer[..n])?;
            sum.update(&buffer[..n]);
            have += n as u64;
            tick(have);
            let took = since.elapsed();
            if file.hurry && took >= WINDOW {
                let speed = (have - before) * 1000 / took.as_millis() as u64;
                if speed < SLOW && switched < SWITCHES && have < file.bytes {
                    switched += 1;
                    journal::debug("fetch.switched", json!({ "at": have, "kb_s": speed / 1000, "n": switched }));
                    continue 'connection;
                }
                (since, before) = (Instant::now(), have);
            }
        }
        out.sync_all()?;
        break;
    }
    if have < file.bytes {
        return Err(Fault::again("offline", format!("{}: скачано не до конца", file.name)));
    }
    if have != file.bytes || hex(sum) != file.sha256 {
        fs::remove_file(&part)?;
        return Err(Fault::again("sum", format!("{}: скачанный файл испорчен, качаю заново", file.name)));
    }
    files::replace(&part, file.to)?;
    Ok(resumed)
}

fn hex(sum: Sha256) -> String {
    sum.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Контрольная сумма файла на диске.
pub fn sum_of(path: &Path) -> std::io::Result<String> {
    let mut sum = Sha256::new();
    std::io::copy(&mut File::open(path)?, &mut Hash(&mut sum))?;
    Ok(hex(sum))
}

struct Hash<'a>(&'a mut Sha256);

impl Write for Hash<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
