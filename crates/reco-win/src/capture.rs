//! Захват звука: микрофон, программа или устройство вывода целиком.

use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{E_OUTOFMEMORY, HANDLE};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVE_FORMAT_PCM,
    WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::{BLOB, CLSCTX_ALL, IAgileObject, IAgileObject_Impl};
use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW};
use windows::Win32::System::Variant::VT_BLOB;
use windows_core::{Error, HRESULT, HSTRING, Interface, Ref, Result, implement, w};

use crate::sessions::enumerator;
use crate::system::{Com, Signal};

/// Частота, в которой просим звук у Windows: преобразует она сама.
pub const RATE: u32 = 16_000;
/// Запас на случай, если поток записи задержится.
const BUFFER: i64 = 10_000_000; // 1 с
const E_TIMEOUT: HRESULT = HRESULT(0x8007_05B4_u32 as i32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Mic {
        endpoint: String,
    },
    /// Звук программы вместе с дочерними процессами.
    App {
        root: u32,
    },
    /// Всё, что играет устройство вывода.
    Output {
        endpoint: String,
    },
}

pub(crate) fn format() -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

pub(crate) const CONVERT: u32 = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

/// Пакет звука. `time` — часы системы в единицах 100 нс, если Windows им доверяет.
pub struct Packet<'a> {
    pub time: Option<i64>,
    pub pcm: &'a [i16],
    pub discontinuity: bool,
}

/// Захват одного источника в отдельном потоке.
///
/// Микрофон и устройство вывода Windows хранит секунду, звук программы — только 30 мс
/// при любом запрошенном буфере, остальное теряется без ошибки. Поэтому звук сразу
/// уходит в память: запись может ждать диск или Windows сколько угодно.
pub struct Stream(Pump);

impl Stream {
    /// Возвращается сразу: устройство открывает поток захвата, ошибку отдаст [`Stream::drain`].
    pub fn open(source: &Source) -> Result<Self> {
        Pump::start(source.clone()).map(Self)
    }

    /// Отдаёт всё, что накопилось.
    pub fn drain(&mut self, sink: impl FnMut(Packet)) -> Result<()> {
        self.0.drain(sink)
    }

    /// Устройство открылось; отвечает «да» один раз.
    pub fn opened(&mut self) -> bool {
        std::mem::take(&mut self.0.lock().opened)
    }
}

struct Reader {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    zeros: Vec<i16>,
}

impl Reader {
    fn open(client: IAudioClient, flags: u32, event: Option<&Signal>) -> Result<Self> {
        unsafe {
            let flags = flags | CONVERT | event.map_or(0, |_| AUDCLNT_STREAMFLAGS_EVENTCALLBACK);
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER, 0, &format(), None)?;
            if let Some(event) = event {
                client.SetEventHandle(event.raw())?;
            }
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self { client, capture, zeros: Vec::new() })
        }
    }

    fn drain(&mut self, mut sink: impl FnMut(Packet)) -> Result<()> {
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags, mut qpc) = (std::ptr::null_mut(), 0u32, 0u32, 0u64);
                self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))?;
                let n = frames as usize;
                let has = |flag: i32| flags & flag as u32 != 0;
                let pcm = if has(AUDCLNT_BUFFERFLAGS_SILENT.0) || data.is_null() {
                    self.zeros.resize(self.zeros.len().max(n), 0);
                    &self.zeros[..n]
                } else {
                    std::slice::from_raw_parts(data.cast::<i16>(), n)
                };
                let time = (qpc != 0 && !has(AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0)).then_some(qpc as i64);
                sink(Packet { time, pcm, discontinuity: has(AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0) });
                self.capture.ReleaseBuffer(frames)?;
            }
        }
        Ok(())
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

/// Как часто забираем звук, о котором Windows не сообщает событием.
const POLL_MS: u32 = 100;

/// Пакеты, которые поток забрал у Windows и ещё не отдал.
#[derive(Default)]
struct Queue {
    packets: Vec<(Option<i64>, usize, bool)>,
    pcm: Vec<i16>,
    opened: bool,
    error: Option<HRESULT>,
}

struct Pump {
    stop: Arc<AtomicBool>,
    event: Arc<Signal>,
    queue: Arc<Mutex<Queue>>,
    spare: Queue,
    thread: Option<JoinHandle<()>>,
}

