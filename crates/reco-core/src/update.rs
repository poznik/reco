//! Обновление Reco: когда спрашивать о новой версии, когда качать и когда ставить.
//!
//! Здесь только правила. Сеть, файлы и установщик — у того, кто спрашивает [`Update::next`]:
//! он выполняет ответ и сообщает, чем кончилось.
//!
//! Канал — `latest.json` в публичном репозитории: версия, SHA-256 и размер установщика
//! для каждой системы. Скачивается новое само, ставится по просьбе человека и только когда Reco
//! свободен.

use serde_json::{Value, json};

pub const CHANNEL: &str = "https://raw.githubusercontent.com/poznik/reco/main/latest.json";
const RELEASES: &str = "https://github.com/poznik/reco/releases/download";
/// Через какие серверы может идти скачивание: сам GitHub и хранилища, куда он переадресует.
pub const HOSTS: [&str; 4] = [
    "raw.githubusercontent.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
/// Неудачная проверка или скачивание повторяются через столько.
const RETRY: u64 = 30 * MINUTE;
/// Как часто смотреть, не освободился ли Reco, когда человек уже попросил обновиться.
const BUSY: u64 = 15_000;
/// Установщик не бывает больше: такой размер значит, что канал испорчен.
const LIMIT: u64 = 1_000_000_000;

/// Три числа версии.
pub fn numbers(text: &str) -> Option<[u32; 3]> {
    let parts: Vec<&str> = text.split('.').collect();
    let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse().ok()).flatten();
    let [a, b, c] = parts.as_slice() else { return None };
    Some([number(a)?, number(b)?, number(c)?])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub sha256: String,
    pub size: u64,
}

impl Release {
    fn read(v: &Value) -> Option<Self> {
        let version = v["version"].as_str().filter(|v| numbers(v).is_some())?.to_owned();
        let sha256 = v["sha256"].as_str()?.to_ascii_lowercase();
        let hex = sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit());
        let size = v["size"].as_u64().filter(|n| (1..=LIMIT).contains(n))?;
        hex.then_some(Self { version, sha256, size })
    }

    fn json(&self) -> Value {
        json!({ "version": self.version, "sha256": self.sha256, "size": self.size })
    }

    pub fn file(&self) -> String {
        format!("Reco-{}-setup.exe", self.version)
    }

    pub fn url(&self) -> String {
        format!("{RELEASES}/v{}/{}", self.version, self.file())
    }
}

/// Как часто проверять.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Every {
    Hour,
    Day,
    Week,
}

impl Every {
    pub fn of(name: &str) -> Option<Self> {
        match name {
            "hour" => Some(Self::Hour),
            "day" => Some(Self::Day),
            "week" => Some(Self::Week),
            _ => None,
        }
    }

    fn ms(self) -> u64 {
        match self {
            Self::Hour => HOUR,
            Self::Day => 24 * HOUR,
            Self::Week => 7 * 24 * HOUR,
        }
    }
}

/// Настройки человека.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    /// Скачивать самому, не дожидаясь просьбы.
    pub auto: bool,
    pub every: Every,
}

/// Что сделать сейчас.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    Wait,
    Check,
    Download(Release),
    Install(Release),
}

/// Что показать человеку.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Look {
    #[default]
    None,
    /// Есть новая версия, ещё не скачана.
    Offer(Release),
    Downloading(Release),
    /// Скачана, ждёт просьбы.
    Ready(Release),
    /// Попросили обновить, но Reco занят.
    Waiting(Release),
    Installing(Release),
    /// Не вышло. Второе — код причины.
    Failed(Release, String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    running: [u32; 3],
    /// Когда канал ответил в последний раз.
    checked: Option<u64>,
    /// Когда спросить канал вместо обычного срока.
    retry: Option<u64>,
    offer: Option<Release>,
    /// Версия, чей установщик скачан и проверен.
    have: Option<String>,
    /// Код причины последней неудачи с предложенной версией.
    failed: Option<String>,
    /// Раньше этого само не скачивается.
    pause: Option<u64>,
    /// О какой версии человек уже знает из уведомления.
    told: Option<String>,
    // дальше — только на время работы
    wanted: bool,
    downloading: bool,
    installing: bool,
}

impl Update {
    /// `saved` — то, что вернул [`Update::save`] при прошлом запуске. Нечитаемое начинается заново.
    pub fn new(running: &str, saved: &Value) -> Self {
        let text = |key: &str| saved[key].as_str().map(str::to_owned);
        let mut own = Self {
            running: numbers(running).unwrap_or_default(),
            checked: saved["checked"].as_u64(),
            retry: saved["retry"].as_u64(),
            offer: Release::read(&saved["offer"]),
            have: text("have"),
            failed: text("failed"),
            pause: saved["pause"].as_u64(),
            told: text("told"),
            wanted: false,
            downloading: false,
            installing: false,
        };
        own.take(own.offer.clone());
        own
    }

