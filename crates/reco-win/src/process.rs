//! Какой программе принадлежит процесс, который занял микрофон.

use std::collections::{HashMap, HashSet};
use std::os::windows::io::IntoRawHandle;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Foundation::{
    CloseHandle, FILETIME, HANDLE, HWND, LPARAM, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
};
use windows_core::{BOOL, PWSTR, Result};

/// Встроенный Edge работает внутри чужих программ: сам по себе ничего не значит.
const EMBEDDED: &str = "msedgewebview2.exe";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct App {
    /// Главный процесс: его дерево и записываем.
    pub root: u32,
    pub exe: String,
}

struct Entry {
    parent: u32,
    exe: String,
}

/// Снимок процессов.
pub struct Processes(HashMap<u32, Entry>);

impl Processes {
    pub fn snapshot() -> Result<Self> {
        let mut map = HashMap::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
            let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut next = Process32FirstW(snap, &mut e);
            while next.is_ok() {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                let exe = String::from_utf16_lossy(&e.szExeFile[..len]);
                map.insert(e.th32ProcessID, Entry { parent: e.th32ParentProcessID, exe });
                next = Process32NextW(snap, &mut e);
            }
            let _ = CloseHandle(snap);
        }
        Ok(Self(map))
    }

    /// Родитель, если он жив. Windows раздаёт номера повторно, поэтому «родитель»,
    /// запущенный позже ребёнка, — посторонний процесс.
    fn parent(&self, pid: u32) -> Option<u32> {
        let parent = self.0.get(&pid)?.parent;
        if parent == 0 || parent == pid || !self.0.contains_key(&parent) {
            return None;
        }
        match (created(parent), created(pid)) {
            (Some(p), Some(c)) if p > c => None,
            _ => Some(parent),
        }
    }

    pub fn exe(&self, pid: u32) -> Option<&str> {
        self.0.get(&pid).map(|e| e.exe.as_str())
    }

    /// Программа, которой принадлежит процесс.
    pub fn app_of(&self, pid: u32) -> Option<App> {
        let mut root = pid;
        while self.0.get(&root)?.exe.eq_ignore_ascii_case(EMBEDDED) {
            let Some(parent) = self.parent(root) else { break };
            root = parent;
        }
        while let Some(parent) = self.parent(root) {
            if !self.0[&parent].exe.eq_ignore_ascii_case(&self.0[&root].exe) {
                break;
            }
            root = parent;
        }
        Some(App { root, exe: self.0[&root].exe.clone() })
    }

    /// Процесс и все его потомки.
    pub fn tree(&self, root: u32) -> HashSet<u32> {
        let mut tree = HashSet::from([root]);
        loop {
            let before = tree.len();
            let children = self.0.iter().filter(|(pid, e)| tree.contains(&e.parent) && !tree.contains(pid));
            let fresh: Vec<u32> = children.map(|(&pid, _)| pid).filter(|&pid| self.parent(pid).is_some()).collect();
            tree.extend(fresh);
            if tree.len() == before {
                return tree;
            }
        }
    }
}

fn created(pid: u32) -> Option<u64> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let [mut c, mut e, mut k, mut u] = [FILETIME::default(); 4];
        let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u);
        let _ = CloseHandle(h);
        ok.ok()?;
        Some((u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime))
    }
}

/// Полный путь к файлу процесса.
fn path_of(pid: u32) -> Option<PathBuf> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut name, mut len) = ([0u16; 1024], 1024);
        let got = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(name.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        got.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&name[..len as usize])))
    }
}

/// Работающие процессы, чей файл лежит в этой папке или глубже.
pub fn within(dir: &Path) -> Vec<(u32, PathBuf)> {
    let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    let dir = lower(dir);
    let pids = Processes::snapshot().map(|p| p.0.into_keys().collect::<Vec<_>>()).unwrap_or_default();
    pids.into_iter().filter_map(|pid| Some((pid, path_of(pid)?))).filter(|(_, p)| lower(p).starts_with(&dir)).collect()
}

/// Закрывает окна программы так же, как крестик в углу, если их заголовок начинается с этих слов.
/// Спрятанные тоже: у WinUI есть и служебные окна, поэтому нужен заголовок. Возвращает заголовки закрытых.
pub fn close_windows(pid: u32, title: &str) -> Vec<String> {
    struct Search<'a> {
        pid: u32,
        title: &'a str,
        closed: Vec<String>,
    }
    unsafe extern "system" fn one(window: HWND, search: LPARAM) -> BOOL {
        let search = unsafe { &mut *(search.0 as *mut Search) };
        let (mut owner, mut text) = (0, [0u16; 128]);
        unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
        if owner == search.pid {
            let length = unsafe { GetWindowTextW(window, &mut text) }.max(0) as usize;
            let title = String::from_utf16_lossy(&text[..length]);
            if title.starts_with(search.title)
                && unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok()
            {
                search.closed.push(title);
            }
        }
        TRUE
    }
    let mut search = Search { pid, title, closed: Vec::new() };
    let _ = unsafe { EnumWindows(Some(one), LPARAM(&raw mut search as isize)) };
    search.closed
}

/// Следит, что процесс ещё работает.
pub struct Alive(HANDLE);

unsafe impl Send for Alive {}

impl Alive {
    pub fn open(pid: u32) -> Result<Self> {
        Ok(Self(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid)? }))
    }

    /// С правом узнать код выхода и остановить.
    pub fn own(pid: u32) -> Result<Self> {
        let rights = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE;
        Ok(Self(unsafe { OpenProcess(rights, false, pid)? }))
    }

    /// Следит за процессом, который запустили сами.
    pub fn from(child: std::process::Child) -> Self {
        Self(HANDLE(child.into_raw_handle()))
    }

    /// Ждёт конца процесса. `false` — не дождался.
    pub fn wait(&self, limit: Duration) -> bool {
        unsafe { WaitForSingleObject(self.0, limit.as_millis() as u32) == WAIT_OBJECT_0 }
    }

    /// Код выхода закончившегося процесса.
    pub fn code(&self) -> Option<u32> {
        let mut code = 0;
        (!self.check() && unsafe { GetExitCodeProcess(self.0, &mut code) }.is_ok()).then_some(code)
    }

    pub fn kill(&self) {
        let _ = unsafe { TerminateProcess(self.0, 1) };
        self.wait(Duration::from_secs(10));
    }

    pub fn check(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_TIMEOUT }
    }
}

impl Drop for Alive {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}
