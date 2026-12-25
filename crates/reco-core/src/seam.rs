//! Стык встреч: программа отпустила микрофон и сразу заняла снова. Это та же встреча или следующая?
//!
//! По длине паузы не понять: и при переходе, и внутри одной встречи она бывает от секунды до сорока.
//! Поэтому сравниваются окна программы до и после. Во время созвона у неё есть окно с темой встречи:
//! закрылось оно и открылось другое — началась следующая встреча. Когда по окнам не понять, решает
//! календарь. Тексты заголовков отсюда не выходят, в журнал идут только их номера.

/// Как часто смотреть на окна: обычно и на стыке, где важна каждая секунда.
const CALM_MS: u64 = 5_000;
const CLOSE_MS: u64 = 1_000;
/// Столько после начала созвона окна меняются сами: тема появляется не сразу.
const WARM_UP_MS: u64 = 20_000;
/// Новое окно должно продержаться, прежде чем ему верить: при перезаходе тема появляется не сразу.
const SETTLE_MS: u64 = 8_000;
/// Столько после возврата микрофона ждём, не сменится ли окно. Спешить незачем: запись делится
/// задним числом.
const WAIT_MS: u64 = 20_000;
/// Окна прошлой встречи висят столько после возврата микрофона, и ничего нового не открылось: встреча та же.
/// Дольше ждать вредно: окно могут сменить и посреди встречи, например показом экрана.
const STAYED_MS: u64 = 8_000;
const ASK_MS: u64 = 8_000;
/// Дольше ответа календаря не ждём.
const GIVE_UP_MS: u64 = 40_000;
/// Программа звучит столько после отпущенного микрофона: на следующей встрече только слушают.
const LISTENING_MS: u64 = 30_000;
/// Заголовок, который висел столько или большую часть созвона, — не случайное окно.
const LONG_MS: u64 = 60_000;
/// Столько секунд со звуком — уже разговор, а не страница входа.
const VOICED: u32 = 5;
/// Запас перед первым звуком: громкость смотрим раз в секунду.
const LEAD_MS: u64 = 1_500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub id: u64,
    pub title: String,
    /// Подсказка, меню, панелька: название встречи из такого окна не берётся.
    pub service: bool,
}

impl Window {
    pub fn new(id: u64, title: impl Into<String>) -> Self {
        Self { id, title: title.into(), service: false }
    }
}

/// Что известно о программе по прошлым созвонам.
#[derive(Clone, Debug, Default)]
pub struct Habits {
    /// Окна, которые остались после созвона: к встрече они не относятся.
    background: Vec<u64>,
    /// Заголовки, которые были на каждом созвоне: о теме они не говорят.
    usual: Vec<String>,
    /// Заголовки окон, которые остались после созвона.
    idle: Vec<String>,
    calls: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Same,
    Other,
    Unknown,
}

/// Где кончилась прошлая встреча и началась следующая, в миллисекундах.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cut {
    pub end: u64,
    pub start: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Обрыв или перезаход: запись остаётся одной.
    Same {
        by: &'static str,
    },
    Next {
        by: &'static str,
        cut: Cut,
    },
}

/// Заголовок окна и что с ним решили, когда выбирали тему. Время — от начала встречи.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    pub title: String,
    /// Номер окна и номер заголовка, как в [`Seams::numbers`].
    pub window: usize,
    pub number: usize,
    pub first_ms: u64,
    pub last_ms: u64,
    /// Сколько он был на экране.
    pub shown_ms: u64,
    /// `chosen` или причина отказа: `after` — появился, когда микрофон уже отпустили, `start` — виден только
    /// в первые секунды, `main` — главное окно программы, `usual` — бывает на каждом созвоне, `service` —
    /// всплывающее окно, `brief` — окно висело меньше половины встречи, `shorter` — другое висело дольше,
    /// `unclear` — не понять, какое окно главное. Остальные — из [`crate::topic::of_title`].
    pub why: &'static str,
}

/// Выбор темы по окнам созвона.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub topic: Option<String>,
    /// `only` — годился один заголовок, `longest` — висел дольше других, `none` — ни один не годится,
    /// `unclear` — не понять, какое окно главное. Пусто — выбирать ещё рано.
    pub why: &'static str,
    pub list: Vec<Variant>,
}

/// Достаёт тему из заголовка или говорит, почему её там нет.
pub type Read<'a> = &'a dyn Fn(&str) -> Result<String, &'static str>;

/// Окна законченной встречи: по ним выбирают её тему, когда запись уже разделилась.
#[derive(Debug)]
struct Past {
    seen: Vec<Seen>,
    habits: Habits,
    left: Option<Vec<Window>>,
    span: (u64, u64),
}

/// Заголовок и когда он был виден.
#[derive(Clone, Debug)]
struct Seen {
    title: String,
    window: u64,
    service: bool,
    first: u64,
    last: u64,
    ms: u64,
}

/// Стык, о котором ещё не решено.
#[derive(Debug)]
struct Open {
    /// Когда микрофон отпустили и когда заняли снова.
    gaps: Vec<(u64, Option<u64>)>,
    /// Окна, которые были видны до стыка бо́льшую часть созвона.
    known: Vec<Window>,
    /// До стыка в программе были слышны голоса.
    voiced: bool,
    /// Когда программа звучала после первого отпускания.
    sounds: Vec<u64>,
    other_since: Option<u64>,
    asked: bool,
    calendar: Option<bool>,
}

/// Окна одного созвона.
#[derive(Debug)]
pub struct Seams {
    began: u64,
    looked: Option<u64>,
    now: Vec<Window>,
    seen: Vec<Seen>,
    habits: Habits,
    open: Option<Open>,
    /// То же для окна, которое сменилось при занятом микрофоне: только для журнала.
    shadow: Option<Open>,
    /// Сколько раз программа звучала и когда последний.
    voiced: u32,
    sound: Option<u64>,
    /// Окна прошлой встречи, когда запись разделилась.
    past: Option<Past>,
    /// Заголовок окна — открытая вкладка, и меняется он часто.
    tabs: bool,
}

