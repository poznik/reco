//! Виджет в панели задач: кружок ожидания, отсчёт начала, имя встречи с кнопками записи.
//!
//! Рисует его сам `reco.exe`: окно на WinUI держало бы в памяти полторы сотни мегабайт весь день.
//! Вид — из утверждённого макета `prototype/ui/widget.html`, форма «В панели задач». Окно принадлежит панели
//! задач, поэтому всегда стоит поверх неё. Фокус виджет не забирает, при показе экрана собеседники его не видят.
//! Слева от «Пуска» места нет — запись видна над панелью, а кружка ожидания нет.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Controls::{
    NMHDR, TOOLTIPS_CLASSW, TTF_SUBCLASS, TTM_ADDTOOLW, TTM_DELTOOLW, TTM_SETMAXTIPWIDTH, TTN_SHOW, TTS_ALWAYSTIP,
    TTS_NOPREFIX, TTTOOLINFOW, WM_MOUSELEAVE,
};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{HSTRING, PCWSTR, PWSTR, Result, w};

use crate::tray::{self, Item};

const CLASS: PCWSTR = w!("RecoWidget");
/// Размеры макета, точки при масштабе 100 %.
const HIGH: f32 = 40.0;
const WIDEST: f32 = 320.0;
/// Между двумя записями.
const GAP: f32 = 6.0;
/// От края панели задач и до «Пуска».
const EDGE: f32 = 4.0;
const TO_START: f32 = 12.0;
/// Погода Windows стоит в том же углу, когда включена. Своё место она не сообщает, это её обычная ширина.
const WEATHER: f32 = 168.0;
/// Где кончается знак и начинается надпись.
const SIGN: f32 = 39.0;
const BUTTON: f32 = 28.0;
/// Место на запись меньше — остаётся время, ещё меньше — один кружок.
const TIGHT: f32 = 200.0;
const TINY: f32 = 120.0;
/// Место над панелью задач, когда в ней виджет не помещается.
const ABOVE: f32 = 700.0;

const MOVE: Duration = Duration::from_millis(280);
/// Таймеры: сверить записи и место, нарисовать следующий кадр.
const CHECK: usize = 1;
const FRAME: usize = 2;

/// Знак в кружке.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sign {
    /// Записи нет, Reco ждёт.
    Wait,
    Rec,
    Paused,
    /// Отсчёт до мига, с которого запись точно сохранится.
    Start(Instant, Instant),
    /// Отсчёт до закрытия записи.
    End(Instant, Instant),
}

impl Sign {
    fn word(self) -> &'static str {
        match self {
            Self::Wait => "wait",
            Self::Rec => "rec",
            Self::Paused => "paused",
            Self::Start(..) => "start",
            Self::End(..) => "end",
        }
    }

    /// Сколько секунд осталось и какая это часть отсчёта.
    fn left(self) -> Option<(u64, f32)> {
        let (Self::Start(from, to) | Self::End(from, to)) = self else { return None };
        let (left, whole) = (to.saturating_duration_since(Instant::now()), to.saturating_duration_since(from));
        let part = if whole.is_zero() { 0.0 } else { left.as_secs_f32() / whole.as_secs_f32() };
        Some((left.as_millis().div_ceil(1000) as u64, part.clamp(0.0, 1.0)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Pause,
    Resume,
    Stop,
    /// Созвон закончился, не ждать отсчёта.
    Close,
    /// Не записывать этот созвон.
    Skip,
    /// Включить или выключить живой текст.
    Live,
}

impl Button {
    fn glyph(self) -> u16 {
        match self {
            Self::Pause => 0xE769,
            Self::Resume => 0xF5B0,
            Self::Stop | Self::Close => 0xEE95,
            Self::Skip => 0xE711,
            Self::Live => 0xE8BD,
        }
    }

    /// `live` — живой текст включён.
    fn hint(self, live: bool) -> &'static str {
        match self {
            Self::Live if live => "Выключить живой текст",
            Self::Live => "Включить живой текст",
            Self::Pause => "Пауза",
            Self::Resume => "Возобновить",
            Self::Stop => "Остановить запись",
            Self::Close => "Закрыть запись сейчас",
            Self::Skip => "Не записывать этот созвон",
        }
    }
}

/// Одна запись на виджете или ожидание.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: u32,
    pub sign: Sign,
    /// Верхняя строка. `None` — имени ещё нет.
    pub name: Option<String>,
    /// Имя можно поправить нажатием.
    pub editable: bool,
    /// Нижняя строка и она же для узкого места. У ожидания это подсказка.
    pub low: String,
    pub short: String,
    pub warn: bool,
    pub buttons: &'static [Button],
    /// Живой текст включён: его кнопка закрашена.
    pub live: bool,
}

impl Row {
    /// Для программ чтения с экрана и для проверок.
    fn caption(&self) -> &str {
        if self.sign == Sign::Wait { &self.low } else { self.name.as_deref().unwrap_or("Без имени") }
    }

    /// Кнопки, которым хватает места `each`. Время важнее живого текста: он есть и в меню.
    fn fitting(&self, size: Size, fonts: &Fonts, scale: f32, each: i32) -> Vec<Button> {
        let px = |v: f32| (v * scale).round() as i32;
        let need = || self.around(self.buttons.len(), px) + fonts.measure(fonts.small, &self.short);
        let all = size == Size::Full || need() <= each;
        self.buttons.iter().copied().filter(|b| all || *b != Button::Live).collect()
    }

    /// Ширина строки без надписи.
    fn around(&self, buttons: usize, px: impl Fn(f32) -> i32) -> i32 {
        px(SIGN + 4.0) + px(12.0) + buttons as i32 * px(BUTTON) + px(6.0)
    }
}

