//! Проигрыватель встречи: две дорожки вместе, перемотка, ускорение без изменения голоса.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use reco_core::RATE;
use reco_core::opus_file::{Contents, TrackReader};
use reco_core::stages::TRACKS;
use reco_core::stretch::{Stretch, need};
use reco_win::play::Player;
use reco_win::sessions::default_output;
use reco_win::system::Com;

/// Сколько звука держать готовым.
const AHEAD: usize = RATE as usize / 5;

#[derive(Clone, Debug, Default)]
pub struct Shown {
    pub id: String,
    /// Место и длина, секунды.
    pub at: f64,
    pub total: f64,
    pub on: bool,
    pub rate: f32,
    pub error: Option<String>,
}

pub enum Order {
    Load {
        id: String,
        folder: PathBuf,
        at: f64,
    },
    /// Звук из памяти: проверка записи.
    Sound(Vec<f32>),
    Play(bool),
    Seek(f64),
    Rate(f32),
    Close,
}

pub struct Deck {
    orders: Sender<Order>,
    shown: Arc<Mutex<Shown>>,
}

impl Deck {
    pub fn start() -> Self {
        let (orders, inbox) = channel();
        let shown = Arc::new(Mutex::new(Shown { rate: 1.0, ..Shown::default() }));
        let theirs = shown.clone();
        std::thread::spawn(move || {
            let _com = Com::init();
            Tape::new(theirs).run(&inbox);
        });
        Self { orders, shown }
    }

    pub fn send(&self, order: Order) {
        let _ = self.orders.send(order);
    }

