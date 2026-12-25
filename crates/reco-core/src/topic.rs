//! Тема созвона из заголовка окна и её сравнение со встречами календаря.
//!
//! Заголовок — это тема или имя собеседника. В журнал он не попадает.

use serde_json::{Value, json};

use crate::calendar::Event;

/// Что стоит в заголовках вместо темы. Сравнивается целый кусок между разделителями.
const EMPTY: [&str; 40] = [
    "встреча",
    "созвон",
    "звонок",
    "видеозвонок",
    "видеовстреча",
    "конференция",
    "видеоконференция",
    "групповая конференция",
    "совещание",
    "собрание",
    "без темы",
    "без названия",
    "новая встреча",
    "мгновенная встреча",
    "входящий звонок",
    "исходящий звонок",
    "вызов",
    "подключение",
    "соединение",
    "ожидание",
    "загрузка",
    "вход",
    "чат",
    "участники",
    "настройки",
    // окна Elseconf рядом со встречей и всплывающее окно любой программы на WinUI 3
    "встречи сейчас",
    "встреча началась",
    "приглашение в конференцию",
    "показ экрана",
    "видеозапись",
    "popuphost",
    "meeting",
    "call",
    "video call",
    "conference",
    "untitled",
    "loading",
    "connecting",
    "meet",
    "new tab",
];
/// Так программы подписывают окно звонка: дальше стоит имя собеседника.
const CALLS: [&str; 6] = ["звонок", "видеозвонок", "входящий звонок", "исходящий звонок", "call", "video call"];
/// С этого начинается название звонка: по одному имени не видно, что это был звонок, а не встреча.
const CALL: &str = "Звонок: ";
/// Состояния человека: их пишут в заголовке главного окна.
const STATUSES: [&str; 24] = [
    "в сети",
    "не в сети",
    "онлайн",
    "офлайн",
    "на связи",
    "доступен",
    "доступна",
    "занят",
    "занята",
    "отошёл",
    "отошла",
    "нет на месте",
    "не беспокоить",
    "на встрече",
    "на совещании",
    "в звонке",
    "на звонке",
    "online",
    "offline",
    "available",
    "busy",
    "away",
    "in a call",
    "do not disturb",
];
/// Программы созвонов и браузеры, как они называют себя в заголовке.
const PROGRAMS: [&str; 30] = [
    "elseconf",
    "trueconf",
    "толк",
    "контур толк",
    "контур.толк",
    "ktalk",
    "телемост",
    "яндекс телемост",
    "telemost",
    "zoom",
    "zoom workplace",
    "zoom meeting",
    "zoom webinar",
    "microsoft teams",
    "teams",
    "webex",
    "skype",
    "discord",
    "telegram",
    "slack",
    "google meet",
    "сбер jazz",
    "jazz",
    "google chrome",
    "microsoft edge",
    "mozilla firefox",
    "firefox",
    "яндекс браузер",
    "opera",
    "brave",
];
const BROWSERS: [&str; 10] =
    ["chrome", "msedge", "firefox", "browser", "opera", "brave", "vivaldi", "arc", "chromium", "iexplore"];
/// Слова, по которым встречи не различить.
const COMMON: [&str; 41] = [
    "встреча",
    "встречи",
    "созвон",
    "созвоны",
    "звонок",
    "совещание",
    "собрание",
    "конференция",
    "видеовстреча",
    "видеозвонок",
    "обсуждение",
    "обсудить",
    "команда",
    "команды",
    "meeting",
    "call",
    "sync",
    "синк",
    "weekly",
    "daily",
    "и",
    "в",
    "во",
    "на",
    "по",
    "с",
    "со",
    "о",
    "об",
    "от",
    "до",
    "для",
    "за",
    "к",
    "у",
    "the",
    "a",
    "of",
    "for",
    "and",
    "with",
];
/// Длиннее темы не бывает, а в заголовке страницы бывает что угодно.
const LONGEST: usize = 200;

