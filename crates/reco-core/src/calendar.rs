//! Какая встреча календаря записана: подбор по времени записи и ссылке на созвон.

use serde_json::{Value, json};

use crate::topic::{self, Topic};

const MINUTE: u64 = 60_000;
/// Настолько раньше начала люди заходят в созвон.
const EARLY: u64 = 10 * MINUTE;
/// Хуже этой оценки событие не подходит.
const FITS: f64 = 0.6;
/// Насколько вторая встреча может уступать лучшей, чтобы её стоило показать.
const RIVAL: f64 = 0.7;
/// Насколько далёкие встречи показывать, когда человек выбирает сам.
const NEAR: u64 = 120 * MINUTE;
/// Сколько их, чтобы список помещался на экран.
const MOST_NEAR: usize = 6;

/// Событие календаря. Время — миллисекунды Unix.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Event {
    pub key: String,
    /// Номер календаря, в котором оно лежит.
    pub calendar: String,
    pub title: String,
    pub start: u64,
    pub end: u64,
    /// Участники без хозяина календаря.
    pub people: Vec<String>,
    pub link: String,
    pub all_day: bool,
    /// Время помечено как свободное.
    pub free: bool,
    pub declined: bool,
    /// Приглашение принято или событие своё.
    pub accepted: bool,
}

fn cancelled(title: &str) -> bool {
    let title = title.trim_start().to_lowercase();
    ["отменено:", "отменена:", "отмена:", "canceled:", "cancelled:"].iter().any(|p| title.starts_with(p))
}

impl Event {
    pub fn read(v: &Value) -> Option<Self> {
        let text = |key: &str| v[key].as_str().unwrap_or_default().trim().to_owned();
        let flag = |key: &str| v[key].as_bool().unwrap_or(false);
        let person = |p: &Value| {
            let named = p["name"].as_str().or(p.as_str()).filter(|s| !s.trim().is_empty());
            named.or(p["email"].as_str()).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
        };
        let people = v["people"].as_array().into_iter().flatten();
        let response = text("response");
        Some(Self {
            key: text("key"),
            calendar: text("calendar"),
            title: text("title"),
            start: v["start"].as_u64()?,
            end: v["end"].as_u64()?,
            people: people.filter(|p| !p["me"].as_bool().unwrap_or(false)).filter_map(person).collect(),
            link: text("link"),
            all_day: flag("allDay"),
            free: flag("free"),
            declined: response == "declined",
            accepted: matches!(response.as_str(), "accepted" | "organizer" | "none" | ""),
        })
    }

    /// Поле `calendar` в `meta.json`: его читают и внешние программы.
    pub fn json(&self) -> Value {
        json!({ "title": self.title, "event_title": self.title, "attendees": self.people, "link": self.link,
            "start": self.start, "end": self.end, "calendar": self.calendar, "key": self.key })
    }

    /// Насколько событие похоже на запись по времени и ссылке. `None` — это не она.
    fn score(&self, app: Option<&str>, start: u64, end: Option<u64>) -> Option<f64> {
        if self.all_day || self.declined || self.title.is_empty() || cancelled(&self.title) || self.end <= self.start {
            return None;
        }
        // пока созвон идёт, известно только его начало
        let end = end.unwrap_or(start + MINUTE).max(start + 1);
        let len = end - start;
        let shared = end.min(self.end).saturating_sub(start.max(self.start.saturating_sub(EARLY)));
        if shared * 2 < len.min(10 * MINUTE) || shared == 0 {
            return None;
        }
        let late = start.abs_diff(self.start).min(30 * MINUTE) as f64 / (30 * MINUTE) as f64;
        let mut score = shared as f64 / len as f64 + 0.5 * (1.0 - late);
        score += match app.map(|a| same_place(a, &self.link)) {
            Some(Some(true)) => 1.0,
            Some(Some(false)) => -0.5,
            _ => 0.0,
        };
        score += if self.people.is_empty() && self.link.is_empty() { -0.6 } else { 0.2 };
        score -= if self.free { 0.3 } else { 0.0 };
        score += if self.accepted { 0.1 } else { 0.0 };
        Some(score)
    }
}

/// Ведёт ли ссылка в эту программу. `None` — по ней не понять.
fn same_place(exe: &str, link: &str) -> Option<bool> {
    const KNOWN: [&str; 9] =
        ["ktalk", "trueconf", "zoom", "teams", "telemost", "elseconf", "webex", "meet.google", "jazz.sber"];
    let host = link.split("://").nth(1)?.split(['/', '?']).next()?.to_lowercase();
    let place = KNOWN.iter().find(|k| host.contains(*k))?;
    let exe = exe.to_lowercase();
    let known = KNOWN.iter().any(|k| exe.contains(k));
    // про браузер и незнакомую программу сказать нечего
    if exe.contains(place) { Some(true) } else { known.then_some(false) }
}

