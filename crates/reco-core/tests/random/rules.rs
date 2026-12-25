//! Когда созвон начался и кончился, одна это встреча или две, на каком он устройстве.

use reco_core::detect::{Action, CallWatch, Rules};
use reco_core::follow::{Follow, Sound};
use reco_core::seam::{Decision, Habits, Seams, Window};

use crate::chains;

/// Эталон смотрит на всю историю созвона сразу, а не помнит состояние.
#[test]
fn начало_и_конец_созвона() {
    chains(1_000, |d| {
        let rules = Rules { tail_ms: d.of(1, 40) * 1000, min_ms: d.of(0, 20) * 1000 };
        let mut watch = CallWatch::new(rules);
        let (mut now, mut held, mut sounds, mut last) = (d.of(0, 5_000), false, false, None);
        // с начала созвона: время, занят ли микрофон, звучала ли программа
        let mut history: Vec<(u64, bool, bool)> = Vec::new();
        for _ in 0..400 {
            now += d.of(900, 1_100);
            if d.chance(2) {
                now += d.of(1, 30) * 1000; // цикл задержался
            }
            sounds ^= d.chance(if sounds { 25 } else { 10 });
            if sounds {
                last = Some(now);
            }
            let flips = d.chance(8);
            held ^= flips;
            let begun = if flips { watch.mic(now, held) } else { None };
            assert_eq!(begun, (held && history.is_empty()).then_some(Action::Start));
            if held || !history.is_empty() {
                history.push((now, held, sounds));
            }
            let gone = d.chance(1);
            let done = if gone { watch.app_exited(now, last) } else { watch.tick(now, last) };
            let expected = history.first().copied().and_then(|(start, ..)| {
                let free = history.iter().rposition(|h| h.1).map_or(0, |i| i + 1);
                let heard = history.iter().rfind(|h| h.2).map_or(0, |h| h.0);
                let end = history.get(free).map_or(now, |h| h.0.max(heard));
                let over = gone || history.get(free).is_some() && now - end >= rules.tail_ms;
                over.then(|| Action::Stop { end_ms: end, keep: end - start >= rules.min_ms })
            });
            assert_eq!(done, expected, "сейчас {now}, правила {rules:?}, история {history:?}");
            if done.is_some() {
                history.clear();
                // закрытая программа микрофон уже не держит
                held &= !gone;
            }
            assert_eq!(watch.is_active(), !history.is_empty());
            if let Some(c) = watch.closing(now, last) {
                assert!(!held && c.end_ms <= now && c.at_ms == c.end_ms + rules.tail_ms && c.at_ms > now);
            }
        }
    });
}

/// Ни одна тема не продолжает другую: «Планёрка» и «Планёрка отдела» для правила одно и то же, к теме
/// программы дописывают номер и статус.
const TOPICS: [&str; 6] = ["Планёрка", "Ретро", "Обзор", "1:1 Анна", "Демо 2.0", "План на год"];

/// Программа по секундам: микрофон, окна, звук. Стык случается один, и что это было — известно.
#[test]
fn одна_встреча_или_две() {
    chains(1_000, |d| {
        let main = d.chance(70).then(|| Window::new(1, "Программа — логин"));
        let known = d.chance(50);
        let habits = if known {
            // привычки прошлого созвона
            let mut s = Seams::new(0, Habits::default());
            for t in 0..90 {
                let list = main.iter().cloned().chain([Window::new(7, "Встреча · Старое")]);
                s.look(t * 1000, list.collect());
            }
            s.finish(Some(main.iter().cloned().collect()))
        } else {
            Habits::default()
        };
        let next = d.chance(50);
        let first = d.index(TOPICS.len());
        let second = if next { (first + d.of(1, TOPICS.len() as u64 - 1) as usize) % TOPICS.len() } else { first };
        let meeting = |id: u64, topic: usize| Window::new(id, format!("Встреча · {}", TOPICS[topic]));
        // созвон, пауза микрофона, созвон; окно закрывается и открывается около паузы
        let cut = d.of(90, 900);
        let back = cut + d.of(1, 15);
        // при перезаходе окно иногда остаётся тем же
        let stays = !next && d.chance(40);
        let (shut, open) = (cut + d.of(0, 1), back.saturating_sub(d.of(0, 3)).max(cut + 1));
        let mut s = Seams::new(0, habits);
        let (mut sound, mut heard) = (None, Vec::new());
        let mut found = None;
        for t in 0..back + 70 {
            let now = t * 1000;
            if t == cut || t == back {
                s.mic(now, t == back);
            }
            if s.is_due(now) {
                let own =
                    if stays || t < shut { Some(meeting(2, first)) } else { (t >= open).then(|| meeting(3, second)) };
                s.look(now, main.iter().cloned().chain(own).collect());
            }
            let talks = (t < cut || t > back) && d.chance(60);
            if talks {
                sound = Some(now);
                heard.push(now);
            }
            s.slipped(now);
            s.asks(now);
            if let Some(decision) = s.decide(now, sound, false) {
                assert!(t >= cut, "решено до стыка: {decision:?}");
                found = Some((t, decision));
                break;
            }
        }
        let story = format!(
            "стык {cut}–{back} с, окно {shut}/{open}, осталось {stays}, известна {known}, главное окно {}",
            main.is_some()
        );
        match found {
            Some((t, Decision::Next { cut: c, .. })) => {
                assert!(next, "одну встречу разделили на {t}-й секунде: {story}");
                assert!(c.end <= c.start && c.start <= back * 1000, "{c:?}: {story}");
                assert!(c.end + 1_000 >= cut * 1000, "конец первой отрезан: {c:?}, {story}");
                assert!(!heard.iter().any(|&h| c.end < h && h < c.start), "между встречами говорили: {c:?}, {story}");
            }
            Some((t, Decision::Same { .. })) => assert!(!next, "две встречи склеены на {t}-й секунде: {story}"),
            None => panic!("за 70 секунд не решено: {story}"),
        }
    });
}

