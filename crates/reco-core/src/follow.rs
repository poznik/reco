//! На каком устройстве вывода идёт созвон.
//!
//! Программа может на миг открыть второе устройство: Elseconf играет на гарнитуре сигнал
//! о выключенном микрофоне, а голоса идут на динамики. Это не переезд, и уходить с
//! устройства, где говорят, нельзя: каждый переход стоит 0,1–0,2 секунды речи.
//!
//! Программа может и слушать устройство вывода, чтобы давить эхо. Windows показывает такой сеанс
//! среди играющих, и громкость у него — весь чужой звук на устройстве. Это не голоса созвона.

/// Столько секунд подряд программа молчит здесь и звучит в другом месте — созвон переехал.
const AWAY_S: u32 = 3;
/// Эхо не громче того, что играют на устройстве другие; запас — 2 дБ.
const ECHO: f32 = 1.25;

/// Программа звучала на устройстве.
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub endpoint: String,
    /// Звук точно её: чужим звуком на том же устройстве его не объяснить.
    pub sure: bool,
}

/// Точно ли программа звучит сама, если `others` — громкость всех остальных на том же устройстве.
pub fn sure(peak: f32, others: f32) -> bool {
    peak > others * ECHO
}

/// Программа не играет, а слушает: её громкость всё время повторяет чужую. У живого голоса рядом с музыкой
/// так не бывает, то он громче, то тише. `others` — все остальные вместе, `loudest` — самый громкий из них:
/// устройство бывает слышно сразу нескольким программам, и сумма одного и того же звука ни о чём не говорит.
pub fn listens(peak: f32, others: f32, loudest: f32) -> bool {
    !sure(peak, others) && peak * 3.0 > loudest
}

#[derive(Default)]
pub struct Follow {
    /// Здесь программа уже звучала.
    heard: bool,
    /// Где она звучит вместо этого устройства и сколько секунд.
    away: Option<(String, u32)>,
    /// Сюда пришли на звук, похожий на эхо: первый точный звук в другом месте уводит сразу.
    doubt: bool,
}

