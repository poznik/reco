//! Автозапись. Прототип и программа в трее пользуются одним и тем же кодом.

pub mod autopilot;
pub mod import;
pub mod live;
mod naming;
pub mod parts;
pub mod processing;
pub mod recorder;
pub mod store;
pub mod wincal;

use reco_core::journal::{self, json};
use reco_win::system::Local;

/// Номер коммита сборки.
pub const BUILD: &str = env!("RECO_BUILD");

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Строка для человека: в окно прототипа и в журнал.
pub fn say(text: impl std::fmt::Display) {
    let text = text.to_string();
    println!("{}  {text}", Local::now().clock());
    journal::debug("console", json!({ "text": text.replace(&home(), "~") }));
}

/// Папка пользователя. В журнале вместо неё «~»: путь выдаёт имя.
pub fn home() -> String {
    std::env::var("USERPROFILE").unwrap_or_else(|_| "?".into())
}
