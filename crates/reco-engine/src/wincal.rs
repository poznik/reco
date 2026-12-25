//! Календарь WinCal: он уже собрал встречи из всех ящиков, остаётся спросить.

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use reco_core::calendar::Event;
use reco_core::journal::{self, Value, json};
use reco_win::pipe;

/// Имя канала WinCal.
const NAME: &str = "WinCal.Calendar";
/// Дольше ждать нечего: события лежат у него в памяти.
const LIMIT: Duration = Duration::from_secs(5);

/// События за отрезок, мс Unix. `None` — спросить не у кого. Второе значение — ответили ли все ящики:
/// без одного из них нельзя сказать, что встречи не было.
pub fn events(from: u64, to: u64) -> Option<(Vec<Event>, bool)> {
    let started = Instant::now();
    let answer = ask(&json!({ "get": "events", "from": from, "to": to }));
    let answer = answer.and_then(|a| {
        if a["events"].is_array() { Ok(a) } else { Err("в ответе WinCal нет встреч".into()) }
    });
    let events = answer.as_ref().ok().and_then(|a| a["events"].as_array());
    let events: Option<Vec<Event>> = events.map(|list| list.iter().filter_map(Event::read).collect());
    let missing = answer.as_ref().ok().and_then(|a| a["missing"].as_array()).map_or(0, Vec::len);
    journal::debug(
        "calendar.asked",
        json!({ "events": events.as_ref().map(Vec::len), "ms": started.elapsed().as_millis() as u64,
            "missing": missing, "error": answer.as_ref().err() }),
    );
    events.map(|list| (list, missing == 0))
}

/// Вопрос и ответ. Ошибка — короткая причина для человека.
pub fn ask(question: &Value) -> Result<Value, String> {
    // проверки подставляют свой календарь
    let name = std::env::var("RECO_CALENDAR_PIPE").unwrap_or_else(|_| NAME.into());
    let (name, text) = (pipe::full_name(&name), question.to_string());
    let (send, answer) = channel();
    // зависший WinCal не должен остановить обработку
    std::thread::spawn(move || send.send(pipe::ask(&name, &text)));
    match answer.recv_timeout(LIMIT) {
        Ok(Ok(text)) => {
            let answer: Value = serde_json::from_str(&text).map_err(|_| "WinCal ответил непонятно")?;
            answer["error"].as_str().map_or(Ok(answer.clone()), |e| Err(e.to_owned()))
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Err("WinCal не запущен".into()),
        Ok(Err(e)) => Err(format!("WinCal не ответил: {e}")),
        Err(_) => Err("WinCal не ответил вовремя".into()),
    }
}