    pub fn shown(&self) -> Shown {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

struct Track {
    path: PathBuf,
    contents: Contents,
    reader: Option<TrackReader>,
}

struct Tape {
    shown: Arc<Mutex<Shown>>,
    tracks: Vec<Track>,
    memory: Vec<f32>,
    total: u64,
    /// Сколько исходного звука уже ушло на обработку.
    at: u64,
    /// Смешанный звук с места `at`.
    mixed: Vec<f32>,
    ready: VecDeque<i16>,
    stretch: Stretch,
    rate: f32,
    player: Option<Player>,
    /// Устройство, на котором играет `player`.
    output: String,
}

impl Tape {
    fn new(shown: Arc<Mutex<Shown>>) -> Self {
        Self {
            shown,
            tracks: Vec::new(),
            memory: Vec::new(),
            total: 0,
            at: 0,
            mixed: Vec::new(),
            ready: VecDeque::new(),
            stretch: Stretch::default(),
            rate: 1.0,
            player: None,
            output: String::new(),
        }
    }

    fn show(&self, change: impl FnOnce(&mut Shown)) {
        change(&mut self.shown.lock().unwrap_or_else(PoisonError::into_inner));
    }

    fn run(mut self, inbox: &Receiver<Order>) {
        loop {
            // на паузе поток спит, устройство закрыто
            let order = if self.player.is_some() {
                match inbox.recv_timeout(Duration::from_millis(30)) {
                    Ok(order) => Some(order),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match inbox.recv() {
                    Ok(order) => Some(order),
                    Err(_) => return,
                }
            };
            if let Some(order) = order {
                self.obey(order);
            }
            if self.player.is_some()
                && let Err(e) = self.feed()
            {
                self.stop(Some(e.to_string()));
            }
        }
    }

    fn obey(&mut self, order: Order) {
        match order {
            Order::Load { id, folder, at } => {
                self.stop(None);
                self.memory.clear();
                self.tracks = TRACKS.iter().filter_map(|name| open(&folder.join(name))).collect();
                self.total = self.tracks.iter().map(|t| t.contents.samples()).max().unwrap_or(0);
                self.seek(at);
                let total = self.total as f64 / f64::from(RATE);
                self.show(|s| (s.id, s.total, s.error) = (id, total, None));
            }
            Order::Sound(sound) => {
                self.stop(None);
                self.tracks.clear();
                (self.total, self.memory) = (sound.len() as u64, sound);
                self.seek(0.0);
                let total = self.total as f64 / f64::from(RATE);
                self.show(|s| (s.id, s.total, s.error) = (String::new(), total, None));
                self.play();
            }
            Order::Play(true) => self.play(),
            Order::Play(false) => {
                // что не успело прозвучать, прозвучит после паузы
                let at = self.heard();
                self.stop(None);
                self.seek(at);
            }
            Order::Seek(at) => {
                self.seek(at);
                self.renew();
            }
            Order::Rate(rate) => {
                let at = self.heard();
                self.rate = rate.clamp(0.5, 3.0);
                self.seek(at);
                self.show(|s| s.rate = rate);
                self.renew();
            }
            Order::Close => {
                self.stop(None);
                self.tracks.clear();
                self.memory.clear();
                self.total = 0;
                self.show(|s| *s = Shown { rate: s.rate, ..Shown::default() });
            }
        }
    }

    fn play(&mut self) {
        if self.total == 0 || self.player.is_some() {
            return;
        }
        if self.at >= self.total {
            self.seek(0.0);
        }
        let open = |d: String| Ok((Player::open(&d, 0, RATE)?, d));
        match default_output().and_then(open) {
            Ok((player, output)) => {
                (self.player, self.output) = (Some(player), output);
                self.show(|s| (s.on, s.error) = (true, None));
            }
            Err(e) => self.stop(Some(e.to_string())),
        }
    }

    /// Играет с нового места или с новой скоростью. «Играет» при этом не гаснет.
    fn renew(&mut self) {
        let Some(player) = &mut self.player else { return };
        let stays = default_output().is_ok_and(|d| d == self.output);
        if !stays || player.clear().is_err() {
            // звук Windows переехал на другое устройство
            self.player = None;
            self.play();
        }
    }

    fn stop(&mut self, error: Option<String>) {
        self.player = None;
        self.show(|s| (s.on, s.error) = (false, error));
    }

    fn seek(&mut self, at: f64) {
        self.at = ((at.max(0.0) * f64::from(RATE)) as u64).min(self.total);
        self.mixed.clear();
        self.ready.clear();
        self.stretch.reset();
        self.tracks.iter_mut().for_each(|t| t.reader = None);
        let at = self.at as f64 / f64::from(RATE);
        self.show(|s| s.at = at);
    }

    /// Место, которое слышно сейчас, секунды.
    fn heard(&self) -> f64 {
        let waiting = self.ready.len() as u32 + self.player.as_ref().map_or(0, Player::queued);
        let ahead = f64::from(waiting) * f64::from(self.rate);
        ((self.at as f64 - ahead) / f64::from(RATE)).max(0.0)
    }

    fn feed(&mut self) -> reco_win::Result<()> {
        while self.ready.len() < AHEAD && self.at < self.total {
            self.step();
        }
        let ready = &mut self.ready;
        if let Some(player) = &mut self.player {
            player.feed(|| ready.pop_front().unwrap_or(0))?;
        }
        let at = self.heard();
        if self.at >= self.total && self.ready.is_empty() {
            // буфер устройства доигрывает конец и тишину после него
            std::thread::sleep(Duration::from_millis(150));
            self.stop(None);
            let total = self.total as f64 / f64::from(RATE);
            self.show(|s| s.at = total);
            return Ok(());
        }
        self.show(|s| s.at = at);
        Ok(())
    }

    /// Готовит следующие 30 мс.
    fn step(&mut self) {
        let from = self.at + self.mixed.len() as u64;
        let to = (self.at + need(self.rate) as u64).min(self.total);
        if from < to {
            let mut sum = vec![0f32; (to - from) as usize];
            for track in &mut self.tracks {
                if track.reader.is_none() {
                    track.reader = TrackReader::open_at(&track.path, &track.contents, from).ok();
                }
                let mut part = Vec::new();
                if let Some(reader) = &mut track.reader {
                    reader.read(from..to, &mut part);
                }
                sum.iter_mut().zip(&part).for_each(|(s, p)| *s += p);
            }
            if let Some(part) = self.memory.get(from as usize..to as usize) {
                sum.copy_from_slice(part);
            }
            self.mixed.append(&mut sum);
        }
        let mut out = Vec::new();
        let used = self.stretch.step(&self.mixed, self.rate, &mut out).clamp(1, self.mixed.len().max(1));
        self.mixed.drain(..used.min(self.mixed.len()));
        self.at += used as u64;
        self.ready.extend(out.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16));
    }
}

fn open(path: &Path) -> Option<Track> {
    let contents = Contents::read(path).ok()?;
    Some(Track { path: path.to_owned(), contents, reader: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use reco_core::opus_file::{NORMAL, TrackWriter};

    #[test]
    fn перемотка_смешивает_обе_дорожки() {
        let dir = std::env::temp_dir().join(format!("reco-deck-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // первая звучит в начале, вторая — в конце и длиннее
        for (n, (name, seconds, loud)) in [(TRACKS[0], 4, 0..2), (TRACKS[1], 6, 4..6)].into_iter().enumerate() {
            let tone = |i: usize| {
                let on = loud.contains(&(i / RATE as usize));
                if on { ((i as f32 * 0.1).sin() * 9_000.0) as i16 } else { 0 }
            };
            let pcm: Vec<i16> = (0..RATE as usize * seconds).map(tone).collect();
            let mut w = TrackWriter::create(&dir.join(name), n as u32 + 1, NORMAL).unwrap();
            w.write(&pcm).unwrap();
            w.finish().unwrap();
        }
        let mut tape = Tape::new(Arc::default());
        tape.obey(Order::Load { id: "x".into(), folder: dir.clone(), at: 1.0 });
        assert_eq!((tape.total, tape.at), (u64::from(RATE) * 6, u64::from(RATE)));
        let loudness = |tape: &mut Tape| {
            (0..10).for_each(|_| tape.step());
            let sum: f64 = tape.ready.drain(..).map(|s| f64::from(s).abs()).sum();
            sum / 10.0
        };
        assert!(loudness(&mut tape) > 1e5);
        tape.seek(3.0);
        assert!(loudness(&mut tape) < 1e4);
        tape.rate = 1.5;
        tape.seek(4.5);
        assert!(loudness(&mut tape) > 1e5);
        while tape.at < tape.total {
            tape.step();
        }
        assert_eq!(tape.at, tape.total);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
