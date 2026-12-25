//! Дорожка собеседников из двух захватов.
//!
//! Захват отдельной программы чистый, но звук с пометкой «связь» Windows в него не
//! отдаёт: на дорожке остаётся шум преобразования. Захват устройства вывода слышит
//! всё, в том числе чужие программы. Поэтому идут оба, запись отстаёт на
//! [`LOOKBACK_S`] секунд, и выбор успевает сделаться до того, как начало фразы уйдёт
//! в файл. Звук устройства пишется, только пока звучит сама программа.
//!
//! Когда программа открывает второе устройство, например играет сигнал на гарнитуре, Windows на время
//! до секунды перестаёт отдавать её звук. Такие дыры закрывает захват устройства: шкала времени у них одна.

use std::collections::{BTreeSet, VecDeque};
use std::ops::Range;

use crate::RATE;
use crate::silence::{AUDIBLE_PEAK, FLOOR};

/// Шаг, с которым открывается и закрывается звук устройства: 100 мс.
pub const BLOCK: usize = RATE as usize / 10;
/// Запас до и после звука программы: 0,5 с.
const HOLD: u64 = 5;
const LOOKBACK_S: u64 = 2;
/// Плавное открытие и закрытие, чтобы не было щелчков: 10 мс.
const RAMP: usize = RATE as usize / 100;
/// Программа тише этого молчит (−70 дБ).
const GATE_PEAK: f32 = 0.0003;
/// Через столько после первого звука программы сверяем с ним захват: 0,5 с.
const PROOF: u64 = RATE as u64 / 2;
/// Громкость программы не спрашивали дольше этого — мы её не знаем: 0,2 с. Короче бывают только щелчки,
/// а «да» и «угу» между двумя вопросами поместились бы целиком.
const MISSED: u64 = RATE as u64 / 5;
/// Захват тише, чем показывает Windows, во столько раз (40 дБ) — голоса в нём нет.
const LOST: f32 = 100.0;
/// Если рядом Windows не отдала столько звука программы, судить по захвату нельзя: 0,1 с.
const TORN: u64 = RATE as u64 / 10;
/// Столько таких сверок подряд пропускаем: захват, где одни дыры, программу тоже не слышит.
const PATIENCE: u32 = 4;
/// Столько замеров со звуком устройства ждём, прежде чем писать его целиком.
const BLIND: u32 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Захват программы.
    App,
    /// Устройство вывода, пока звучит программа.
    Output,
    /// Устройство вывода целиком: Windows не показывает, звучит ли программа.
    /// Так бывает с наушниками Bluetooth в режиме гарнитуры.
    OutputBlind,
}

pub struct CallTrack {
    app: VecDeque<i16>,
    output: VecDeque<i16>,
    /// Номер первого ещё не записанного отсчёта, кратен [`BLOCK`].
    start: u64,
    /// Блоки, в которых программа звучала по данным Windows.
    sounding: BTreeSet<u64>,
    choice: Choice,
    /// Где захват программы ничего не отдал: номера отсчётов по порядку.
    holes: VecDeque<Range<u64>>,
    /// Сколько отсчётов таких дыр закрыто звуком устройства.
    patched: u64,
    /// Звук программы, который ещё не сверен с захватом: когда начался и его пик.
    unproved: Option<(u64, f32)>,
    /// Сколько сверок подряд пропущено из-за дыр.
    torn: u32,
    /// До этого момента захват программы мог ещё не открыться, судить по нему рано.
    settled: u64,
    /// Уровни захватов с прошлого замера.
    app_peak: u16,
    output_peak: u16,
    blind: u32,
    /// Когда последний раз узнавали громкость программы.
    asked: u64,
    was_open: bool,
}

impl Default for CallTrack {
    fn default() -> Self {
        Self {
            app: VecDeque::new(),
            output: VecDeque::new(),
            start: 0,
            sounding: BTreeSet::new(),
            choice: Choice::App,
            holes: VecDeque::new(),
            patched: 0,
            unproved: None,
            torn: 0,
            settled: PROOF,
            app_peak: 0,
            output_peak: 0,
            blind: 0,
            asked: 0,
            was_open: false,
        }
    }
}

