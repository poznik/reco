//! Reco работает неделями: сверка микрофона раз в 10 секунд не должна копить память.
//! Отдельный файл — отдельный процесс, соседние проверки замеру не мешают.

use std::sync::Arc;
use std::time::Instant;

use reco_win::sessions::{MicWatch, OutputMeter};
use reco_win::system::{Com, Signal, usage};
use reco_win::titles::Titles;

/// Сколько килобайт прибавилось за `n` повторов после разгона.
fn grown(n: u32, mut step: impl FnMut()) -> f64 {
    (0..50).for_each(|_| step());
    let before = usage().private_mb;
    (0..n).for_each(|_| step());
    (usage().private_mb - before) * 1024.0
}

#[test]
fn сверка_и_осмотр_не_копят_память() {
    let _com = Com::init().unwrap();
    let mut mics = MicWatch::new(&Arc::new(Signal::new().unwrap())).unwrap();
    mics.scan().unwrap();
    if mics.watched() == 0 {
        return println!("пропущено: на микрофонах нет ни одного сеанса");
    }
    // до исправления 2026-12-24 сверка теряла 6 КБ за раз, это 2 МБ в час
    let check = grown(300, || drop(mics.missed().unwrap()));
    let scan = grown(300, || drop(mics.scan().unwrap()));
    let outputs = grown(100, || drop(OutputMeter::open(None).unwrap()));
    let mut titles = Titles::new(std::process::id());
    titles.read();
    let started = Instant::now();
    let windows = grown(300, || drop(titles.read()));
    println!("окна: {:.2} мс за осмотр, прибавка {windows:.0} КБ", started.elapsed().as_secs_f64() * 1000.0 / 350.0);
    assert!(windows < 300.0, "{windows:.0} КБ");
    println!("сеансов {}, прибавка: сверка {check:.0} КБ, осмотр {scan:.0} КБ, выводы {outputs:.0} КБ", mics.watched());
    assert!(check < 300.0 && scan < 300.0 && outputs < 300.0, "{check:.0} {scan:.0} {outputs:.0} КБ");
}