/// Что решает программа.
pub trait Owner {
    /// Что показать: записи или одна строка ожидания. Пусто — виджет выключен.
    fn rows(&self) -> Vec<Row>;
    /// Знак Reco: BGRA сверху вниз. `light` — светлая панель задач.
    fn sign(&self, rec: bool, size: u32, light: bool) -> Vec<u8>;
    /// Нажали на кружок. Точка нажатия на экране.
    fn open(&self, at: (i32, i32));
    /// Нажали на имя. Место записи на экране: слева, сверху, ширина, высота.
    fn rename(&self, id: u32, place: (i32, i32, i32, i32));
    fn press(&self, id: u32, button: Button);
    /// Меню по правой кнопке. Пусто — его нет.
    fn menu(&self, id: u32) -> Vec<Item>;
    fn pick(&self, item: u32);
    /// Виджет появился или исчез и где он: `bar`, `above` или `away`.
    fn shown(&self, on: bool, place: &str);
    /// Вид сменился: знаки записей, `full`, `tight` или `tiny`, место в точках экрана.
    fn looked(&self, signs: &[&str], size: &str, room: i32);
}

/// Особые условия проверок.
#[derive(Clone, Copy, Debug, Default)]
pub struct How {
    /// Виджет стоит за краем экрана и человеку не мешает.
    pub away: bool,
    /// Оставить видимым на снимках экрана.
    pub seen: bool,
    /// Тёмные цвета при любой теме Windows.
    pub dark: bool,
    /// Как будто в панели задач места нет.
    pub above: bool,
    /// Место до «Пуска», точки при масштабе 100 %.
    pub room: Option<u32>,
}

/// Где виджету стоять.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stand {
    /// Панель задач, в которой он стоит.
    pub bar: Option<HWND>,
    pub at: (i32, i32),
    room: i32,
    pub scale: f32,
    /// Панель задач сейчас спрятана, а с ней и виджет.
    pub hidden: bool,
    pub away: bool,
}

impl Stand {
    pub(crate) fn find(how: How, count: usize) -> Self {
        unsafe {
            let bar = FindWindowW(w!("Shell_TrayWnd"), None).ok();
            let dpi = bar.map_or_else(|| GetDpiForSystem(), |b| GetDpiForWindow(b)).max(96);
            let scale = dpi as f32 / 96.0;
            let px = |v: f32| (v * scale).round() as i32;
            if how.away {
                let room = px(how.room.map_or(ABOVE, |r| r as f32));
                return Self { bar: None, at: (-20_000, 0), room, scale, hidden: false, away: true };
            }
            if let Some(bar) = bar.filter(|_| !how.above)
                && let Some(start) = start_button(bar)
            {
                let r = rect(bar);
                let left = r.left + px(EDGE + if crate::registry::taskbar_widgets() { WEATHER } else { 0.0 });
                let room = how.room.map_or(rect(start).left - px(TO_START) - left, |r| px(r as f32));
                let need = count as i32 * px(HIGH) + (count as i32 - 1) * px(GAP);
                if r.right - r.left > r.bottom - r.top && room >= need {
                    let screen = monitor(bar).rcMonitor;
                    let high = r.bottom - r.top;
                    let visible = r.bottom.min(screen.bottom) - r.top.max(screen.top);
                    // под полноэкранное окно панель уходит, теряя место поверх остальных
                    let under = GetWindowLongW(bar, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 == 0;
                    return Self {
                        bar: Some(bar),
                        at: (left, r.top + (high - px(HIGH)) / 2),
                        room,
                        scale,
                        hidden: under || !IsWindowVisible(bar).as_bool() || visible * 2 < high,
                        away: false,
                    };
                }
            }
            let area = monitor(bar.unwrap_or_default()).rcWork;
            let at = (area.left + px(12.0), area.bottom - px(12.0 + HIGH));
            Self { bar: None, at, room: px(ABOVE), scale, hidden: false, away: false }
        }
    }

    fn word(&self) -> &'static str {
        match self {
            Self { away: true, .. } => "away",
            Self { bar: Some(_), .. } => "bar",
            _ => "above",
        }
    }
}

/// Спрятанное окно на месте кнопки «Пуск».
fn start_button(bar: HWND) -> Option<HWND> {
    unsafe { FindWindowExW(Some(bar), None, w!("Start"), None) }.ok()
}

pub(crate) fn rect(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut r) };
    r
}

/// Экран, на котором окно, а без окна — основной.
pub(crate) fn monitor(hwnd: HWND) -> MONITORINFO {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY), &mut info) };
    info
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    Open,
    Name(u32),
    Button(u32, Button),
}

/// Ширина строки, которая сейчас меняется.
#[derive(Clone, Copy)]
struct Wide {
    from: f32,
    to: f32,
    since: Instant,
}

impl Wide {
    /// Кривая макета `cubic-bezier(0, 0, 0, 1)`: быстро вначале, мягко в конце.
    fn now(&self) -> f32 {
        let t = (self.since.elapsed().as_secs_f32() / MOVE.as_secs_f32()).min(1.0);
        self.from + (self.to - self.from) * (3.0 * t.powf(2.0 / 3.0) - 2.0 * t)
    }

    fn moving(&self) -> bool {
        self.from != self.to && self.since.elapsed() < MOVE
    }
}

pub struct Widget {
    hwnd: HWND,
    tip: HWND,
    owner: Rc<dyn Owner>,
    how: How,
    stand: Cell<Stand>,
    rows: RefCell<Vec<Row>>,
    wide: RefCell<Vec<Wide>>,
    /// Что где нажимается, от левого верхнего угла окна.
    spots: RefCell<Vec<(Spot, RECT)>>,
    /// Место каждой записи.
    pills: RefCell<Vec<(u32, RECT)>>,
    over: Cell<Option<Spot>>,
    down: Cell<Option<Spot>>,
    /// Подсказки, которые сейчас знает Windows.
    hints: RefCell<Vec<(RECT, Vec<u16>)>>,
    looked: RefCell<(Vec<&'static str>, &'static str)>,
    frame_ms: Cell<u32>,
    /// Последнее рисование удалось. Если нет, следующая сверка повторит его.
    drawn: Cell<bool>,
    hooks: Vec<HWINEVENTHOOK>,
}