fn peak<'a>(pcm: impl IntoIterator<Item = &'a i16>) -> u16 {
    pcm.into_iter().map(|s| s.unsigned_abs()).max().unwrap_or(0)
}

impl CallTrack {
    /// Дорожка записи вручную: всё, что играет устройство вывода.
    pub fn everything() -> Self {
        Self { choice: Choice::OutputBlind, ..Self::default() }
    }

    pub fn choice(&self) -> Choice {
        self.choice
    }

    /// Захват программы открылся или перезапустился в момент `now`.
    pub fn app_opened(&mut self, now: u64) {
        self.settled = now + PROOF;
        self.unproved = None;
    }

    pub fn push_app(&mut self, pcm: &[i16]) {
        self.app_peak = self.app_peak.max(peak(pcm));
        self.app.extend(pcm);
    }

    /// В последнем звуке программы вместо этих отсчётов стоит тишина: Windows их не отдала.
    pub fn app_missed(&mut self, holes: Vec<Range<u64>>) {
        self.holes.extend(holes);
    }

    /// Сколько отсчётов закрыто звуком устройства с прошлого вопроса.
    pub fn take_patched(&mut self) -> u64 {
        std::mem::take(&mut self.patched)
    }

    pub fn push_output(&mut self, pcm: &[i16]) {
        self.output_peak = self.output_peak.max(peak(pcm));
        self.output.extend(pcm);
    }

    /// Замер громкости программы по данным Windows; `now` — номер отсчёта, который звучит
    /// сейчас, `visible` — есть ли у программы открытый вывод, который Windows показывает.
    /// Возвращает новый выбор, если он сменился.
    pub fn heard(&mut self, now: u64, peak: f32, visible: bool) -> Option<Choice> {
        if peak >= GATE_PEAK {
            self.sounding.insert(now / BLOCK as u64);
        }
        // запись зависала, и громкость никто не спрашивал: считаем, что программа звучала
        if now.saturating_sub(self.asked) > MISSED {
            self.sounding.extend(self.asked / BLOCK as u64..=now / BLOCK as u64);
        }
        self.asked = now;
        if peak >= AUDIBLE_PEAK && now >= self.settled {
            let (_, loudest) = self.unproved.get_or_insert((now, 0.0));
            *loudest = loudest.max(peak);
        }
        let app = std::mem::take(&mut self.app_peak) > FLOOR;
        let output = f32::from(std::mem::take(&mut self.output_peak)) / 32768.0 >= AUDIBLE_PEAK;
        self.blind = if visible || app { 0 } else { self.blind + u32::from(output) };

        let before = self.choice;
        if let Some((since, loudest)) = self.unproved
            && now >= since + PROOF
        {
            self.unproved = None;
            if self.captured(since, loudest) {
                self.torn = 0;
            } else if self.choice == Choice::App && self.missed(since) >= TORN && self.torn < PATIENCE {
                // звук мог целиком попасть в дыру, а её и так закроет устройство
                self.torn += 1;
            } else {
                self.choice = Choice::Output;
            }
        }
        if self.choice == Choice::App && self.blind >= BLIND {
            self.choice = Choice::OutputBlind;
        }
        (self.choice != before).then_some(self.choice)
    }

    /// Есть ли в захвате программы звук, который Windows показала в момент `since`.
    fn captured(&self, since: u64, loudest: f32) -> bool {
        if self.choice != Choice::App {
            return false;
        }
        let from = since.saturating_sub(PROOF).saturating_sub(self.start) as usize;
        let level = peak(self.app.iter().skip(from));
        level > FLOOR && f32::from(level) / 32768.0 * LOST >= loudest
    }

    /// Сколько отсчётов Windows не отдала около момента `since` и позже.
    fn missed(&self, since: u64) -> u64 {
        let from = since.saturating_sub(PROOF);
        self.holes.iter().map(|h| h.end.saturating_sub(h.start.max(from))).sum()
    }

    /// Отдаёт готовую часть дорожки.
    pub fn commit(&mut self, now: u64, out: &mut Vec<i16>) {
        let wait = match self.choice {
            Choice::App => LOOKBACK_S * u64::from(RATE),
            _ => (HOLD + 2) * BLOCK as u64,
        };
        while self.start + BLOCK as u64 <= now.saturating_sub(wait) && self.used().len() >= BLOCK {
            self.block(BLOCK, out);
        }
    }

