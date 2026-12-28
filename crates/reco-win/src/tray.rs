//! Значок в трее: меню, уведомления, просьбы от второго запуска, завершение Windows.
//!
//! Одно невидимое окно на поток. Всё, что решает программа, она получает через [`App`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::{
    TASKDIALOG_BUTTON, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TD_WARNING_ICON, TDF_ALLOW_DIALOG_CANCELLATION,
    TaskDialogIndirect,
};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NIM_SETVERSION, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{HSTRING, PCSTR, PCWSTR, Result, w};

const CLASS: PCWSTR = w!("RecoTray");
const WM_ICON: u32 = WM_APP + 1;
const WM_POKE: u32 = WM_APP + 2;
/// Щелчок левой кнопкой, Enter на значке и щелчок по уведомлению.
const NIN_SELECT: u32 = WM_USER;
const NIN_KEYSELECT: u32 = WM_USER + 1;
const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;

/// Пункт меню.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// Строка состояния, нажать нельзя.
    Label(String),
    Pick {
        id: u32,
        text: String,
        checked: bool,
    },
    Menu(String, Vec<Item>),
    Line,
}

pub trait App {
    /// Рисунок значка BGRA.
    fn draw(&self, size: u32, light: bool) -> Vec<u8>;
    /// Номер вида значка: при том же номере рисунок не меняется.
    fn icon(&self) -> u32;
    fn tip(&self) -> String;
    fn menu(&self) -> Vec<Item>;
    fn pick(&self, tray: &Tray, id: u32);
    /// Щелчок по значку в точке экрана. `false` — показать меню.
    fn click(&self, tray: &Tray, at: (i32, i32)) -> bool;
    /// Щелчок по уведомлению. `false` — показать меню.
    fn notice(&self, tray: &Tray) -> bool;
    /// Просьба второго запуска. Ответ станет его кодом возврата.
    fn message(&self, tray: &Tray, text: &str) -> u32;
    /// Другой поток вызвал [`Poke::poke`].
    fn changed(&self, tray: &Tray);
    /// Windows завершает работу: на всё есть около пяти секунд.
    fn ending(&self);
}

pub struct Tray {
    hwnd: HWND,
    app: Rc<dyn App>,
    /// Панель задач перезапустилась — значок надо добавить снова.
    reborn: u32,
    added: Cell<bool>,
    shown: RefCell<Option<(u32, u32, bool, String)>>,
}

thread_local! {
    static TRAY: RefCell<Option<Rc<Tray>>> = const { RefCell::new(None) };
}

fn current() -> Option<Rc<Tray>> {
    TRAY.with_borrow(Clone::clone)
}

/// Будит поток трея из любого другого.
#[derive(Clone, Copy)]
pub struct Poke(isize);

impl Poke {
    pub fn poke(self) {
        let _ = unsafe { PostMessageW(Some(HWND(self.0 as _)), WM_POKE, WPARAM(0), LPARAM(0)) };
    }
}

/// Не даёт запустить вторую копию с той же папкой. Живёт, пока жива программа.
pub struct Single(#[allow(dead_code)] HANDLE);

impl Single {
    /// `None` — копия уже работает.
    pub fn take(name: &str) -> Option<Self> {
        let name = HSTRING::from(format!("Local\\Reco {}", name.replace('\\', "/")));
        unsafe {
            let handle = CreateMutexW(None, false, &name).ok()?;
            (GetLastError() != ERROR_ALREADY_EXISTS).then_some(Self(handle))
        }
    }
}

/// Передаёт просьбу работающей копии. `None` — её нет или она не отвечает.
pub fn ask(name: &str, text: &str) -> Option<u32> {
    let mut answer = 0usize;
    unsafe {
        let hwnd = FindWindowW(CLASS, &HSTRING::from(name)).ok()?;
        let data = COPYDATASTRUCT { dwData: 1, cbData: text.len() as u32, lpData: text.as_ptr().cast_mut().cast() };
        let lparam = LPARAM(&raw const data as isize);
        let done =
            SendMessageTimeoutW(hwnd, WM_COPYDATA, WPARAM(0), lparam, SMTO_ABORTIFHUNG, 10_000, Some(&mut answer));
        (done.0 != 0).then_some(answer as u32)
    }
}

/// Открывает папку или файл так же, как двойной щелчок.
pub fn open_path(path: &std::path::Path) -> bool {
    start(path, "")
}

/// Запускает программу отдельно от нас: она не наследует ни окна терминала, ни его каналов.
pub fn start(path: &std::path::Path, args: &str) -> bool {
    let (path, args) = (HSTRING::from(path.as_os_str()), HSTRING::from(args));
    unsafe { ShellExecuteW(None, w!("open"), &path, &args, None, SW_SHOWNORMAL).0 as isize > 32 }
}

/// Сообщение об ошибке, когда значка ещё нет.
pub fn alert(text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Reco"), MB_OK | MB_ICONWARNING) };
}

/// Меню в цвет тёмной темы. Открытого способа у Windows нет, поэтому отказ не ошибка.
fn follow_dark_theme() {
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        if let Some(set_mode) = GetProcAddress(lib, PCSTR(135 as *const u8)) {
            let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set_mode);
            set_mode(1);
        }
    }
}

