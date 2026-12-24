//! Обновление Reco: спросить канал, скачать установщик, сохранить прежнюю версию перед установкой.
//!
//! Правила, когда это делать, — в `reco_core::update`. Без сети всё то же работает из папки
//! (`local`): в ней лежат `latest.json` и установщики.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reco_core::journal::{self, Value, json};
use reco_core::update::{CHANNEL, HOSTS};
use reco_win::system::{Com, free_mb, metered};
use ureq::http::Uri;

use crate::fetch::{Answer, Wanted, pull, sum_of};
use crate::{Fault, Progress, Res, net, text_of};

/// Канал — несколько строк. Длиннее бывает только чужой ответ.
const CHANNEL_LIMIT: u64 = 64 * 1024;
/// Сколько места нужно сверх самого установщика: новая версия и копия прежней.
const RESERVE_MB: u64 = 400;

fn local(job: &Value) -> Option<PathBuf> {
    text_of(&job["local"]).map(PathBuf::from)
}

/// Годится ли адрес: только HTTPS и только свои серверы.
fn allowed(url: &str) -> bool {
    url.parse::<Uri>()
        .is_ok_and(|u| u.scheme_str() == Some("https") && u.host().is_some_and(|host| HOSTS.contains(&host)))
}

/// Запрос по HTTPS. Каждая переадресация проверяется отдельно.
fn get(url: &str, from: Option<u64>) -> Res<ureq::http::Response<ureq::Body>> {
    // новое соединение на каждый вызов: прежнее могло быть медленным
    let agent = net::direct(Duration::from_secs(60));
    let mut url = url.to_owned();
    for _ in 0..6 {
        if !allowed(&url) {
            return Err(Fault::fatal("service", "обновление ведёт на чужой сервер"));
        }
        let mut request = agent.get(&url).header("cache-control", "no-cache");
        if let Some(from) = from {
            request = request.header("range", format!("bytes={from}-"));
        }
        let answer = request.call().map_err(|e| net::offline(&e))?;
        if !answer.status().is_redirection() {
            return Ok(answer);
        }
        let to = answer.headers().get("location").and_then(|v| v.to_str().ok());
        url = to.ok_or_else(|| Fault::again("service", "переадресация без адреса"))?.to_owned();
    }
    Err(Fault::again("service", "слишком много переадресаций"))
}

/// Спрашивает канал.
pub fn check(job: &Value) -> Res<Value> {
    let text = if let Some(dir) = local(job) {
        fs::read_to_string(dir.join("latest.json"))?
    } else {
        let answer = get(CHANNEL, None)?;
        match answer.status().as_u16() {
            200 => {}
            // ни одного выпуска ещё не было
            404 => return Ok(json!({ "manifest": {}, "absent": true })),
            status => return Err(Fault::again("service", format!("канал обновлений ответил {status}"))),
        }
        let body = answer.into_body().into_with_config().limit(CHANNEL_LIMIT).read_to_string();
        body.map_err(|e| net::offline(&e))?
    };
    let manifest: Value = serde_json::from_str(&text)
        .map_err(|e| Fault::again("answer", format!("канал обновлений не читается: {e}")))?;
    Ok(json!({ "manifest": manifest }))
}

struct Job {
    name: String,
    file: PathBuf,
    sha256: String,
    size: u64,
}

fn read(job: &Value) -> Res<Job> {
    let need = |key: &str| text_of(&job[key]).ok_or_else(|| Fault::fatal("job", format!("нет {key}")));
    let size = job["size"].as_u64().ok_or_else(|| Fault::fatal("job", "нет size"))?;
    let file = PathBuf::from(need("file")?);
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(Job { name, file, sha256: need("sha256")?, size })
}

