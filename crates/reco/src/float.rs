//! Виджет в панели задач: что на нём написано и что делают нажатия. Рисует его `reco_win::widget`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use reco_core::journal::{self, json};
use reco_core::library;
use reco_engine::autopilot::{CallState, Command, State};
use reco_engine::recorder::Live;
use reco_win::tray::Item;
use reco_win::widget::{self, Button, How, Owner, Row, Sign};
use reco_win::{registry, shell};

use crate::icon::{self, Icon};
use crate::server::Core;
use crate::{clock, guard, until};

/// С какой тишины в звонке о ней говорить, секунды. Столько же ждёт панель у значка.
const SILENT_S: u64 = 20;

pub struct Float {
    core: Arc<Core>,
    picks: RefCell<Vec<(u32, Button)>>,
    /// Название последней программы: читать свойства файла каждые полсекунды незачем.
    app: RefCell<(String, String)>,
}

impl Float {
    pub fn new(core: Arc<Core>) -> Self {
        Self { core, picks: RefCell::default(), app: RefCell::default() }
    }

    /// Идущие записи, у которых уже есть папка.
    fn calls(&self, state: State) -> Vec<(CallState, Live)> {
        let live = self.core.control.live();
        let find = |c: CallState| live.iter().find(|(id, _)| *id == c.id).map(|(_, l)| (c, l.clone()));
        state.calls.into_iter().filter_map(find).collect()
    }

    /// «Контур.Толк» вместо `ktalk.exe`.
    fn app(&self, exe: &str) -> String {
        if self.app.borrow().0 != exe {
            let past = registry::mic_history().into_iter().find(|p| p.exe.eq_ignore_ascii_case(exe));
            let short = exe.strip_suffix(".exe").unwrap_or(exe).to_owned();
            self.app.replace((exe.into(), past.and_then(|p| shell::title(&p.path)).unwrap_or(short)));
        }
        self.app.borrow().1.clone()
    }

    fn row(&self, call: &CallState, live: &Live, root: &std::path::Path) -> Row {
        let time = clock(call.seconds());
        let row = |sign, low: String, short: String, buttons| Row {
            id: call.id,
            sign,
            name: library::title(&root.join(&live.folder)),
            editable: true,
            low,
            short,
            warn: false,
            buttons,
        };
        if let Some(c) = call.closing {
            let sign = Sign::End(c.ended, c.closes);
            return row(sign, "Созвон закончился".into(), "Конец".into(), &[Button::Close]);
        }
        if call.paused {
            return row(Sign::Paused, format!("Пауза, {time}"), time, &[Button::Resume, Button::Stop]);
        }
        if let Some(keeps) = call.starting() {
            return Row {
                id: call.id,
                sign: Sign::Start(call.started, keeps),
                name: Some("Начинаю запись".into()),
                editable: false,
                low: self.app(&call.name),
                short: "Начинаю".into(),
                warn: false,
                buttons: &[Button::Skip],
            };
        }
        if live.mic_down() {
            let text = "Микрофон не отдаёт звук".into();
            return Row { warn: true, ..row(Sign::Rec, text, "Нет звука".into(), &[Button::Pause]) };
        }
        match live.silent_s() {
            s if s >= SILENT_S => {
                let how = if s < 60 { format!("{s} с") } else { clock(s) };
                let (text, short) = (format!("Звонок молчит {how}"), format!("Молчит {how}"));
                Row { warn: true, ..row(Sign::Rec, text, short, &[Button::Pause]) }
            }
            _ => row(Sign::Rec, time.clone(), time, &[Button::Pause]),
        }
    }
}

/// Подсказка у кружка ожидания.
fn waiting(state: &State, no_apps: bool) -> String {
    match (&state.problem, state.quiet_until) {
        (Some(problem), _) => format!("Reco: {problem}"),
        (_, Some(t)) => format!("Reco не записывает до {}", until(t)),
        _ if !state.skipped.is_empty() => "Reco не записывает этот созвон".into(),
        _ if no_apps => "Reco: отметь программы для записи".into(),
        _ => "Reco ждёт созвон".into(),
    }
}

