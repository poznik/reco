//! Случайные цепочки событий и повреждённые файлы.
//!
//! У каждой цепочки свой номер, поэтому упавшую легко повторить: `RECO_SEED=номер`.
//! `RECO_CHAINS=20` прогоняет их в двадцать раз больше, для аудита.

mod files;
mod rules;
mod sound;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Случайные числа без зависимостей. Один номер — одна и та же цепочка.
pub struct Dice(u64);

impl Dice {
    pub fn roll(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// От `from` до `to` включительно.
    pub fn of(&mut self, from: u64, to: u64) -> u64 {
        from + self.roll() % (to - from + 1)
    }

    pub fn index(&mut self, len: usize) -> usize {
        self.of(0, len as u64 - 1) as usize
    }

    /// Выпадает в `percent` случаях из ста.
    pub fn chance(&mut self, percent: u64) -> bool {
        self.of(1, 100) <= percent
    }

    pub fn pick<'a, T>(&mut self, list: &'a [T]) -> &'a T {
        &list[self.index(list.len())]
    }
}

/// Своя временная папка, убирает за собой.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn make() -> Self {
        static NUMBER: AtomicUsize = AtomicUsize::new(0);
        let name = format!("reco-random-{}-{}", std::process::id(), NUMBER.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Прогоняет `count` цепочек в несколько потоков и называет номера упавших.
pub fn chains(count: u64, work: impl Fn(&mut Dice) + Sync) {
    let number = |key: &str| std::env::var(key).ok().and_then(|v| v.parse::<u64>().ok());
    let all: Vec<u64> = match number("RECO_SEED") {
        Some(seed) => vec![seed],
        None => (1..=count * number("RECO_CHAINS").unwrap_or(1)).collect(),
    };
    let (fallen, place) = (Mutex::new(Vec::new()), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some(&seed) = all.get(place.fetch_add(1, Ordering::Relaxed)) {
                    if catch_unwind(AssertUnwindSafe(|| work(&mut Dice(seed)))).is_err() {
                        fallen.lock().unwrap().push(seed);
                    }
                    if fallen.lock().unwrap().len() >= 5 {
                        break;
                    }
                }
            });
        }
    });
    let fallen = fallen.into_inner().unwrap();
    assert!(fallen.is_empty(), "цепочки {fallen:?} из {}: повтор — RECO_SEED=номер", all.len());
}