impl Open {
    fn new(now: u64, known: Vec<Window>, voiced: bool) -> Self {
        let (sounds, gaps) = (Vec::new(), vec![(now, None)]);
        Self { gaps, known, voiced, sounds, other_since: None, asked: false, calendar: None }
    }
}

/// Убирает из заголовка то, что меняется само: счётчик непрочитанного и часы разговора.
fn clean(title: &str) -> String {
    let mut rest = title.trim_start_matches(|c: char| c.is_whitespace() || "•●*".contains(c));
    for (open, close) in [('(', ')'), ('[', ']')] {
        if let Some((count, tail)) = rest.strip_prefix(open).and_then(|r| r.split_once(close))
            && count.trim_end_matches('+').parse::<u32>().is_ok()
        {
            rest = tail;
        }
    }
    let timer = |w: &&str| w.contains(':') && w.chars().all(|c| c.is_ascii_digit() || c == ':');
    rest.split_whitespace().filter(|w| !timer(w)).collect::<Vec<_>>().join(" ")
}

/// Один и тот же заголовок. К нему могли дописать номер встречи или статус.
fn same(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    long.strip_prefix(short)
        .is_some_and(|rest| rest.is_empty() || short.chars().count() >= 4 && !rest.starts_with(char::is_alphanumeric))
}

/// Номера окон для журнала: по порядку появления, с единицы.
fn numbered(seen: &[Seen]) -> impl Fn(u64) -> usize {
    let mut ids: Vec<u64> = seen.iter().map(|s| s.window).collect();
    ids.dedup();
    move |id| ids.iter().position(|&i| i == id).map_or(0, |n| n + 1)
}

