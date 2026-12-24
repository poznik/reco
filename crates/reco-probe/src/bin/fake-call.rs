//! Поддельный созвон для проверок: занимает микрофон, звук его отбрасывает
//! и играет тихие щелчки шума раз в секунду либо звук настоящей встречи.
//!
//! fake-call СЕКУНД [--release-mic N] [--retake-mic N] [--child] [--silent] [--no-output] [--category N]
//!           [--sound-after N] [--hear ПОРТ] [--voice ФАЙЛ --voice-at МС] [--output ИМЯ] [--no-mic]
//!           [--leave N --return N] [--move-at N --move-to ИМЯ] [--played ФАЙЛ] [--seize ИМЯ] [--seize-mic]
//!           [--beep-to ИМЯ --beep-at N] [--mic-off С ПО ...] [--window НОМЕР С ПО ЗАГОЛОВОК ...]
//!           [--parked ИМЯ] [--listens ИМЯ --listens-at N] [--run ПРОГРАММА ...]
//! fake-call outputs
//!
//! --silent — вывод открыт, но молчит; --category 3 — звук связи, как у Teams и Elseconf;
//! --hear — играть то, что приходит на этот порт от участника встречи: 16 бит, 48 кГц, один канал;
//! --voice — играть файл в том же виде, --voice-at — когда он начался, мс Unix;
//! --leave и --return — выйти из встречи и вернуться: закрыты и микрофон, и вывод;
//! --move-at и --move-to — перейти на другое устройство вывода, как при смене наушников;
//! --played — сохранить сыгранное: 8 байт времени начала, мс Unix, дальше звук вместе с перерывами;
//! --seize — забрать это устройство вывода целиком, монопольно;
//! --seize-mic — держать микрофон не как все, а монопольно;
//! --beep-to и --beep-at — с этой секунды каждые 4 с играть короткий громкий сигнал на другом устройстве;
//! --mic-off — отпустить микрофон на эти секунды, вывод остаётся: так выглядит переход на другую встречу;
//! --window — на эти секунды окно с заголовком, одно за другим под тем же номером — смена заголовка;
//! --parked — вывод на этом устройстве открыт и остановлен, как у Elseconf после сигнала на мониторе;
//! --listens и --listens-at — с этой секунды слушать всё, что играет это устройство, как для подавления эха;
//! --run — последним: запустить дочернюю программу, она и звучит;
//! outputs — устройства вывода: «+» у выбранного в Windows, «!» у занятого

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reco_win::capture::{Source, Stream};
use reco_win::play::{Player, seize};
use reco_win::sessions::{OutputMeter, default_endpoints, output_named, outputs};
use reco_win::system::{Com, unix_ms};
use reco_win::titles::Fake;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const LEVEL: i32 = 160; // около −46 дБ
const VOICE_RATE: usize = 48_000;
/// Столько звука встречи копим, прежде чем играть: иначе речь рвётся на неровной сети.
const AHEAD: usize = VOICE_RATE / 8;

/// Вывод, который открыли, сыграли на нём миг тишины и остановили.
fn parked(name: &str, category: i32) -> Res<Player> {
    let mut player = Player::open(&output_named(name)?, category, VOICE_RATE as u32)?;
    player.feed(|| 0)?;
    std::thread::sleep(Duration::from_millis(300));
    player.stop()?;
    Ok(player)
}

/// Звук встречи, который присылает участник. После его ухода порт ждёт следующего.
fn hear(port: u16) -> Res<impl FnMut() -> i16> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let queue = Arc::new(Mutex::new(VecDeque::<i16>::new()));
    let filled = queue.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut block = [0u8; 960];
            while stream.read_exact(&mut block).is_ok() {
                let mut queue = filled.lock().expect("очередь");
                queue.extend(block.as_chunks().0.iter().map(|s| i16::from_le_bytes(*s)));
                // часы участника спешат: лишнее не копим
                let extra = queue.len().saturating_sub(VOICE_RATE);
                queue.drain(..extra);
            }
        }
    });
    let mut playing = false;
    Ok(move || {
        let mut queue = queue.lock().expect("очередь");
        playing = if playing { !queue.is_empty() } else { queue.len() >= AHEAD };
        if playing { queue.pop_front().unwrap_or(0) } else { 0 }
    })
}

