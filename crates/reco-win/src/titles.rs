//! Заголовки окон программы: по ним видно, что началась другая встреча.

use std::collections::HashMap;

use windows::Win32::Foundation::{HWND, LPARAM, TRUE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, EnumWindows, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible, MSG, PM_REMOVE, PeekMessageW, SetWindowTextW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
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

/// Окно с заголовком для поддельного созвона: одна точка за краем экрана, фокус не берёт.
pub struct Fake(HWND);

impl Fake {
    pub fn open(title: &str) -> windows_core::Result<Self> {
        let (look, kind) = (WS_POPUP | WS_VISIBLE, WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE);
        let title = HSTRING::from(title);
        unsafe {
            CreateWindowExW(kind, w!("Static"), &title, look, -9000, -9000, 1, 1, None, None, None, None).map(Self)
        }
    }

    pub fn rename(&self, title: &str) {
        let _ = unsafe { SetWindowTextW(self.0, &HSTRING::from(title)) };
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
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

impl Titles {
    /// `root` — главный процесс программы.
    pub fn new(root: u32) -> Self {
        Self { root, own: HashMap::new() }
    }

    /// Видимые окна: номер и заголовок. Чужую программу Windows ради этого не будит.
    pub fn read(&mut self) -> Vec<(u64, String)> {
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
            (len > 0).then(|| (window.0 as u64, String::from_utf16_lossy(&text[..len as usize])))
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
        let _window = Fake::open("Окно этой программы").unwrap();
        let (send, done) = channel();
        // поток окна стоит здесь и сообщений не читает
        std::thread::spawn(move || send.send(Titles::new(std::process::id()).read()));
        assert_eq!(done.recv_timeout(Duration::from_secs(5)), Ok(Vec::new()));
    }
}