impl Drop for Widget {
    fn drop(&mut self) {
        for hook in &self.hooks {
            let _ = unsafe { UnhookWinEvent(*hook) };
        }
    }
}

thread_local! {
    static WIDGET: RefCell<Option<Rc<Widget>>> = const { RefCell::new(None) };
}

fn current() -> Option<Rc<Widget>> {
    WIDGET.with_borrow(Clone::clone)
}

/// Верхний край виджета, который стоит над панелью задач.
pub(crate) fn top() -> Option<i32> {
    let widget = current()?;
    widget.stand.get().bar.is_none().then(|| rect(widget.hwnd).top)
}

/// Показывает, обновляет или убирает виджет.
pub fn refresh(owner: &Rc<dyn Owner>, how: How) -> Result<()> {
    let rows = owner.rows();
    let stand = Stand::find(how, rows.len());
    // над панелью задач постоянный кружок мешал бы окнам
    let wanted = match rows.first() {
        None => false,
        Some(row) => row.sign != Sign::Wait || stand.bar.is_some() || stand.away,
    };
    let old = current();
    if let Some(widget) = &old
        && wanted
        && widget.stand.get().bar == stand.bar
    {
        widget.show(rows, stand);
        return Ok(());
    }
    if let Some(widget) = old {
        WIDGET.set(None);
        owner.shown(false, widget.stand.get().word());
        let _ = unsafe { DestroyWindow(widget.hwnd) };
    }
    if wanted {
        WIDGET.set(Some(Widget::open(owner.clone(), how, stand, rows)?));
        owner.shown(true, stand.word());
        if let Some(widget) = current() {
            widget.draw();
        }
    }
    Ok(())
}

/// Цвет и его непрозрачность.
type Paint = (u32, f32);

/// Цвета макета. Подложка полупрозрачная: сквозь неё видна панель задач.
struct Look {
    back: Paint,
    line: Paint,
    text: Paint,
    soft: Paint,
    faint: Paint,
    hover: Paint,
    ask: Paint,
    /// Знак на закрашенной кнопке.
    on: Paint,
    warn: Paint,
    rec: Paint,
    light: bool,
}

impl Look {
    /// `solid` — под виджетом чужое окно, а не панель задач.
    fn new(light: bool, solid: bool) -> Self {
        if light {
            Self {
                back: if solid { (0xfbfbfd, 1.0) } else { (0xffffff, 0.70) },
                line: (0x000000, 0.16),
                text: (0x000000, 0.894),
                soft: (0x000000, 0.62),
                faint: (0x000000, 0.56),
                hover: (0x000000, 0.04),
                ask: (0x003e92, 1.0),
                on: (0xffffff, 1.0),
                warn: (0x9d5d00, 1.0),
                rec: (0xc42b1c, 1.0),
                light,
            }
        } else {
            Self {
                back: if solid { (0x2f3239, 1.0) } else { (0xffffff, 0.05) },
                line: (0xffffff, 0.07),
                text: (0xffffff, 1.0),
                soft: (0xffffff, 0.788),
                faint: (0xffffff, 0.612),
                hover: (0xffffff, 0.06),
                ask: (0x99ebff, 1.0),
                on: (0x000000, 1.0),
                warn: (0xfce100, 1.0),
                rec: (0xff6b5e, 1.0),
                light,
            }
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Картинка в памяти, на которой умеет писать GDI.
pub(crate) struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    size: SIZE,
}

impl Canvas {
    pub(crate) fn new(size: SIZE) -> Result<Self> {
        let head = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size.cx,
            biHeight: -size.cy,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        let info = BITMAPINFO { bmiHeader: head, ..Default::default() };
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) => Ok(Self { dc, bitmap, old: SelectObject(dc, bitmap.into()), bits: bits.cast(), size }),
                Err(e) => {
                    let _ = DeleteDC(dc);
                    Err(e)
                }
            }
        }
    }

    pub(crate) fn dc(&self) -> HDC {
        self.dc
    }

    pub(crate) fn size(&self) -> SIZE {
        self.size
    }

    /// Точки картинки: непрозрачность и цвет, уже умноженный на неё.
    pub(crate) fn pixels(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.size.cx * self.size.cy) as usize) }
    }

    /// Кладёт цвет поверх того, что есть.
    fn over(&mut self, x: i32, y: i32, (rgb, alpha): Paint) {
        if alpha <= 0.0 || x < 0 || y < 0 || x >= self.size.cx || y >= self.size.cy {
            return;
        }
        let at = (y * self.size.cx + x) as usize;
        let old = self.pixels()[at];
        let mix = |shift: u32, new: f32| {
            let was = (old >> shift & 0xff) as f32;
            ((new * alpha + was * (1.0 - alpha)).round().min(255.0) as u32) << shift
        };
        let part = |shift: u32| (rgb >> shift & 0xff) as f32;
        self.pixels()[at] = mix(24, 255.0) | mix(16, part(16)) | mix(8, part(8)) | mix(0, part(0));
    }

    /// Скруглённый прямоугольник со сглаженным краем. `line` — только рамка этой толщины.
    fn shape(&mut self, (x, y, w, h): (f32, f32, f32, f32), radius: f32, paint: Paint, line: Option<f32>) {
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        for py in y.floor() as i32..(y + h).ceil() as i32 {
            for px in x.floor() as i32..(x + w).ceil() as i32 {
                let dx = (px as f32 + 0.5 - cx).abs() - (w / 2.0 - radius);
                let dy = (py as f32 + 0.5 - cy).abs() - (h / 2.0 - radius);
                let far = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius;
                let inside = |far: f32| (0.5 - far).clamp(0.0, 1.0);
                let part = inside(far) - line.map_or(0.0, |l| inside(far + l));
                self.over(px, py, (paint.0, paint.1 * part));
            }
        }
    }

    /// Дуга от верхней точки по часовой стрелке, `part` — доля круга. Концы скруглены.
    fn arc(&mut self, (cx, cy): (f32, f32), radius: f32, line: f32, part: f32, paint: Paint) {
        let whole = std::f32::consts::TAU;
        let end = part * whole;
        let reach = (radius + line).ceil() as i32;
        for py in cy as i32 - reach..=cy as i32 + reach {
            for px in cx as i32 - reach..=cx as i32 + reach {
                let (dx, dy) = (px as f32 + 0.5 - cx, py as f32 + 0.5 - cy);
                let angle = dx.atan2(-dy).rem_euclid(whole);
                let far = if angle <= end {
                    (dx.hypot(dy) - radius).abs()
                } else {
                    let tip = (dx - radius * end.sin()).hypot(dy + radius * end.cos());
                    dx.hypot(dy + radius).min(tip)
                };
                self.over(px, py, (paint.0, paint.1 * (0.5 + line / 2.0 - far).clamp(0.0, 1.0)));
            }
        }
    }

    /// Готовый знак: BGRA. `pale` — серый и бледный, как на паузе.
    fn stamp(&mut self, (x, y): (i32, i32), size: u32, image: &[u8], pale: bool) {
        for (n, p) in image.as_chunks::<4>().0.iter().enumerate() {
            let (mut rgb, mut alpha) = ([p[2], p[1], p[0]], f32::from(p[3]) / 255.0);
            if pale {
                let [r, g, b] = rgb.map(f32::from);
                rgb = [(0.2126 * r + 0.7152 * g + 0.0722 * b).round() as u8; 3];
                alpha *= 0.55;
            }
            let color = u32::from(rgb[0]) << 16 | u32::from(rgb[1]) << 8 | u32::from(rgb[2]);
            self.over(x + (n as u32 % size) as i32, y + (n as u32 / size) as i32, (color, alpha));
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Пишет текст. GDI не знает прозрачности, поэтому буквы ложатся белым на чёрный черновик,
/// а оттуда — своим цветом на картинку.
struct Pen<'a> {
    image: &'a mut Canvas,
    draft: Canvas,
}

impl Pen<'_> {
    fn write(&mut self, font: HFONT, text: &str, at: RECT, paint: Paint, middle: bool) {
        let mut text = wide(text);
        self.glyphs(font, &mut text, at, paint, middle);
    }

    fn glyphs(&mut self, font: HFONT, text: &mut [u16], at: RECT, paint: Paint, middle: bool) {
        if at.right <= at.left || text.is_empty() {
            return;
        }
        unsafe {
            let dc = self.draft.dc;
            let old = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00ff_ffff));
            let flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
            let mut r = at;
            DrawTextW(dc, text, &mut r, if middle { flags | DT_CENTER } else { flags });
            SelectObject(dc, old);
            let _ = GdiFlush();
        }
        let size = self.draft.size;
        for y in at.top.max(0)..at.bottom.min(size.cy) {
            for x in at.left.max(0)..at.right.min(size.cx) {
                // на прозрачной подложке цветное сглаживание дало бы каймы, берём среднее трёх цветов
                let dot = std::mem::take(&mut self.draft.pixels()[(y * size.cx + x) as usize]);
                let sum = (dot & 0xff) + (dot >> 8 & 0xff) + (dot >> 16 & 0xff);
                self.image.over(x, y, (paint.0, paint.1 * sum as f32 / 765.0));
            }
        }
    }
}

