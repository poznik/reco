//! Знак Reco. Рисуется под нужный размер: Windows просит разный на каждом масштабе экрана.
//!
//! Фигуры — из утверждённых макетов: `prototype/ui/logo.html`, «А. Диск» в цвете «Коралл», и `recoIcon`
//! в `prototype/ui/assets/core.js`. Окно рисует тот же знак само: `Ui.Sign`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// Ждёт: полоски цветом соседних значков.
    Idle,
    /// Пишет: красный круг с белыми полосками.
    Rec,
    /// Нужна помощь: жёлтый треугольник.
    Help,
    /// Обрабатывает: знак в кольце, кольцо движется.
    Work,
    /// Иконка программы: тёмная плитка и светящийся диск. Нужна только сборке, `build.rs`.
    #[allow(dead_code)]
    App,
}

type Rgb = [f32; 3];
const WHITE: Rgb = [255.0; 3];
const INK_LIGHT: Rgb = [27.0; 3];
const RED: Rgb = [224.0, 55.0, 43.0];
const YELLOW: Rgb = [247.0, 181.0, 0.0];
const BLUE: Rgb = [47.0, 155.0, 234.0];
const DARK: Rgb = [36.0, 26.0, 0.0];
const CORAL: [Rgb; 3] = [[255.0, 178.0, 122.0], [255.0, 90.0, 71.0], [224.0, 30.0, 90.0]];
const GLOW: Rgb = [255.0, 74.0, 61.0];
const TILE: [Rgb; 2] = [[42.0, 48.0, 59.0], [13.0, 16.0, 22.0]];

/// Расстояние до отрезка со скруглёнными концами.
fn line(p: (f32, f32), a: (f32, f32), b: (f32, f32), width: f32) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy) - width / 2.0
}

/// Расстояние до треугольника: внутри отрицательное.
fn triangle(p: (f32, f32), v: [(f32, f32); 3]) -> f32 {
    let edges = [(v[0], v[1]), (v[1], v[2]), (v[2], v[0])];
    let inside = edges.iter().all(|(a, b)| (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0) >= 0.0);
    let edge = edges.iter().map(|&(a, b)| line(p, a, b, 0.0)).fold(f32::MAX, f32::min);
    if inside { -edge } else { edge }
}

/// Сколько положений у движущегося кольца.
pub const TURNS: u32 = 8;

/// Расстояние до четверти кольца, повёрнутой на `turn` восьмых.
fn arc(p: (f32, f32), turn: u32, width: f32) -> f32 {
    let a = turn as f32 / TURNS as f32 * std::f32::consts::TAU;
    let (x, y) = (p.0 - 8.0, p.1 - 8.0);
    // поворачиваем точку назад: дуга всегда идёт сверху вправо
    let (x, y) = (x * a.cos() + y * a.sin(), y * a.cos() - x * a.sin());
    let middle = if x >= 0.0 && y <= 0.0 { (x.hypot(y) - 6.8).abs() } else { x.hypot(y + 6.8).min((x - 6.8).hypot(y)) };
    middle - width / 2.0
}

/// Полоска со скруглёнными концами: слева, сверху, ширина, высота в точках картинки.
type Bar = [f32; 4];

fn bar(p: (f32, f32), [x, y, w, h]: Bar) -> f32 {
    round(p, (x, y, w, h), w.min(h) / 2.0)
}

fn bars(p: (f32, f32), list: &[Bar]) -> f32 {
    list.iter().map(|&b| bar(p, b)).fold(f32::MAX, f32::min)
}

/// Расстояние до скруглённого прямоугольника: внутри отрицательное.
fn round(p: (f32, f32), (x, y, w, h): (f32, f32, f32, f32), radius: f32) -> f32 {
    let dx = (p.0 - x - w / 2.0).abs() - (w / 2.0 - radius);
    let dy = (p.1 - y - h / 2.0).abs() - (h / 2.0 - radius);
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
}

/// «Диск»: круг записи, нарезанный на полоски. Волна проходит через него просветом, нижняя часть приглушена.
/// Мелко просвет не виден, поэтому волной идут сами полоски, и их края стоят на целых точках.
/// `s` — сторона знака, `at` — отступ от края картинки.
fn disc(s: f32, at: f32) -> (Vec<Bar>, Vec<Bar>) {
    let small = s < 40.0;
    let n = if s < 14.0 {
        3
    } else if small {
        5
    } else {
        7
    };
    let count = n as f32;
    let (mut upper, mut lower) = (Vec::new(), Vec::new());
    let wave = |i: usize| ((i as f32 + 0.5) / count * std::f32::consts::TAU).sin();
    if small {
        let gap = (s * 0.07).round().max(1.0);
        let wide = ((s - gap * (count - 1.0)) / count).floor();
        let from = at + ((s - wide * count - gap * (count - 1.0)) / 2.0).floor();
        let (highs, sway): (&[f32], f32) =
            if n == 3 { (&[0.5, 1.0, 0.67], 0.0) } else { (&[0.5, 0.8, 0.56, 0.8, 0.5], 0.1) };
        for (i, part) in highs.iter().enumerate() {
            let high = (part * s).round();
            let top = ((s - high) / 2.0 - wave(i) * s * sway).round();
            upper.push([from + i as f32 * (wide + gap), at + top, wide, high]);
        }
    } else {
        let gap = s * 0.045;
        let wide = (s - gap * (count - 1.0)) / count;
        let (r, cut) = (s / 2.0, s * 0.055);
        for i in 0..n {
            let x = i as f32 * (wide + gap);
            let half = (r * r - ((x + wide / 2.0 - r) * 0.93).powi(2)).max(0.0).sqrt();
            let edge = r - wave(i) * s * 0.22 - cut / 2.0;
            upper.push([at + x, at + r - half, wide, edge - r + half]);
            lower.push([at + x, at + edge + cut, wide, r + half - edge - cut]);
        }
    }
    (upper, lower)
}

