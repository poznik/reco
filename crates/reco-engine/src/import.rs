//! Перенос записей Amanu. Исходная папка не меняется.
//!
//! Папки встреч устроены одинаково, поэтому их достаточно скопировать. Отметка `imported`
//! говорит очереди не обрабатывать их заново, а хукам о них не сообщают.

use std::fs;
use std::io;
use std::path::Path;

use reco_core::calendar::unix_ms;
use reco_core::journal::{self, Value, json};
use reco_core::library::{ids, read_json};
use reco_core::stages;

use crate::store::copy_folder;

/// Записи одного созвона двумя программами начинаются почти одновременно.
const SAME: u64 = 3 * 60_000;

/// Когда и в какой программе началась запись.
fn origin(folder: &Path) -> Option<(u64, Value)> {
    let meta = read_json(&folder.join("meta.json"))?;
    Some((unix_ms(meta["started"].as_str()?)?, meta["process_family"].clone()))
}

/// Сколько в папке записей.
pub fn count(from: &Path) -> usize {
    ids(from).iter().filter(|id| from.join(id).join("meta.json").is_file()).count()
}

/// Копирует встречи. Уже перенесённые и записанные самим Reco пропускает.
pub fn run(from: &Path, to: &Path, tick: &mut dyn FnMut(usize, usize)) -> io::Result<(usize, usize)> {
    let list: Vec<String> = ids(from).into_iter().filter(|id| from.join(id).join("meta.json").is_file()).collect();
    if list.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "в этой папке нет записей Amanu"));
    }
    fs::create_dir_all(to)?;
    let own: Vec<_> = ids(to).iter().filter_map(|id| origin(&to.join(id))).collect();
    let (mut done, mut skipped) = (0, 0);
    for (n, id) in list.iter().enumerate() {
        tick(n, list.len());
        let source = from.join(id);
        let origin = origin(&source);
        let same = |(start, app): &(u64, Value)| {
            origin
                .as_ref()
                .is_some_and(|(s, a)| s.abs_diff(*start) < SAME && (a == app || a.is_null() || app.is_null()))
        };
        if to.join(id).exists() || own.iter().any(same) {
            skipped += 1;
            continue;
        }
        copy_folder(&source, &to.join(id), |temp| {
            stages::update(temp, |all| drop(all.insert("imported".into(), "amanu".into())))
        })?;
        done += 1;
    }
    journal::info("import.done", json!({ "found": list.len(), "copied": done, "skipped": skipped }));
    Ok((done, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn копируется_один_раз_и_без_двойников() {
        let root = std::env::temp_dir().join(format!("reco-import-{}", std::process::id()));
        let (from, to) = (root.join("amanu"), root.join("reco"));
        let put = |root: &Path, id: &str, time: &str| {
            fs::create_dir_all(root.join(id)).unwrap();
            let meta = json!({ "started": format!("2026-12-23T{time}:00.000+04:00"), "process_family": "a.exe" });
            fs::write(root.join(id).join("meta.json"), meta.to_string()).unwrap();
            fs::write(root.join(id).join("summary.md"), id).unwrap();
        };
        put(&from, "2026.12.23-1000", "10:00");
        put(&from, "2026.12.23-1200", "12:00");
        put(&from, "2026.12.23-1500", "15:00");
        // тот же созвон записал и сам Reco, только на минуту позже
        put(&to, "2026.12.23-1201", "12:01");
        fs::create_dir_all(from.join("мусор")).unwrap();
        assert_eq!(count(&from), 3);
        assert_eq!(run(&from, &to, &mut |_, _| {}).unwrap(), (2, 1));
        assert_eq!(stages::state(&to.join("2026.12.23-1000"))["imported"], "amanu");
        assert!(!from.join("2026.12.23-1000").join(".reco.json").exists(), "исходная папка не меняется");
        assert_eq!(run(&from, &to, &mut |_, _| {}).unwrap(), (0, 3));
        assert!(run(&root.join("нет"), &to, &mut |_, _| {}).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