/// Миллисекунды Unix из местного времени ISO 8601 со сдвигом: `2026-12-23T10:05:00.123+04:00`.
pub fn unix_ms(iso: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| iso.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let seconds = n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?;
    let zone = iso.get(iso.len().checked_sub(6)?..)?;
    let offset = match zone.as_bytes()[0] {
        sign @ (b'+' | b'-') => {
            let minutes = zone.get(1..3)?.parse::<i64>().ok()? * 60 + zone.get(4..6)?.parse::<i64>().ok()?;
            if sign == b'-' { -minutes } else { minutes }
        }
        _ if iso.ends_with('Z') => 0,
        _ => return None,
    };
    let fraction = iso.get(19..).and_then(|rest| rest.strip_prefix('.')).unwrap_or_default();
    let digits = fraction.bytes().take_while(u8::is_ascii_digit).take(3);
    let ms = digits.chain(std::iter::repeat(b'0')).take(3).fold(0, |ms, d| ms * 10 + i64::from(d - b'0'));
    // дни от 1970-01-01 по григорианскому календарю, год считается с марта
    let y = if m <= 2 { y - 1 } else { y };
    let (era, year) = (y.div_euclid(400), y.rem_euclid(400));
    let day = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let days = era * 146_097 + year * 365 + year / 4 - year / 100 + day - 719_468;
    u64::try_from((days * 86_400 + seconds - offset * 60) * 1000 + ms).ok()
}

/// Лучшая встреча и вторая, если она почти так же хороша.
///
/// `calendars` — где искать, `None` — везде. `end` — конец записи, `None` — она ещё идёт.
/// `topic` — тема из окна созвона, она важнее времени: если ни одна встреча на неё не похожа, лучшей нет,
/// а подходящая по времени остаётся второй, подсказкой.
pub fn pick(
    events: &[Event],
    calendars: Option<&[String]>,
    app: Option<&str>,
    topic: Option<&Topic>,
    start: u64,
    end: Option<u64>,
) -> (Option<Event>, Option<Event>) {
    let wanted = events.iter().filter(|e| calendars.is_none_or(|list| list.contains(&e.calendar)));
    let mut fit: Vec<(f64, &Event)> = wanted.filter_map(|e| Some((e.score(app, start, end)?, e))).collect();
    fit.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.start.cmp(&b.1.start)));
    if let Some(topic) = topic {
        let alike = fit.iter().filter_map(|(score, e)| Some((topic::alike(&topic.text, e)?, *score, *e)));
        let mut alike: Vec<(f64, f64, &Event)> = alike.collect();
        // самое похожее, а при равном сходстве — подходящее по времени и ссылке
        alike.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.total_cmp(&a.1)));
        if let Some(best) = alike.first() {
            fit = alike.iter().filter(|a| a.0 == best.0).map(|a| (a.1, a.2)).collect();
        } else {
            fit.retain(|f| f.0 >= FITS);
            if topic.names {
                return (None, fit.first().map(|f| f.1.clone()));
            }
        }
    } else {
        fit.retain(|f| f.0 >= FITS);
    }
    // одна и та же встреча бывает в двух календарях
    let second = fit.iter().skip(1).find(|(score, e)| {
        let best = fit[0];
        best.0 - score <= RIVAL && !(e.title == best.1.title && e.start == best.1.start)
    });
    (fit.first().map(|f| f.1.clone()), second.map(|f| f.1.clone()))
}

/// Из чего человек выбирает встречу сам: те, что идут в момент `at`, и соседние по времени.
/// Отклонённые тоже: на них иногда приходят.
pub fn around(events: &[Event], calendars: Option<&[String]>, at: u64) -> (Vec<Event>, Vec<Event>) {
    let real = |e: &&Event| !e.all_day && !e.title.is_empty() && !cancelled(&e.title) && e.end > e.start;
    let wanted = events.iter().filter(|e| calendars.is_none_or(|list| list.contains(&e.calendar))).filter(real);
    let mut all: Vec<Event> = wanted.cloned().collect();
    all.sort_by(|a, b| (a.start, &a.title).cmp(&(b.start, &b.title)));
    // одна и та же встреча бывает в двух календарях
    all.dedup_by(|a, b| (a.start, &a.title) == (b.start, &b.title));
    let (live, mut near): (Vec<_>, Vec<_>) = all.into_iter().partition(|e| (e.start..e.end).contains(&at));
    let far = |e: &Event| if e.start > at { e.start - at } else { at.saturating_sub(e.end) };
    near.retain(|e| far(e) <= NEAR);
    near.sort_by_key(far);
    near.truncate(MOST_NEAR);
    near.sort_by_key(|e| e.start);
    (live, near)
}

