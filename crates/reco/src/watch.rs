//! Страж обновления: новая версия, которая не запустилась, не должна оставить человека без записи.
//!
//! Это прежняя версия Reco, запущенная из своей копии. Она ждёт конца установщика, а потом — слова
//! новой версии, что та работает. Не дождалась или новая упала — возвращает прежние файлы и
//! запускает прежнюю версию. Копия уже проверена работой, а установщик её не трогает.

use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use reco_core::journal::{self, json};
use reco_core::settings::Settings;
use reco_engine::{Res, autopilot};
use reco_win::process::{self, Alive};
use reco_win::registry::Installed;
use reco_win::{shell, tray};

use crate::Args;
use crate::update::{Mark, Place};

/// Сколько новая версия может молчать.
const PATIENCE: Duration = Duration::from_secs(90);
/// Установщик запускает её до своего конца. Не видно столько — значит, она уже упала или не запускалась.
const STARTED: Duration = Duration::from_secs(5);
/// Дольше установка не идёт.
const SETUP: Duration = Duration::from_secs(20 * 60);

const EXE: &str = "reco.exe";

/// Запускает стража из копии прежней версии.
pub fn launch(args: &Args, place: &Place, setup: u32) -> std::io::Result<()> {
    let mut command = Command::new(place.previous().join(EXE));
    command.args(["--guard", &setup.to_string(), "--bin"]).arg(&place.bin).raw_arg(args.home_key());
    command.current_dir(&place.updates).spawn().map(drop)
}

/// Чем кончилось ожидание новой версии.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Lives,
    /// Вышла сама: её закрыл человек.
    Left,
    Fell(u32),
    Silent,
}

pub fn run(args: &Args, setup: u32, bin: &Path) -> Res<()> {
    let settings = Settings::peek(args.home.join("settings.json"));
    autopilot::open_journal(&args.home, settings.log())?;
    let place = Place::of(&args.home, bin.to_path_buf());
    let mark = Mark::read(&place).ok_or("нет метки установки")?;
    let installed = Installed::at(bin);
    journal::info("guard.started", json!({ "version": mark.version, "was": mark.was }));
    // номер мог достаться другому процессу, но установщик живёт дольше, чем запускается страж
    let code = Alive::own(setup).ok().and_then(|s| {
        s.wait(SETUP);
        s.code()
    });
    let exe = bin.join(EXE);
    let now = shell::version(&exe);
    if code != Some(0) || now.as_ref() != Some(&mark.version) {
        let whole = same(&place.previous(), bin).unwrap_or(false);
        journal::info("guard.stopped", json!({ "why": "not-installed", "code": code, "found": now, "whole": whole }));
        if whole {
            wake(args, &exe);
            return Ok(());
        }
        // установка прервалась на середине: часть файлов новая, часть прежняя
    } else {
        let end = watch(args, &place, &exe, &mark.version);
        if matches!(end, End::Lives | End::Left) {
            journal::info("guard.stopped", json!({ "why": format!("{end:?}") }));
            return Ok(());
        }
        journal::error(
            "guard.returning",
            json!({ "version": mark.version, "was": mark.was, "why": format!("{end:?}") }),
        );
    }
    for (pid, _) in process::within(bin) {
        if let Ok(process) = Alive::own(pid) {
            process.kill();
        }
    }
    restore(&place)?;
    if let Some(Err(e)) = installed.or_else(|| Installed::at(bin)).map(|i| i.set_version(&mark.was)) {
        journal::warn("guard.failed", json!({ "what": "registry", "text": e.to_string() }));
    }
    // пока шла установка, Reco дописал в метку, что закрыл окно
    let mark = Mark::read(&place).unwrap_or(mark);
    Mark { returned: true, ..mark }.write(&place)?;
    let started = tray::start(&exe, args.home_key().trim_start());
    journal::info("guard.returned", json!({ "started": started }));
    Ok(())
}

/// Процесс программы из этой папки.
fn running(exe: &Path) -> Option<Alive> {
    let same = |p: &PathBuf| p.as_os_str().eq_ignore_ascii_case(exe.as_os_str());
    let (pid, _) = process::within(exe.parent()?).into_iter().find(|(_, p)| same(p))?;
    Alive::own(pid).ok()
}