fn wide<const N: usize>(text: &str) -> [u16; N] {
    let mut out = [0u16; N];
    let mut used = 0;
    for c in text.chars() {
        let mut pair = [0u16; 2];
        let part = c.encode_utf16(&mut pair);
        if used + part.len() >= N {
            break;
        }
        out[used..used + part.len()].copy_from_slice(part);
        used += part.len();
    }
    out
}

impl Tray {
    /// Создаёт окно. `name` — по нему работающую копию находит [`ask`].
    pub fn new(name: &str, app: impl FnOnce(Poke) -> Result<Rc<dyn App>>) -> Result<Rc<Self>> {
        follow_dark_theme();
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassW(&class);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS,
                &HSTRING::from(name),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )?;
            let tray = Rc::new(Self {
                hwnd,
                app: app(Poke(hwnd.0 as isize))?,
                reborn: RegisterWindowMessageW(w!("TaskbarCreated")),
                added: Cell::new(false),
                shown: RefCell::new(None),
            });
            TRAY.set(Some(tray.clone()));
            tray.refresh();
            Ok(tray)
        }
    }

    /// Обрабатывает события, пока не вызван [`Tray::quit`].
    pub fn run(&self) {
        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        TRAY.set(None);
    }

    pub fn quit(&self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
            PostQuitMessage(0);
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: 1, ..Default::default() }
    }

    /// Обновляет значок и подсказку, если они изменились.
    pub fn refresh(&self) {
        let size = unsafe { GetSystemMetricsForDpi(GetDpiForSystem()) };
        let look = (self.app.icon(), size, crate::registry::light_taskbar(), self.app.tip());
        if self.added.get() && self.shown.borrow().as_ref() == Some(&look) {
            return;
        }
        let pixels = self.app.draw(size, look.2);
        let mut data = self.data();
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = WM_ICON;
        data.szTip = wide(&look.3);
        unsafe {
            let Ok(icon) = make_icon(size, &pixels) else { return };
            data.hIcon = icon;
            // панель задач могла перезапуститься и забыть значок, а могла и не забыть
            let mut done = Shell_NotifyIconW(NIM_MODIFY, &data).as_bool();
            if !done {
                done = Shell_NotifyIconW(NIM_ADD, &data).as_bool();
                data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
            }
            let _ = DestroyIcon(icon);
            self.added.set(done);
        }
        *self.shown.borrow_mut() = Some(look);
    }

    /// Виден ли значок: панель задач могла ещё не запуститься.
    pub fn is_added(&self) -> bool {
        self.added.get()
    }

    pub fn notify(&self, title: &str, text: &str, warning: bool) {
        let mut data = self.data();
        data.uFlags = NIF_INFO;
        data.szInfoTitle = wide(title);
        data.szInfo = wide(text);
        data.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO };
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    /// Вопрос с двумя кнопками. По умолчанию выбрана безопасная, вторая.
    pub fn confirm(&self, title: &str, text: &str, yes: &str, no: &str) -> bool {
        let [title, text, yes, no] = [title, text, yes, no].map(HSTRING::from);
        let buttons = [
            TASKDIALOG_BUTTON { nButtonID: 101, pszButtonText: PCWSTR(yes.as_ptr()) },
            TASKDIALOG_BUTTON { nButtonID: 102, pszButtonText: PCWSTR(no.as_ptr()) },
        ];
        let config = TASKDIALOGCONFIG {
            cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
            hwndParent: self.hwnd,
            dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
            pszWindowTitle: w!("Reco"),
            Anonymous1: TASKDIALOGCONFIG_0 { pszMainIcon: TD_WARNING_ICON },
            pszMainInstruction: PCWSTR(title.as_ptr()),
            pszContent: PCWSTR(text.as_ptr()),
            cButtons: 2,
            pButtons: buttons.as_ptr(),
            nDefaultButton: 102,
            ..Default::default()
        };
        let mut pressed = 0;
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
            TaskDialogIndirect(&config, Some(&mut pressed), None, None).is_ok() && pressed == 101
        }
    }

    fn show_menu(&self) {
        if let Some(picked) = popup(self.hwnd, &self.app.menu(), TPM_BOTTOMALIGN) {
            self.app.pick(self, picked);
        }
    }
}