/// Приходится ли момент `at` на начало другой встречи. Запись идёт с `start`, программа отпустила
/// микрофон и заняла его снова, и надо понять, перезаход это или следующий созвон.
pub fn is_next(events: &[Event], calendars: Option<&[String]>, app: Option<&str>, start: u64, at: u64) -> bool {
    let Some(after) = pick(events, calendars, app, None, at, None).0 else { return false };
    let near = after.start > start && after.start.abs_diff(at) <= EARLY;
    near && match pick(events, calendars, app, None, start, Some(at)).0 {
        // в ту же встречу заходят заранее, но не настолько
        Some(b) if (b.start, &b.title) == (after.start, &after.title) => after.start > start + EARLY,
        // прежняя ещё идёт по календарю — значит, это она и есть
        Some(b) => b.end <= at.max(after.start) + EARLY / 2,
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(title: &str, from: u64, to: u64, link: &str, people: &[&str]) -> Event {
        Event {
            title: title.into(),
            start: from * MINUTE,
            end: to * MINUTE,
            link: link.into(),
            people: people.iter().map(|p| (*p).to_owned()).collect(),
            accepted: true,
            ..Event::default()
        }
    }

    fn best(events: &[Event], app: &str, from: u64, to: u64) -> (Option<String>, Option<String>) {
        let (a, b) = pick(events, None, Some(app), None, from * MINUTE, Some(to * MINUTE));
        (a.map(|e| e.title), b.map(|e| e.title))
    }

    #[test]
    fn встреча_по_времени_и_ссылке() {
        let list = [
            event("Планёрка", 600, 630, "https://firma.ktalk.ru/abc", &["Анна"]),
            event("Обзор", 600, 660, "https://zoom.us/j/1", &["Борис"]),
            event("Фокус", 540, 720, "", &[]),
            event("Потом", 660, 690, "https://firma.ktalk.ru/def", &["Вера"]),
        ];
        assert_eq!(best(&list, "ktalk.exe", 598, 629), (Some("Планёрка".into()), None));
        assert_eq!(best(&list, "Zoom.exe", 601, 655), (Some("Обзор".into()), None));
        // программа незнакомая: обе подходят почти одинаково, показываем вторую
        let (a, b) = best(&list, "chrome.exe", 601, 628);
        assert!(a.is_some() && b.is_some() && a != b, "{a:?} {b:?}");
        assert_eq!(best(&list, "ktalk.exe", 657, 680).0, Some("Потом".into()), "зашли на три минуты раньше");
        assert_eq!(best(&list, "ktalk.exe", 800, 830), (None, None));
    }

    #[test]
    fn лишние_события_пропущены() {
        let day = Event { all_day: true, ..event("День рождения", 0, 1440, "", &["Анна"]) };
        let no = Event { declined: true, ..event("Отказ", 600, 660, "", &["Анна"]) };
        let list = [day, no, event("Отменено: Созвон", 600, 660, "", &["Анна"])];
        assert_eq!(best(&list, "a.exe", 600, 660), (None, None));
        // короткий звонок посреди личного блока времени — не он
        let block = [event("Фокус", 540, 720, "", &[])];
        assert_eq!(best(&block, "a.exe", 640, 650).0, None);
        let twins = [event("Созвон", 600, 630, "", &["А"]), event("Созвон", 600, 630, "", &["А"])];
        assert_eq!(best(&twins, "a.exe", 600, 630), (Some("Созвон".into()), None), "одна встреча в двух календарях");
    }

    #[test]
    fn тема_окна_важнее_времени() {
        let link = "https://firma.ktalk.ru/abc";
        let list = [
            event("Планёрка", 600, 660, link, &["Анна"]),
            event("Ретро по теплицам", 600, 660, link, &["Борис"]),
            event("Обзор", 600, 660, "", &[]),
        ];
        let by = |text: &str, names: bool| {
            let topic = Topic { text: text.into(), names };
            let (a, b) = pick(&list, None, Some("ktalk.exe"), Some(&topic), 601 * MINUTE, Some(650 * MINUTE));
            (a.map(|e| e.title), b.map(|e| e.title))
        };
        assert_eq!(by("Ретро", true), (Some("Ретро по теплицам".into()), None), "совпало частично");
        assert_eq!(by("Обзор", true).0, Some("Обзор".into()), "ссылки и участников у события может не быть");
        // три встречи в календаре, а позвали на четвёртую
        assert_eq!(by("Срочный разбор аварии", true), (None, Some("Планёрка".into())));
        // вкладка браузера могла быть любой: тогда решает время
        assert_eq!(by("Прогноз погоды", false).0, Some("Планёрка".into()));
        assert_eq!(by("Ретро", false).0, Some("Ретро по теплицам".into()));
        // одинаковые названия различает время
        let twice = [event("Созвон А", 540, 570, link, &["Анна"]), event("Созвон А", 600, 630, link, &["Борис"])];
        let topic = Topic { text: "Созвон А".into(), names: true };
        let found = pick(&twice, None, None, Some(&topic), 599 * MINUTE, Some(630 * MINUTE)).0;
        assert_eq!(found.map(|e| e.start), Some(600 * MINUTE));
    }

    #[test]
    fn стык_встреч() {
        let link = "https://firma.ktalk.ru/abc";
        let list = [
            event("Планёрка", 600, 630, link, &["Анна"]),
            event("Ретро", 630, 660, link, &["Борис"]),
            event("Обзор", 720, 780, link, &["Вера"]),
        ];
        let next = |start: u64, at: u64| is_next(&list, None, Some("ktalk.exe"), start * MINUTE, at * MINUTE);
        assert!(next(600, 630) && next(599, 627) && next(601, 636), "стык рядом с началом следующей");
        assert!(!next(600, 615), "обрыв посреди встречи");
        assert!(!next(626, 633), "зашли пораньше и перезашли");
        assert!(!next(631, 650) && !next(600, 700), "второй встречи рядом нет");
        assert!(next(690, 719), "до этого созвон был без встречи в календаре");
        let long = [event("Штаб", 600, 720, link, &["Анна"]), event("Ретро", 630, 660, link, &["Борис"])];
        assert!(!is_next(&long, None, Some("ktalk.exe"), 600 * MINUTE, 631 * MINUTE), "первая ещё не кончилась");
    }

    #[test]
    fn во_время_созвона_и_выбор_календарей() {
        let mut e = event("Планёрка", 600, 630, "", &["Анна"]);
        e.calendar = "work".into();
        let list = [e];
        let live =
            |calendars: Option<&[String]>, at: u64| pick(&list, calendars, None, None, at * MINUTE, None).0.is_some();
        assert!(live(None, 595) && live(None, 610) && !live(None, 580) && !live(None, 640));
        assert!(live(Some(&["work".into()]), 600) && !live(Some(&["home".into()]), 600));
    }

    #[test]
    fn время_из_записи() {
        assert_eq!(unix_ms("1970-01-01T04:00:00.000+04:00"), Some(0));
        assert_eq!(unix_ms("2026-12-23T10:05:07.250+04:00"), Some(1_798_005_907_250));
        assert_eq!(unix_ms("2024-02-29T23:59:59-03:30"), Some(1_709_263_799_000));
        assert_eq!(unix_ms("2026-12-23T06:05:07Z"), Some(1_798_005_907_000));
        for bad in ["", "2026-12-23", "2026-12-23T10:05:07", "не время вовсе, просто текст"] {
            assert_eq!(unix_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn событие_из_ответа_wincal() {
        let v = json!({ "key": "k", "calendar": "c", "title": " Тема ", "start": 1, "end": 2, "response": "declined",
            "people": [{"name": "Анна"}, {"name": "", "email": "b@example.com"}, {"name": "Я", "me": true}] });
        let e = Event::read(&v).unwrap();
        assert_eq!((e.title.as_str(), e.people.len(), e.declined), ("Тема", 2, true));
        assert_eq!(e.json()["attendees"], json!(["Анна", "b@example.com"]));
        assert!(Event::read(&json!({ "title": "без времени" })).is_none());
    }

    #[test]
    fn выбор_человека_идущие_и_соседние() {
        let plain = |title: &str, from: u64, to: u64| event(title, from, to, "", &[]);
        let mut list = vec![
            plain("Позже", 90, 120),
            plain("Идёт", 0, 60),
            plain("Идёт", 0, 60),
            plain("Рядом", 15, 30),
            plain("Отменена: Сбор", 0, 60),
            plain("Вечером", 400, 460),
        ];
        list[3].declined = true;
        list.push(Event { all_day: true, ..plain("Отпуск", 0, 600) });
        let names = |l: Vec<Event>| l.into_iter().map(|e| e.title).collect::<Vec<_>>();
        let look = |list: &[Event], only: Option<&[String]>, at: u64| {
            let (live, near) = around(list, only, list[1].start + at * MINUTE);
            (names(live), names(near))
        };
        assert_eq!(look(&list, None, 20), (vec!["Идёт".into(), "Рядом".into()], vec!["Позже".into()]));
        assert_eq!(look(&list, None, 60), (vec![], vec!["Идёт".into(), "Рядом".into(), "Позже".into()]));
        assert_eq!(look(&list, Some(&["чужой".into()]), 20), (vec![], vec![]));
    }
}