/// Тема встречи, которая шла в `span`: заголовок окна, которое было видно дольше всех. Когда не понять, какое
/// из окон главное, ответа нет: чужое название хуже, чем никакого.
/// `left` — окна, которые остались после созвона, `tabs` — это браузер.
fn choose(
    seen: &[Seen],
    h: &Habits,
    left: Option<&[Window]>,
    (began, end): (u64, u64),
    tabs: bool,
    read: Read,
) -> Choice {
    let left_ids = |id: u64| left.is_some_and(|l| l.iter().any(|w| w.id == id));
    let idle =
        |s: &Seen| h.idle.contains(&s.title) || left.is_some_and(|l| l.iter().any(|w| clean(&w.title) == s.title));
    // программу могли перезапустить: окно новое, а заголовок прежний
    let main = |s: &Seen| h.background.contains(&s.window) || left_ids(s.window) || idle(s);
    // то, что мелькнуло в начале, не считается, если созвон был длиннее
    let late = end >= began + WARM_UP_MS;
    // у программы одно окно на всё: тема в нём сменяет обычный заголовок
    let single = seen.iter().filter(|s| s.first < end && !s.service).all(main);
    let alien = |s: &Seen| if single { idle(s) } else { main(s) };
    let judge = |s: &Seen| {
        if s.first >= end && s.first > began {
            Err("after")
        } else if h.calls >= 2 && h.usual.contains(&s.title) {
            Err("usual")
        } else if late && s.last < began + WARM_UP_MS {
            Err("start")
        } else if alien(s) {
            Err("main")
        } else if s.service {
            Err("service")
        } else {
            read(&s.title)
        }
    };
    let mut judged: Vec<(&Seen, Result<String, &'static str>)> = seen.iter().map(|s| (s, judge(s))).collect();
    // окно встречи открыто почти всю встречу, а подсказки и вопросы программы мелькают. Заголовок
    // в нём бывает с меняющимся счётчиком, поэтому считается время окна, а не заголовка
    if !tabs {
        let shown =
            |id: u64| judged.iter().filter(|(s, t)| t.is_ok() && s.window == id).map(|(s, _)| s.ms).sum::<u64>();
        let brief: Vec<bool> =
            judged.iter().map(|(s, _)| (shown(s.window) + CALM_MS) * 2 < end.saturating_sub(began)).collect();
        for ((_, text), brief) in judged.iter_mut().zip(brief) {
            if text.is_ok() && brief {
                *text = Err("brief");
            }
        }
    }
    let fit = || judged.iter().enumerate().filter(|(_, (_, t))| t.is_ok());
    let count = fit().count();
    let known = left.is_some() || !h.background.is_empty();
    // имя комнаты стоит в окне самой встречи: рядом с ним заголовок другого окна — не тема
    let mut own = judged.iter().filter(|(_, t)| t.is_ok() || *t == Err("room")).map(|(s, _)| s.window);
    let first = own.next();
    let clear = known || own.all(|w| Some(w) == first);
    // дольше всех на экране, из равных — то, что появилось раньше
    let best = fit().filter(|_| clear).max_by_key(|(_, (s, _))| (s.ms, std::cmp::Reverse(s.first))).map(|(n, _)| n);
    let why = match count {
        0 => "none",
        _ if !clear => "unclear",
        1 => "only",
        _ => "longest",
    };
    let topic = best.and_then(|n| judged[n].1.clone().ok());
    let number = numbered(seen);
    let list = judged.iter().enumerate().map(|(n, (s, text))| Variant {
        title: s.title.clone(),
        window: number(s.window),
        number: n + 1,
        first_ms: s.first.saturating_sub(began),
        last_ms: s.last.saturating_sub(began),
        shown_ms: s.ms,
        why: match text {
            Err(why) => why,
            Ok(_) if best == Some(n) => "chosen",
            Ok(_) if clear => "shorter",
            Ok(_) => "unclear",
        },
    });
    Choice { topic, why, list: list.collect() }
}

/// Окно `w` из нынешних — это прежнее окно `k`, может быть, с дописанным заголовком.
/// «Встреча» и «Программа» — начало многих заголовков, поэтому дописанным считаем, только если
/// оба окна не висят рядом сами по себе.
fn continues(now: &[Window], known: &[Window], w: &Window, k: &Window) -> bool {
    let apart = |list: &[Window], a: &Window, b: &Window| list.iter().any(|n| n.id != b.id && n.title == a.title);
    w.title == k.title || same(&w.title, &k.title) && !apart(now, k, w) && !apart(known, w, k)
}

impl Seams {
    pub fn new(now: u64, habits: Habits) -> Self {
        Self {
            began: now,
            looked: None,
            now: Vec::new(),
            seen: Vec::new(),
            habits,
            open: None,
            shadow: None,
            voiced: 0,
            sound: None,
            past: None,
            tabs: false,
        }
    }

    /// Окна браузера: заголовок зависит от открытой вкладки.
    pub fn tabs(mut self, on: bool) -> Self {
        self.tabs = on;
        self
    }

    /// Звук программы не слушаем: считаем, что голоса были.
    pub fn deaf(mut self) -> Self {
        self.voiced = VOICED;
        self
    }

    /// Окна, которые к этому времени висели бо́льшую часть созвона.
    fn known(&self, now: u64) -> Vec<Window> {
        let span = now.saturating_sub(self.began);
        let long = |s: &&Seen| s.ms >= LONG_MS || (s.ms + 2_000) * 10 >= span * 7;
        let known = self.seen.iter().filter(|s| s.last + 2 * CALM_MS >= now).filter(long);
        known.map(|s| Window { id: s.window, title: s.title.clone(), service: s.service }).collect()
    }

    /// Пора ли снова смотреть на окна.
    pub fn is_due(&self, now: u64) -> bool {
        let close = self.open.is_some() || now.saturating_sub(self.began) < WARM_UP_MS;
        self.looked.is_none_or(|t| now.saturating_sub(t) + 100 >= if close { CLOSE_MS } else { CALM_MS })
    }

    /// Запоминает окна программы. Возвращает, сменилось ли что-нибудь.
    pub fn look(&mut self, now: u64, mut windows: Vec<Window>) -> bool {
        windows.iter_mut().for_each(|w| w.title = clean(&w.title));
        windows.retain(|w| !w.title.is_empty());
        windows.sort_by(|a, b| (a.id, &a.title).cmp(&(b.id, &b.title)));
        let passed = now.saturating_sub(self.looked.replace(now).unwrap_or(now));
        for w in &windows {
            match self.seen.iter_mut().find(|s| s.title == w.title) {
                Some(s) => {
                    s.ms += if self.now.iter().any(|old| old.title == w.title) { passed } else { 0 };
                    (s.last, s.window, s.service) = (now, w.id, w.service);
                }
                None => {
                    let (title, window, service) = (w.title.clone(), w.id, w.service);
                    self.seen.push(Seen { title, window, service, first: now, last: now, ms: 0 });
                }
            }
        }
        let changed = self.now != windows;
        self.now = windows;
        if changed && self.open.is_none() && self.shadow.is_none() {
            let known = self.known(now);
            if known.iter().any(|k| !self.now.iter().any(|w| continues(&self.now, &known, w, k))) {
                self.shadow = Some(Open::new(now, known, self.voiced >= VOICED));
            }
        }
        changed
    }

    /// Встреча, похоже, сменилась, а микрофон программа не отпускала. Отвечает один раз на смену.
    pub fn slipped(&mut self, now: u64) -> bool {
        let Some(open) = self.shadow.as_ref().filter(|_| self.open.is_none()) else {
            self.shadow = None;
            return false;
        };
        if now < open.gaps[0].0 + WAIT_MS {
            return false;
        }
        let other = open.voiced && self.verdict(open) == Verdict::Other;
        self.shadow = None;
        other
    }

    /// Окна для журнала без текста: номер окна, номер заголовка, сколько в нём знаков.
    pub fn numbers(&self) -> Vec<[usize; 3]> {
        let place = |w: &Window| self.seen.iter().position(|s| s.title == w.title).map_or(0, |n| n + 1);
        let number = numbered(&self.seen);
        self.now.iter().map(|w| [number(w.id), place(w), w.title.chars().count()]).collect()
    }

    /// Программа заняла или отпустила микрофон.
    pub fn mic(&mut self, now: u64, held: bool) {
        match (&mut self.open, held) {
            (None, true) => {}
            (None, false) => self.open = Some(Open::new(now, self.known(now), self.voiced >= VOICED)),
            (Some(open), true) => {
                if let Some((_, back @ None)) = open.gaps.last_mut() {
                    *back = Some(now);
                }
            }
            (Some(open), false) => open.gaps.push((now, None)),
        }
    }

    fn verdict(&self, open: &Open) -> Verdict {
        let from = open.gaps[0].0;
        let is = |w: &Window, k: &Window| continues(&self.now, &open.known, w, k);
        let has = |k: &Window| self.now.iter().any(|w| is(w, k));
        let old = |w: &Window| {
            self.seen.iter().any(|s| s.first < from && s.title == w.title) || open.known.iter().any(|k| is(w, k))
        };
        // пока голосов не было, это могла быть страница входа: в том же окне появилась тема
        let entry = |w: &Window| !open.voiced && open.known.iter().any(|k| k.id == w.id);
        let fresh: Vec<&Window> = self.now.iter().filter(|w| !old(w) && !entry(w)).collect();
        let h = &self.habits;
        let usual = |title: &str| h.calls >= 2 && h.usual.iter().any(|u| u == title);
        // окна самой встречи, без главного окна программы
        let own: Vec<&Window> =
            open.known.iter().filter(|w| !h.background.contains(&w.id) && !usual(&w.title)).collect();
        let stays = |w: &Window| self.now.iter().any(|n| n.id == w.id);
        let gone = open.known.iter().all(|w| !has(w)) && !open.known.is_empty();
        if gone && !fresh.is_empty() {
            return Verdict::Other;
        }
        if own.is_empty() {
            return Verdict::Unknown;
        }
        // та же тема в новом окне: вышли и зашли снова
        if own.iter().any(|w| self.now.iter().any(|n| n.id != w.id && is(n, w)) && !stays(w)) {
            return Verdict::Same;
        }
        if !h.background.is_empty() {
            return if own.iter().any(|w| has(w)) {
                Verdict::Same
            } else if fresh.is_empty() {
                Verdict::Unknown
            } else {
                Verdict::Other
            };
        }
        // первый созвон: которое окно главное, ещё не видно, а в его заголовке бывает статус
        let closed = |w: &&Window| !has(w) && !stays(w);
        let opened = |w: &&Window| !open.known.iter().any(|k| k.id == w.id);
        if own.len() > 1 && own.iter().all(|w| has(w)) {
            Verdict::Same
        } else if own.iter().any(closed) && fresh.iter().any(opened) {
            Verdict::Other
        } else {
            Verdict::Unknown
        }
    }

    /// После стыка видны те же окна, что и до него.
    fn untouched(&self, open: &Open) -> bool {
        let from = open.gaps[0].0;
        open.known.iter().all(|k| self.now.contains(k))
            && self.now.iter().all(|w| self.seen.iter().any(|s| s.first < from && s.title == w.title))
    }

    /// Пора спросить календарь: возвращает, когда началась запись и когда микрофон заняли снова.
    pub fn asks(&mut self, now: u64) -> Option<(u64, u64)> {
        let open = self.open.as_ref()?;
        let back = open.gaps.last()?.1?;
        if open.asked || now < back + ASK_MS || self.verdict(open) != Verdict::Unknown {
            return None;
        }
        self.open.as_mut()?.asked = true;
        Some((self.began, back))
    }

    /// Ответ календаря: приходится ли стык на начало следующей встречи.
    pub fn answer(&mut self, next: bool) {
        if let Some(open) = &mut self.open {
            open.calendar = Some(next);
        }
    }

    /// Решает, что это было. `sound` — когда программа последний раз звучала. `hurry` — запись
    /// закрывается, ждать больше нельзя.
    pub fn decide(&mut self, now: u64, sound: Option<u64>, hurry: bool) -> Option<Decision> {
        if sound > self.sound {
            self.sound = sound;
            self.voiced += 1;
        }
        let open = self.open.as_ref()?;
        let (verdict, untouched) = (self.verdict(open), self.untouched(open));
        let open = self.open.as_mut()?;
        let (released, back) = *open.gaps.last()?;
        if let Some(t) = sound.filter(|&t| t > open.gaps[0].0 && open.sounds.last().is_none_or(|&l| t >= l + 500)) {
            open.sounds.push(t);
        }
        open.other_since = (verdict == Verdict::Other).then(|| open.other_since.unwrap_or(now));
        let listening = sound.is_some_and(|t| t > released + LISTENING_MS && t + CALM_MS > now);
        let settled = open.other_since.is_some_and(|t| hurry || now >= t + SETTLE_MS);
        if settled && (back.is_some() || listening) {
            return Some(self.next("title", None));
        }
        let waited = now.saturating_sub(back?);
        let by = match (verdict, open.calendar) {
            (Verdict::Same, _) if waited >= if untouched { STAYED_MS } else { WAIT_MS } => "title",
            _ if waited < WAIT_MS => return None,
            (Verdict::Unknown, Some(true)) => return Some(self.next("calendar", back.map(|t| t - 1))),
            (Verdict::Unknown, Some(false)) => "calendar",
            (Verdict::Unknown, None) if waited >= GIVE_UP_MS => "nothing",
            _ => return None,
        };
        self.open = None;
        Some(Decision::Same { by })
    }

    /// Запись просят удалить, а микрофон после перерыва занят снова или окно только что сменилось, и та же
    /// это встреча, ещё не видно. Прошлую потом не вернуть, поэтому удалять можно только то, что после стыка.
    pub fn doubt(&mut self) -> Option<Cut> {
        if self.open.is_none()
            && self.shadow.as_ref().is_some_and(|o| o.voiced && self.verdict(o) == Verdict::Other)
            && let Some(mut open) = self.shadow.take()
        {
            open.gaps[0].1 = Some(open.gaps[0].0);
            self.open = Some(open);
        }
        let gaps = &mut self.open.as_mut()?.gaps;
        let last = gaps.iter().rposition(|g| g.1.is_some())?;
        // после него микрофон могли отпустить ещё раз
        gaps.truncate(last + 1);
        let back = gaps[last].1;
        match self.next("user", back.map(|t| t.saturating_sub(1))) {
            Decision::Next { cut, .. } => Some(cut),
            Decision::Same { .. } => None,
        }
    }

    /// `changed` — когда началась следующая встреча. `None` — когда закрылось окно прошлой.
    fn next(&mut self, by: &'static str, changed: Option<u64>) -> Decision {
        let open = self.open.take().expect("стык");
        let last = |w: &Window| self.seen.iter().find(|s| s.title == w.title).map_or(0, |s| s.last);
        let gone = open.known.iter().filter(|k| !self.now.iter().any(|w| continues(&self.now, &open.known, w, k)));
        let changed = changed.or_else(|| gone.map(last).max()).unwrap_or(open.gaps[0].0);
        // микрофон могли отпускать и раньше, а окно закрылось вместе с одним из отпусканий
        let &(released, back) = open.gaps.iter().min_by_key(|g| g.0.abs_diff(changed)).expect("стык");
        let changed = changed.clamp(released, back.unwrap_or(u64::MAX));
        // окна прошлой встречи закрылись, остались главные. Иначе сами окна ничего не сказали
        let left = (by == "title").then(|| self.now.clone());
        let span = (self.began, open.gaps[0].0);
        self.past = Some(Past { seen: self.seen.clone(), habits: self.habits.clone(), left, span });
        let end = open.sounds.iter().rev().find(|&&t| t <= changed).map_or(released, |&t| t.max(released));
        let sounded = open.sounds.iter().find(|&&t| t > changed).map(|t| t - LEAD_MS.min(*t));
        let start = sounded.into_iter().chain(back).min().unwrap_or(changed).max(end);
        self.habits = self.habits_after();
        if by == "title" && self.habits.background.is_empty() {
            // окно встречи закрылось, а эти пережили стык: они и есть главные
            let stayed = self.now.iter().filter(|w| open.known.iter().any(|k| k.id == w.id));
            (self.habits.background, self.habits.idle) = stayed.map(|w| (w.id, w.title.clone())).unzip();
        }
        // окна следующей встречи уже видны, их история начинается со стыка
        self.seen.retain(|s| s.last > changed);
        for s in &mut self.seen {
            s.first = s.first.max(start);
            s.ms = s.ms.min(s.last - s.last.min(start));
        }
        (self.began, self.voiced, self.shadow) = (start, 0, None);
        Decision::Next { by, cut: Cut { end, start } }
    }

    /// Привычки программы вместе с этим созвоном.
    fn habits_after(&self) -> Habits {
        let mut h = self.habits.clone();
        let span = self.looked.unwrap_or(self.began).saturating_sub(self.began);
        let long: Vec<&str> =
            self.seen.iter().filter(|s| (s.ms + 2_000) * 2 >= span).map(|s| s.title.as_str()).collect();
        if h.calls == 0 {
            h.usual = long.into_iter().map(str::to_owned).collect();
        } else {
            h.usual.retain(|u| long.contains(&u.as_str()));
        }
        h.calls += 1;
        h
    }

    /// Созвон закончился. `left` — окна, которые остались у программы, когда окно встречи закрылось;
    /// `None` — оно ещё открыто.
    pub fn finish(self, left: Option<Vec<Window>>) -> Habits {
        let mut habits = self.habits_after();
        if let Some(left) = left {
            habits.background = left.iter().map(|w| w.id).collect();
            habits.idle = left.iter().map(|w| clean(&w.title)).collect();
        }
        habits
    }

    /// Тема этого созвона. `left` — окна, которые остались после созвона.
    /// Пока он идёт, первые секунды ждём: сначала в заголовке бывает имя комнаты.
    pub fn topic(&self, read: Read, left: Option<&[Window]>) -> Choice {
        let looked = self.looked.unwrap_or(self.began);
        if left.is_none() && looked < self.began + WARM_UP_MS {
            return Choice::default();
        }
        // после отпущенного микрофона открываются уже окна следующей встречи и вопросы программы
        let end = self.open.as_ref().map_or(looked + 1, |o| o.gaps[0].0.min(looked + 1));
        choose(&self.seen, &self.habits, left, (self.began, end), self.tabs, read)
    }

    /// Тема прошлой встречи после стыка. Отдаётся один раз.
    pub fn past_topic(&mut self, read: Read) -> Choice {
        let Some(p) = self.past.take() else { return Choice::default() };
        choose(&p.seen, &p.habits, p.left.as_deref(), p.span, self.tabs, read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Созвон по секундам: какие окна видны, когда занят микрофон, когда звучит программа.
    struct Play {
        seams: Seams,
        second: u64,
        held: bool,
        sound: Option<u64>,
        asked: Option<(u64, u64)>,
    }

    fn windows(list: &[(u64, &str)]) -> Vec<Window> {
        list.iter().map(|&(id, title)| Window::new(id, title)).collect()
    }

    impl Play {
        fn new(habits: Habits) -> Self {
            Self { seams: Seams::new(0, habits), second: 0, held: true, sound: None, asked: None }
        }

        /// Проигрывает до секунды `to`, останавливается на первом решении.
        fn to(&mut self, to: u64, held: bool, sounds: bool, list: &[(u64, &str)]) -> Option<Decision> {
            while self.second < to {
                let now = self.second * 1000;
                self.second += 1;
                if self.held != held {
                    self.held = held;
                    self.seams.mic(now, held);
                }
                if self.seams.is_due(now) {
                    self.seams.look(now, windows(list));
                }
                if sounds {
                    self.sound = Some(now);
                }
                self.asked = self.seams.asks(now).or(self.asked);
                if let Some(d) = self.seams.decide(now, self.sound, false) {
                    return Some(d);
                }
            }
            None
        }
    }

    const MAIN: (u64, &str) = (1, "Программа — логин");
    const A: (u64, &str) = (2, "Встреча · Планёрка");
    const B: (u64, &str) = (3, "Встреча · Ретро");

    fn knows() -> Habits {
        Habits {
            background: vec![1], idle: vec!["Программа — логин".into()], usual: Vec::new(), calls: 1
        }
    }

    fn topic_of(p: &Play, left: Option<&[(u64, &str)]>) -> Option<String> {
        let left = left.map(windows);
        p.seams.topic(&|t| crate::topic::of_title(t, "программа.exe"), left.as_deref()).topic
    }

    #[test]
    fn тема_созвона_из_окна() {
        let topic = Some("Планёрка".to_owned());
        // программа известна: первые секунды в окне имя комнаты, тему ждём
        let mut p = Play::new(knows());
        p.to(6, true, true, &[MAIN, (2, "Комната 7")]);
        assert_eq!(topic_of(&p, None), None);
        p.to(15, true, true, &[MAIN, A]);
        assert_eq!(topic_of(&p, None), None, "двадцать секунд ещё не прошли");
        p.to(40, true, true, &[MAIN, A]);
        assert_eq!(topic_of(&p, None), topic);
        // меню и список участников открывали ненадолго
        p.to(60, true, true, &[MAIN, A, (5, "Кто звонит в дверь")]);
        assert_eq!((topic_of(&p, None), topic_of(&p, Some(&[MAIN]))), (topic.clone(), topic.clone()));

        // программу перезапустили, номера окон другие
        let mut p = Play::new(knows());
        p.to(60, true, true, &[(7, MAIN.1), (8, A.1)]);
        assert_eq!(topic_of(&p, None), topic);

        // первый созвон: главное окно узнаём только в конце
        let mut p = Play::new(Habits::default());
        let main = (1, "Программа — Иван Петров");
        p.to(60, true, true, &[main, A]);
        assert_eq!(topic_of(&p, None), None);
        assert_eq!(topic_of(&p, Some(&[main])), topic);

        // одно окно на всё: тема сменяет обычный заголовок
        let mut p = Play::new(Habits::default());
        p.to(5, true, true, &[(1, "Мой день")]);
        p.to(60, true, true, &[(1, "Планёрка")]);
        assert_eq!(topic_of(&p, Some(&[(1, "Мой день")])), topic);
        // главное окно с человеком в заголовке и встреча без темы: названия нет
        let mut p = Play::new(Habits::default());
        p.to(60, true, true, &[(1, "Иван Петров"), (2, "abc-defg-hij")]);
        assert_eq!(topic_of(&p, Some(&[(1, "Иван Петров")])), None);
    }

    /// Что решили с каждым заголовком.
    fn whys(c: &Choice) -> Vec<(&str, &str)> {
        c.list.iter().map(|v| (v.title.as_str(), v.why)).collect()
    }

    #[test]
    fn всплывающее_окно_не_тема() {
        let read = |t: &str| crate::topic::of_title(t, "программа.exe");
        let room = (2, "Встреча · abc-defg-hij");
        let popup = |title: &str| Window { service: true, ..Window::new(9, title) };
        for habits in [Habits::default(), knows()] {
            // в окне встречи только имя комнаты, а в конце открылись меню и напоминание
            let mut p = Play::new(habits);
            p.to(700, true, true, &[MAIN, room]);
            let list = |extra: Window| vec![Window::new(MAIN.0, MAIN.1), Window::new(room.0, room.1), extra];
            p.seams.look(700_000, list(popup("Меню окна")));
            p.seams.look(705_000, list(Window::new(8, "Скоро следующая")));
            assert_eq!(p.seams.topic(&read, None).topic, None);
            let left = windows(&[MAIN]);
            let end = p.seams.topic(&read, Some(&left));
            assert_eq!((end.topic.as_deref(), end.why), (None, "none"));
            let want = [(MAIN.1, "main"), (room.1, "room"), ("Меню окна", "service"), ("Скоро следующая", "brief")];
            assert_eq!(whys(&end), want);
        }
        // микрофон отпущен, и открылось окно с чужими словами
        let mut p = Play::new(knows());
        p.to(30, true, true, &[MAIN, room]);
        p.to(33, false, false, &[MAIN, (8, "Скоро следующая")]);
        let c = p.seams.topic(&read, None);
        assert_eq!((c.topic.as_deref(), whys(&c)[2]), (None, ("Скоро следующая", "after")));
    }

    #[test]
    fn причина_выбора_темы() {
        let read = |t: &str| crate::topic::of_title(t, "программа.exe");
        let mut p = Play::new(knows());
        assert_eq!(p.seams.topic(&read, None).why, "", "выбирать рано");
        p.to(4, true, true, &[MAIN, (2, "Вход в комнату")]);
        p.to(100, true, true, &[MAIN, A, (5, "Доска")]);
        p.to(160, true, true, &[MAIN, A]);
        let c = p.seams.topic(&read, None);
        assert_eq!((c.topic.as_deref(), c.why), (Some("Планёрка"), "longest"));
        let want = [(MAIN.1, "main"), ("Вход в комнату", "start"), (A.1, "chosen"), ("Доска", "shorter")];
        assert_eq!(whys(&c), want);
        assert_eq!((c.list[2].window, c.list[2].first_ms / 1000, c.list[2].last_ms / 1000), (2, 4, 159));

        // счётчик в заголовке меняется, а окно одно и то же
        let mut p = Play::new(knows());
        for n in 0..8 {
            let title = format!("Планёрка, нас {}", n / 2);
            p.to(20 * (n + 1), true, true, &[MAIN, (2, &title)]);
        }
        assert!(p.seams.topic(&read, None).topic.is_some());

        // вкладки браузера: каждая видна недолго, и это не повод от них отказаться
        for (tabs, topic) in [(false, None), (true, Some("Планёрка"))] {
            let mut p = Play::new(Habits::default());
            p.seams = std::mem::replace(&mut p.seams, Seams::new(0, Habits::default())).tabs(tabs);
            p.to(100, true, true, &[(1, "abc-defg-hij")]);
            p.to(140, true, true, &[(1, "Планёрка")]);
            assert_eq!(p.seams.topic(&read, None).topic.as_deref(), topic);
        }
    }

    #[test]
    fn не_сохранять_сразу_после_перехода() {
        let mut p = Play::new(knows());
        p.to(600, true, true, &[MAIN, A]);
        assert_eq!(p.seams.doubt(), None, "стыка нет: удаляется всё");
        p.to(603, false, false, &[MAIN]);
        assert_eq!(p.seams.doubt(), None, "следующая ещё не началась");
        p.to(604, true, false, &[MAIN]);
        let cut = p.seams.doubt().expect("микрофон занят снова");
        assert!((600_000..604_000).contains(&cut.end) && (603_000..=604_000).contains(&cut.start), "{cut:?}");
        assert_eq!(p.seams.doubt(), None);

        // стык уже разобрали: та же встреча, удаляется вся
        let mut p = Play::new(knows());
        p.to(600, true, true, &[MAIN, A]);
        p.to(603, false, false, &[MAIN, A]);
        assert_eq!(p.to(640, true, true, &[MAIN, A]), Some(Decision::Same { by: "title" }));
        assert_eq!(p.seams.doubt(), None);

        // окно сменилось, а микрофон программа не отпускала
        let mut p = Play::new(knows());
        p.to(600, true, true, &[MAIN, A]);
        p.to(606, true, true, &[MAIN, B]);
        let cut = p.seams.doubt().expect("окно сменилось");
        assert!((599_000..=606_000).contains(&cut.start) && cut.end == cut.start, "{cut:?}");
    }

    #[test]
    fn у_каждой_встречи_своя_тема() {
        let read = |t: &str| crate::topic::of_title(t, "программа.exe");
        for habits in [Habits::default(), knows()] {
            let mut p = Play::new(habits);
            p.to(600, true, true, &[MAIN, A]);
            p.to(604, false, false, &[MAIN]);
            let d = p.to(640, true, true, &[MAIN, B]);
            assert!(matches!(d, Some(Decision::Next { .. })), "{d:?}");
            assert_eq!(p.seams.past_topic(&read).topic.as_deref(), Some("Планёрка"));
            assert_eq!(p.seams.past_topic(&read).topic, None);
            p.to(700, true, true, &[MAIN, B]);
            // главное окно пережило стык, поэтому тему второй встречи видно, пока она идёт
            assert_eq!(topic_of(&p, None).as_deref(), Some("Ретро"));
            assert_eq!(topic_of(&p, Some(&[MAIN])).as_deref(), Some("Ретро"));
        }
        // первая встреча короче двадцати секунд
        let mut p = Play::new(Habits::default());
        p.to(2, true, true, &[MAIN, (2, "abc-defg-hij")]);
        p.to(9, true, true, &[MAIN, A]);
        p.to(14, false, true, &[MAIN]);
        assert!(matches!(p.to(40, true, true, &[MAIN, B]), Some(Decision::Next { .. })));
        assert_eq!(p.seams.past_topic(&read).topic.as_deref(), Some("Планёрка"));
    }

    #[test]
    fn следующая_встреча_узнаётся_по_окну() {
        for habits in [Habits::default(), knows()] {
            let mut p = Play::new(habits);
            assert_eq!(p.to(600, true, true, &[MAIN, A]), None);
            // окно закрылось, четыре секунды тишины, во второй встрече говорят раньше, чем занят микрофон
            assert_eq!(p.to(604, false, false, &[MAIN]), None);
            assert_eq!(p.to(606, false, true, &[MAIN, B]), None);
            let d = p.to(640, true, true, &[MAIN, B]);
            let Some(Decision::Next { by: "title", cut }) = d else { panic!("{d:?}") };
            assert_eq!(cut, Cut { end: 600_000, start: 604_000 - LEAD_MS });
            assert!(p.second < 616, "решено на {}-й секунде", p.second);
            // дальше та же запись ждёт следующего стыка
            assert_eq!(p.to(1200, true, true, &[MAIN, B]), None);
            assert_eq!(p.to(1202, false, false, &[MAIN]), None);
            let d = p.to(1240, true, true, &[MAIN, (4, "Встреча · Обзор")]);
            assert!(matches!(d, Some(Decision::Next { by: "title", cut }) if cut.end == 1_200_000), "{d:?}");
        }
    }

    #[test]
    fn общее_начало_заголовков_не_мешает() {
        // сначала в окне просто «Встреча», у главного окна тоже общее начало с остальными
        let main = (1, "Программа");
        for habits in [Habits::default(), knows()] {
            let mut p = Play::new(habits);
            p.to(3, true, true, &[main, (2, "Программа · Встреча")]);
            p.to(600, true, true, &[main, (2, "Программа · Встреча · Планёрка")]);
            p.to(602, false, false, &[main]);
            assert_eq!(p.to(605, true, true, &[main, (3, "Программа · Встреча")]), None);
            let d = p.to(640, true, true, &[main, (3, "Программа · Встреча · Ретро")]);
            assert!(matches!(d, Some(Decision::Next { by: "title", .. })), "{d:?}");
        }
        // а дописанный адрес встречу не меняет
        let mut p = Play::new(knows());
        p.to(600, true, true, &[MAIN, A]);
        p.to(602, false, false, &[MAIN]);
        let d = p.to(640, true, true, &[MAIN, (3, "Встреча · Планёрка (адрес)")]);
        assert_eq!(d, Some(Decision::Same { by: "title" }));
    }

    #[test]
    fn перезаход_в_ту_же_встречу() {
        for habits in [Habits::default(), knows()] {
            let mut p = Play::new(habits);
            p.to(900, true, true, &[MAIN, A]);
            p.to(908, false, false, &[MAIN]);
            // окно новое, тема прежняя; сначала вместо неё короткое имя, и ещё открыт чат
            assert_eq!(p.to(910, true, true, &[MAIN, (7, "Встреча"), (8, "Чат")]), None);
            let d = p.to(960, true, true, &[MAIN, (7, "Встреча · Планёрка"), (8, "Чат")]);
            assert_eq!(d, Some(Decision::Same { by: "title" }));
            assert_eq!(p.asked, None, "календарь тут не нужен");
        }
    }

    #[test]
    fn перезаход_и_новый_статус_до_первого_опыта() {
        let mut p = Play::new(Habits::default());
        p.to(300, true, true, &[MAIN, A]);
        p.to(303, false, false, &[MAIN]);
        let d = p.to(340, true, true, &[(1, "Программа — другой статус"), (5, "Встреча · Планёрка")]);
        assert_eq!(d, Some(Decision::Same { by: "title" }));
    }

    #[test]
    fn выключенный_микрофон_и_статус_в_главном_окне() {
        // у главного окна сменился статус, окно встречи на месте
        for (habits, by) in [(knows(), "title"), (Habits::default(), "nothing")] {
            let mut p = Play::new(habits);
            p.to(300, true, true, &[MAIN, A]);
            p.to(310, false, true, &[MAIN, A]);
            let d = p.to(400, true, true, &[(1, "Программа — другой статус"), A]);
            assert_eq!(d, Some(Decision::Same { by }));
        }
    }

    #[test]
    fn показ_экрана_вскоре_после_перебоя_с_микрофоном() {
        let call = (3, "Звонок: Вера");
        let share = (4, "Показ экрана");
        for habits in [Habits::default(), knows()] {
            let mut p = Play::new(habits);
            p.to(15, true, true, &[MAIN, A]);
            p.to(21, true, true, &[MAIN, A, call]);
            p.to(28, true, true, &[MAIN, A]);
            // приняли звонок: микрофон на миг отпущен, окно встречи на месте
            p.to(30, false, true, &[MAIN, A, call]);
            assert_eq!(p.to(44, true, true, &[MAIN, A, call]), Some(Decision::Same { by: "title" }));
            // окно встречи свернулось в панель показа, а потом вернулось
            assert_eq!(p.to(62, true, true, &[MAIN, share]), None);
            assert_eq!(p.to(120, true, true, &[MAIN, (5, A.1)]), None);
        }
        // а если рядом открылось новое окно, ждём дольше: прошлую встречу могут закрыть и позже
        let mut p = Play::new(knows());
        p.to(300, true, true, &[MAIN, A]);
        p.to(302, false, true, &[MAIN, A]);
        assert_eq!(p.to(314, true, true, &[MAIN, A, B]), None);
        assert!(matches!(p.to(330, true, true, &[MAIN, B]), Some(Decision::Next { .. })));
    }

    #[test]
    fn одно_окно_меняет_заголовок() {
        // как в программах, где созвон идёт в главном окне
        let mut p = Play::new(Habits {
            background: vec![1],
            idle: vec!["Программа — логин".into()],
            usual: Vec::new(),
            calls: 1,
        });
        p.to(300, true, true, &[(1, "Планёрка — Толк")]);
        p.to(302, false, false, &[(1, "Толк")]);
        let d = p.to(340, true, true, &[(1, "(3) Ретро — Толк 00:05")]);
        assert!(matches!(d, Some(Decision::Next { by: "title", .. })), "{d:?}");
    }

    #[test]
    fn неизменный_заголовок_решает_календарь() {
        let habits =
            Habits { background: vec![1], idle: Vec::new(), usual: vec!["Конференция".into()], calls: 2 };
        for (next, wanted) in [(true, true), (false, false)] {
            let mut p = Play::new(habits.clone());
            let list = [MAIN, (2, "Конференция")];
            p.to(1500, true, true, &list);
            p.to(1503, false, false, &[MAIN]);
            assert_eq!(p.to(1512, true, true, &list), None);
            assert_eq!(p.asked, Some((0, 1_503_000)));
            p.seams.answer(next);
            let d = p.to(1560, true, true, &list);
            match d {
                Some(Decision::Next { by: "calendar", cut }) if wanted => {
                    assert_eq!(cut, Cut { end: 1_500_000, start: 1_503_000 - LEAD_MS });
                }
                Some(Decision::Same { by: "calendar" }) if !wanted => {}
                _ => panic!("{d:?}"),
            }
        }
    }

    #[test]
    fn без_окон_и_календаря_запись_одна() {
        let mut p = Play::new(Habits::default());
        p.to(100, true, true, &[]);
        p.to(103, false, false, &[]);
        assert_eq!(p.to(200, true, true, &[]), Some(Decision::Same { by: "nothing" }));
        assert!(p.second >= 143 && p.asked.is_some());
    }

    #[test]
    fn в_следующей_встрече_только_слушают() {
        let mut p = Play::new(knows());
        p.to(600, true, true, &[MAIN, A]);
        // микрофон больше не занят, голоса идут
        let d = p.to(700, false, true, &[MAIN, B]);
        let Some(Decision::Next { by: "title", cut }) = d else { panic!("{d:?}") };
        assert!(cut.start >= 598_000 && cut.start <= 601_000 && cut.end <= cut.start, "{cut:?}");
        assert!((628..=638).contains(&p.second), "{}", p.second);
        // а короткий звук после встречи новой не считается
        let mut p = Play::new(knows());
        p.to(600, true, true, &[MAIN, A]);
        p.to(603, false, true, &[MAIN]);
        assert_eq!(p.to(625, false, false, &[MAIN, (9, "Просмотр")]), None);
    }

    #[test]
    fn страница_входа_не_встреча() {
        let mut p = Play::new(knows());
        // вошли по ссылке: сначала короткое имя, микрофон для проверки, потом тема в том же окне
        p.to(30, true, false, &[MAIN, (2, "Встреча · abcd")]);
        p.to(31, false, false, &[MAIN, (2, "Встреча · abcd")]);
        let d = p.to(100, true, true, &[MAIN, A]);
        assert!(matches!(d, Some(Decision::Same { .. })), "{d:?}");
        // а если никто не пришёл и открыто другое окно, это следующая встреча
        let mut p = Play::new(knows());
        p.to(300, true, false, &[MAIN, A]);
        p.to(302, false, false, &[MAIN]);
        assert!(matches!(p.to(340, true, true, &[MAIN, B]), Some(Decision::Next { .. })));
    }

    #[test]
    fn смена_без_отпущенного_микрофона_видна() {
        let mut p = Play::new(knows());
        assert_eq!(p.to(100, true, true, &[MAIN, A]), None);
        assert!(!p.seams.slipped(100_000));
        assert_eq!(p.to(110, true, true, &[MAIN, B]), None);
        assert!(!p.seams.slipped(110_000), "ждём, не вернётся ли");
        assert_eq!(p.to(130, true, true, &[MAIN, B]), None);
        assert!(p.seams.slipped(130_000) && !p.seams.slipped(131_000), "один раз");
        // чат открыли и закрыли — не смена
        p.to(300, true, true, &[MAIN, B, (8, "Чат")]);
        p.to(400, true, true, &[MAIN, B]);
        assert!(!p.seams.slipped(400_000));
    }

    #[test]
    fn микрофон_отпускали_и_перед_переходом() {
        let mut p = Play::new(knows());
        p.to(600, true, true, &[MAIN, A]);
        p.to(603, false, true, &[MAIN, A]);
        assert_eq!(p.to(609, true, true, &[MAIN, A]), None);
        p.to(612, false, false, &[MAIN]);
        let d = p.to(654, true, true, &[MAIN, B]);
        let Some(Decision::Next { cut, .. }) = d else { panic!("{d:?}") };
        assert_eq!(cut, Cut { end: 609_000, start: 612_000 - LEAD_MS }, "режем у закрытого окна");
    }

    #[test]
    fn спешка_при_закрытии_записи() {
        let mut p = Play::new(knows());
        p.to(600, true, true, &[MAIN, A]);
        p.to(602, false, false, &[MAIN]);
        assert_eq!(p.to(604, true, true, &[MAIN, B]), None);
        assert!(matches!(p.seams.decide(604_000, None, true), Some(Decision::Next { .. })));
        let mut p = Play::new(knows());
        p.to(600, true, true, &[MAIN, A]);
        p.to(602, false, false, &[MAIN]);
        assert_eq!(p.to(604, true, true, &[MAIN]), None);
        assert_eq!(p.seams.decide(604_000, None, true), None, "не знаем — не делим");
    }

    #[test]
    fn заголовок_без_счётчиков() {
        assert_eq!(clean("(12) Толк"), "Толк");
        assert_eq!(clean("● [3] Спринт 12  00:15:07 — Толк"), "Спринт 12 — Толк");
        assert!(same("Планёрка", "Планёрка · 123") && !same("Спринт 1", "Спринт 12") && !same("А", "А и Б"));
    }

    #[test]
    fn привычки_программы() {
        let mut p = Play::new(Habits::default());
        p.to(100, true, true, &[MAIN, A]);
        let h = p.seams.finish(Some(windows(&[MAIN])));
        assert_eq!((h.background.as_slice(), h.usual.len(), h.calls), (&[1u64][..], 2, 1));
        let mut p = Play::new(h);
        p.to(100, true, true, &[MAIN, B]);
        assert_eq!(p.seams.finish(Some(windows(&[MAIN]))).usual, ["Программа — логин"]);
    }
}