/// Где сейчас курсор.
pub fn cursor() -> (i32, i32) {
    let mut at = POINT::default();
    let _ = unsafe { GetCursorPos(&mut at) };
    (at.x, at.y)
}

/// Показывает меню у курсора и ждёт выбора. `way` — вверх от курсора или вниз.
pub(crate) fn popup(owner: HWND, items: &[Item], way: TRACK_POPUP_MENU_FLAGS) -> Option<u32> {
    let mut at = POINT::default();
    let picked = unsafe {
        let _ = GetCursorPos(&mut at);
        let menu = build_menu(items).ok()?;
        // без этого меню не закроется щелчком мимо него
        let _ = SetForegroundWindow(owner);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | way;
        let picked = TrackPopupMenuEx(menu, flags.0, at.x, at.y, owner, None);
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        picked.0
    };
    (picked > 0).then_some(picked as u32)
}

#[allow(non_snake_case)]
unsafe fn GetSystemMetricsForDpi(dpi: u32) -> u32 {
    unsafe { windows::Win32::UI::HiDpi::GetSystemMetricsForDpi(SM_CXSMICON, dpi) }.max(16) as u32
}

unsafe fn make_icon(size: u32, pixels: &[u8]) -> Result<HICON> {
    unsafe {
        let side = size as i32;
        let empty = vec![0u8; (size.div_ceil(16) * 2 * size) as usize];
        let color = CreateBitmap(side, side, 1, 32, Some(pixels.as_ptr().cast()));
        let mask = CreateBitmap(side, side, 1, 1, Some(empty.as_ptr().cast()));
        let icon =
            CreateIconIndirect(&ICONINFO { fIcon: true.into(), hbmMask: mask, hbmColor: color, ..Default::default() });
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}

fn build_menu(items: &[Item]) -> Result<HMENU> {
    unsafe {
        let menu = CreatePopupMenu()?;
        for item in items {
            match item {
                Item::Label(text) => AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &escape(text))?,
                Item::Pick { id, text, checked } => {
                    let flags = if *checked { MF_STRING | MF_CHECKED } else { MF_STRING };
                    AppendMenuW(menu, flags, *id as usize, &escape(text))?;
                }
                Item::Menu(text, inner) => {
                    AppendMenuW(menu, MF_STRING | MF_POPUP, build_menu(inner)?.0 as usize, &escape(text))?;
                }
                Item::Line => AppendMenuW(menu, MF_SEPARATOR, 0, None)?,
            }
        }
        Ok(menu)
    }
}

/// «&» в меню подчёркивает следующую букву.
fn escape(text: &str) -> HSTRING {
    HSTRING::from(text.replace('&', "&&"))
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(tray) = current().filter(|t| t.hwnd == hwnd) else {
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    };
    match msg {
        WM_ICON => match l.0 as u32 & 0xffff {
            WM_CONTEXTMENU => tray.show_menu(),
            NIN_SELECT | NIN_KEYSELECT => {
                let at = |shift: usize| i32::from((w.0 >> shift) as u16 as i16);
                if !tray.app.click(&tray, (at(0), at(16))) {
                    tray.show_menu();
                }
            }
            NIN_BALLOONUSERCLICK => {
                if !tray.app.notice(&tray) {
                    tray.show_menu();
                }
            }
            WM_MOUSEMOVE => tray.refresh(),
            _ => {}
        },
        WM_POKE => tray.app.changed(&tray),
        WM_COPYDATA => {
            let text = unsafe {
                let data = &*(l.0 as *const COPYDATASTRUCT);
                if data.lpData.is_null() {
                    return LRESULT(0);
                }
                let bytes = std::slice::from_raw_parts(data.lpData.cast::<u8>(), data.cbData as usize);
                String::from_utf8_lossy(bytes).into_owned()
            };
            return LRESULT(tray.app.message(&tray, &text) as isize);
        }
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_DPICHANGED | WM_THEMECHANGED => tray.refresh(),
        WM_QUERYENDSESSION => return LRESULT(1),
        WM_ENDSESSION if w.0 != 0 => tray.app.ending(),
        WM_CLOSE => {
            tray.app.ending();
            tray.quit();
        }
        m if m == tray.reborn => {
            tray.added.set(false);
            // вместе с панелью пропал и виджет: он живёт в ней
            tray.app.changed(&tray);
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    LRESULT(0)
}