    /// Отдаёт остаток. После этого дорожка пуста.
    pub fn finish(&mut self, out: &mut Vec<i16>) {
        while !self.used().is_empty() {
            self.block(BLOCK.min(self.used().len()), out);
        }
    }

    fn used(&self) -> &VecDeque<i16> {
        if self.choice == Choice::App { &self.app } else { &self.output }
    }

    fn is_open(&self, block: u64) -> bool {
        self.choice != Choice::Output || self.sounds(block)
    }

    /// Звучала ли программа рядом с этим блоком по данным Windows.
    fn sounds(&self, block: u64) -> bool {
        self.sounding.range(block.saturating_sub(HOLD)..=block + HOLD).next().is_some()
    }

    /// Закрывает дыры ближайших `len` отсчётов звуком устройства.
    fn patch(&mut self, len: usize) {
        let (start, end) = (self.start, self.start + len as u64);
        let sounds = self.choice == Choice::App && self.sounds(start / BLOCK as u64);
        while let Some(hole) = self.holes.front().filter(|h| h.start < end).cloned() {
            let (from, to) = (hole.start.max(start) - start, hole.end.min(end).max(start) - start);
            if sounds {
                for i in from as usize..(to as usize).min(self.output.len()) {
                    self.app[i] = self.output[i];
                    self.patched += 1;
                }
            }
            if hole.end > end {
                break;
            }
            self.holes.pop_front();
        }
    }

