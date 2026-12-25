//! Заголовки окон программы: по ним видно, что началась другая встреча.

use std::collections::HashMap;

use windows::Win32::Foundation::{HWND, LPARAM, TRUE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetWindow,
    GetWindowLongW, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, MSG, PM_REMOVE,
    PeekMessageW, SW_SHOWNOACTIVATE, SetWindowTextW, ShowWindow, WINDOW_EX_STYLE, WS_CAPTION, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows_core::{BOOL, HSTRING, w};

use crate::process::Processes;

/// Окна одной программы. Помнит, какие процессы чьи: снимок процессов стоит 5 мс, а сам обход окон меньше одной.
pub struct Titles {
    root: u32,
    own: HashMap<u32, bool>,
}

unsafe extern "system" fn collect(window: HWND, found: LPARAM) -> BOOL {
    let found = unsafe { &mut *(found.0 as *mut Vec<(HWND, u32)>) };
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut pid));
        // у своего окна заголовок спрашивают сообщением, и поток записи встал бы, пока занят поток окна:
        // при выходе они ждали бы друг друга
        if pid != std::process::id() && IsWindowVisible(window).as_bool() && GetWindowTextLengthW(window) > 0 {
            found.push((window, pid));
        }
    }
    TRUE
}

/// Видимое окно программы.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub id: u64,
    pub title: String,
    /// Подсказка, меню, панелька: на такое окно не переключиться, и о теме встречи оно не говорит.
    pub service: bool,
}

/// Окно, которого нет в Alt+Tab: панелька, окно без фокуса или вспомогательное окно без полосы заголовка.
/// Стиль и владельца Windows отдаёт сама, программу это не будит.
fn is_service(window: HWND) -> bool {
    let (style, extra) = unsafe { (GetWindowLongW(window, GWL_STYLE), GetWindowLongW(window, GWL_EXSTYLE)) };
    let has = |flags: i32, wanted: u32| flags as u32 & wanted == wanted;
    let owned = unsafe { GetWindow(window, GW_OWNER) }.is_ok_and(|w| !w.is_invalid());
    has(extra, WS_EX_TOOLWINDOW.0) || has(extra, WS_EX_NOACTIVATE.0) || owned && !has(style, WS_CAPTION.0)
}

/// Окно с заголовком для поддельного созвона: за краем экрана, без фокуса и кнопки на панели задач.
pub struct Fake {
    owner: HWND,
    window: HWND,
}

impl Fake {
    /// `service` — всплывающее окно, каким программы показывают меню и подсказки.
    pub fn open(title: &str, service: bool) -> windows_core::Result<Self> {
        let (look, kind) =
            if service { (WS_POPUP, WS_EX_NOACTIVATE) } else { (WS_POPUP | WS_CAPTION, WINDOW_EX_STYLE(0)) };
        let open = |kind, title: &HSTRING, look, owner| unsafe {
            CreateWindowExW(kind, w!("Static"), title, look, -9000, -9000, 1, 1, owner, None, None, None)
        };
        // у окна с владельцем нет кнопки на панели задач
        let owner = open(WINDOW_EX_STYLE(0), &HSTRING::new(), WS_POPUP, None)?;
        let fake = Self { owner, window: open(kind, &HSTRING::from(title), look, Some(owner))? };
        // показанное сразу окно забрало бы фокус у того, с чем работает человек
        let _ = unsafe { ShowWindow(fake.window, SW_SHOWNOACTIVATE) };
        Ok(fake)
    }

    pub fn rename(&self, title: &str) {
        let _ = unsafe { SetWindowTextW(self.window, &HSTRING::from(title)) };
    }

    /// Отвечает Windows, что программа жива.
    pub fn pump() {
        let mut message = MSG::default();
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        // вместе с владельцем закрывается и окно
        let _ = unsafe { DestroyWindow(self.owner) };
    }
}

impl Titles {
    /// `root` — главный процесс программы.
    pub fn new(root: u32) -> Self {
        Self { root, own: HashMap::new() }
    }

    /// Видимые окна с заголовком. Чужую программу Windows ради этого не будит.
    pub fn read(&mut self) -> Vec<Shown> {
        let mut found: Vec<(HWND, u32)> = Vec::with_capacity(64);
        let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut found as *mut _ as isize)) };
        if found.iter().any(|(_, pid)| !self.own.contains_key(pid)) {
            let Ok(all) = Processes::snapshot() else { return Vec::new() };
            // номера закрытых процессов Windows раздаёт заново
            self.own = found
                .iter()
                .map(|&(_, pid)| (pid, pid == self.root || all.app_of(pid).is_some_and(|a| a.root == self.root)))
                .collect();
        }
        let mut text = [0u16; 300];
        let own = found.into_iter().filter(|(_, pid)| self.own.get(pid) == Some(&true));
        own.filter_map(|(window, _)| {
            let len = unsafe { GetWindowTextW(window, &mut text) };
            let title = (len > 0).then(|| String::from_utf16_lossy(&text[..len as usize]))?;
            Some(Shown { id: window.0 as u64, title, service: is_service(window) })
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::*;

    #[test]
    fn своё_занятое_окно_не_останавливает_обход() {
        let _window = Fake::open("Окно этой программы", false).unwrap();
        let (send, done) = channel();
        // поток окна стоит здесь и сообщений не читает
        std::thread::spawn(move || send.send(Titles::new(std::process::id()).read()));
        assert_eq!(done.recv_timeout(Duration::from_secs(5)), Ok(Vec::new()));
    }
}
