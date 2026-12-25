//! Замена и удаление файлов, которые в этот миг держит кто-то ещё.

use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, io};

/// Антивирус, поиск Windows и облачные папки держат свежий файл доли секунды.
const PATIENCE: Duration = Duration::from_secs(2);

/// Повторяет действие, пока файл занят: «отказано в доступе», «занят другим процессом» или «папка не пуста»,
/// когда удалённый из неё файл ещё кем-то открыт.
pub fn patiently<T>(mut act: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let started = Instant::now();
    loop {
        match act() {
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 145)) && started.elapsed() < PATIENCE => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => return other,
        }
    }
}

/// Ставит готовый файл на место прежнего. Недописанный никто не увидит.
pub fn replace(ready: &Path, to: &Path) -> io::Result<()> {
    patiently(|| fs::rename(ready, to))
}

/// Удаляет файл, если он есть.
pub fn remove(path: &Path) -> io::Result<()> {
    match patiently(|| fs::remove_file(path)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;

    use super::*;

    #[test]
    fn занятый_файл_дожидается_своей_очереди() {
        let dir = std::env::temp_dir().join(format!("reco-files-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (ready, to) = (dir.join("a.tmp"), dir.join("a.json"));
        // антивирус читает файл и не даёт его ни переименовать, ни удалить
        let busy = |path: &Path| {
            let held = fs::OpenOptions::new().read(true).share_mode(3).open(path).unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                drop(held);
            })
        };
        fs::write(&to, "старое").unwrap();
        fs::write(&ready, "новое").unwrap();
        let virus = busy(&ready);
        assert!(fs::rename(&ready, &to).is_err(), "файл не держится, проверять нечего");
        replace(&ready, &to).unwrap();
        virus.join().unwrap();
        assert_eq!(fs::read_to_string(&to).unwrap(), "новое");
        let virus = busy(&to);
        remove(&to).unwrap();
        virus.join().unwrap();
        assert!(!to.exists());
        remove(&to).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
