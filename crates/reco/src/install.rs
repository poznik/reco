//! Запуск вместе с Windows. Саму программу ставит установщик, `installer/reco.iss`.

use std::path::Path;

use reco_core::journal::{self, json};
use reco_win::registry;

use crate::Args;

/// Имя записи автозапуска. У другой папки оно своё: проверки не трогают настоящую.
pub fn autostart_name(args: &Args) -> String {
    if args.home == Args::default_home() { "Reco".into() } else { format!("Reco {}", args.home.display()) }
}

/// `Some(путь)` включает запуск вместе с Windows, `None` выключает.
pub fn autostart(args: &Args, exe: Option<&Path>) -> reco_win::Result<()> {
    let command = exe.map(|e| format!("\"{}\"{}", e.display(), args.home_key()));
    let result = registry::set_autostart(&autostart_name(args), command.as_deref());
    let error = result.as_ref().err().map(ToString::to_string);
    journal::info("autostart", json!({ "on": exe.is_some(), "error": error }));
    result
}