fn voice(path: &str, started: i64) -> Res<impl FnMut() -> i16> {
    let bytes = std::fs::read(path)?;
    let mut at = (unix_ms() as i64 - started) * VOICE_RATE as i64 / 1000;
    Ok(move || {
        let sample = usize::try_from(at).ok().and_then(|i| bytes.get(i * 2..i * 2 + 2));
        at += 1;
        sample.map_or(0, |s| i16::from_le_bytes([s[0], s[1]]))
    })
}

fn clicks(quiet: u64) -> impl FnMut() -> i16 {
    let (mut at, mut seed) = (0u64, std::process::id().wrapping_mul(0x9E37_79B1) | 1);
    move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        at += 1;
        if at > quiet && at % 16_000 < 1_600 { (seed as i32 % LEVEL) as i16 } else { 0 }
    }
}

fn main() -> Res<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |key: &str| args.iter().any(|a| a == key);
    let text = |key: &str| args.iter().position(|a| a == key).and_then(|i| args.get(i + 1));
    let number = |key: &str, default: u64| match has(key) {
        true => text(key).and_then(|n| n.parse().ok()).ok_or(format!("{key} N")),
        false => Ok(default),
    };
    // все значения повторяемого ключа, по `n` за раз
    let every = |key: &str, n: usize| -> Vec<&[String]> {
        args.iter().enumerate().filter(|(_, a)| *a == key).filter_map(|(i, _)| args.get(i + 1..=i + n)).collect()
    };
    if has("outputs") {
        let _com = Com::init()?;
        let (meter, (_, default)) = (OutputMeter::open(None)?, default_endpoints()?);
        for (id, name) in outputs()? {
            let busy = if meter.active().any(|a| a == id) { "!" } else { "" };
            println!("{}{busy}\t{name}", if id == default { "+" } else { "" });
        }
        return Ok(());
    }
    let seconds: u64 = args.first().ok_or("сколько секунд?")?.parse()?;
    let release = number("--release-mic", seconds)?;
    let retake = number("--retake-mic", seconds)?;
    let (leave, back) = (number("--leave", seconds)?, number("--return", seconds)?);
    let move_at = number("--move-at", seconds)?;
    let mut next_beep = number("--beep-at", 4)?;
    let span = |a: &str, b: &str| -> Res<std::ops::Range<u64>> { Ok(a.parse()?..b.parse()?) };
    let offs = every("--mic-off", 2).into_iter().map(|v| span(&v[0], &v[1])).collect::<Res<Vec<_>>>()?;
    let titles = every("--window", 4).into_iter().map(|v| Ok((&v[0], span(&v[1], &v[2])?, &v[3])));
    let titles = titles.collect::<Res<Vec<_>>>()?;
    let mut shown: HashMap<&String, (Fake, &String)> = HashMap::new();
    let category = number("--category", 0)? as i32;
    let quiet = if has("--silent") { u64::MAX } else { number("--sound-after", 0)? * 16_000 };
    // звук настоящего звонка играет сам участник: он дочерний процесс
    if let Some(i) = args.iter().position(|a| a == "--run") {
        std::process::Command::new(args.get(i + 1).ok_or("--run ПРОГРАММА")?).args(&args[i + 2..]).spawn()?;
    }
    // звук из дочернего процесса, как у программ на Electron
    if has("--child") {
        let mut rest: Vec<&String> = args.iter().filter(|a| *a != "--child").collect();
        let status = std::process::Command::new(std::env::current_exe()?).args(rest.drain(..)).status()?;
        std::process::exit(status.code().unwrap_or(1));
    }

    let (mut sound, rate): (Box<dyn FnMut() -> i16>, _) = if has("--hear") {
        (Box::new(hear(number("--hear", 0)? as u16)?), VOICE_RATE as u32)
    } else if let Some(path) = text("--voice") {
        (Box::new(voice(path, number("--voice-at", unix_ms() as u64)? as i64)?), VOICE_RATE as u32)
    } else {
        (Box::new(clicks(quiet)), 16_000)
    };
    let _com = Com::init()?;
    let (mic, mut output) = default_endpoints()?;
    if let Some(name) = text("--output") {
        output = output_named(name)?;
    }
    let beep_to = text("--beep-to").map(|name| output_named(name)).transpose()?;
    let _parked = text("--parked").map(|name| parked(name, category)).transpose()?;
    let listened = text("--listens").map(|name| output_named(name)).transpose()?;
    let (mut listened, listens_at) = (listened.map(|endpoint| Source::Output { endpoint }), number("--listens-at", 0)?);
    let mut echo = None;
    let moved = text("--move-to").map_or_else(|| Ok(output.clone()), |name| output_named(name))?;
    let source = Source::Mic { endpoint: mic };
    let mut _own_mic = None;
    if has("--seize-mic") {
        let Source::Mic { endpoint } = &source else { unreachable!() };
        _own_mic = Some(seize(endpoint)?);
    }
    let mut mic = if has("--no-mic") || has("--seize-mic") { None } else { Some(Stream::open(&source)?) };
    let mut player = if has("--no-output") { None } else { Some(Player::open(&output, category, rate)?) };
    let _seized = text("--seize").map(|name| output_named(name).and_then(|id| seize(&id))).transpose()?;
    let mut played: Vec<i16> = Vec::new();
    let (started, started_ms) = (Instant::now(), unix_ms());
    let at = || started.elapsed().as_millis() as usize * rate as usize / 1000;
    while started.elapsed() < Duration::from_secs(seconds) {
        let second = started.elapsed().as_secs();
        if (leave..back).contains(&second) {
            (mic, player) = (None, None);
            // звук идёт дальше без нас, а остаток закрытого буфера не прозвучал
            played.resize(at(), 0);
            (0..rate / 20).for_each(|_| _ = sound());
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if second >= back && back < seconds && player.is_none() && !has("--no-output") {
            player = Some(Player::open(&output, category, rate)?);
            mic = Some(Stream::open(&source)?);
        }
        if second >= move_at && output != moved {
            output.clone_from(&moved);
            drop(player.take());
            played.resize(at(), 0);
            player = Some(Player::open(&output, category, rate)?);
        }
        // сигнал о выключенном микрофоне: программа на миг открывает второе устройство
        if let Some(to) = &beep_to
            && second >= next_beep
        {
            next_beep += 4;
            let to = to.clone();
            std::thread::spawn(move || {
                let _com = Com::init();
                let (mut n, end) = (0u32, Instant::now() + Duration::from_millis(400));
                if let Ok(mut beep) = Player::open(&to, category, 48_000) {
                    while Instant::now() < end {
                        let _ = beep.feed(|| {
                            n += 1;
                            ((n as f32 * 0.0785).sin() * 16_000.0) as i16
                        });
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
            });
        }
        for number in titles.iter().map(|t| t.0) {
            let wanted = titles.iter().find(|t| t.0 == number && t.1.contains(&second)).map(|t| t.2);
            match (wanted, shown.get_mut(number)) {
                (Some(title), None) => _ = shown.insert(number, (Fake::open(title)?, title)),
                (Some(title), Some((window, old))) if *old != title => {
                    window.rename(title);
                    *old = title;
                }
                (None, Some(_)) => _ = shown.remove(number),
                _ => {}
            }
        }
        Fake::pump();
        if !offs.is_empty() {
            let off = offs.iter().any(|span| span.contains(&second));
            if off {
                mic = None;
            } else if mic.is_none() {
                mic = Some(Stream::open(&source)?);
            }
        }
        let retaken = started.elapsed() >= Duration::from_secs(retake);
        if retaken && mic.is_none() {
            mic = Some(Stream::open(&source)?);
        }
        if !retaken && started.elapsed() >= Duration::from_secs(release) && mic.take().is_some() {
            eprintln!("микрофон отпускали с {release} по {:.2} с", started.elapsed().as_secs_f32());
        }
        if second >= listens_at
            && let Some(source) = listened.take()
        {
            echo = Some(Stream::open(&source)?);
        }
        for stream in mic.iter_mut().chain(&mut echo) {
            stream.drain(|_| {})?;
        }
        if let Some(player) = &mut player {
            player.feed(|| {
                let sample = sound();
                played.push(sample);
                sample
            })?;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if let Some(path) = text("--played") {
        let mut bytes = started_ms.to_le_bytes().to_vec();
        bytes.extend(played.iter().flat_map(|s| s.to_le_bytes()));
        std::fs::write(path, bytes)?;
    }
    Ok(())
}