    pub fn save(&self) -> Value {
        json!({
            "checked": self.checked, "retry": self.retry, "offer": self.offer.as_ref().map(Release::json),
            "have": self.have, "failed": self.failed, "pause": self.pause, "told": self.told,
        })
    }

    /// Канал назвал такую версию. Не новее запущенной — предлагать нечего.
    fn take(&mut self, offer: Option<Release>) {
        let offer = offer.filter(|o| numbers(&o.version).is_some_and(|v| v > self.running));
        if self.offer.as_ref().map(|o| &o.version) != offer.as_ref().map(|o| &o.version) {
            (self.failed, self.pause) = (None, None);
        }
        self.offer = offer;
        if !self.ready() {
            self.have = None;
        }
        if self.offer.is_none() {
            (self.wanted, self.failed, self.pause) = (false, None, None);
        }
    }

    fn ready(&self) -> bool {
        self.have.is_some() && self.have.as_ref() == self.offer.as_ref().map(|o| &o.version)
    }

    /// Файл этой версии нужен, остальные можно убрать.
    pub fn keep(&self) -> Option<&Release> {
        self.offer.as_ref()
    }

    fn due(&self, now: u64, plan: Plan) -> u64 {
        match (self.retry, self.checked) {
            // часы перевели назад: такой срок уже не имеет смысла
            (Some(at), _) if at > now + RETRY => now,
            (Some(at), _) => at,
            (None, Some(at)) if at <= now => at + plan.every.ms(),
            _ => now,
        }
    }

    /// Скачивать без просьбы. Испорченный файл сам не повторяется: дело не в связи.
    fn by_itself(&self, plan: Plan) -> bool {
        plan.auto && self.failed.as_deref() != Some("sum")
    }

    pub fn next(&mut self, now: u64, plan: Plan, busy: bool) -> Act {
        if self.due(now, plan) <= now {
            return Act::Check;
        }
        let Some(offer) = self.offer.clone() else { return Act::Wait };
        if self.ready() {
            if self.wanted && !busy {
                (self.installing, self.failed) = (true, None);
                return Act::Install(offer);
            }
        } else if self.wanted || (self.by_itself(plan) && self.pause.is_none_or(|at| at <= now || at > now + HOUR)) {
            self.downloading = true;
            return Act::Download(offer);
        }
        Act::Wait
    }

    /// Через сколько миллисекунд спросить снова, если ничего не случится.
    pub fn wait(&self, now: u64, plan: Plan) -> u64 {
        let mut at = self.due(now, plan);
        if self.wanted {
            at = at.min(now + BUSY);
        }
        if let Some(pause) = self.pause.filter(|_| self.offer.is_some() && !self.ready() && self.by_itself(plan)) {
            at = at.min(pause);
        }
        at.saturating_sub(now).clamp(1_000, HOUR)
    }

    /// Нажали «Обновить».
    pub fn press(&mut self) {
        if self.offer.is_some() {
            (self.wanted, self.failed, self.pause) = (true, None, None);
        }
    }

    /// Человек попросил и ждёт: об исходе надо сказать.
    pub fn is_wanted(&self) -> bool {
        self.wanted
    }

    /// Нажали «Проверить сейчас». Когда проверяли в прошлый раз, остаётся известно.
    pub fn check_now(&mut self) {
        self.retry = Some(0);
    }

    /// Последняя проверка не удалась.
    pub fn missed(&self) -> bool {
        self.retry.is_some_and(|at| at > 0)
    }

    /// Ответ канала. `None` — не ответил или не читается. Возвращает, понятен ли ответ.
    pub fn answered(&mut self, now: u64, manifest: Option<&Value>, system: &str) -> bool {
        let entry = manifest.filter(|m| m.is_object()).map(|m| &m[system]);
        let offer = entry.map(|e| (e.is_null(), Release::read(e)));
        let clear = matches!(offer, Some((true, _) | (_, Some(_))));
        if clear {
            (self.checked, self.retry) = (Some(now), None);
            self.take(offer.and_then(|(_, r)| r));
        } else {
            self.retry = Some(now + RETRY);
        }
        clear
    }

    pub fn downloaded(&mut self) {
        self.downloading = false;
        (self.failed, self.pause) = (None, None);
        self.have = self.offer.as_ref().map(|o| o.version.clone());
    }

