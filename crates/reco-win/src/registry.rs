//! Реестр: запуск вместе с Windows, тема панели задач, кто пользовался микрофоном.

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_SZ, REG_VALUE_TYPE, RRF_RT_ANY, RegCloseKey, RegDeleteKeyValueW,
    RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW,
};
use windows_core::{HSTRING, PWSTR, Result};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Здесь «Диспетчер задач» отмечает выключенный автозапуск.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const THEME: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const BAR: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const MIC: &str =
    r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone\NonPackaged";

fn read(key: &str, name: &str) -> Option<Vec<u8>> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let mut size = 0u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_ANY, None, None, Some(&mut size)).ok().ok()?;
        let mut data = vec![0u8; size as usize];
        let into = Some(data.as_mut_ptr().cast());
        RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_ANY, None, into, Some(&mut size)).ok().ok()?;
        data.truncate(size as usize);
        Some(data)
    }
}

fn write(key: &str, name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> Result<()> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, &key, &name, kind.0, Some(data.as_ptr().cast()), data.len() as u32).ok()
    }
}

fn delete(key: &str, name: &str) -> Result<()> {
    let done: WIN32_ERROR = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name)) };
    if done == ERROR_FILE_NOT_FOUND { Ok(()) } else { done.ok() }
}

/// Команда, которой Windows запускает Reco при входе. `None` — не запускает.
pub fn autostart(name: &str) -> Option<String> {
    let command = text(RUN, name)?;
    // нечётный первый байт — автозапуск выключен в «Диспетчере задач»
    let disabled = read(APPROVED, name).is_some_and(|d| d.first().is_some_and(|b| b & 1 == 1));
    (!disabled).then_some(command)
}

/// `None` выключает автозапуск.
pub fn set_autostart(name: &str, command: Option<&str>) -> Result<()> {
    let Some(command) = command else { return delete(RUN, name) };
    let wide: Vec<u8> = command.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    write(RUN, name, REG_SZ, &wide)?;
    delete(APPROVED, name)
}

fn text(key: &str, name: &str) -> Option<String> {
    let data = read(key, name)?;
    let wide: Vec<u16> = data.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    Some(String::from_utf16_lossy(&wide).trim_end_matches('\0').to_owned())
}

/// Имена вложенных ключей.
fn inner(key: &str) -> Vec<String> {
    let mut found = Vec::new();
    unsafe {
        let mut open = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), None, KEY_READ, &mut open).is_err() {
            return found;
        }
        for i in 0.. {
            let mut name = [0u16; 512];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(open, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            found.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        let _ = RegCloseKey(open);
    }
    found
}

/// Программа в списке «Приложения» Windows, поставленная установщиком.
#[derive(Clone, Debug)]
pub struct Installed(String);

impl Installed {
    /// Та, что стоит в этой папке. `None` — программу сюда скопировали руками.
    pub fn at(dir: &std::path::Path) -> Option<Self> {
        let same = |path: &str| {
            let path = std::path::Path::new(path.trim_end_matches('\\'));
            path.as_os_str().eq_ignore_ascii_case(dir.as_os_str())
        };
        let mut all = inner(UNINSTALL).into_iter().map(|name| format!("{UNINSTALL}\\{name}"));
        all.find(|key| text(key, "InstallLocation").is_some_and(|p| same(&p))).map(Self)
    }

    pub fn version(&self) -> Option<String> {
        text(&self.0, "DisplayVersion")
    }

    pub fn set_version(&self, version: &str) -> Result<()> {
        let wide: Vec<u8> = version.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        write(&self.0, "DisplayVersion", REG_SZ, &wide)
    }
}

/// Светлая ли панель задач.
pub fn light_taskbar() -> bool {
    read(THEME, "SystemUsesLightTheme").is_some_and(|d| d.first() == Some(&1))
}

/// Стоит ли в левом углу панели задач погода и мини-приложения. По умолчанию стоят.
pub fn taskbar_widgets() -> bool {
    read(BAR, "TaskbarDa").is_none_or(|d| d.first() != Some(&0))
}

/// Программа, которая занимала микрофон.
#[derive(Clone, Debug)]
pub struct MicPast {
    pub exe: String,
    pub path: String,
    /// Когда заняла в последний раз, секунды Unix. 0 — неизвестно.
    pub used: u64,
}

/// Программы, которые занимали микрофон, от недавних к давним. Windows ведёт этот список
/// с пропусками, поэтому он годится только как подсказка.
pub fn mic_history() -> Vec<MicPast> {
    let mut found: Vec<MicPast> = Vec::new();
    for name in inner(MIC) {
        let used = read(&format!("{MIC}\\{name}"), "LastUsedTimeStart");
        let used = used.and_then(|d| Some(u64::from_le_bytes(d.try_into().ok()?))).unwrap_or(0);
        // в имени ключа весь путь, вместо «\» стоит «#»
        let path = name.replace('#', "\\");
        let exe = path.rsplit('\\').next().unwrap_or_default().to_owned();
        if exe.to_ascii_lowercase().ends_with(".exe") {
            found.push(MicPast { exe, path, used: (used / 10_000_000).saturating_sub(11_644_473_600) });
        }
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.used));
    let mut list: Vec<MicPast> = Vec::new();
    for past in found {
        if !list.iter().any(|p| p.exe.eq_ignore_ascii_case(&past.exe)) {
            list.push(past);
        }
    }
    list
}