/// Установка не дошла до конца. Прежнюю версию запускает установщик, а если он не смог — страж.
fn wake(args: &Args, exe: &Path) {
    let started = Instant::now();
    while started.elapsed() < STARTED {
        if running(exe).is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    journal::warn("guard.woke", json!({ "started": tray::start(exe, args.home_key().trim_start()) }));
}

fn watch(args: &Args, place: &Place, exe: &Path, version: &str) -> End {
    let started = Instant::now();
    let mut new: Option<Alive> = None;
    while started.elapsed() < PATIENCE {
        if fs::read_to_string(place.alive()).is_ok_and(|v| v == version) {
            return End::Lives;
        }
        match &new {
            Some(process) => match process.code() {
                Some(0) => return End::Left,
                Some(code) => return End::Fell(code),
                None => {}
            },
            None => new = running(exe),
        }
        if new.is_none() && started.elapsed() > STARTED {
            // запускаем сами: так виден код выхода, даже если она падает сразу
            let child = Command::new(exe).raw_arg(args.home_key()).current_dir(&args.home).spawn();
            let error = child.as_ref().err().map(ToString::to_string);
            journal::warn("guard.woke", json!({ "error": error }));
            let Ok(child) = child else { return End::Silent };
            new = Some(Alive::from(child));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    End::Silent
}

/// Возвращает прежние файлы. Упавшую программу ещё может держать антивирус, поэтому попыток несколько.
fn restore(place: &Place) -> Res<()> {
    let mut left = 10;
    loop {
        match mirror(&place.previous(), &place.bin) {
            Ok(()) => return Ok(()),
            Err(e) => {
                left -= 1;
                journal::warn("guard.failed", json!({ "what": "files", "text": e.to_string(), "left": left }));
                if left == 0 {
                    return Err(format!("прежняя версия не вернулась: {e}. Поставь Reco заново").into());
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

/// Те же ли файлы в обеих папках. Копия сохраняет время изменения, поэтому читать их не нужно.
fn same(a: &Path, b: &Path) -> std::io::Result<bool> {
    let list = |dir: &Path| -> std::io::Result<Vec<_>> {
        let mut found = Vec::new();
        for entry in fs::read_dir(dir)? {
            let (entry, kind) = entry.map(|e| (e.file_name(), e.metadata()))?;
            let kind = kind?;
            found.push((entry, kind.is_file().then(|| (kind.len(), kind.modified().ok()))));
        }
        found.sort();
        Ok(found)
    };
    let (left, right) = (list(a)?, list(b)?);
    if left != right {
        return Ok(false);
    }
    for (name, file) in left {
        if file.is_none() && !same(&a.join(&name), &b.join(&name))? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Делает папку `to` такой же, как `from`.
fn mirror(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(to)? {
        let entry = entry?;
        if !from.join(entry.file_name()).exists() {
            if entry.file_type()?.is_dir() { fs::remove_dir_all(entry.path())? } else { fs::remove_file(entry.path())? }
        }
    }
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            mirror(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn папка_становится_прежней() {
        let dir = std::env::temp_dir().join(format!("reco-страж-{}", std::process::id()));
        let (old, new) = (dir.join("old"), dir.join("new"));
        fs::create_dir_all(old.join("ui")).unwrap();
        fs::create_dir_all(new.join("лишняя")).unwrap();
        fs::write(old.join("a.exe"), "1").unwrap();
        fs::write(old.join("ui/b.dll"), "1").unwrap();
        fs::write(new.join("a.exe"), "2").unwrap();
        fs::write(new.join("c.exe"), "2").unwrap();
        fs::write(new.join("лишняя/d"), "2").unwrap();
        assert!(!same(&old, &new).unwrap());
        mirror(&old, &new).unwrap();
        assert!(same(&old, &new).unwrap());
        assert_eq!(fs::read_to_string(new.join("a.exe")).unwrap(), "1");
        assert!(new.join("ui/b.dll").is_file() && !new.join("c.exe").exists() && !new.join("лишняя").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