/// Показывает, обновляет или убирает виджет.
pub fn refresh(core: &Core, owner: &Rc<dyn Owner>) {
    // проверки держат его за краем экрана. `RECO_WIDGET`: `screen` показывает, `above` ставит над панелью задач,
    // `seen` разрешает снимать, `dark` красит в тёмные цвета, `room=150` оставляет столько места
    let how = std::env::var("RECO_WIDGET").unwrap_or_default();
    let test = core.args.is_test();
    let has = |word| test && how.split(' ').any(|w| w == word);
    let how = How {
        away: test && !has("screen"),
        seen: has("seen"),
        dark: has("dark"),
        above: has("above"),
        room: how.split(' ').find_map(|w| w.strip_prefix("room=")?.parse().ok()).filter(|_| test),
    };
    if let Err(e) = widget::refresh(owner, how) {
        journal::error("widget.failed", json!({ "text": e.to_string() }));
    }
}

impl Owner for Float {
    fn rows(&self) -> Vec<Row> {
        let (on, root, no_apps) = {
            let settings = guard(&self.core.settings);
            (settings.widget(), settings.meetings(), settings.apps().is_empty())
        };
        if !on {
            return Vec::new();
        }
        let state = self.core.control.state();
        let hint = waiting(&state, no_apps);
        let rows: Vec<Row> = self.calls(state).iter().map(|(c, l)| self.row(c, l, &root)).collect();
        if !rows.is_empty() {
            return rows;
        }
        vec![Row {
            id: 0,
            sign: Sign::Wait,
            name: None,
            editable: false,
            low: hint,
            short: String::new(),
            warn: false,
            buttons: &[],
        }]
    }

    fn sign(&self, rec: bool, size: u32, light: bool) -> Vec<u8> {
        icon::draw(if rec { Icon::Rec } else { Icon::Idle }, size, light, 0)
    }

    fn open(&self, (x, y): (i32, i32)) {
        let ok = crate::window(&self.core.args.home, &format!("--panel {x},{y}"));
        journal::info("widget.opened", json!({ "ok": ok }));
    }

    fn rename(&self, id: u32, (x, y, w, h): (i32, i32, i32, i32)) {
        let calls = self.calls(self.core.control.state());
        let Some(folder) = calls.into_iter().find(|(c, _)| c.id == id).map(|(_, l)| l.folder) else { return };
        let ok = crate::window(&self.core.args.home, &format!("--name \"{folder},{x},{y},{w},{h}\""));
        journal::info("widget.rename", json!({ "folder": folder, "ok": ok }));
    }

    fn press(&self, id: u32, button: Button) {
        journal::info("user.pick", json!({ "what": format!("{button:?}({id})"), "from": "widget" }));
        self.core.control.send(match button {
            Button::Pause => Command::Pause(id, true),
            Button::Resume => Command::Pause(id, false),
            Button::Stop | Button::Close => Command::Stop(id),
            Button::Skip => Command::Discard(id),
        });
    }

    fn menu(&self, id: u32) -> Vec<Item> {
        let calls = self.core.control.state().calls;
        let Some(call) = calls.iter().find(|c| c.id == id) else { return Vec::new() };
        let all = if call.starting().is_some() && !call.paused && call.closing.is_none() {
            vec![("Не записывать этот созвон", Button::Skip)]
        } else if call.paused {
            vec![("Возобновить", Button::Resume), ("Остановить запись", Button::Stop)]
        } else {
            vec![("Пауза", Button::Pause), ("Остановить запись", Button::Stop)]
        };
        self.picks.replace(all.iter().map(|(_, b)| (id, *b)).collect());
        let item = |(n, (text, _)): (usize, &(&str, Button))| Item::Pick {
            id: n as u32 + 1,
            text: (*text).into(),
            checked: false,
        };
        all.iter().enumerate().map(item).collect()
    }

    fn pick(&self, item: u32) {
        let found = self.picks.borrow().get(item as usize - 1).copied();
        if let Some((id, button)) = found {
            self.press(id, button);
        }
    }

    fn shown(&self, on: bool, place: &str) {
        journal::info("widget.shown", json!({ "on": on, "place": place }));
    }

    fn looked(&self, signs: &[&str], size: &str, room: i32) {
        journal::debug("widget.state", json!({ "signs": signs, "size": size, "room": room }));
    }
}
