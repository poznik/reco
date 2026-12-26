//! Мелочи Windows: COM, событие, часы, расход процесса.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, SYSTEMTIME, WAIT_OBJECT_0};
use windows::Win32::Networking::NetworkListManager::{
    INetworkCostManager, NLM_CONNECTION_COST_FIXED, NLM_CONNECTION_COST_OVERDATALIMIT, NLM_CONNECTION_COST_ROAMING,
    NLM_CONNECTION_COST_VARIABLE, NetworkListManager,
};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2,
};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime, GetTickCount64, OSVERSIONINFOW};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetProcessTimes, INFINITE, SetEvent, WaitForSingleObject,
};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
use windows_core::{BOOL, HSTRING, Result};

/// COM для текущего потока.
pub struct Com(());

impl Com {
    pub fn init() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self(()))
    }

    /// Для потока с окнами.
    pub fn for_windows() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self(()))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

/// Событие Windows с автосбросом: будит ожидающий поток.
pub struct Signal(HANDLE);

unsafe impl Send for Signal {}
unsafe impl Sync for Signal {}

impl Signal {
    pub fn new() -> Result<Self> {
        Ok(Self(unsafe { CreateEventW(None, false, false, None)? }))
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }

    pub fn set(&self) {
        let _ = unsafe { SetEvent(self.0) };
    }

    /// Ждёт сигнала; `None` — без ограничения. Возвращает, был ли сигнал.
    pub fn wait(&self, ms: Option<u32>) -> bool {
        unsafe { WaitForSingleObject(self.0, ms.unwrap_or(INFINITE)) == WAIT_OBJECT_0 }
    }
}

impl Drop for Signal {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Часы системы в единицах 100 нс — те же, по которым Windows метит пакеты звука.
pub fn now() -> i64 {
    let (mut count, mut freq) = (0i64, 0i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut freq);
    }
    (i128::from(count) * 10_000_000 / i128::from(freq.max(1))) as i64
}

fn ticks(t: FILETIME) -> i64 {
    ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) as i64
}

/// Сколько миллисекунд компьютер проспал с загрузки. Растёт — значит, был сон.
pub fn slept_ms() -> u64 {
    let mut awake = 0u64;
    unsafe {
        let _ = QueryUnbiasedInterruptTime(&mut awake);
        GetTickCount64().saturating_sub(awake / 10_000)
    }
}

/// Сколько мы ждём кого-то, без сна компьютера: спали тогда оба, и проснувшийся Reco не должен
/// принять это за зависание. Счётчик Windows здесь не годится: сон S0 он учитывает только после пробуждения.
pub struct Waited {
    total: Duration,
    last: Instant,
}

impl Waited {
    /// Больше между шагами проходит, только если Reco сам стоял.
    const STEP: Duration = Duration::from_secs(5);

    pub fn new() -> Self {
        Self { total: Duration::ZERO, last: Instant::now() }
    }

    /// Прибавляет время с прошлого шага и отвечает, сколько набралось. Звать чаще, чем раз в [`Waited::STEP`].
    pub fn step(&mut self) -> Duration {
        let now = Instant::now();
        self.add(now - self.last);
        self.last = now;
        self.total
    }

    fn add(&mut self, passed: Duration) {
        self.total += passed.min(Self::STEP);
    }
}

impl Default for Waited {
    fn default() -> Self {
        Self::new()
    }
}

/// Номер сборки Windows.
pub fn windows_build() -> u32 {
    let mut v = OSVERSIONINFOW { dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32, ..Default::default() };
    let _ = unsafe { RtlGetVersion(&mut v) };
    v.dwBuildNumber
}

/// Сколько мегабайт свободно на диске с этой папкой.
pub fn free_mb(dir: &std::path::Path) -> Option<u64> {
    let mut free = 0u64;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir.as_os_str()), Some(&mut free), None, None).ok()? };
    Some(free / (1024 * 1024))
}

/// Платит ли человек за объём: раздача с телефона, тариф с лимитом, роуминг. Нужен [`Com`].
pub fn metered() -> bool {
    let limited = NLM_CONNECTION_COST_FIXED.0
        | NLM_CONNECTION_COST_VARIABLE.0
        | NLM_CONNECTION_COST_OVERDATALIMIT.0
        | NLM_CONNECTION_COST_ROAMING.0;
    let mut cost = 0;
    let asked = unsafe {
        CoCreateInstance::<_, INetworkCostManager>(&NetworkListManager, None, CLSCTX_ALL)
            .and_then(|m| m.GetCost(&mut cost, std::ptr::null()))
    };
    asked.is_ok() && cost & limited as u32 != 0
}

