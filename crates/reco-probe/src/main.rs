//! Прототип захвата: сам начинает и заканчивает запись созвонов в выбранных программах.

use std::path::PathBuf;
use std::sync::Arc;

use reco_core::detect::Rules;
use reco_core::journal::{self, Level, json};
use reco_core::settings::Calendar;
use reco_engine::autopilot::{self, Config, Control};
use reco_engine::recorder::{self, Options};
use reco_engine::{Res, store};
use reco_win::capture::{Source, Stream};
use reco_win::sessions::{MicWatch, default_endpoints, device_name};
use reco_win::system::{Com, Signal, catch_ctrl_c, now};

const HELP: &str = "reco-probe: прототип записи созвонов

  watch --apps a.exe,b.exe [--out ПАПКА]   записывать созвоны, остановка Ctrl+C
  list                                     кто держит микрофон сейчас
  mic-check                                три секунды слушать микрофон, без записи
  trace ПРОГРАММА.exe ШАГ_МС                какими пакетами Windows отдаёт звук программы
  recover ПАПКА                            восстановить оборванные записи

Журнал работы: ПАПКА\\logs, подробность --log off|info|debug, по умолчанию debug

Для проверок: --seconds N, --tail N, --min N, --step МС, --stall МС, --mic-from-output, --break-capture";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("watch") => watch(&args[1..]),
        Some("list") => list(),
        Some("mic-check") => mic_check(),
        Some("trace") if args.len() == 3 => trace(&args[1], args[2].parse().unwrap_or(100)),
        Some("recover") if args.len() == 2 => store::recover_all(args[1].as_ref(), &[]).map(|_| ()).map_err(Into::into),
        _ => {
            println!("{HELP}");
            Ok(())
        }
    };
    if let Err(e) = &result {
        journal::error("app.failed", json!({ "text": e.to_string() }));
    }
    journal::flush();
    if let Err(e) = result {
        eprintln!("Ошибка: {e}");
        std::process::exit(1);
    }
}

fn list() -> Res<()> {
    let _com = Com::init()?;
    let uses = MicWatch::new(&Arc::new(Signal::new()?))?.scan()?;
    if uses.is_empty() {
        println!("Микрофон свободен");
    }
    for u in uses {
        println!(
            "{} (главный процесс {}, микрофон держит {}): {}",
            u.app.exe,
            u.app.root,
            u.pid,
            device_name(&u.endpoint)
        );
    }
    Ok(())
}

fn mic_check() -> Res<()> {
    let _com = Com::init()?;
    let (mic, _) = default_endpoints()?;
    recorder::check_mic(&mic)
}

/// Печатает пакеты звука программы за полторы секунды.
fn trace(exe: &str, step_ms: u64) -> Res<()> {
    let _com = Com::init()?;
    let uses = MicWatch::new(&Arc::new(Signal::new()?))?.scan()?;
    let app = uses.into_iter().find(|u| u.app.exe.eq_ignore_ascii_case(exe)).ok_or("программа не держит микрофон")?.app;
    let mut stream = Stream::open(&Source::App { root: app.root })?;
    let zero = now();
    while now() - zero < 15_000_000 {
        std::thread::sleep(std::time::Duration::from_millis(step_ms));
        let (at, mut line) = ((now() - zero) / 10_000, String::new());
        stream.drain(|p| {
            let sound = if p.pcm.iter().any(|&s| s != 0) { "*" } else { "" };
            let time = p.time.map_or(f64::NAN, |t| (t - zero) as f64 / 10_000.0);
            line += &format!(" {time:.1}+{}{sound}{}", p.pcm.len() / 16, if p.discontinuity { "!" } else { "" });
        })?;
        println!("{at:5} мс:{line}");
    }
    Ok(())
}

fn parse(args: &[String]) -> Res<(Config, Level)> {
    let mut level = Level::Debug;
    let mut s = Config {
        program: "reco-probe",
        apps: Vec::new(),
        out: PathBuf::from(reco_engine::home()).join("Reco Probe"),
        seconds: None,
        rules: Rules::default(),
        sound: Default::default(),
        calendar: Calendar { on: false, only: None },
        options: Options::default(),
        quiet_until: None,
    };
    let mut it = args.iter();
    while let Some(key) = it.next() {
        if key == "--mic-from-output" {
            s.options.mic_from_output = true;
            continue;
        }
        if key == "--deaf" {
            s.options.deaf = true;
            continue;
        }
        if key == "--break-capture" {
            s.options.break_capture = true;
            continue;
        }
        let value = it.next().ok_or_else(|| format!("после {key} нужно значение"))?;
        if key == "--mic-from" {
            s.options.mic_from = Some(value.clone().leak());
            continue;
        }
        match key.as_str() {
            "--apps" => s.apps = value.split(',').map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect(),
            "--out" => s.out = value.into(),
            "--log" => level = value.parse()?,
            "--seconds" => s.seconds = Some(value.parse()?),
            "--tail" => s.rules.tail_ms = value.parse::<u64>()? * 1000,
            "--step" => s.options.step_ms = value.parse()?,
            "--stall" => s.options.stall_ms = value.parse()?,
            "--min" => s.rules.min_ms = value.parse::<u64>()? * 1000,
            _ => return Err(format!("неизвестный параметр {key}").into()),
        }
    }
    if s.apps.is_empty() {
        return Err("укажи программы: --apps имя.exe,имя2.exe".into());
    }
    Ok((s, level))
}

fn watch(args: &[String]) -> Res<()> {
    let (config, level) = parse(args)?;
    std::fs::create_dir_all(&config.out)?;
    autopilot::open_journal(&config.out, level)?;
    let control = Control::new(|| {})?;
    catch_ctrl_c(control.signal())?;
    autopilot::run(config, &control)
}
