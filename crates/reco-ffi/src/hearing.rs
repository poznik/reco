//! Проверка звука: пять секунд с микрофона и с устройства вывода. Звук остаётся в памяти.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use reco_core::RATE;
use reco_win::capture::{Source, Stream};
use reco_win::sessions::{default_endpoints, is_active};
use reco_win::system::Com;

const LENGTH: Duration = Duration::from_secs(5);
/// Тише этого — тишина.
const HEARD: f32 = 0.01;

#[derive(Clone, Debug, Default)]
pub struct Shown {
    pub running: bool,
    /// Уровни прямо сейчас: микрофон и звонок.
    pub levels: [f32; 2],
    pub heard: [bool; 2],
    pub done: bool,
    pub error: Option<String>,
}

#[derive(Clone, Default)]
pub struct Test {
    shown: Arc<Mutex<Shown>>,
    sound: Arc<Mutex<Vec<f32>>>,
}

impl Test {
    pub fn shown(&self) -> Shown {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn sound(&self) -> Vec<f32> {
        self.sound.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// `mic` — микрофон из настроек, без него берём тот, что для связи.
    pub fn start(&self, mic: Option<String>) {
        {
            let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
            if shown.running {
                return;
            }
            *shown = Shown { running: true, ..Shown::default() };
        }
        let own = self.clone();
        std::thread::spawn(move || {
            let done = own.run(mic);
            let mut shown = own.shown.lock().unwrap_or_else(PoisonError::into_inner);
            (shown.running, shown.done, shown.levels) = (false, done.is_ok(), [0.0; 2]);
            shown.error = done.err().map(|e| e.to_string());
        });
    }

    fn run(&self, mic: Option<String>) -> reco_win::Result<()> {
        let _com = Com::init()?;
        let (default_mic, output) = default_endpoints()?;
        let mic = mic.filter(|m| is_active(m)).unwrap_or(default_mic);
        let mut streams =
            [Stream::open(&Source::Mic { endpoint: mic })?, Stream::open(&Source::Output { endpoint: output })?];
        let mut sound = vec![0f32; LENGTH.as_secs() as usize * RATE as usize];
        let mut at = [0usize; 2];
        let started = Instant::now();
        while started.elapsed() < LENGTH {
            std::thread::sleep(Duration::from_millis(60));
            for (i, stream) in streams.iter_mut().enumerate() {
                let mut peak = 0f32;
                stream.drain(|packet| {
                    // устройство вывода молчит без пакетов, поэтому место — по часам
                    at[i] = at[i].max((started.elapsed().as_secs_f32() * RATE as f32) as usize).max(packet.pcm.len());
                    let from = at[i] - packet.pcm.len();
                    for (n, s) in packet.pcm.iter().enumerate() {
                        let s = f32::from(*s) / 32768.0;
                        peak = peak.max(s.abs());
                        if let Some(place) = sound.get_mut(from + n) {
                            *place += s;
                        }
                    }
                })?;
                let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
                shown.levels[i] = peak;
                shown.heard[i] |= peak > HEARD;
            }
        }
        *self.sound.lock().unwrap_or_else(PoisonError::into_inner) = sound;
        Ok(())
    }
}