/// Секунды Unix.
pub fn unix_now() -> u64 {
    unix_ms() / 1000
}

pub fn unix_ms() -> u64 {
    std::time::SystemTime::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis() as u64)
}

/// Местное время и сдвиг от UTC в минутах.
#[derive(Clone, Copy, Debug)]
pub struct Local {
    pub time: SYSTEMTIME,
    pub offset_min: i32,
}

impl Local {
    pub fn now() -> Self {
        unsafe { Self::from_pair(GetLocalTime(), GetSystemTime()) }
    }

    pub fn from_unix_ms(ms: u64) -> Self {
        let ticks = (ms + 11_644_473_600_000) * 10_000;
        let time = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
        let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
        unsafe {
            let _ = FileTimeToSystemTime(&time, &mut utc);
            let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut local);
        }
        Self::from_pair(local, utc)
    }

    fn from_pair(local: SYSTEMTIME, utc: SYSTEMTIME) -> Self {
        unsafe {
            let (mut a, mut b) = (FILETIME::default(), FILETIME::default());
            let _ = SystemTimeToFileTime(&local, &mut a);
            let _ = SystemTimeToFileTime(&utc, &mut b);
            let offset_min = ((ticks(a) - ticks(b)) as f64 / 600_000_000.0).round() as i32;
            Self { time: local, offset_min }
        }
    }

    pub fn iso(&self) -> String {
        let t = &self.time;
        let (sign, off) = (if self.offset_min < 0 { '-' } else { '+' }, self.offset_min.abs());
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}{sign}{:02}:{:02}",
            t.wYear,
            t.wMonth,
            t.wDay,
            t.wHour,
            t.wMinute,
            t.wSecond,
            t.wMilliseconds,
            off / 60,
            off % 60
        )
    }

    /// Имя папки встречи.
    pub fn folder(&self) -> String {
        let t = &self.time;
        format!("{:04}.{:02}.{:02}-{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute)
    }

    pub fn clock(&self) -> String {
        let t = &self.time;
        format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
    }
}

/// Расход текущего процесса.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub cpu_ms: f64,
    /// Собственная память, выделенная процессу.
    pub private_mb: f64,
    /// Собственная память, которая сейчас в ОЗУ: её показывает «Диспетчер задач».
    pub in_ram_mb: f64,
    /// Самое большое за всё время, вместе с отображёнными файлами.
    pub peak_mb: f64,
}

pub fn usage() -> Usage {
    const MB: f64 = 1024.0 * 1024.0;
    unsafe {
        let me = GetCurrentProcess();
        let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
        let _ = GetProcessTimes(me, &mut created, &mut exited, &mut kernel, &mut user);
        let size = size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
        let mut mem = PROCESS_MEMORY_COUNTERS_EX2 { cb: size, ..Default::default() };
        let _ = GetProcessMemoryInfo(me, (&raw mut mem).cast::<PROCESS_MEMORY_COUNTERS>(), size);
        Usage {
            cpu_ms: (ticks(kernel) + ticks(user)) as f64 / 10_000.0,
            private_mb: mem.PrivateUsage as f64 / MB,
            in_ram_mb: mem.PrivateWorkingSetSize as f64 / MB,
            peak_mb: (mem.PeakWorkingSetSize as f64 / MB).round(),
        }
    }
}

static QUIT: OnceLock<(Arc<Signal>, std::sync::atomic::AtomicBool)> = OnceLock::new();

/// Ctrl+C и закрытие окна консоли будят `signal` вместо мгновенного выхода.
pub fn catch_ctrl_c(signal: &Arc<Signal>) -> Result<()> {
    unsafe extern "system" fn handler(_: u32) -> BOOL {
        if let Some((signal, flag)) = QUIT.get() {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            signal.set();
            // при закрытии окна Windows завершит процесс, как только обработчик вернётся
            std::thread::sleep(std::time::Duration::from_secs(4));
        }
        true.into()
    }
    let _ = QUIT.set((signal.clone(), false.into()));
    unsafe { SetConsoleCtrlHandler(Some(handler), true) }
}

pub fn quit_requested() -> bool {
    QUIT.get().is_some_and(|(_, flag)| flag.load(std::sync::atomic::Ordering::SeqCst))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn сон_в_ожидание_не_входит() {
        let mut waited = Waited::new();
        (0..200).for_each(|_| waited.add(Duration::from_secs(1)));
        waited.add(Duration::from_secs(8 * 3600));
        assert_eq!(waited.total, Duration::from_secs(205));
        (0..100).for_each(|_| waited.add(Duration::from_secs(1)));
        assert!(waited.step() >= Duration::from_secs(305));
    }
}
