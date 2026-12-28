//! Облачка с живым текстом над виджетом.
//!
//! Рисует их сам `reco.exe`, как и виджет. Вид и поведение — из утверждённого макета `prototype/ui/live.html`.
//! Мышь проходит насквозь, на показе экрана их нет, под полноэкранным окном они прячутся вместе с панелью
//! задач. Рисуется только то, что изменилось: буква печатается двадцать пять раз в секунду.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{PCWSTR, Result, w};

use crate::widget::{Canvas, How, Stand, has_font, monitor, moves, rect};

const CLASS: PCWSTR = w!("RecoBubbles");
/// Размеры макета, точки при масштабе 100 %.
const WIDEST: f32 = 560.0;
const SIDE: f32 = 12.0;
const TOP: f32 = 4.0;
const BOTTOM: f32 = 5.0;
const ROUND: f32 = 8.0;
const GAP: f32 = 6.0;
const ABOVE: f32 = 12.0;
/// Высота строки в долях размера букв.
const LINE: f32 = 1.45;
const PLATE: u32 = 0x0014_161b;
const THEIRS: u32 = 0x00ff_ffff;
const MINE: u32 = 0x009f_e0ff;
/// Прежние облачка чуть бледнее последнего.
const PAST: f32 = 0.88;
/// Подложка прозрачнее этого буквы не держит, им нужна обводка.
const THIN: u32 = 45;

const FRAME: Duration = Duration::from_millis(40);
const RISE: Duration = Duration::from_millis(180);
const FADE: Duration = Duration::from_millis(500);
/// Пока облачка на экране, сверяем, не спряталась ли панель задач.
const CHECK: Duration = Duration::from_millis(500);
const TIMER: usize = 1;
const NEWS: u32 = WM_APP + 1;

/// Фраза, которую можно показать.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub key: (u32, u64),
    pub me: bool,
    pub text: String,
    /// Больше ничего не допишется.
    pub over: bool,
    /// Сколько прошло с последнего слова.
    pub quiet: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Show {
    Type,
    Word,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub show: Show,
    /// Букв в секунду.
    pub speed: u32,
    /// `None` — держится, пока не вытеснит новое.
    pub keep: Option<Duration>,
    pub count: usize,
    pub size: u32,
    pub plate: u32,
}

/// Сколько стоило рисование: для журнала.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cost {
    pub frames: u32,
    pub ms: f32,
    pub worst_ms: f32,
    pub lines: u32,
}

pub trait Owner {
    /// Как показывать. `None` — облачков нет: выключены, нет созвона или он на паузе.
    fn look(&self) -> Option<Look>;
    /// Последние фразы, старые первыми.
    fn lines(&self) -> Vec<Line>;
    /// Окно облачков появилось или убрано.
    fn shown(&self, on: bool, cost: Cost);
}

/// Фраза на экране.
struct Bubble {
    line: Line,
    since: Instant,
    /// Когда сказано последнее слово.
    spoken: Instant,
    /// Сколько букв напечатано.
    typed: f32,
    /// Когда начала исчезать.
    gone: Option<Instant>,
    sheet: Sheet,
}

/// Готовая картинка одного облачка: точки уже умножены на непрозрачность.
#[derive(Default)]
struct Sheet {
    /// Из чего нарисована: сколько букв видно, сколько места занято, есть ли курсор.
    of: Option<(usize, usize, bool, Look, u32)>,
    width: i32,
    high: i32,
    dots: Vec<u32>,
}

struct Bubbles {
    hwnd: HWND,
    owner: Rc<dyn Owner>,
    how: How,
    stand: Cell<Stand>,
    checked: Cell<Instant>,
    list: RefCell<Vec<Bubble>>,
    /// Что уже показывали: вытесненная фраза не возвращается.
    shown: RefCell<HashSet<(u32, u64)>>,
    last: Cell<Instant>,
    /// Черновик букв, один на все кадры.
    draft: RefCell<Option<Canvas>>,
    font: RefCell<Option<(u32, HFONT)>>,
    visible: Cell<bool>,
    cost: Cell<Cost>,
}

thread_local! {
    static BUBBLES: RefCell<Option<Rc<Bubbles>>> = const { RefCell::new(None) };
}
/// Окно, которому говорить о новых словах. Слова приходят в других потоках.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

fn current() -> Option<Rc<Bubbles>> {
    BUBBLES.with_borrow(Clone::clone)
}