/// Тема из заголовка окна.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topic {
    pub text: String,
    /// Годится в название встречи. В браузере заголовок зависит от вкладки, поэтому он только помогает выбрать событие.
    pub names: bool,
}

impl Topic {
    pub fn json(&self) -> Value {
        json!({ "title": self.text, "names": self.names })
    }

    pub fn read(v: &Value) -> Option<Self> {
        let text = v["title"].as_str().map(str::trim).filter(|t| !t.is_empty())?;
        Some(Self { text: text.to_owned(), names: v["names"].as_bool().unwrap_or(false) })
    }
}

fn stem(exe: &str) -> String {
    let exe = exe.to_lowercase();
    exe.strip_suffix(".exe").unwrap_or(&exe).to_owned()
}

/// Это браузер: заголовок его окна — открытая вкладка.
pub fn is_browser(exe: &str) -> bool {
    BROWSERS.contains(&stem(exe).as_str())
}

/// Тема из заголовка без счётчика и часов (их уже убрали). Ошибка — почему темы в нём нет: `program` —
/// главное окно программы, `empty` — общие слова или статус, `link` — ссылка, `room` — имя комнаты.
pub fn of_title(title: &str, exe: &str) -> Result<String, &'static str> {
    let own = stem(exe);
    // невидимые знаки Edge ставит между словами своего имени
    let title: String = title.chars().filter(|c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}')).collect();
    let is_program = |s: &str| s == own || PROGRAMS.contains(&s);
    let plain = |s: &str| s.trim().trim_end_matches(['…', '.', '!']).trim_end().to_lowercase();
    let mut rest = title.trim();
    let mut call = false;
    if let Some((first, tail)) = rest.split_once(": ") {
        let first = plain(first);
        // «Программа: логин · статус» — главное окно, а не встреча
        if is_program(&first) {
            return Err("program");
        }
        if EMPTY.contains(&first.as_str()) {
            call = CALLS.contains(&first.as_str());
            rest = tail.trim();
        }
    }
    let junk = |s: &str| {
        let s = plain(s);
        s.is_empty() || is_program(&s) || EMPTY.contains(&s.as_str()) || STATUSES.contains(&s.as_str())
    };
    const BETWEEN: [&str; 6] = [" - ", " – ", " — ", " | ", " · ", " • "];
    // лишнее стоит по краям, середину темы не трогаем
    loop {
        let cut = |at: Option<(usize, &str)>| at.map(|(n, s)| (n, n + s.len()));
        let head = cut(BETWEEN.iter().filter_map(|s| Some((rest.find(s)?, *s))).min_by_key(|x| x.0));
        let tail = cut(BETWEEN.iter().filter_map(|s| Some((rest.rfind(s)?, *s))).max_by_key(|x| x.0));
        match (head, tail) {
            (Some((from, to)), _) if junk(&rest[..from]) => {
                call |= CALLS.contains(&plain(&rest[..from]).as_str());
                rest = rest[to..].trim();
            }
            (_, Some((from, to))) if junk(&rest[to..]) => rest = rest[..from].trim(),
            _ => break,
        }
    }
    if junk(rest) {
        return Err("empty");
    }
    if is_link(rest) {
        return Err("link");
    }
    if is_room(rest) {
        return Err("room");
    }
    let text: String = rest.chars().take(LONGEST).collect();
    Ok(format!("{}{}", if call { CALL } else { "" }, text.trim_end()))
}

fn is_link(s: &str) -> bool {
    let bare = !s.contains(char::is_whitespace);
    let host = s.split(['/', '?']).next().unwrap_or(s);
    s.contains("://") || s.starts_with("www.") || bare && s.contains('/') && host.contains('.')
}