/// Скачивает установщик и сверяет его с каналом.
pub fn download(job: &Value, progress: &mut Progress) -> Res<Value> {
    let Job { name, file, sha256, size } = read(job)?;
    let dir = file.parent().ok_or_else(|| Fault::fatal("job", "нет папки"))?;
    let _com = Com::for_windows();
    let from = local(job);
    if from.is_none() && job["by_itself"] == true && metered() {
        return Err(Fault::again("metered", "сеть лимитная"));
    }
    fs::create_dir_all(dir)?;
    if free_mb(dir).is_some_and(|mb| mb < size / 1_000_000 + RESERVE_MB) {
        return Err(Fault::again("space", format!("на диске мало места: нужно {} МБ", size / 1_000_000 + RESERVE_MB)));
    }
    let started = Instant::now();
    let url = text_of(&job["url"]).unwrap_or_default();
    let mut open = |at: u64| match &from {
        Some(dir) => {
            let mut file = File::open(dir.join(&name))?;
            file.seek(SeekFrom::Start(at))?;
            Ok(Answer { resumed: true, body: Box::new(file.take(size + 1)) })
        }
        None => Answer::of(get(&url, Some(at))?, &name, size),
    };
    let wanted = Wanted { name: &name, bytes: size, sha256: &sha256, to: &file, hurry: true };
    let resumed = pull(&wanted, &mut open, &mut |n| progress.at(n as f64 / size as f64))?;
    let ms = started.elapsed().as_millis() as u64;
    Ok(json!({ "bytes": size, "resumed_from": resumed, "ms": ms }))
}

fn copy_all(from: &Path, to: &Path) -> std::io::Result<u64> {
    fs::create_dir_all(to)?;
    let mut count = 0;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        count += if entry.file_type()?.is_dir() {
            copy_all(&entry.path(), &target)?
        } else {
            fs::copy(entry.path(), target)?;
            1
        };
    }
    Ok(count)
}

/// Последняя сверка установщика и копия нынешней версии: к ней вернётся страж, если новая не запустится.
pub fn prepare(job: &Value) -> Res<Value> {
    let Job { file, sha256, size, .. } = read(job)?;
    let path =
        |key: &str| text_of(&job[key]).map(PathBuf::from).ok_or_else(|| Fault::fatal("job", format!("нет {key}")));
    let (from, to) = (path("from")?, path("to")?);
    if fs::metadata(&file).map_or(0, |m| m.len()) != size || sum_of(&file)? != sha256 {
        let _ = fs::remove_file(&file);
        return Err(Fault::again("sum", "скачанный установщик испорчен"));
    }
    if to.exists() {
        fs::remove_dir_all(&to)?;
    }
    let files = copy_all(&from, &to)?;
    journal::debug("update.saved", json!({ "files": files }));
    Ok(json!({ "files": files }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn чужие_серверы_не_годятся() {
        assert!(allowed(CHANNEL) && allowed("https://github.com/a/b?c=d"));
        let bad = [
            "http://github.com/a",
            "https://github.com.example.org/a",
            "https://example.org/github.com",
            "https://github.com@example.org/a",
            "/a",
            "",
        ];
        assert!(bad.iter().all(|url| !allowed(url)));
    }

    #[test]
    fn из_папки_с_докачкой_и_сверкой() {
        let dir = std::env::temp_dir().join(format!("reco-обновление-{}", std::process::id()));
        let (from, to) = (dir.join("from"), dir.join("to"));
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&to).unwrap();
        let data: Vec<u8> = (0..300_000u32).map(|i| (i * 7) as u8).collect();
        fs::write(from.join("a.exe"), &data).unwrap();
        fs::write(from.join("latest.json"), "{\"windows\": 1}").unwrap();
        let sha = sum_of(&from.join("a.exe")).unwrap();
        let job = json!({ "local": from, "file": to.join("a.exe"), "sha256": sha, "size": data.len() });
        assert_eq!(check(&job).unwrap()["manifest"]["windows"], 1);
        // прошлая попытка оборвалась на середине
        fs::write(to.join("a.part"), &data[..100_000]).unwrap();
        assert_eq!(download(&job, &mut Progress::default()).unwrap()["resumed_from"], 100_000);
        assert_eq!(fs::read(to.join("a.exe")).unwrap(), data);
        let mut more = job.clone();
        (more["from"], more["to"]) = (json!(from), json!(dir.join("previous")));
        assert_eq!(prepare(&more).unwrap()["files"], 2);
        fs::write(to.join("a.exe"), "подмена").unwrap();
        assert_eq!(prepare(&more).unwrap_err().kind, "sum");
        assert!(!to.join("a.exe").exists());
        let mut wrong = job;
        wrong["sha256"] = json!("00".repeat(32));
        assert_eq!(download(&wrong, &mut Progress::default()).unwrap_err().kind, "sum");
        fs::remove_dir_all(dir).unwrap();
    }
}