/// Шрифты нужного размера. Живут, пока рисуется один кадр.
struct Fonts {
    name: HFONT,
    small: HFONT,
    count: HFONT,
    icons: HFONT,
    pen: HFONT,
    dc: HDC,
}

impl Fonts {
    fn new(scale: f32) -> Self {
        // в Windows 10 новых шрифтов нет, там их заменяют прежние
        static HAS: OnceLock<(bool, bool)> = OnceLock::new();
        let (new, fluent) = *HAS.get_or_init(|| (has_font("SegUIVar.ttf"), has_font("SegoeIcons.ttf")));
        let icon = if fluent { w!("Segoe Fluent Icons") } else { w!("Segoe MDL2 Assets") };
        // полужирное начертание просим по имени: сделанное из обычного выходит рыхлым
        let (bold, small, count) = if new {
            (
                w!("Segoe UI Variable Text Semibold"),
                w!("Segoe UI Variable Small"),
                w!("Segoe UI Variable Small Semibold"),
            )
        } else {
            (w!("Segoe UI Semibold"), w!("Segoe UI"), w!("Segoe UI Semibold"))
        };
        let font = |face: PCWSTR, size: f32, weight: i32| unsafe {
            CreateFontW(
                -(size * scale).round() as i32,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                face,
            )
        };
        Self {
            name: font(bold, 13.0, 600),
            small: font(small, 12.0, 400),
            count: font(count, 12.0, 600),
            icons: font(icon, 14.0, 400),
            pen: font(icon, 12.0, 400),
            dc: unsafe { CreateCompatibleDC(None) },
        }
    }

    fn measure(&self, font: HFONT, text: &str) -> i32 {
        // цифры разной ширины: место держим по самой широкой, чтобы строка не дёргалась каждую секунду
        let text: String = text.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect();
        let mut size = SIZE::default();
        unsafe {
            let old = SelectObject(self.dc, font.into());
            let _ = GetTextExtentPoint32W(self.dc, &wide(&text), &mut size);
            SelectObject(self.dc, old);
        }
        size.cx
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for font in [self.name, self.small, self.count, self.icons, self.pen] {
            let _ = unsafe { DeleteObject(font.into()) };
        }
        let _ = unsafe { DeleteDC(self.dc) };
    }
}

pub(crate) fn has_font(name: &str) -> bool {
    std::env::var_os("WINDIR").is_some_and(|w| std::path::Path::new(&w).join("Fonts").join(name).is_file())
}

/// Сколько места на одну запись.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Size {
    Full,
    Tight,
    Tiny,
}

impl Size {
    fn of(each: f32) -> Self {
        if each < TINY {
            Self::Tiny
        } else if each < TIGHT {
            Self::Tight
        } else {
            Self::Full
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Tight => "tight",
            Self::Tiny => "tiny",
        }
    }
}