/// Короткое имя комнаты: `abc-defg-hij`, `room12`, `123 456 789`. Тему так не пишут, в ней есть кириллица,
/// пробелы или заглавные буквы.
fn is_room(s: &str) -> bool {
    let digits = s.chars().all(|c| c.is_ascii_digit() || " -".contains(c));
    let word = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_.~#".contains(c);
    let coded = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
    let mixed = s.chars().any(|c| c.is_ascii_digit()) && s.chars().any(|c| c.is_ascii_lowercase());
    digits || s.chars().all(word) || s.chars().count() >= 8 && mixed && s.chars().all(coded) || s.chars().count() < 2
}

fn words(s: &str) -> Vec<String> {
    let s = s.to_lowercase().replace('ё', "е");
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

fn has_number(w: &str) -> bool {
    w.chars().any(|c| c.is_ascii_digit())
}

/// Насколько тема окна похожа на встречу календаря, от 0 до 1. `None` — это другая встреча.
pub fn alike(topic: &str, event: &Event) -> Option<f64> {
    titles(topic, &event.title).or_else(|| person(topic, &event.people))
}

fn titles(a: &str, b: &str) -> Option<f64> {
    let (a, b) = (words(a), words(b));
    let telling = |list: &[String]| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for w in list.iter().filter(|w| !COMMON.contains(&w.as_str())) {
            if !out.contains(w) {
                out.push(w.clone());
            }
        }
        out
    };
    let (x, y) = (telling(&a), telling(&b));
    if x.is_empty() || y.is_empty() {
        // «Созвон команды» и «Созвон команды»: различать нечем, но это одно и то же
        return (!a.is_empty() && a == b).then_some(1.0);
    }
    // «Спринт 12» и «Спринт 13» — разные встречи
    let numbers = |list: &[String]| list.iter().filter(|w| has_number(w)).cloned().collect::<Vec<_>>();
    let (n, m) = (numbers(&x), numbers(&y));
    if !n.is_empty() && !m.is_empty() && !n.iter().all(|w| m.contains(w)) && !m.iter().all(|w| n.contains(w)) {
        return None;
    }
    let (short, long) = if x.len() <= y.len() { (&x, &y) } else { (&y, &x) };
    let shared = short.iter().filter(|w| long.contains(w)).count();
    let score = shared as f64 / long.len() as f64;
    (shared * 2 >= short.len() && shared > 0).then_some(score)
}