impl Follow {
    /// Куда перейти, если пора.
    ///
    /// `open` — где у программы открыт вывод. `second` — в конце каждой секунды: где она за эту
    /// секунду звучала, самое громкое первым.
    pub fn next(&mut self, here: &str, open: &[&str], second: Option<&[Sound]>) -> Option<String> {
        if let Some(sounded) = second {
            let at = sounded.iter().find(|s| s.endpoint == here);
            // похожее на эхо в другом месте — повод уйти, только пока здесь не прозвучало ничего
            let there = sounded.iter().find(|s| s.endpoint != here && s.sure);
            let there = there.or_else(|| sounded.iter().find(|s| at.is_none() && !self.heard && s.endpoint != here));
            if at.is_some_and(|s| s.sure) {
                self.heard = true;
                // звучит и тут, и там: на каком устройстве голос, а где сигнал, не видно, счёт стоит
                self.away = self.away.take().filter(|_| there.is_some());
            } else if let Some(there) = there {
                let before = self.away.take().filter(|(e, _)| *e == there.endpoint).map_or(0, |(_, n)| n);
                // пока здесь не прозвучало ничего, терять нечего: переходим на первый же её звук
                let step = if there.sure && !self.heard { AWAY_S } else { 1 };
                self.away = Some((there.endpoint.clone(), before + step));
            } else if at.is_some() {
                self.heard = !self.doubt;
                self.away = self.away.take().filter(|(_, n)| *n > 1).map(|(e, n)| (e, n - 1));
            }
        }
        // вывод там уже закрыт: это был сигнал, и к следующему его секунды не прибавляются
        self.away = self.away.take().filter(|(e, _)| open.is_empty() || open.contains(&e.as_str()));
        let gone = !open.is_empty() && !open.contains(&here);
        let there = self.away.as_ref().filter(|(_, n)| *n >= AWAY_S || gone).map(|(e, _)| e.clone());
        let to = there.or_else(|| gone.then(|| open[0].to_owned()))?;
        let here = second.map(|s| s.iter().any(|s| s.endpoint == to && s.sure));
        // прежний вывод закрыт, а в новом уже говорят: сигнал рядом отсюда не уводит
        *self = Self { heard: gone && here == Some(true), doubt: here == Some(false) && !gone, ..Self::default() };
        Some(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(e: &str) -> Vec<Sound> {
        vec![Sound { endpoint: e.to_owned(), sure: true }]
    }

    fn echo(e: &str) -> Vec<Sound> {
        vec![Sound { endpoint: e.to_owned(), sure: false }]
    }

    #[test]
    fn слушает_или_говорит() {
        let one = |peak, other| listens(peak, other, other);
        assert!(one(0.30, 0.30) && one(0.36, 0.30) && one(0.11, 0.30));
        assert!(!one(0.40, 0.30), "громче остальных");
        assert!(!one(0.05, 0.30), "музыка играет, а программа звучит по-своему");
        assert!(!one(0.05, 0.0), "кроме неё никто не звучит");
        assert!(listens(0.30, 0.30 * 5.0, 0.30), "музыку слушают ещё четыре программы");
    }

    #[test]
    fn эхо_чужого_звука_не_переезд() {
        let (mut f, open) = (Follow::default(), ["гарнитура", "монитор"]);
        f.next("гарнитура", &open, Some(&at("гарнитура")));
        for _ in 0..60 {
            assert_eq!(f.next("гарнитура", &open, Some(&echo("монитор"))), None);
        }
        // гарнитуру отключили: голоса там, где вывод остался
        assert_eq!(f.next("гарнитура", &["монитор"], None), Some("монитор".into()));
    }

    #[test]
    fn начали_на_устройстве_с_эхом_и_уходим_к_голосам() {
        let (mut f, open) = (Follow::default(), ["монитор", "гарнитура"]);
        f.next("монитор", &open, Some(&echo("монитор")));
        let both = [at("гарнитура"), echo("монитор")].concat();
        assert_eq!(f.next("монитор", &open, Some(&both)), None);
        assert_eq!(f.next("монитор", &open, Some(&both)), None);
        assert_eq!(f.next("монитор", &open, Some(&both)), Some("гарнитура".into()));
    }

    #[test]
    fn голоса_слушает_и_другая_программа() {
        // их громкость на устройстве не отличить от её эха, но короткий сигнал рядом — всё ещё не переезд
        let (mut f, open) = (Follow::default(), ["динамики", "гарнитура"]);
        f.next("динамики", &open, Some(&echo("динамики")));
        let beep = [at("гарнитура"), echo("динамики")].concat();
        for _ in 0..20 {
            for second in [&beep, &beep, &echo("динамики"), &echo("динамики")] {
                assert_eq!(f.next("динамики", &open, Some(second)), None);
            }
        }
        // начали не там, где голоса: уходим, хотя уверенности нет
        let mut f = Follow::default();
        let moves: Vec<_> = (0..3).map(|_| f.next("гарнитура", &open, Some(&echo("динамики")))).collect();
        assert_eq!(moves, [None, None, Some("динамики".into())]);
        // а если это была музыка, первый же голос возвращает обратно
        f.next("динамики", &open, Some(&echo("динамики")));
        assert_eq!(f.next("динамики", &open, Some(&beep)), Some("гарнитура".into()));
    }

    #[test]
    fn громче_остальных_значит_сама() {
        assert!(sure(0.01, 0.0) && sure(0.5, 0.1));
        assert!(!sure(0.0079, 0.0078) && !sure(0.1, 0.3));
    }

    #[test]
    fn короткий_сигнал_на_другом_устройстве_не_переезд() {
        let mut f = Follow::default();
        assert_eq!(f.next("динамики", &["динамики"], Some(&at("динамики"))), None);
        // сигнал громче голоса, потом тишина
        assert_eq!(
            f.next("динамики", &["гарнитура", "динамики"], Some(&[at("гарнитура"), at("динамики")].concat())),
            None
        );
        assert_eq!(f.next("динамики", &["гарнитура", "динамики"], Some(&at("гарнитура"))), None);
        assert_eq!(f.next("динамики", &["динамики"], None), None);
        assert_eq!(f.next("динамики", &["динамики"], Some(&at("гарнитура"))), None);
        // заговорили снова: счёт сначала
        assert_eq!(f.next("динамики", &["динамики"], Some(&at("динамики"))), None);
        assert_eq!(f.next("динамики", &["динамики"], Some(&at("гарнитура"))), None);
        // все молчат, а сигнал повторяется: вывод ради него каждый раз открывают и закрывают
        for _ in 0..10 {
            assert_eq!(f.next("динамики", &["гарнитура", "динамики"], None), None);
            assert_eq!(f.next("динамики", &["динамики"], None), None);
            assert_eq!(f.next("динамики", &["динамики"], Some(&at("гарнитура"))), None);
            assert_eq!(f.next("динамики", &["динамики"], Some(&[])), None);
        }
    }

    #[test]
    fn закрытое_устройство_покидаем_сразу() {
        let mut f = Follow::default();
        f.next("динамики", &["динамики"], Some(&at("динамики")));
        assert_eq!(f.next("динамики", &["гарнитура"], None), Some("гарнитура".into()));
        // программа не открыла пока ничего: ждём
        assert_eq!(f.next("гарнитура", &[], None), None);
        // в ту же секунду заговорили на новом месте, а потом рядом прозвучал сигнал
        assert_eq!(f.next("гарнитура", &["монитор"], Some(&at("монитор"))), Some("монитор".into()));
        assert_eq!(f.next("монитор", &["гарнитура", "монитор"], Some(&at("гарнитура"))), None);
    }

    #[test]
    fn из_нескольких_открытых_выбираем_звучащее() {
        let mut f = Follow::default();
        f.next("динамики", &["динамики"], Some(&at("динамики")));
        f.next("динамики", &["динамики", "монитор", "гарнитура"], Some(&at("гарнитура")));
        assert_eq!(f.next("динамики", &["монитор", "гарнитура"], None), Some("гарнитура".into()));
    }

    #[test]
    fn голос_переехал_а_старый_вывод_остался_открыт() {
        let (mut f, open) = (Follow::default(), ["динамики", "гарнитура"]);
        f.next("динамики", &open, Some(&at("динамики")));
        assert_eq!(f.next("динамики", &open, Some(&at("гарнитура"))), None);
        // пауза в речи счёт не сбрасывает
        assert_eq!(f.next("динамики", &open, Some(&[])), None);
        assert_eq!(f.next("динамики", &open, Some(&at("гарнитура"))), None);
        assert_eq!(f.next("динамики", &open, Some(&at("гарнитура"))), Some("гарнитура".into()));
    }

    #[test]
    fn начали_не_там() {
        let mut f = Follow::default();
        assert_eq!(f.next("гарнитура", &["гарнитура", "динамики"], Some(&at("динамики"))), Some("динамики".into()));
    }
}