/// Пришли новые слова. Зовут из любого потока.
pub fn nudge() {
    let hwnd = WINDOW.load(Ordering::Relaxed);
    if hwnd != 0 {
        let _ = unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), NEWS, WPARAM(0), LPARAM(0)) };
    }
}

/// Открывает, обновляет или убирает облачка.
pub fn refresh(owner: &Rc<dyn Owner>, how: How) -> Result<()> {
    let wanted = owner.look().is_some();
    let stand = Stand::find(how, 1);
    if let Some(old) = current() {
        if wanted && old.stand.get().bar == stand.bar {
            old.stand.set(stand);
            old.step();
            return Ok(());
        }
        close(&old);
        let _ = unsafe { DestroyWindow(old.hwnd) };
    }
    if wanted {
        let new = Bubbles::open(owner.clone(), how, stand)?;
        WINDOW.store(new.hwnd.0 as isize, Ordering::Relaxed);
        BUBBLES.set(Some(new.clone()));
        owner.shown(true, Cost::default());
        new.step();
    }
    Ok(())
}

fn close(old: &Bubbles) {
    WINDOW.store(0, Ordering::Relaxed);
    BUBBLES.set(None);
    old.owner.shown(false, old.cost.get());
}

/// Миг, с которого прошло столько времени.
fn ago(passed: Duration) -> Instant {
    let now = Instant::now();
    now.checked_sub(passed).unwrap_or(now)
}

/// Кладёт цвет поверх точки.
fn over(dot: &mut u32, rgb: u32, alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let was = *dot;
    let mix = |shift: u32, new: f32| {
        let old = (was >> shift & 0xff) as f32;
        ((new * alpha + old * (1.0 - alpha) + 0.5) as u32).min(255) << shift
    };
    let part = |shift: u32| (rgb >> shift & 0xff) as f32;
    *dot = mix(24, 255.0) | mix(16, part(16)) | mix(8, part(8)) | mix(0, part(0));
}

/// Та же точка бледнее: `alpha` из 256.
fn fade(dot: u32, alpha: u32) -> u32 {
    let (a, b) = (dot >> 8 & 0x00ff_00ff, dot & 0x00ff_00ff);
    ((a * alpha) & 0xff00_ff00) | ((b * alpha) >> 8 & 0x00ff_00ff)
}

/// Делит текст на строки не шире `room`. `ends[i]` — ширина первых `i + 1` единиц текста.
fn wrap(text: &[u16], ends: &[i32], room: i32) -> Vec<Range<usize>> {
    let left = |i: usize| if i == 0 { 0 } else { ends[i - 1] };
    let (mut lines, mut from) = (Vec::new(), 0);
    let mut space = None;
    for i in 0..text.len() {
        if text[i] == u16::from(b' ') {
            space = Some(i);
        } else if ends[i] - left(from) > room && i > from {
            // слово целиком шире строки рвём где придётся
            let (end, next) = space.filter(|s| *s > from).map_or((i, i), |s| (s, s + 1));
            lines.push(from..end);
            (from, space) = (next, None);
        }
    }
    lines.push(from..text.len());
    lines
}

/// Сколько букв видно и сколько места занимает строка: недопечатанное слово уже стоит на своём месте,
/// иначе оно перепрыгивало бы на следующую строку.
fn cut(text: &str, typed: f32) -> (usize, usize) {
    let seen = text.char_indices().nth(typed as usize).map_or(text.len(), |(at, _)| at);
    let tail = text[seen..].find(' ').map_or(text.len(), |n| seen + n);
    (seen, tail)
}

impl Bubbles {
    fn open(owner: Rc<dyn Owner>, how: How, stand: Stand) -> Result<Rc<Self>> {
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
                WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                w!("Reco: живой текст"),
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
            if !how.seen {
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
            // сказанное раньше печатать заново незачем
            let keep = owner.look().and_then(|l| l.keep);
            let lines = owner.lines().into_iter().filter(|l| keep.is_none_or(|k| l.quiet < k));
            let old: Vec<Bubble> = lines.map(|line| Bubble::new(line, true)).collect();
            Ok(Rc::new(Self {
                hwnd,
                owner,
                how,
                stand: Cell::new(stand),
                checked: Cell::new(Instant::now()),
                shown: RefCell::new(old.iter().map(|b| b.line.key).collect()),
                list: RefCell::new(old),
                last: Cell::new(Instant::now()),
                draft: RefCell::default(),
                font: RefCell::default(),
                visible: Cell::new(false),
                cost: Cell::default(),
            }))
        }
    }