/// В звонке вдвоём заголовок — имя собеседника.
fn person(topic: &str, people: &[String]) -> Option<f64> {
    let topic = words(topic.strip_prefix(CALL).unwrap_or(topic));
    let same = |p: &String| {
        let p = words(p.split('@').next().unwrap_or(p));
        let (short, long) = if p.len() <= topic.len() { (&p, &topic) } else { (&topic, &p) };
        // одного имени мало: Анн в календаре много
        (short.len() >= 2 || p == topic) && short.iter().all(|w| long.contains(w))
    };
    // чем меньше в событии других людей, тем вернее, что звонок — это оно
    people.iter().any(same).then(|| 0.5 / people.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(s: &str) -> Option<String> {
        of_title(s, "elseconf.exe").ok()
    }

    #[test]
    fn тема_без_имени_программы_и_статуса() {
        for (from, to) in [
            ("Планёрка", "Планёрка"),
            ("Встреча · Планёрка", "Планёрка"),
            ("Планёрка | Microsoft Teams", "Планёрка"),
            ("Планёрка - Участники - Zoom", "Планёрка"),
            ("Звонок: Анна Петрова", "Звонок: Анна Петрова"),
            ("Видеозвонок · Анна Петрова - Elseconf", "Звонок: Анна Петрова"),
            ("Call: Anna Petrova", "Звонок: Anna Petrova"),
            ("Проект А - Планёрка - Google Chrome", "Проект А - Планёрка"),
            ("Планёрка и ещё 3 страницы - Личный - Microsoft\u{200b} Edge", "Планёрка и ещё 3 страницы - Личный"),
            ("OKR", "OKR"),
            ("Q3 Review", "Q3 Review"),
            ("Релиз 2.0: риски", "Релиз 2.0: риски"),
        ] {
            assert_eq!(title(from).as_deref(), Some(to), "{from}");
        }
    }

    #[test]
    fn заголовок_без_темы() {
        for s in [
            "",
            " ",
            "ElseConf",
            "elseconf: ivan.petrov · в отпуске",
            "ElseConf: ivan",
            "Вход - ElseConf",
            "Zoom Meeting",
            "Подключение…",
            "ElseConf - На связи",
            "Встреча",
            "Звонок",
            "Звонок: abc-defg-hij",
            "https://meet.example.com/abc",
            "meet.example.com/abc",
            "abc-defg-hij",
            "room12",
            "daily",
            "123 456 789",
            "k3JfP9xQz2",
            "Я",
            "Встречи сейчас: 2",
            "Встреча началась",
            "PopupHost",
        ] {
            assert_eq!(title(s), None, "{s}");
        }
        assert_eq!(of_title("Программа — занят", "программа.exe"), Err("empty"));
        let why = |s: &str| of_title(s, "elseconf.exe").unwrap_err();
        assert_eq!((why("ElseConf: ivan"), why("Встреча · abc-defg-hij")), ("program", "room"));
        assert_eq!((why("Zoom Meeting"), why("meet.example.com/abc")), ("empty", "link"));
        assert!(is_browser("Chrome.exe") && !is_browser("elseconf.exe"));
    }

    #[test]
    fn похожие_и_разные() {
        let event = |title: &str, people: &[&str]| Event {
            title: title.into(),
            people: people.iter().map(|p| (*p).to_owned()).collect(),
            ..Event::default()
        };
        let like = |a: &str, b: &str| alike(a, &event(b, &[]));
        for (a, b) in [
            ("Планёрка", "планерка"),
            ("Планёрка", "Планёрка отдела закупок"),
            ("Встреча: обзор бюджета", "Обзор бюджета на 2027"),
            ("Спринт 12", "Спринт 12, итоги"),
            ("Спринт", "Спринт 12"),
            ("Созвон команды", "Созвон команды"),
        ] {
            assert!(like(a, b).is_some(), "{a} / {b}");
        }
        for (a, b) in [
            ("Спринт 12", "Спринт 13"),
            ("Планёрка", "Ретро"),
            ("Созвон по договору", "Созвон по рассаде"),
            ("Созвон", "Встреча"),
        ] {
            assert_eq!(like(a, b), None, "{a} / {b}");
        }
        assert!(like("Планёрка", "Планёрка") > like("Планёрка", "Планёрка отдела закупок"));
        let pair = event("1:1", &["Анна Петрова"]);
        assert!(alike("Анна Петрова", &pair).is_some() && alike("Петрова Анна Сергеевна", &pair).is_some());
        assert!(alike("Анна", &pair).is_none() && alike("Борис Петров", &pair).is_none());
        // «Звонок:» в названии поиску не мешает, как бы ни были записаны имена
        for (topic, person) in [("Анна Петрова", "Петрова Анна Сергеевна"), ("Петрова Анна Сергеевна", "Анна Петрова")]
        {
            let event = event("1:1", &[person]);
            assert_eq!(alike(&format!("Звонок: {topic}"), &event), alike(topic, &event));
            assert!(alike(topic, &event).is_some());
        }
        assert!(alike("Звонок: Анна", &pair).is_none() && alike("Звонок: Анна", &event("1:1", &["Анна"])).is_some());
        assert!(alike("Звонок: Анна Петрова", &event("Анна Петрова", &[])).is_some());
        let crowd = event("Общий сбор", &["Анна Петрова", "Борис Дальний", "Вера Лесная"]);
        assert!(alike("Анна Петрова", &pair) > alike("Анна Петрова", &crowd));
    }
}