/// Сторона знака внутри картинки: отступы с двух сторон одинаковые.
fn inner(size: u32, part: f32) -> (f32, f32) {
    let side = (size as f32 * part).round() as u32;
    let side = side - (size - side) % 2;
    (side as f32, ((size - side) / 2) as f32)
}

/// Цвет на переходе: `t` от 0 до 1.
fn blend(stops: &[Rgb], t: f32) -> Rgb {
    let at = t.clamp(0.0, 1.0) * (stops.len() - 1) as f32;
    let i = (at as usize).min(stops.len() - 2);
    std::array::from_fn(|c| stops[i][c] + (stops[i + 1][c] - stops[i][c]) * (at - i as f32))
}

/// Картинка BGRA сверху вниз. `light` — светлая панель задач, `turn` — положение кольца.
pub fn draw(icon: Icon, size: u32, light: bool, turn: u32) -> Vec<u8> {
    let ink = if light { INK_LIGHT } else { WHITE };
    let s = size as f32;
    // знаки поверх полосок заданы в сетке 16 × 16
    let scale = s / 16.0;
    let large = size >= 40;
    let (side, at) = match icon {
        Icon::Idle | Icon::Help => {
            let pad = (s * 0.06).round();
            (s - pad * 2.0, pad)
        }
        Icon::Rec => inner(size, 0.56),
        Icon::Work => inner(size, 0.5),
        Icon::App => inner(size, if large { 0.62 } else { 0.75 }),
    };
    let (upper, lower) = disc(side, at);
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            let g = (p.0 / scale, p.1 / scale);
            let layers: Vec<(f32, Rgb, f32)> = match icon {
                Icon::Idle => vec![(bars(p, &upper), ink, 1.0), (bars(p, &lower), ink, 0.5)],
                Icon::Rec => vec![
                    ((p.0 - s / 2.0).hypot(p.1 - s / 2.0) - s / 2.0, RED, 1.0),
                    (bars(p, &upper), WHITE, 1.0),
                    (bars(p, &lower), WHITE, 0.75),
                ],
                Icon::Help => {
                    let sign = (triangle(g, [(11.0, 5.4), (15.3, 14.2), (6.7, 14.2)]) - 0.7) * scale;
                    // вокруг треугольника просвет, чтобы он не слипался с полосками
                    let mark = bars(p, &upper[..3.min(upper.len())]).max(scale - sign);
                    let point = line(g, (11.0, 8.4), (11.0, 10.9), 1.4).min(line(g, (11.0, 12.7), (11.0, 12.8), 1.4));
                    vec![(mark, ink, 1.0), (sign, YELLOW, 1.0), (point * scale, DARK, 1.0)]
                }
                Icon::Work => vec![
                    ((((g.0 - 8.0).hypot(g.1 - 8.0) - 6.8).abs() - 0.8) * scale, ink, 0.3),
                    (arc(g, turn, 2.0) * scale, BLUE, 1.0),
                    (bars(p, &upper), ink, 1.0),
                    (bars(p, &lower), ink, 0.5),
                ],
                Icon::App => {
                    let tile = round(p, (0.0, 0.0, s, s), s * 0.235);
                    let rim = if large { s / 128.0 } else { 0.5 };
                    let down = p.1 / s;
                    let glow = 1.0 - (p.0 - s / 2.0).hypot(p.1 - s / 2.0) / (s * 0.55);
                    let coral = blend(&CORAL, (p.0 + p.1 - at * 2.0) / (side * 2.0));
                    // кайма — то, что плитка занимает сверх себя же, уменьшенной на её толщину
                    let edge = (0.5 - tile).clamp(0.0, 1.0) - (0.5 - tile - rim).clamp(0.0, 1.0);
                    vec![
                        (tile, blend(&TILE, down), 1.0),
                        (tile, GLOW, if large { glow.max(0.0) * 0.34 } else { 0.0 }),
                        (-1.0, WHITE, edge * (0.34 - 0.24 * down)),
                        (bars(p, &upper), coral, 1.0),
                        (bars(p, &lower), coral, 0.5),
                    ]
                }
            };
            let (mut color, mut alpha) = ([0.0f32; 3], 0.0f32);
            for (distance, rgb, solid) in layers {
                let a = (0.5 - distance).clamp(0.0, 1.0) * solid;
                let sum = a + alpha * (1.0 - a);
                if sum > 0.0 {
                    for i in 0..3 {
                        color[i] = (rgb[i] * a + color[i] * alpha * (1.0 - a)) / sum;
                    }
                }
                alpha = sum;
            }
            let byte = |v: f32| v.round() as u8;
            out.extend([byte(color[2]), byte(color[1]), byte(color[0]), byte(alpha * 255.0)]);
        }
    }
    out
}