impl Pump {
    fn start(source: Source) -> Result<Self> {
        let (stop, event, queue) =
            (Arc::new(AtomicBool::new(false)), Arc::new(Signal::new()?), Arc::new(Mutex::new(Queue::default())));
        let (stop2, event2, queue2) = (stop.clone(), event.clone(), queue.clone());
        let thread = std::thread::Builder::new()
            .name("захват звука".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let _com = Com::init();
                if let Err(e) = pump(&source, &stop2, &event2, &queue2) {
                    queue2.lock().unwrap_or_else(|e| e.into_inner()).error = Some(e.code());
                }
            })
            .map_err(|_| Error::from_hresult(E_OUTOFMEMORY))?;
        Ok(Self { stop, event, queue, spare: Queue::default(), thread: Some(thread) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn drain(&mut self, mut sink: impl FnMut(Packet)) -> Result<()> {
        // под замком только обмен: поток захвата ждать не должен
        let mut spare = std::mem::take(&mut self.spare);
        {
            let mut queue = self.lock();
            spare.opened = queue.opened;
            std::mem::swap(&mut spare, &mut *queue);
            queue.opened = spare.opened;
        }
        let mut at = 0;
        for &(time, len, discontinuity) in &spare.packets {
            sink(Packet { time, pcm: &spare.pcm[at..at + len], discontinuity });
            at += len;
        }
        spare.packets.clear();
        spare.pcm.clear();
        // после долгой задержки лишнюю память возвращаем
        spare.pcm.shrink_to(RATE as usize / 2);
        let error = spare.error.take();
        self.spare = spare;
        error.map_or(Ok(()), |code| Err(Error::from_hresult(code)))
    }
}

/// Тело потока захвата: открывает источник и забирает звук, пока не попросят остановиться.
fn pump(source: &Source, stop: &AtomicBool, event: &Signal, queue: &Mutex<Queue>) -> Result<()> {
    let app = matches!(source, Source::App { .. });
    let mut reader = match source {
        Source::Mic { endpoint } => Reader::open(activate(endpoint)?, 0, None)?,
        Source::Output { endpoint } => Reader::open(activate(endpoint)?, AUDCLNT_STREAMFLAGS_LOOPBACK, None)?,
        Source::App { root } => Reader::open(activate_app(*root)?, AUDCLNT_STREAMFLAGS_LOOPBACK, Some(event))?,
    };
    let _priority = app.then(AudioPriority::raise);
    let lock = || queue.lock().unwrap_or_else(|e| e.into_inner());
    lock().opened = true;
    while !stop.load(Ordering::Relaxed) {
        event.wait(Some(if app { 200 } else { POLL_MS }));
        let mut q = lock();
        reader.drain(|p| {
            q.packets.push((p.time, p.pcm.len(), p.discontinuity));
            q.pcm.extend_from_slice(p.pcm);
        })?;
    }
    Ok(())
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.event.set();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Приоритет мультимедиа: поток успевает забрать звук и при полной загрузке процессора.
struct AudioPriority(Option<HANDLE>);

impl AudioPriority {
    fn raise() -> Self {
        let mut index = 0;
        Self(unsafe { AvSetMmThreadCharacteristicsW(w!("Audio"), &mut index) }.ok())
    }
}

impl Drop for AudioPriority {
    fn drop(&mut self) {
        if let Some(handle) = self.0 {
            let _ = unsafe { AvRevertMmThreadCharacteristics(handle) };
        }
    }
}

pub(crate) fn activate(endpoint: &str) -> Result<IAudioClient> {
    unsafe { enumerator()?.GetDevice(&HSTRING::from(endpoint))?.Activate(CLSCTX_ALL, None) }
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct Done(Arc<Signal>);

impl IAgileObject_Impl for Done_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        self.0.set();
        Ok(())
    }
}

fn activate_app(root: u32) -> Result<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: root,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    let blob = BLOB { cbSize: size_of_val(&params) as u32, pBlobData: (&raw mut params).cast() };
    // ManuallyDrop: память параметров наша, освобождать её Windows не должна
    let value = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 { blob },
                ..Default::default()
            }),
        },
    });
    let done = Arc::new(Signal::new()?);
    let handler: IActivateAudioInterfaceCompletionHandler = Done(done.clone()).into();
    unsafe {
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*value),
            &handler,
        )?;
        if !done.wait(Some(5_000)) {
            // параметры ещё могут понадобиться Windows: оставляем их жить
            std::mem::forget(handler);
            return Err(Error::from_hresult(E_TIMEOUT));
        }
        let (mut code, mut client) = (HRESULT(0), None);
        operation.GetActivateResult(&mut code, &mut client)?;
        code.ok()?;
        client.ok_or_else(Error::empty)?.cast()
    }
}