const ASK: &str = "Назвать встречу";

impl Widget {
    fn open(owner: Rc<dyn Owner>, how: How, stand: Stand, rows: Vec<Row>) -> Result<Rc<Self>> {
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassW(&class);
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                w!("Reco"),
                WS_POPUP,
                stand.at.0,
                stand.at.1,
                1,
                1,
                stand.bar,
                None,
                Some(instance),
                None,
            )?;
            let tip = CreateWindowExW(
                WS_EX_TOPMOST,
                TOOLTIPS_CLASSW,
                None,
                WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX),
                0,
                0,
                0,
                0,
                Some(hwnd),
                None,
                Some(instance),
                None,
            )
            .unwrap_or_default();
            // с заданной шириной длинное имя переносится по словам
            SendMessageW(tip, TTM_SETMAXTIPWIDTH, None, Some(LPARAM((WIDEST * stand.scale) as isize)));
            if !how.seen {
                // имя встречи не для собеседников: на показе экрана виджета и подсказки нет
                for window in [hwnd, tip] {
                    let _ = SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE);
                }
            }
            let widget = Rc::new(Self {
                hwnd,
                tip,
                owner,
                how,
                stand: Cell::new(stand),
                rows: RefCell::new(rows),
                wide: RefCell::default(),
                spots: RefCell::default(),
                pills: RefCell::default(),
                over: Cell::new(None),
                down: Cell::new(None),
                hints: RefCell::default(),
                looked: RefCell::default(),
                frame_ms: Cell::new(0),
                drawn: Cell::new(false),
                hooks: stand.bar.map(watch).unwrap_or_default(),
            });
            widget.name();
            widget.pace();
            Ok(widget)
        }
    }

    /// Заголовок окна: по нему виджет узнают чтение с экрана и проверки.
    fn name(&self) {
        let text = self.rows.borrow().iter().map(Row::caption).collect::<Vec<_>>().join("; ");
        let _ = unsafe { SetWindowTextW(self.hwnd, &HSTRING::from(text)) };
    }

    /// Как часто сверяться. Панель задач о перемене места скажет сама, ожиданию частая проверка не нужна.
    fn pace(&self) {
        let waits = self.rows.borrow().iter().all(|r| r.sign == Sign::Wait);
        unsafe { SetTimer(Some(self.hwnd), CHECK, if waits { 2_000 } else { 500 }, None) };
    }

    fn show(&self, rows: Vec<Row>, stand: Stand) {
        let same = self.stand.replace(stand) == stand;
        if !stand.hidden {
            self.rise();
        }
        if *self.rows.borrow() != rows {
            self.rows.replace(rows);
            self.name();
        } else if same && self.drawn.get() {
            self.pace();
            return;
        }
        self.pace();
        self.draw();
    }

    /// Возвращает виджет поверх панели задач: после полноэкранного окна она встаёт выше.
    fn rise(&self) {
        let Some(bar) = self.stand.get().bar else { return };
        let mut above = Some(bar);
        while let Some(hwnd) = above {
            if hwnd == self.hwnd {
                return;
            }
            above = unsafe { GetWindow(hwnd, GW_HWNDPREV) }.ok();
        }
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER;
        let _ = unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags) };
    }

    // ---------- рисование ----------

    fn draw(&self) {
        if self.stand.get().hidden {
            let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            self.frames(0);
            return;
        }
        let composed = self.compose();
        self.drawn.set(composed.is_ok());
        let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
        let moving = composed.unwrap_or(false);
        let counting = self.rows.borrow().iter().any(|r| r.sign.left().is_some());
        self.frames(match (moving, counting) {
            (true, _) => 15,
            (_, true) => 100,
            _ => 0,
        });
    }

    /// Следующие кадры через столько миллисекунд. Ноль — рисовать нечего.
    fn frames(&self, ms: u32) {
        if self.frame_ms.replace(ms) == ms {
            return;
        }
        unsafe {
            if ms == 0 {
                let _ = KillTimer(Some(self.hwnd), FRAME);
            } else {
                SetTimer(Some(self.hwnd), FRAME, ms, None);
            }
        }
    }

    /// Рисует кадр. Возвращает, нужен ли следующий: ширина ещё меняется. Спрашивать об этом после рисования
    /// нельзя: движение успеет кончиться, и последнего кадра не будет.
    fn compose(&self) -> Result<bool> {
        let (stand, rows) = (self.stand.get(), self.rows.borrow());
        let scale = stand.scale;
        let px = |v: f32| (v * scale).round() as i32;
        let (fonts, high, gap) = (Fonts::new(scale), px(HIGH), px(GAP));
        let light = !self.how.dark && crate::registry::light_taskbar();
        let look = Look::new(light, stand.bar.is_none());
        let count = rows.len() as i32;
        let each = (stand.room - gap * (count - 1)) / count.max(1);
        let size = Size::of(each as f32 / scale);

        let mut widths = Vec::new();
        let moving;
        {
            let mut wide = self.wide.borrow_mut();
            wide.truncate(rows.len());
            for (n, row) in rows.iter().enumerate() {
                let to = natural(row, size, &fonts, scale, each).min(px(WIDEST)).min(each).max(high) as f32;
                let still = Wide { from: to, to, since: Instant::now() };
                match wide.get(n).copied() {
                    // вторая запись вырастает из кружка, а самый первый кадр стоит на месте
                    None if n > 0 && moves() => wide.push(Wide { from: high as f32, ..still }),
                    None => wide.push(still),
                    Some(was) if was.to != to && moves() => wide[n] = Wide { from: was.now(), ..still },
                    Some(was) if was.to != to => wide[n] = still,
                    Some(_) => {}
                }
            }
            // сначала «движется ли», потом ширина: иначе кадр без движения вышел бы чуть у́же нужного
            moving = wide.iter().any(Wide::moving);
            widths.extend(wide.iter().map(|w| w.now().round() as i32));
        }

        let whole = SIZE { cx: widths.iter().sum::<i32>() + gap * (count - 1), cy: high };
        let mut image = Canvas::new(whole)?;
        let mut pen = Pen { image: &mut image, draft: Canvas::new(whole)? };
        let (mut spots, mut pills, mut hints, mut left) = (Vec::new(), Vec::new(), Vec::new(), 0);
        for (row, &width) in rows.iter().zip(&widths) {
            let area = (left as f32, 0.0, width as f32, high as f32);
            pen.image.shape(area, high as f32 / 2.0, look.back, None);
            pen.image.shape(area, high as f32 / 2.0, look.line, Some(scale.floor().max(1.0)));
            let found = self.pill(&mut pen, row, (left, width, each), size, &fonts, &look, scale);
            for (spot, at, hint) in found {
                hints.push((at, hint));
                spots.push((spot, at));
            }
            pills.push((row.id, RECT { left, top: 0, right: left + width, bottom: high }));
            left += width + gap;
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let (at, from) = (POINT { x: stand.at.0, y: stand.at.1 }, POINT::default());
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&at),
                Some(&whole),
                Some(image.dc),
                Some(&from),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )?;
        }
        self.spots.replace(spots);
        self.pills.replace(pills);
        if !moving {
            self.set_hints(hints);
            let now = (rows.iter().map(|r| r.sign.word()).collect::<Vec<_>>(), size.word());
            if *self.looked.borrow() != now {
                self.owner.looked(&now.0, now.1, stand.room);
                self.looked.replace(now);
            }
        }
        Ok(moving)
    }

    /// Рисует одну запись и говорит, что в ней нажимается.
    #[allow(clippy::too_many_arguments)]
    fn pill(
        &self,
        pen: &mut Pen,
        row: &Row,
        (left, width, each): (i32, i32, i32),
        size: Size,
        fonts: &Fonts,
        look: &Look,
        scale: f32,
    ) -> Vec<(Spot, RECT, String)> {
        let px = |v: f32| (v * scale).round() as i32;
        let high = px(HIGH);
        let mut found = Vec::new();
        let hover = |pen: &mut Pen, spot: Spot, at: RECT, radius: f32| {
            if self.over.get() == Some(spot) {
                let area = (at.left as f32, at.top as f32, (at.right - at.left) as f32, (at.bottom - at.top) as f32);
                pen.image.shape(area, radius * scale, look.hover, None);
            }
        };

        // знак. Когда кроме него ничего нет, он сам кнопка
        let round = row.sign == Sign::Wait || size == Size::Tiny;
        if round {
            let at = RECT { left: left + px(1.0), top: px(1.0), right: left + px(39.0), bottom: px(39.0) };
            hover(pen, Spot::Open, at, 19.0);
            let hint = if row.sign == Sign::Wait {
                row.low.clone()
            } else {
                format!("{}\n{}", row.name.as_deref().unwrap_or("Без имени"), row.low)
            };
            found.push((Spot::Open, at, hint));
        }
        if let Some((seconds, part)) = row.sign.left() {
            let (middle, radius, line) = ((left as f32 + 20.0 * scale, 20.0 * scale), 12.0 * scale, 2.4 * scale);
            pen.image.arc(middle, radius, line, 1.0, look.line);
            let paint = if matches!(row.sign, Sign::Start(..)) { look.rec } else { look.soft };
            pen.image.arc(middle, radius, line, part, paint);
            let at = RECT { left: left + px(6.0), top: 0, right: left + px(34.0), bottom: high };
            pen.write(fonts.count, &seconds.to_string(), at, look.text, true);
        } else {
            let rec = row.sign != Sign::Wait;
            let side = px(if rec { 22.0 } else { 20.0 });
            let image = self.owner.sign(rec, side as u32, look.light);
            let at = (left + (high - side) / 2, (high - side) / 2);
            pen.image.stamp(at, side as u32, &image, row.sign == Sign::Paused);
        }
        if round {
            return found;
        }

        // кнопки прижаты к правому краю. Пока строка растёт, лишние ещё не видны
        let mut right = left + width - px(6.0);
        for button in row.fitting(size, fonts, scale, each).into_iter().rev() {
            let at = RECT { left: right - px(BUTTON), top: px(6.0), right, bottom: px(6.0 + BUTTON) };
            right = at.left;
            if at.left < left + px(SIGN) {
                continue;
            }
            let lit = button == Button::Live && row.live;
            if lit {
                let side = (at.right - at.left) as f32 - 2.0 * scale;
                let area = (at.left as f32 + scale, at.top as f32 + scale, side, side);
                pen.image.shape(area, side / 2.0, look.ask, None);
            }
            hover(pen, Spot::Button(row.id, button), at, 14.0);
            pen.glyphs(fonts.icons, &mut [button.glyph()], at, if lit { look.on } else { look.text }, true);
            found.push((Spot::Button(row.id, button), at, button.hint(row.live).into()));
        }

        // надпись
        let (from, room) = (left + px(SIGN + 4.0), right - px(12.0) - left - px(SIGN + 4.0));
        if room <= 0 {
            return found;
        }
        let title = row.name.as_deref().unwrap_or(ASK);
        let (main, faint) = if row.name.is_some() { (look.text, look.faint) } else { (look.ask, look.ask) };
        let low = if row.warn { look.warn } else { look.soft };
        // узкая строка — одна, полная — две
        let (font, text, paint, top, bottom) = match size {
            Size::Full => (fonts.name, title, main, px(3.0), px(21.0)),
            _ => (fonts.small, row.short.as_str(), low, 0, high),
        };
        let long = fonts.measure(font, text);
        // в тесноте время важнее карандаша: нажать на него можно и без значка
        let drawn = row.editable && (size == Size::Full || long + px(6.0) + px(12.0) <= room);
        let pencil = if drawn { px(6.0) + px(12.0) } else { 0 };
        let used = long.min(room - pencil).max(0);
        let lower = if size == Size::Full { fonts.measure(fonts.small, &row.low).min(room) } else { 0 };
        let name = RECT {
            left: left + px(SIGN),
            top: px(2.0),
            right: from + (used + pencil).max(lower) + px(8.0),
            bottom: px(38.0),
        };
        if row.editable {
            hover(pen, Spot::Name(row.id), name, 4.0);
            found.push((Spot::Name(row.id), name, title.into()));
        }
        if drawn {
            let at = RECT { left: from + used + px(6.0), top, right: from + used + pencil, bottom };
            pen.glyphs(fonts.pen, &mut [0xE70F], at, faint, true);
        }
        pen.write(font, text, RECT { left: from, top, right: from + used, bottom }, paint, false);
        if size == Size::Full {
            let at = RECT { left: from, top: px(21.0), right: from + lower, bottom: px(37.0) };
            pen.write(fonts.small, &row.low, at, low, false);
        }
        found
    }

    // ---------- подсказки ----------

    fn tool(&self, n: usize, at: RECT, text: &[u16]) -> TTTOOLINFOW {
        TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_SUBCLASS,
            hwnd: self.hwnd,
            uId: n + 1,
            rect: at,
            lpszText: PWSTR(text.as_ptr().cast_mut()),
            ..Default::default()
        }
    }

    /// Ставит подсказку над панелью задач: у курсора она закрыла бы соседние кнопки.
    fn place_hint(&self) {
        let (window, tip, area) = (rect(self.hwnd), rect(self.tip), monitor(self.hwnd).rcMonitor);
        let gap = (8.0 * self.stand.get().scale) as i32;
        let mut cursor = POINT::default();
        let _ = unsafe { GetCursorPos(&mut cursor) };
        let left = (cursor.x - (tip.right - tip.left) / 2).max(area.left + gap);
        let top = window.top - gap - (tip.bottom - tip.top);
        let flags = SWP_NOACTIVATE | SWP_NOSIZE;
        let _ = unsafe { SetWindowPos(self.tip, Some(HWND_TOPMOST), left, top, 0, 0, flags) };
    }

    fn set_hints(&self, hints: Vec<(RECT, String)>) {
        let new: Vec<(RECT, Vec<u16>)> =
            hints.into_iter().map(|(at, text)| (at, text.encode_utf16().chain([0]).collect())).collect();
        if *self.hints.borrow() == new {
            return;
        }
        let send = |message: u32, list: &[(RECT, Vec<u16>)]| {
            for (n, (at, text)) in list.iter().enumerate() {
                let tool = self.tool(n, *at, text);
                unsafe { SendMessageW(self.tip, message, None, Some(LPARAM(&raw const tool as isize))) };
            }
        };
        send(TTM_DELTOOLW, &self.hints.replace(Vec::new()));
        send(TTM_ADDTOOLW, &new);
        self.hints.replace(new);
    }

    // ---------- мышь ----------

    fn spot(&self, l: LPARAM) -> Option<Spot> {
        let (x, y) = (i32::from(l.0 as u16 as i16), i32::from((l.0 >> 16) as u16 as i16));
        let inside = |r: &RECT| (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y);
        self.spots.borrow().iter().find(|(_, r)| inside(r)).map(|(s, _)| *s)
    }

    fn hover(&self, spot: Option<Spot>) {
        if self.over.replace(spot) != spot {
            self.draw();
        }
    }

    /// Нажатие считается, когда кнопку мыши отпустили там же.
    fn release(&self, l: LPARAM) {
        let spot = self.spot(l);
        if self.down.take() != spot {
            return;
        }
        let window = rect(self.hwnd);
        match spot {
            Some(Spot::Open) => {
                let x = i32::from(l.0 as u16 as i16);
                self.owner.open((window.left + x, window.top));
            }
            Some(Spot::Name(id)) => {
                let Some(r) = self.pills.borrow().iter().find(|(i, _)| *i == id).map(|(_, r)| *r) else { return };
                self.owner.rename(id, (window.left + r.left, window.top, r.right - r.left, r.bottom));
            }
            Some(Spot::Button(id, button)) => self.owner.press(id, button),
            None => {}
        }
    }

    fn menu(&self, l: LPARAM) {
        let x = i32::from(l.0 as u16 as i16);
        let id = self.pills.borrow().iter().find(|(_, r)| (r.left..r.right).contains(&x)).map(|(id, _)| *id);
        let items = id.map(|id| self.owner.menu(id)).unwrap_or_default();
        if !items.is_empty()
            && let Some(item) = tray::popup(self.hwnd, &items, TPM_BOTTOMALIGN)
        {
            self.owner.pick(item);
        }
    }
}