    fn block(&mut self, len: usize, out: &mut Vec<i16>) {
        self.patch(len);
        let block = self.start / BLOCK as u64;
        let (open, next) = (self.is_open(block), self.is_open(block + 1));
        let from = out.len();
        let (used, unused) = if self.choice == Choice::App {
            (&mut self.app, &mut self.output)
        } else {
            (&mut self.output, &mut self.app)
        };
        out.extend(used.drain(..len));
        unused.drain(..len.min(unused.len()));
        let pcm = &mut out[from..];
        if !open {
            pcm.fill(0);
        } else {
            let ramp = RAMP.min(len);
            let scale = |s: &mut i16, i: usize| *s = (i32::from(*s) * i as i32 / ramp as i32) as i16;
            if !self.was_open {
                pcm[..ramp].iter_mut().enumerate().for_each(|(i, s)| scale(s, i));
            }
            if !next {
                pcm[len - ramp..].iter_mut().rev().enumerate().for_each(|(i, s)| scale(s, i));
            }
        }
        self.was_open = open;
        self.start += len as u64;
        self.sounding = self.sounding.split_off(&(block + 1).saturating_sub(HOLD));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: usize = RATE as usize;

    /// Прогоняет созвон по 100 мс. Функции получают номер блока и возвращают
    /// громкость: захвата программы, устройства и программы по данным Windows.
    fn run(
        secs: usize,
        visible: bool,
        app: impl Fn(usize) -> i16,
        output: impl Fn(usize) -> i16,
        windows: impl Fn(usize) -> f32,
    ) -> (Vec<i16>, Choice) {
        let (mut t, mut out) = (CallTrack::default(), Vec::new());
        for b in 0..secs * 10 {
            t.push_app(&[app(b); BLOCK]);
            t.push_output(&[output(b); BLOCK]);
            let now = ((b + 1) * BLOCK) as u64;
            t.heard(now - 1, windows(b), visible);
            t.commit(now, &mut out);
        }
        t.finish(&mut out);
        assert_eq!(out.len(), secs * SEC, "длина дорожки");
        (out, t.choice())
    }

    fn at(pcm: &[i16], ms: usize) -> i16 {
        pcm[ms * SEC / 1000]
    }

    #[test]
    fn исправный_захват_без_чужих_звуков() {
        let (pcm, choice) =
            run(10, true, |b| if b > 20 { 500 } else { 1 }, |_| 9_000, |b| if b > 20 { 0.1 } else { 0.0 });
        assert_eq!(choice, Choice::App);
        assert_eq!((at(&pcm, 1_000), at(&pcm, 5_000)), (1, 500));
    }

    #[test]
    fn звук_связи_цел_с_первого_слова() {
        // программа говорит с 3-й по 6-ю секунду, всё остальное время играет чужая музыка
        let speaks = |b: usize| (30..60).contains(&b);
        let (pcm, choice) =
            run(12, true, |_| 1, |b| if speaks(b) { 800 } else { 9_000 }, |b| if speaks(b) { 0.02 } else { 0.0 });
        assert_eq!(choice, Choice::Output);
        assert!((3_000..6_000).step_by(50).all(|ms| at(&pcm, ms) == 800), "речь программы неполная");
        assert!(
            (0..2_400).step_by(50).chain((6_600..12_000).step_by(50)).all(|ms| at(&pcm, ms).abs() <= 1),
            "попала музыка"
        );
    }

    #[test]
    fn сначала_слышно_потом_нет() {
        // звонок вызова обычным звуком, голос — «связью», как у Teams
        let (pcm, choice) =
            run(15, true, |b| if b < 50 { 700 } else { 0 }, |b| if b < 50 { 700 } else { 900 }, |_| 0.02);
        assert_eq!(choice, Choice::Output);
        assert_eq!((at(&pcm, 2_000), at(&pcm, 5_050), at(&pcm, 14_000)), (700, 900, 900));
    }

    #[test]
    fn windows_не_видит_программу() {
        let (pcm, choice) = run(10, false, |_| 0, |_| 600, |_| 0.0);
        assert_eq!(choice, Choice::OutputBlind);
        assert_eq!(at(&pcm, 5_000), 600);
    }

    #[test]
    fn все_молчат_выбор_прежний() {
        let (pcm, choice) = run(60, true, |_| 1, |_| 9_000, |_| 0.0);
        assert_eq!(choice, Choice::App);
        assert!(peak(&pcm) <= 1);
    }

    #[test]
    fn захват_открылся_позже_первого_звука() {
        // щелчок раз в секунду, первый прозвучал раньше, чем захват начал отдавать звук
        let click = |b: usize| b.is_multiple_of(10);
        let app = |b: usize| if click(b) && b > 0 { 500 } else { 0 };
        let (_, choice) = run(8, true, app, |_| 9_000, |b| if click(b) { 0.1 } else { 0.0 });
        assert_eq!(choice, Choice::App);
    }

    #[test]
    fn одного_короткого_звука_достаточно() {
        let (pcm, choice) =
            run(8, true, |_| 1, |b| if b == 33 { 800 } else { 0 }, |b| if b == 33 { 0.02 } else { 0.0 });
        assert_eq!((choice, at(&pcm, 3_350)), (Choice::Output, 800));
    }

    #[test]
    fn тихий_посторонний_звук_не_прячет_пропажу_голоса() {
        // сама программа тихо шумит обычным звуком, а голос идёт «связью»
        let (pcm, choice) = run(8, true, |_| 20, |_| 9_000, |_| 0.27);
        assert_eq!((choice, at(&pcm, 4_000)), (Choice::Output, 9_000));
    }

    /// Блок `b` Windows не отдала.
    fn hole(b: usize) -> Vec<Range<u64>> {
        std::iter::once((b * BLOCK) as u64..((b + 1) * BLOCK) as u64).collect()
    }

    #[test]
    fn дыру_в_захвате_закрывает_устройство() {
        // программа говорит первые 6 секунд, с 3-й по 4-ю Windows её звук не отдала. Музыка играет всё время
        let (mut t, mut out) = (CallTrack::default(), Vec::new());
        for b in 0..100 {
            let missed = (30..40).contains(&b) || (80..90).contains(&b);
            t.push_app(&[if missed || b >= 60 { 0 } else { 500 }; BLOCK]);
            if missed {
                t.app_missed(hole(b));
            }
            t.push_output(&[if b < 60 { 520 } else { 9_000 }; BLOCK]);
            let now = ((b + 1) * BLOCK) as u64;
            t.heard(now - 1, if b < 60 { 0.02 } else { 0.0 }, true);
            t.commit(now, &mut out);
        }
        t.finish(&mut out);
        assert_eq!((t.choice(), out.len()), (Choice::App, 10 * SEC));
        assert_eq!((at(&out, 2_900), at(&out, 3_050), at(&out, 3_950), at(&out, 4_050)), (500, 520, 520, 500));
        // программа молчала, и дыра остаётся тишиной: музыка в запись не попадает
        assert!((6_000..10_000).step_by(50).all(|ms| at(&out, ms) == 0), "попала музыка");
        assert_eq!(t.take_patched(), SEC as u64);
    }

    #[test]
    fn дыра_не_повод_уйти_с_захвата_программы() {
        // голос раз в секунду по 0,2 с; сигнал с другого устройства целиком пришёлся на дыру в захвате
        let run = |torn: &dyn Fn(usize) -> bool| {
            let (mut t, mut out) = (CallTrack::default(), Vec::new());
            for b in 0..200 {
                let voice = b % 10 >= 8;
                let level = |on: bool, v: i16| [if on { v } else { 0 }; BLOCK];
                t.push_app(&level(voice && !torn(b), 300));
                if torn(b) {
                    t.app_missed(hole(b));
                }
                t.push_output(&level(voice, 310));
                let now = ((b + 1) * BLOCK) as u64;
                t.heard(
                    now - 1,
                    if (49..52).contains(&b) {
                        0.5
                    } else if voice {
                        0.01
                    } else {
                        0.0
                    },
                    true,
                );
                t.commit(now, &mut out);
            }
            t.finish(&mut out);
            (t.choice(), (0..20).all(|s| at(&out, s * 1_000 + 950) >= 300))
        };
        assert_eq!(run(&|b| (47..57).contains(&b)), (Choice::App, true));
        // одни дыры: захват программу не слышит, и голос берётся с устройства
        assert_eq!(run(&|_| true), (Choice::Output, true));
    }

    #[test]
    fn зависание_записи_не_вырезает_речь() {
        let (mut t, mut out) = (CallTrack::default(), Vec::new());
        for b in 0..200 {
            t.push_app(&[0; BLOCK]);
            t.push_output(&[700; BLOCK]);
            // с 6-й по 12-ю секунду рекордер ждал диск
            if !(60..120).contains(&b) {
                let now = ((b + 1) * BLOCK) as u64;
                t.heard(now - 1, if b < 125 { 0.02 } else { 0.0 }, true);
                t.commit(now, &mut out);
            }
        }
        t.finish(&mut out);
        assert!((1_000..12_500).step_by(50).all(|ms| at(&out, ms) == 700), "речь вырезана");
        assert_eq!((out.len(), at(&out, 15_000)), (20 * SEC, 0));
    }

    #[test]
    fn короткое_слово_между_двумя_вопросами_цело() {
        // Windows отвечала 0,4 с, и громкость спросили до слова и сразу после него
        let (mut t, mut out) = (CallTrack::default(), Vec::new());
        for b in 0..150 {
            let word = b < 20 || (100..103).contains(&b);
            t.push_app(&[0; BLOCK]);
            t.push_output(&[if word { 700 } else { 0 }; BLOCK]);
            if !(100..103).contains(&b) {
                let now = ((b + 1) * BLOCK) as u64;
                t.heard(now - 1, if word { 0.02 } else { 0.0 }, true);
                t.commit(now, &mut out);
            }
        }
        t.finish(&mut out);
        assert_eq!(t.choice(), Choice::Output);
        assert!((10_000..10_300).step_by(50).all(|ms| at(&out, ms) == 700), "слово вырезано");
    }

    #[test]
    fn windows_увидела_программу_позже() {
        let (mut t, mut out) = (CallTrack::default(), Vec::new());
        for b in 0..100 {
            t.push_app(&[0; BLOCK]);
            t.push_output(&[600; BLOCK]);
            let now = ((b + 1) * BLOCK) as u64;
            t.heard(now - 1, if b == 50 { 0.02 } else { 0.0 }, b >= 50);
            t.commit(now, &mut out);
        }
        assert_eq!((t.choice(), at(&out, 3_000), at(&out, 8_000)), (Choice::Output, 600, 0));
    }

    #[test]
    fn звук_открывается_без_щелчка() {
        let (pcm, _) = run(8, true, |_| 0, |_| 8_000, |b| if (30..40).contains(&b) { 0.1 } else { 0.0 });
        let jump = pcm.windows(2).map(|w| (i32::from(w[1]) - i32::from(w[0])).abs()).max().unwrap();
        assert!(jump <= 100, "скачок {jump}");
    }
}