    /// `metered` — не неудача: сеть лимитная, и без просьбы Reco её не тратит.
    pub fn not_downloaded(&mut self, now: u64, why: &str) {
        self.downloading = false;
        self.pause = Some(now + if why == "metered" { HOUR } else { RETRY });
        if why != "metered" {
            self.failed = Some(why.into());
            self.wanted = false;
        }
    }

    /// Скачанного файла больше нет или он испорчен.
    pub fn dropped(&mut self) {
        (self.have, self.installing) = (None, false);
    }

    /// `busy` — не неудача: созвон начался раньше, чем установщик. Просьба остаётся в силе.
    pub fn not_installed(&mut self, why: &str) {
        self.installing = false;
        if why != "busy" {
            self.failed = Some(why.into());
            self.wanted = false;
        }
    }

    /// Пора ли сказать человеку о скачанной версии. Об одной говорится один раз.
    pub fn tell(&mut self) -> Option<Release> {
        let fresh = self.ready() && !self.wanted && self.told != self.have;
        fresh.then(|| self.told.clone_from(&self.have))?;
        self.offer.clone()
    }

    pub fn checked(&self) -> Option<u64> {
        self.checked
    }

    pub fn look(&self) -> Look {
        let Some(offer) = self.offer.clone() else { return Look::None };
        match &self.failed {
            _ if self.installing => Look::Installing(offer),
            _ if self.downloading => Look::Downloading(offer),
            Some(why) => Look::Failed(offer, why.clone()),
            None if self.ready() && self.wanted => Look::Waiting(offer),
            None if self.ready() => Look::Ready(offer),
            None => Look::Offer(offer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * HOUR;
    const START: u64 = 1_800_000_000_000;
    const PLAN: Plan = Plan { auto: true, every: Every::Day };

    fn channel(version: &str) -> Value {
        json!({ "windows": { "version": version, "sha256": "AB".repeat(32), "size": 30_000_000, "новое": 1 } })
    }

    fn found(version: &str) -> Update {
        let mut u = Update::new("0.1.9", &Value::Null);
        assert_eq!(u.next(START, PLAN, false), Act::Check);
        assert!(u.answered(START, Some(&channel(version)), "windows"));
        u
    }

    fn ready() -> Update {
        let mut u = found("0.1.10");
        assert!(matches!(u.next(START, PLAN, false), Act::Download(_)));
        u.downloaded();
        u
    }

    #[test]
    fn версии_сравниваются_числами() {
        assert_eq!(numbers("0.10.2"), Some([0, 10, 2]));
        for bad in ["1.2", "1.2.3.4", "1.2.x", "1..3", "+1.2.3", "", "1.2.99999999999"] {
            assert_eq!(numbers(bad), None, "{bad}");
        }
        for (version, offered) in [("0.1.10", true), ("0.1.9", false), ("0.1.8", false), ("1.0.0", true)] {
            assert_eq!(found(version).look() != Look::None, offered, "{version}");
        }
    }

    #[test]
    fn скачивает_сам_а_ставит_по_просьбе() {
        let mut u = found("0.1.10");
        let Act::Download(release) = u.next(START, PLAN, true) else { panic!("должен качать") };
        assert_eq!(release.url(), format!("{RELEASES}/v0.1.10/Reco-0.1.10-setup.exe"));
        assert_eq!(release.sha256, "ab".repeat(32));
        assert!(matches!(u.look(), Look::Downloading(_)));
        u.downloaded();
        assert!(matches!(u.look(), Look::Ready(_)));
        assert!(u.tell().is_some() && u.tell().is_none());
        assert_eq!(u.next(START + HOUR, PLAN, false), Act::Wait);
        u.press();
        assert!(matches!(u.next(START + HOUR, PLAN, false), Act::Install(_)));
        assert!(matches!(u.look(), Look::Installing(_)));
    }

    #[test]
    fn во_время_записи_ждёт() {
        let mut u = ready();
        u.press();
        assert_eq!(u.next(START, PLAN, true), Act::Wait);
        assert!(matches!(u.look(), Look::Waiting(_)));
        assert_eq!(u.wait(START, PLAN), BUSY);
        assert!(matches!(u.next(START, PLAN, false), Act::Install(_)));
        // созвон успел начаться раньше установщика
        u.not_installed("busy");
        assert!(matches!(u.look(), Look::Waiting(_)));
        assert!(matches!(u.next(START, PLAN, false), Act::Install(_)));
    }

    #[test]
    fn сроки_проверки() {
        let mut u = found("0.1.9");
        assert_eq!(u.next(START + DAY - 1, PLAN, false), Act::Wait);
        assert_eq!(u.next(START + DAY, PLAN, false), Act::Check);
        assert!(!u.answered(START + DAY, None, "windows"));
        assert_eq!(u.next(START + DAY + RETRY - 1, PLAN, false), Act::Wait);
        assert_eq!(u.wait(START + DAY, PLAN), RETRY);
        assert_eq!(u.next(START + DAY + RETRY, PLAN, false), Act::Check);
        assert!(u.answered(START + DAY + RETRY, Some(&json!({})), "windows"), "выпуска для Windows нет");
        assert_eq!(u.next(START, PLAN, false), Act::Check, "часы перевели назад");
        assert!(u.answered(START, Some(&json!({})), "windows"));
        assert_eq!(u.next(START + HOUR, Plan { every: Every::Hour, ..PLAN }, false), Act::Check);
        assert_eq!(u.next(START + HOUR, PLAN, false), Act::Wait);
        u.check_now();
        assert_eq!(u.next(START + HOUR, PLAN, false), Act::Check);
        assert_eq!((u.checked(), u.missed()), (Some(START), false), "прошлая проверка не забыта");
        assert!(!u.answered(START + HOUR, None, "windows"));
        assert_eq!((u.checked(), u.missed()), (Some(START), true));
        u.check_now();
        assert!(u.answered(START + HOUR, Some(&json!({})), "windows"));
        assert_eq!((u.checked(), u.missed()), (Some(START + HOUR), false));
    }

    #[test]
    fn испорченный_канал_не_ответ() {
        for bad in [json!([]), json!({ "windows": { "version": "0.2" } }), json!({ "windows": 1 })] {
            let mut u = Update::new("0.1.9", &Value::Null);
            assert!(!u.answered(START, Some(&bad), "windows"), "{bad}");
            assert_eq!((u.look(), u.checked()), (Look::None, None));
        }
    }

    #[test]
    fn неудачи_скачивания() {
        let mut u = found("0.1.10");
        u.next(START, PLAN, false);
        u.not_downloaded(START, "offline");
        assert!(matches!(u.look(), Look::Failed(_, why) if why == "offline"));
        assert_eq!(u.next(START + RETRY - 1, PLAN, false), Act::Wait);
        assert!(matches!(u.next(START + RETRY, PLAN, false), Act::Download(_)));
        u.not_downloaded(START + RETRY, "sum");
        assert_eq!(u.next(START + 2 * RETRY, PLAN, false), Act::Wait, "чужой файл сам не повторяется");
        u.press();
        assert!(matches!(u.next(START + 2 * RETRY, PLAN, false), Act::Download(_)));
    }

    #[test]
    fn лимитную_сеть_сам_не_тратит() {
        let mut u = found("0.1.10");
        u.next(START, PLAN, false);
        u.not_downloaded(START, "metered");
        assert!(matches!(u.look(), Look::Offer(_)));
        assert_eq!(u.next(START + HOUR - 1, PLAN, false), Act::Wait);
        assert!(matches!(u.next(START + HOUR, PLAN, false), Act::Download(_)));
        let mut u = found("0.1.10");
        let by_hand = Plan { auto: false, ..PLAN };
        assert_eq!(u.next(START, by_hand, false), Act::Wait);
        u.press();
        assert!(matches!(u.next(START, by_hand, false), Act::Download(_)));
    }

    #[test]
    fn после_перезапуска() {
        let mut old = ready();
        old.press();
        old.next(START, PLAN, false);
        let saved = old.save();
        // новая версия запущена: предлагать нечего, файл не нужен
        let new = Update::new("0.1.10", &saved);
        assert_eq!((new.look(), new.keep()), (Look::None, None));
        // вернулась прежняя: сама заново не ставится
        let mut same = Update::new("0.1.9", &saved);
        same.not_installed("broken");
        assert!(matches!(same.look(), Look::Failed(_, why) if why == "broken"));
        assert_eq!(same.next(START, PLAN, false), Act::Wait);
        assert!(same.tell().is_some());
        let mut again = Update::new("0.1.9", &same.save());
        assert!(matches!(again.look(), Look::Failed(..)) && again.tell().is_none());
        again.dropped();
        assert!(matches!(again.next(START, PLAN, false), Act::Download(_)), "файл пропал");
        // вышла версия новее скачанной
        assert!(same.answered(START, Some(&channel("0.1.11")), "windows"));
        assert!(matches!(same.next(START, PLAN, false), Act::Download(r) if r.version == "0.1.11"));
    }
}
