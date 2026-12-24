//! Когда созвон начался и закончился.
//!
//! Начало: программа заняла микрофон. Конец: она отпустила микрофон и её звук
//! молчит [`Rules::tail_ms`]. Выключенный микрофон созвон не завершает, даже если
//! программа при этом отпускает устройство: собеседники продолжают звучать.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    /// Сколько ждать тишины после того, как микрофон отпустили.
    pub tail_ms: u64,
    /// Записи короче отбрасываются.
    pub min_ms: u64,
}

impl Default for Rules {
    fn default() -> Self {
        Self { tail_ms: 20_000, min_ms: 10_000 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Start,
    /// Созвон закончился в `end_ms`; `keep` — запись не короче порога.
    Stop {
        end_ms: u64,
        keep: bool,
    },
}

/// Столько тишины нужно, чтобы показать отсчёт. Паузы между фразами короче, и без порога отсчёт мигал бы,
/// когда программа отпускает микрофон на время «без звука».
const PAUSE_MS: u64 = 3_000;

/// Созвон, похоже, закончился: запись закроется, если тишина продержится.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Closing {
    /// Когда созвон затих. Всё, что позже, в запись не войдёт.
    pub end_ms: u64,
    /// Когда запись закроется.
    pub at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    Held { start: u64 },
    Tail { start: u64, released: u64 },
}

/// Созвон одной программы.
#[derive(Debug)]
pub struct CallWatch {
    rules: Rules,
    state: State,
}

impl CallWatch {
    pub fn new(rules: Rules) -> Self {
        Self { rules, state: State::Idle }
    }

    pub fn is_active(&self) -> bool {
        self.state != State::Idle
    }

    /// Программа заняла или отпустила микрофон.
    pub fn mic(&mut self, now: u64, held: bool) -> Option<Action> {
        match (self.state, held) {
            (State::Idle, true) => {
                self.state = State::Held { start: now };
                Some(Action::Start)
            }
            (State::Held { start }, false) => {
                self.state = State::Tail { start, released: now };
                None
            }
            (State::Tail { start, .. }, true) => {
                self.state = State::Held { start };
                None
            }
            _ => None,
        }
    }

    /// Идёт ли отсчёт до закрытия записи.
    pub fn closing(&self, now: u64, last_sound: Option<u64>) -> Option<Closing> {
        let State::Tail { released, .. } = self.state else { return None };
        if last_sound.is_some_and(|at| now.saturating_sub(at) < PAUSE_MS) {
            return None;
        }
        let end_ms = released.max(last_sound.unwrap_or(0));
        Some(Closing { end_ms, at_ms: end_ms + self.rules.tail_ms })
    }

    /// Проверка раз в секунду. `last_sound` — когда программа последний раз звучала.
    pub fn tick(&mut self, now: u64, last_sound: Option<u64>) -> Option<Action> {
        let State::Tail { start, released } = self.state else { return None };
        let end = released.max(last_sound.unwrap_or(0));
        if now.saturating_sub(end) < self.rules.tail_ms {
            return None;
        }
        Some(self.finish(start, end))
    }

    /// Программа закрылась: ждать больше нечего.
    pub fn app_exited(&mut self, now: u64, last_sound: Option<u64>) -> Option<Action> {
        match self.state {
            State::Idle => None,
            State::Held { start } => Some(self.finish(start, now)),
            State::Tail { start, released } => Some(self.finish(start, released.max(last_sound.unwrap_or(0)))),
        }
    }

    fn finish(&mut self, start: u64, end: u64) -> Action {
        self.state = State::Idle;
        Action::Stop { end_ms: end, keep: end.saturating_sub(start) >= self.rules.min_ms }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started() -> CallWatch {
        let mut w = CallWatch::new(Rules::default());
        assert_eq!(w.mic(1_000, true), Some(Action::Start));
        w
    }

    #[test]
    fn конец_через_двадцать_секунд_тишины() {
        let mut w = started();
        assert_eq!(w.mic(61_000, false), None);
        assert_eq!(w.tick(80_999, Some(60_000)), None);
        assert_eq!(w.tick(81_000, Some(60_000)), Some(Action::Stop { end_ms: 61_000, keep: true }));
        assert!(!w.is_active());
    }

    #[test]
    fn собеседники_звучат_после_отпущенного_микрофона() {
        let mut w = started();
        w.mic(30_000, false);
        assert_eq!(w.tick(600_000, Some(599_000)), None);
        assert_eq!(w.tick(619_000, Some(599_000)), Some(Action::Stop { end_ms: 599_000, keep: true }));
    }

    #[test]
    fn отсчёт_до_закрытия() {
        let mut w = started();
        assert_eq!(w.closing(60_000, Some(10_000)), None, "микрофон занят");
        w.mic(61_000, false);
        // звонок молчал и раньше: ждать, не пауза ли это, незачем
        assert_eq!(w.closing(61_000, Some(10_000)), Some(Closing { end_ms: 61_000, at_ms: 81_000 }));
        assert_eq!(w.closing(61_000, None), Some(Closing { end_ms: 61_000, at_ms: 81_000 }));
        // собеседники говорят дальше, потом замолчали
        assert_eq!(w.closing(70_000, Some(67_001)), None);
        assert_eq!(w.closing(70_001, Some(67_001)), Some(Closing { end_ms: 67_001, at_ms: 87_001 }));
        assert_eq!(w.tick(87_000, Some(67_001)), None);
        assert_eq!(w.tick(87_001, Some(67_001)), Some(Action::Stop { end_ms: 67_001, keep: true }));
        assert_eq!(w.closing(87_001, Some(67_001)), None);
    }

    #[test]
    fn микрофон_вернулся_отсчёта_нет() {
        let mut w = started();
        w.mic(30_000, false);
        assert!(w.closing(40_000, Some(30_000)).is_some());
        w.mic(41_000, true);
        assert_eq!(w.closing(41_000, Some(30_000)), None);
    }

    #[test]
    fn микрофон_вернулся_запись_та_же() {
        let mut w = started();
        w.mic(30_000, false);
        assert_eq!(w.mic(45_000, true), None);
        assert_eq!(w.tick(500_000, None), None);
        assert!(w.is_active());
    }

    #[test]
    fn молчание_при_занятом_микрофоне_не_конец() {
        let mut w = started();
        assert_eq!(w.tick(3_600_000, None), None);
        assert!(w.is_active());
    }

    #[test]
    fn короткая_запись_отбрасывается() {
        let mut w = started();
        w.mic(5_000, false);
        assert_eq!(w.tick(25_000, None), Some(Action::Stop { end_ms: 5_000, keep: false }));
    }

    #[test]
    fn программа_закрылась_после_отпущенного_микрофона() {
        let mut w = started();
        w.mic(5_000, false);
        assert_eq!(w.app_exited(19_000, Some(18_500)), Some(Action::Stop { end_ms: 18_500, keep: true }));
    }

    #[test]
    fn программа_закрылась() {
        let mut w = started();
        assert_eq!(w.app_exited(40_000, None), Some(Action::Stop { end_ms: 40_000, keep: true }));
        assert_eq!(w.app_exited(41_000, None), None);
    }
}