/// Окна и микрофон меняются как попало: решения всё равно не выходят за границы записи.
#[test]
fn стык_при_любых_окнах() {
    chains(1_000, |d| {
        let mut s = Seams::new(0, Habits::default());
        let titles =
            ["", " ", "(3) Чат", "[12+] Чат", "Встреча", "Встреча · Ретро", "Встреча · Ретро 12:41", "•", "a", "Ж"];
        let (mut held, mut sound, mut began, mut list) = (true, None, 0, Vec::new());
        let mut now = 0;
        for _ in 0..600 {
            now += if d.chance(3) { d.of(1, 90_000) } else { 1_000 };
            if d.chance(5) {
                held = !held;
                s.mic(now, held);
            }
            if d.chance(12) {
                list = (0..d.of(0, 4))
                    .map(|_| Window { service: d.chance(20), ..Window::new(d.of(1, 5), *d.pick(&titles)) })
                    .collect();
            }
            if s.is_due(now) {
                s.look(now, list.clone());
            }
            if d.chance(40) {
                sound = Some(now - d.of(0, 900).min(now));
            }
            s.slipped(now);
            if s.asks(now).is_some() && d.chance(70) {
                s.answer(d.chance(50));
            }
            s.numbers();
            if let Some(Decision::Next { cut, .. }) = s.decide(now, sound, d.chance(2)) {
                assert!(began <= cut.end && cut.end <= cut.start && cut.start <= now, "{cut:?} при {began}..{now}");
                began = cut.start;
            }
        }
        s.finish(d.chance(50).then_some(list));
    });
}

/// Голос говорит на одном устройстве, на другом бывают короткие сигналы. Иногда голос переезжает.
#[test]
fn за_голосом_а_не_за_сигналом() {
    const PLACES: [&str; 3] = ["динамики", "гарнитура", "монитор"];
    chains(1_000, |d| {
        let mut follow = Follow::default();
        let mut voice = d.index(3);
        let mut here = if d.chance(80) { voice } else { d.index(3) };
        // сигнал звучит на своём устройстве: начало и длина в десятых долях секунды
        // вывод ради сигнала открывают на миг или держат открытым весь созвон
        let kept = d.chance(30);
        let every = d.of(if kept { 60 } else { 30 }, 120);
        let long = d.of(1, 5);
        let shift = d.of(0, 29);
        let moves_at = d.chance(40).then(|| d.of(100, 500));
        let beeper = (voice + d.of(1, 2) as usize) % 3;
        // сколько секунд голос звучит не там, где запись
        let (mut lost, mut talked, mut before) = (0, false, Vec::new());
        // звук за секунду по устройствам, в десятых долях
        let mut second = [0u32; 3];
        let mut talks = true;
        for t in 1..=900u64 {
            if moves_at == Some(t) {
                // программа переехала: прежний вывод закрыт, голос на новом
                voice = (voice + d.of(1, 2) as usize) % 3;
            }
            if t % 10 == 0 && d.chance(15) {
                talks = !talks;
            }
            let beeps = beeper != voice && (t + shift) % every < long;
            if talks {
                second[voice] += 1;
            }
            if beeps {
                second[beeper] += 1;
            }
            let mut open = vec![PLACES[voice]];
            if beeps || kept && beeper != voice {
                open.push(PLACES[beeper]);
            }
            open.sort_unstable();
            let changed = open != before;
            before.clone_from(&open);
            let ends = t % 10 == 0;
            if !changed && !ends {
                continue;
            }
            let list = |second: &[u32; 3]| {
                let mut list: Vec<usize> = (0..3).filter(|&i| second[i] > 0).collect();
                list.sort_by_key(|&i| std::cmp::Reverse(second[i]));
                list.into_iter().map(|i| Sound { endpoint: PLACES[i].into(), sure: true }).collect::<Vec<_>>()
            };
            let sounded = ends.then(|| list(&second));
            let to = follow.next(PLACES[here], &open, sounded.as_deref());
            let story = format!(
                "{t}: голос {}, сигнал {} ({long} из {every}), переезд {moves_at:?}",
                PLACES[voice], PLACES[beeper]
            );
            if let Some(to) = to {
                assert!(open.contains(&to.as_str()), "ушли на закрытое устройство {to}, {story}");
                assert_ne!(to, PLACES[here], "{story}");
                // открытое устройство, где звучит только оно, похоже на переезд, пока все молчат
                assert!(here != voice || !talked || kept, "ушли от голоса, {story}");
                here = PLACES.iter().position(|p| *p == to).unwrap();
                talked = false;
            }
            if ends {
                // говорит здесь — отсюда уже не уходим; говорит в другом месте — счёт секундам
                talked |= here == voice && second[voice] > 0;
                lost = if here == voice { 0 } else { lost + u32::from(second[voice] > 0) };
                assert!(lost <= if kept { 12 } else { 4 }, "голоса нет {lost} с, {story}");
                second = [0; 3];
            }
        }
    });
}