/// Ширина, при которой всё помещается целиком.
fn natural(row: &Row, size: Size, fonts: &Fonts, scale: f32, each: i32) -> i32 {
    let px = |v: f32| (v * scale).round() as i32;
    if row.sign == Sign::Wait || size == Size::Tiny {
        return px(HIGH);
    }
    let pencil = if row.editable { px(6.0) + px(12.0) } else { 0 };
    let text = if size == Size::Full {
        let top = fonts.measure(fonts.name, row.name.as_deref().unwrap_or(ASK)) + pencil;
        top.max(fonts.measure(fonts.small, &row.low))
    } else {
        fonts.measure(fonts.small, &row.short) + pencil
    };
    text + row.around(row.fitting(size, fonts, scale, each).len(), px)
}

/// Включены ли в Windows эффекты анимации.
pub(crate) fn moves() -> bool {
    let mut on = windows_core::BOOL(1);
    let into = Some((&raw mut on).cast());
    let _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, into, Default::default()) };
    on.as_bool()
}

/// Просит Windows сказать, когда панель задач или «Пуск» сдвинутся и когда человек перейдёт в другое окно:
/// оно может оказаться полноэкранным.
fn watch(bar: HWND) -> Vec<HWINEVENTHOOK> {
    unsafe {
        let mut process = 0;
        let thread = GetWindowThreadProcessId(bar, Some(&mut process));
        let hook = |what, process, thread| {
            SetWinEventHook(what, what, None, Some(shifted), process, thread, WINEVENT_OUTOFCONTEXT)
        };
        let hooks = [hook(EVENT_OBJECT_LOCATIONCHANGE, process, thread), hook(EVENT_SYSTEM_FOREGROUND, 0, 0)];
        hooks.into_iter().filter(|h| !h.is_invalid()).collect()
    }
}