    /// Сверяет фразы, рисует перемены и просит разбудить, когда понадобится снова.
    fn step(&self) {
        let now = Instant::now();
        let passed = now.duration_since(self.last.replace(now)).min(Duration::from_millis(200)).as_secs_f32();
        if self.checked.get().elapsed() >= CHECK {
            self.checked.set(now);
            let stand = Stand::find(self.how, 1);
            // панель задач открылась заново: окно пересоздаст ближайшая сверка виджета
            if stand.bar == self.stand.get().bar {
                self.stand.set(stand);
            }
        }
        let Some(look) = self.owner.look() else { return self.hide() };
        let lines = self.owner.lines();
        let mut list = self.list.borrow_mut();
        let mut shown = self.shown.borrow_mut();
        // недосказанная фраза, которую ждут целиком, станет законченной сама, без новых слов
        let mut ripens = false;
        let mut fresh = 0;
        for line in lines {
            let late = look.keep.is_some_and(|keep| line.quiet >= keep);
            if let Some(b) = list.iter_mut().find(|b| b.line.key == line.key) {
                b.spoken = ago(line.quiet);
                b.line = line;
            } else if !late && !shown.contains(&line.key) {
                if look.show == Show::Full && !line.over {
                    ripens = true;
                    continue;
                }
                shown.insert(line.key);
                list.push(Bubble::new(line, false));
                fresh += 1;
            }
        }
        drop(shown);
        for b in list.iter_mut() {
            b.gone = if look.keep.is_some_and(|keep| b.quiet() >= keep) { b.gone.or(Some(now)) } else { None };
        }
        list.retain(|b| b.gone.is_none_or(|g| g.elapsed() < FADE));
        let extra = list.len().saturating_sub(look.count);
        list.drain(..extra);
        for b in list.iter_mut() {
            let whole = b.line.text.chars().count() as f32;
            // слова приходят пачкой: печать догоняет их за четверть секунды
            let speed = (look.speed as f32).max((whole - b.typed) / 0.25);
            b.typed = if look.show == Show::Type { (b.typed + speed * passed).min(whole) } else { whole };
        }
        let mut cost = self.cost.get();
        cost.lines += fresh;
        self.cost.set(cost);
        if list.is_empty() || self.stand.get().hidden {
            drop(list);
            self.hide();
            if ripens {
                unsafe { SetTimer(Some(self.hwnd), TIMER, CHECK.as_millis() as u32, None) };
            }
            return;
        }
        let moving = moves();
        let busy = list.iter().any(|b| {
            b.gone.is_some() || moving && b.since.elapsed() < RISE || (b.typed as usize) < b.line.text.chars().count()
        });
        // ближайшее событие: облачку пора исчезать
        let next = list.iter().filter_map(|b| Some(look.keep?.saturating_sub(b.quiet()))).min();
        let wait = if busy { FRAME } else { next.unwrap_or(CHECK).clamp(FRAME, CHECK) };
        let _ = self.draw(&mut list, look, moving);
        let mut cost = self.cost.get();
        let took = now.elapsed().as_secs_f32() * 1000.0;
        cost = Cost { frames: cost.frames + 1, ms: cost.ms + took, worst_ms: cost.worst_ms.max(took), ..cost };
        self.cost.set(cost);
        unsafe {
            if !self.visible.replace(true) {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            SetTimer(Some(self.hwnd), TIMER, wait.as_millis() as u32, None);
        }
    }

    fn hide(&self) {
        unsafe {
            // под полноэкранным окном ждём, когда панель задач вернётся
            if self.stand.get().hidden && !self.list.borrow().is_empty() {
                SetTimer(Some(self.hwnd), TIMER, CHECK.as_millis() as u32, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER);
            }
            if self.visible.replace(false) {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    fn font(&self, pixels: u32) -> HFONT {
        let mut own = self.font.borrow_mut();
        if let Some((size, font)) = *own {
            if size == pixels {
                return font;
            }
            let _ = unsafe { DeleteObject(font.into()) };
        }
        let face =
            if has_font("SegUIVar.ttf") { w!("Segoe UI Variable Text Semibold") } else { w!("Segoe UI Semibold") };
        let font = unsafe {
            CreateFontW(
                -(pixels as i32),
                0,
                0,
                0,
                600,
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
        *own = Some((pixels, font));
        font
    }

    fn draw(&self, list: &mut [Bubble], look: Look, moving: bool) -> Result<()> {
        let stand = self.stand.get();
        let scale = stand.scale;
        let px = |v: f32| (v * scale).round() as i32;
        let area = monitor(self.hwnd).rcWork;
        let widest = if stand.away { px(WIDEST) } else { px(WIDEST).min(area.right - area.left - 2 * px(SIDE)) };
        let font = self.font((look.size as f32 * scale).round() as u32);
        for b in list.iter_mut() {
            b.paint(self, look, font, scale, widest)?;
        }
        let gap = px(GAP);
        let rise = px(8.0);
        let whole = SIZE {
            cx: list.iter().map(|b| b.sheet.width).max().unwrap_or(1),
            cy: list.iter().map(|b| b.sheet.high + gap).sum::<i32>() - gap + rise,
        };
        let mut image = Canvas::new(whole)?;
        let (mut top, count) = (0, list.len());
        for (n, b) in list.iter().enumerate() {
            let (w, h) = (b.sheet.width as usize, b.sheet.high as usize);
            let up = if moving { (b.since.elapsed().as_secs_f32() / RISE.as_secs_f32()).min(1.0) } else { 1.0 };
            // та же кривая, что у виджета: быстро вначале, мягко в конце
            let up = 3.0 * up.powf(2.0 / 3.0) - 2.0 * up;
            let gone = b.gone.map_or(1.0, |g| (1.0 - g.elapsed().as_secs_f32() / FADE.as_secs_f32()).max(0.0));
            let alpha = up * gone * if n + 1 < count { PAST } else { 1.0 };
            let alpha = (alpha * 256.0).round() as u32;
            let from = top + ((1.0 - up) * rise as f32).round() as usize;
            let dots = image.pixels();
            for (row, line) in b.sheet.dots.chunks_exact(w).enumerate() {
                let at = (from + row) * whole.cx as usize;
                let into = &mut dots[at..at + w];
                if alpha >= 256 {
                    into.copy_from_slice(line);
                } else {
                    into.iter_mut().zip(line).for_each(|(d, s)| *d = fade(*s, alpha));
                }
            }
            top += h + gap as usize;
        }
        let widget = || crate::widget::top().unwrap_or(stand.at.1) - px(GAP);
        let floor = stand.bar.map_or_else(widget, |bar| rect(bar).top - px(ABOVE));
        let at = POINT { x: stand.at.0, y: floor - whole.cy + rise };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&at),
                Some(&whole),
                Some(image.dc()),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
}

impl Drop for Bubbles {
    fn drop(&mut self) {
        if let Some((_, font)) = self.font.take() {
            let _ = unsafe { DeleteObject(font.into()) };
        }
    }
}

impl Bubble {
    fn new(line: Line, whole: bool) -> Self {
        let typed = if whole { line.text.chars().count() as f32 } else { 0.0 };
        let spoken = ago(line.quiet);
        let since = if whole { spoken } else { Instant::now() };
        Self { line, since, spoken, typed, gone: None, sheet: Sheet::default() }
    }

    /// Сколько прошло с последнего слова. Законченное предложение приходит позже слов, поэтому считаем
    /// не раньше его появления.
    fn quiet(&self) -> Duration {
        self.spoken.max(self.since).elapsed()
    }

    /// Рисует облачко, если в нём что-то изменилось.
    fn paint(&mut self, own: &Bubbles, look: Look, font: HFONT, scale: f32, widest: i32) -> Result<()> {
        let px = |v: f32| (v * scale).round() as i32;
        let (seen, taken) = cut(&self.line.text, self.typed);
        let cursor = look.show == Show::Type && (!self.line.over || seen < self.line.text.len());
        let of = (seen, taken, cursor, look, scale.to_bits());
        if self.sheet.of == Some(of) {
            return Ok(());
        }
        let who = if self.line.me { "Я: " } else { "" };
        let text: Vec<u16> = who.encode_utf16().chain(self.line.text[..taken].encode_utf16()).collect();
        let visible = who.encode_utf16().count() + self.line.text[..seen].encode_utf16().count();
        let (side, line) = (px(SIDE), (look.size as f32 * LINE * scale).round() as i32);

        let mut place = own.draft.borrow_mut();
        let most = SIZE { cx: widest, cy: line };
        if place.as_ref().is_none_or(|d| d.size().cx != most.cx || d.size().cy != most.cy) {
            *place = Some(Canvas::new(most)?);
        }
        let draft = place.as_mut().expect("черновик только что создан");
        let dc = draft.dc();
        let mut ends = vec![0i32; text.len()];
        let old = unsafe {
            let old = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00ff_ffff));
            let mut size = SIZE::default();
            let _ = GetTextExtentExPointW(
                dc,
                PCWSTR(text.as_ptr()),
                text.len() as i32,
                0,
                None,
                Some(ends.as_mut_ptr()),
                &mut size,
            );
            old
        };
        let lines = wrap(&text, &ends, widest - 2 * side);
        let left = |i: usize| if i == 0 { 0 } else { ends[i - 1] };
        let width = lines.iter().map(|r| left(r.end) - left(r.start)).max().unwrap_or(0) + 2 * side;
        let high = lines.len() as i32 * line + px(TOP) + px(BOTTOM);
        let mut sheet = Sheet { of: Some(of), width, high, dots: std::mem::take(&mut self.sheet.dots) };
        sheet.plate(ROUND * scale, look.plate as f32 / 100.0);
        let color = if self.line.me { MINE } else { THEIRS };
        let thick = if look.plate < THIN { (1.5 * scale).round().max(1.0) as usize } else { 0 };
        for (n, r) in lines.iter().enumerate() {
            let end = r.end.min(visible);
            if end < r.start {
                break;
            }
            let top = px(TOP) + n as i32 * line;
            let wide = left(end) - left(r.start);
            if end > r.start {
                unsafe {
                    let mut tall = TEXTMETRICW::default();
                    let _ = GetTextMetricsW(dc, &mut tall);
                    let _ = TextOutW(dc, 0, (line - tall.tmHeight) / 2, &text[r.start..end]);
                    let _ = GdiFlush();
                }
                // засечки крайних букв выходят за ширину строки
                sheet.letters(draft, (side, top), ((wide + px(4.0)).min(most.cx), line), color, thick);
            }
            let ends_here = r.end >= visible;
            if ends_here {
                if cursor {
                    let (from, tall) = ((line - px(look.size as f32)) / 2, px(look.size as f32));
                    sheet.bar((side + wide + px(1.0), top + from, px(2.0).max(1), tall), THEIRS);
                }
                break;
            }
        }
        unsafe { SelectObject(dc, old) };
        self.sheet = sheet;
        Ok(())
    }
}

impl Sheet {
    /// Скруглённая подложка. Середина заливается целиком, сглаживаются только углы.
    fn plate(&mut self, radius: f32, alpha: f32) {
        let (w, h) = (self.width as usize, self.high as usize);
        let mut dot = 0;
        over(&mut dot, PLATE, alpha);
        self.dots.clear();
        self.dots.resize(w * h, dot);
        let side = (radius.ceil() as usize).min(w / 2).min(h / 2);
        for y in 0..side {
            for x in 0..side {
                let far = (radius - x as f32 - 0.5).hypot(radius - y as f32 - 0.5) - radius;
                let part = (0.5 - far).clamp(0.0, 1.0);
                if part >= 1.0 {
                    continue;
                }
                let mut corner = 0;
                over(&mut corner, PLATE, alpha * part);
                for at in [(x, y), (w - 1 - x, y), (x, h - 1 - y), (w - 1 - x, h - 1 - y)] {
                    self.dots[at.1 * w + at.0] = corner;
                }
            }
        }
    }

    /// Переносит буквы с черновика и чистит его. `thick` — толщина чёрной обводки.
    fn letters(
        &mut self,
        draft: &mut Canvas,
        (left, top): (i32, i32),
        (wide, high): (i32, i32),
        color: u32,
        thick: usize,
    ) {
        let across = draft.size().cx as usize;
        let (wide, high) = (wide as usize, high as usize);
        let mut mask = vec![0u8; wide * high];
        for y in 0..high {
            let row = &mut draft.pixels()[y * across..(y + 1) * across];
            for (dot, into) in row[..wide].iter().zip(&mut mask[y * wide..]) {
                // цветное сглаживание дало бы каймы, берём среднее трёх цветов
                *into = (((dot & 0xff) + (dot >> 8 & 0xff) + (dot >> 16 & 0xff)) / 3) as u8;
            }
            row.fill(0);
        }
        let (w, h) = (self.width, self.high);
        let mut lay = |x: i32, y: i32, rgb: u32, part: u8| {
            let (x, y) = (left + x, top + y);
            if part > 0 && (0..w).contains(&x) && (0..h).contains(&y) {
                over(&mut self.dots[(y * w + x) as usize], rgb, f32::from(part) / 255.0);
            }
        };
        if thick > 0 {
            let t = thick as i32;
            for y in -t..high as i32 + t {
                for x in -t..wide as i32 + t {
                    let mut most = 0;
                    for dy in -t..=t {
                        for dx in -t..=t {
                            let (sx, sy) = (x + dx, y + dy);
                            if (0..wide as i32).contains(&sx) && (0..high as i32).contains(&sy) {
                                most = most.max(mask[sy as usize * wide + sx as usize]);
                            }
                        }
                    }
                    lay(x, y, 0, most);
                }
            }
        }
        for (n, &part) in mask.iter().enumerate() {
            lay((n % wide) as i32, (n / wide) as i32, color, part);
        }
    }

    fn bar(&mut self, (x, y, w, h): (i32, i32, i32, i32), rgb: u32) {
        for row in y.max(0)..(y + h).min(self.high) {
            for col in x.max(0)..(x + w).min(self.width) {
                over(&mut self.dots[(row * self.width + col) as usize], rgb, 1.0);
            }
        }
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(own) = current().filter(|v| v.hwnd == hwnd) else {
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    };
    match msg {
        WM_TIMER | NEWS => own.step(),
        // панель задач закрылась и забрала облачка с собой
        WM_NCDESTROY => close(&own),
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn строки_рвутся_по_словам() {
        let text: Vec<u16> = "раз два тричетырепять шесть".encode_utf16().collect();
        let ends: Vec<i32> = (1..=text.len() as i32).map(|n| n * 10).collect();
        let lines = |room| -> Vec<String> {
            wrap(&text, &ends, room).into_iter().map(|r| String::from_utf16_lossy(&text[r])).collect()
        };
        assert_eq!(lines(1_000), ["раз два тричетырепять шесть"]);
        assert_eq!(lines(130), ["раз два", "тричетырепять", "шесть"]);
        assert_eq!(lines(70), ["раз два", "тричеты", "репять", "шесть"]);
    }

    #[test]
    fn недопечатанное_слово_занимает_место() {
        assert_eq!(cut("Да, пришлю в четверг", 0.0), (0, "Да,".len()));
        let (seen, taken) = cut("Да, пришлю в четверг", 6.9);
        assert_eq!(
            ("Да, пришлю в четверг"[..seen].into(), &"Да, пришлю в четверг"[..taken]),
            (String::from("Да, пр"), "Да, пришлю")
        );
        assert_eq!(cut("Да", 9.0), (4, 4));
    }

    #[test]
    fn подложка_полупрозрачна_а_углы_скруглены() {
        let mut sheet = Sheet { width: 40, high: 30, ..Sheet::default() };
        sheet.plate(8.0, 0.85);
        let at = |x: usize, y: usize| sheet.dots[y * 40 + x];
        // цвет умножен на непрозрачность, иначе Windows покажет его светлее
        assert_eq!(at(20, 15), 0xd911_1317);
        assert!([at(0, 0), at(39, 0), at(0, 29), at(39, 29)].iter().all(|d| d >> 24 < 20), "{:x}", at(0, 0));
        let mut draft = Canvas::new(SIZE { cx: 40, cy: 10 }).unwrap();
        draft.pixels()[5 * 40 + 10] = 0x00ff_ffff;
        sheet.letters(&mut draft, (5, 5), (30, 10), THEIRS, 1);
        let at = |x: usize, y: usize| sheet.dots[y * 40 + x];
        assert_eq!((at(15, 10), at(14, 9), at(16, 11)), (0xffff_ffff, 0xff00_0000, 0xff00_0000));
        assert!(draft.pixels().iter().all(|d| *d == 0), "черновик не очищен");
    }

    #[test]
    fn бледнеет_ровно() {
        assert_eq!(fade(0xffff_ffff, 128), 0x7f7f_7f7f);
        assert_eq!(fade(0x8040_2010, 256), 0x8040_2010);
        let mut dot = 0;
        over(&mut dot, 0x00ff_ffff, 1.0);
        assert_eq!(dot, 0xffff_ffff);
    }
}
