//! Воспроизведение: записи в окне и тестовый сигнал для поддельного созвона.

use windows::Win32::Media::Audio::{
    AUDCLNT_E_UNSUPPORTED_FORMAT, AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED, AUDIO_STREAM_CATEGORY,
    AudioClientProperties, IAudioClient, IAudioClient2, IAudioRenderClient, WAVEFORMATEX,
};
use windows_core::{Interface, Result};

use crate::capture::{CONVERT, activate, format};

pub struct Player {
    client: IAudioClient,
    render: IAudioRenderClient,
    size: u32,
    started: bool,
}

impl Player {
    /// `category` — к какому звуку Windows относит поток: 0 — обычный, 3 — связь.
    pub fn open(endpoint: &str, category: i32, rate: u32) -> Result<Self> {
        unsafe {
            let client = activate(endpoint)?;
            let properties = AudioClientProperties {
                cbSize: size_of::<AudioClientProperties>() as u32,
                eCategory: AUDIO_STREAM_CATEGORY(category),
                ..Default::default()
            };
            client.cast::<IAudioClient2>()?.SetClientProperties(&properties)?;
            let format = WAVEFORMATEX { nSamplesPerSec: rate, nAvgBytesPerSec: rate * 2, ..format() };
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, CONVERT, 2_000_000, 0, &format, None)?;
            let (render, size) = (client.GetService()?, client.GetBufferSize()?);
            Ok(Self { client, render, size, started: false })
        }
    }

    /// Дополняет буфер; `next` выдаёт очередной отсчёт.
    pub fn feed(&mut self, mut next: impl FnMut() -> i16) -> Result<()> {
        unsafe {
            let free = self.size - self.client.GetCurrentPadding()?;
            if free > 0 {
                let data = self.render.GetBuffer(free)?.cast::<i16>();
                std::slice::from_raw_parts_mut(data, free as usize).fill_with(&mut next);
                self.render.ReleaseBuffer(free, 0)?;
            }
            if !self.started {
                self.client.Start()?;
                self.started = true;
            }
        }
        Ok(())
    }
}

impl Player {
    /// Останавливает вывод, но не закрывает: сеанс на устройстве остаётся.
    pub fn stop(&mut self) -> Result<()> {
        self.started = false;
        unsafe { self.client.Stop() }
    }

    /// Забывает звук, который ещё не прозвучал. Устройство остаётся открытым: наушники Bluetooth
    /// открываются до двух секунд, и всё это время тихо.
    pub fn clear(&mut self) -> Result<()> {
        self.stop()?;
        unsafe { self.client.Reset() }
    }

    /// Сколько отсчётов уже отдано, но ещё не прозвучало.
    pub fn queued(&self) -> u32 {
        unsafe { self.client.GetCurrentPadding().unwrap_or(0) }
    }
}

/// Забирает устройство целиком, как программы в монопольном режиме. Остальным оно недоступно, пока жив ответ.
/// Звук микрофона остаётся в буфере Windows, его никто не читает.
pub fn seize(endpoint: &str) -> Result<impl Sized + use<>> {
    let client = activate(endpoint)?;
    let formats = [(2, 48_000), (1, 48_000), (2, 44_100), (1, 44_100), (1, 16_000)].map(|(channels, rate)| {
        let align = channels * 2;
        let bytes = rate * u32::from(align);
        WAVEFORMATEX {
            nChannels: channels,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: bytes,
            nBlockAlign: align,
            ..format()
        }
    });
    unsafe {
        let fits = |f: &&WAVEFORMATEX| client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, *f, None).is_ok();
        let format = formats.iter().find(fits).ok_or(AUDCLNT_E_UNSUPPORTED_FORMAT)?;
        let mut period = 0;
        client.GetDevicePeriod(Some(&mut period), None)?;
        client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, 0, period, period, format, None)?;
        client.Start()?;
    }
    Ok(client)
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}