unsafe extern "system" fn shifted(_: HWINEVENTHOOK, what: u32, hwnd: HWND, object: i32, _: i32, _: u32, _: u32) {
    let Some(widget) = current() else { return };
    let bar = widget.stand.get().bar;
    // таких событий бывает много подряд, сверяемся один раз после последнего. Под полноэкранное окно
    // панель задач уходит не сразу
    let wait = if what == EVENT_SYSTEM_FOREGROUND {
        250
    } else if object == OBJID_WINDOW.0 && bar.is_some_and(|bar| hwnd == bar || start_button(bar) == Some(hwnd)) {
        30
    } else {
        return;
    };
    unsafe { SetTimer(Some(widget.hwnd), CHECK, wait, None) };
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let default = || unsafe { DefWindowProcW(hwnd, msg, w, l) };
    let Some(widget) = current().filter(|v| v.hwnd == hwnd) else { return default() };
    let check = || {
        let _ = refresh(&widget.owner, widget.how);
    };
    match msg {
        WM_TIMER if w.0 == FRAME => {
            // отсчёт дошёл до нуля: что дальше, знает программа
            if widget.rows.borrow().iter().any(|r| r.sign.left().is_some_and(|(left, _)| left == 0)) {
                check();
            } else {
                widget.draw();
            }
        }
        WM_TIMER => check(),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => widget.down.set(widget.spot(l)),
        WM_LBUTTONUP => widget.release(l),
        WM_RBUTTONUP => widget.menu(l),
        WM_MOUSEMOVE => {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut track) };
            widget.hover(widget.spot(l));
        }
        WM_MOUSELEAVE => widget.hover(None),
        WM_NOTIFY if unsafe { (*(l.0 as *const NMHDR)).code } == TTN_SHOW => {
            widget.place_hint();
            return LRESULT(1);
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_THEMECHANGED => {
            check();
            widget.draw();
        }
        WM_NCDESTROY => {
            // панель задач закрылась и забрала виджет с собой. Новая позовёт нас сама
            WIDGET.set(None);
            widget.owner.shown(false, "gone");
            return default();
        }
        _ => return default(),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Запись то идёт, то нет. Помнит, что виджет показал последним.
    #[derive(Default)]
    struct Mock {
        rec: Cell<bool>,
        seen: RefCell<Vec<String>>,
    }

    impl Owner for Mock {
        fn rows(&self) -> Vec<Row> {
            let rec = self.rec.get();
            vec![Row {
                id: u32::from(rec),
                sign: if rec { Sign::Rec } else { Sign::Wait },
                name: rec.then(|| "Планёрка".into()),
                editable: rec,
                low: "0:12".into(),
                short: "0:12".into(),
                warn: false,
                buttons: if rec { &[Button::Pause, Button::Stop] } else { &[] },
                live: false,
            }]
        }
        fn sign(&self, _: bool, size: u32, _: bool) -> Vec<u8> {
            vec![0; (size * size * 4) as usize]
        }
        fn open(&self, _: (i32, i32)) {}
        fn rename(&self, _: u32, _: (i32, i32, i32, i32)) {}
        fn press(&self, _: u32, _: Button) {}
        fn menu(&self, _: u32) -> Vec<Item> {
            Vec::new()
        }
        fn pick(&self, _: u32) {}
        fn shown(&self, _: bool, _: &str) {}
        fn looked(&self, signs: &[&str], _: &str, _: i32) {
            self.seen.replace(signs.iter().map(|s| (*s).to_owned()).collect());
        }
    }

    /// В узком виджете время важнее кнопки живого текста, пауза остаётся всегда.
    #[test]
    fn в_тесноте_время_важнее_живого_текста() {
        let row = Row {
            id: 1,
            sign: Sign::Rec,
            name: Some("Планёрка".into()),
            editable: true,
            low: "1:02:33".into(),
            short: "1:02:33".into(),
            warn: false,
            buttons: &[Button::Live, Button::Pause],
            live: true,
        };
        let fonts = Fonts::new(1.0);
        let fits = |each: f32| row.fitting(Size::of(each), &fonts, 1.0, each as i32);
        assert_eq!(fits(300.0), row.buttons);
        assert_eq!(fits(190.0), row.buttons);
        assert_eq!(fits(125.0), [Button::Pause]);
    }

    /// Последний кадр движения нарисован всегда, иначе виджет остаётся с прошлыми подсказками и кнопками.
    /// Окна стоят за краем экрана, их много сразу, чтобы поймать редкий миг.
    #[test]
    fn последний_кадр_не_теряется() {
        let one = || {
            let mock = Rc::new(Mock::default());
            let owner: Rc<dyn Owner> = mock.clone();
            let how = How { away: true, ..How::default() };
            let lost = (0..12).filter(|n| {
                mock.rec.set(n % 2 == 1);
                refresh(&owner, how).expect("виджет");
                let (asked, wanted) = (Instant::now(), if n % 2 == 1 { "rec" } else { "wait" });
                while *mock.seen.borrow() != [wanted] && asked.elapsed() < Duration::from_millis(1_500) {
                    let mut message = MSG::default();
                    while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                        unsafe { DispatchMessageW(&message) };
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                *mock.seen.borrow() != [wanted]
            });
            let lost = lost.count();
            if let Some(widget) = WIDGET.take() {
                let _ = unsafe { DestroyWindow(widget.hwnd) };
            }
            lost
        };
        let threads: Vec<_> = (0..16).map(|_| std::thread::spawn(one)).collect();
        let lost: usize = threads.into_iter().map(|t| t.join().expect("поток")).sum();
        assert_eq!(lost, 0, "столько раз из 192 виджет не дорисовался");
    }
}
