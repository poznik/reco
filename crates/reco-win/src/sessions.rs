//! Кто держит микрофон. Без опроса: Windows сама сообщает о смене состояния сеанса.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{E_INVALIDARG, PROPERTYKEY};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    AudioSessionDisconnectReason, AudioSessionState, AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE,
    DEVICE_STATE_ACTIVE, EDataFlow, ERole, IAudioSessionControl, IAudioSessionControl2, IAudioSessionEvents,
    IAudioSessionEvents_Impl, IAudioSessionManager2, IAudioSessionNotification, IAudioSessionNotification_Impl,
    IMMDevice, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator, eCapture,
    eCommunications, eMultimedia, eRender,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows_core::{BOOL, GUID, Interface, PCWSTR, PWSTR, Ref, Result, implement};

use crate::process::{App, Processes};
use crate::system::Signal;

/// Программа держит микрофон `endpoint`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MicUse {
    pub app: App,
    pub pid: u32,
    pub endpoint: String,
}

#[implement(IAudioSessionEvents, IAudioSessionNotification, IMMNotificationClient)]
struct Wake(Arc<Signal>);

impl IAudioSessionEvents_Impl for Wake_Impl {
    fn OnDisplayNameChanged(&self, _: &PCWSTR, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnIconPathChanged(&self, _: &PCWSTR, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnSimpleVolumeChanged(&self, _: f32, _: BOOL, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnChannelVolumeChanged(&self, _: u32, _: *const f32, _: u32, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnGroupingParamChanged(&self, _: *const GUID, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnStateChanged(&self, _: AudioSessionState) -> Result<()> {
        self.0.set();
        Ok(())
    }
    fn OnSessionDisconnected(&self, _: AudioSessionDisconnectReason) -> Result<()> {
        self.0.set();
        Ok(())
    }
}

impl IAudioSessionNotification_Impl for Wake_Impl {
    fn OnSessionCreated(&self, _: Ref<IAudioSessionControl>) -> Result<()> {
        self.0.set();
        Ok(())
    }
}

impl IMMNotificationClient_Impl for Wake_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        self.0.set();
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        self.0.set();
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        self.0.set();
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, _: EDataFlow, _: ERole, _: &PCWSTR) -> Result<()> {
        self.0.set();
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

/// Строка, которую выделила Windows.
pub(crate) fn take(s: PWSTR) -> String {
    unsafe {
        let text = s.to_string().unwrap_or_default();
        CoTaskMemFree(Some(s.as_ptr().cast()));
        text
    }
}

pub(crate) fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn devices(all: &IMMDeviceEnumerator, flow: EDataFlow) -> Result<Vec<(String, IMMDevice)>> {
    unsafe {
        let list = all.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        (0..list.GetCount()?).map(|i| list.Item(i).and_then(|d| Ok((take(d.GetId()?), d)))).collect()
    }
}

pub fn device_name(endpoint: &str) -> String {
    let name = || unsafe {
        let device = enumerator()?.GetDevice(&windows_core::HSTRING::from(endpoint))?;
        let value = device.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?;
        Ok::<_, windows_core::Error>(take(PropVariantToStringAlloc(&value)?))
    };
    name().unwrap_or_else(|_| endpoint.to_owned())
}

/// Включённые устройства вывода: `(идентификатор, имя)`.
pub fn outputs() -> Result<Vec<(String, String)>> {
    let list = devices(&enumerator()?, eRender)?;
    Ok(list.into_iter().map(|(id, _)| (device_name(&id), id)).map(|(name, id)| (id, name)).collect())
}

/// Включённые микрофоны: `(идентификатор, имя)`.
pub fn mics() -> Result<Vec<(String, String)>> {
    let list = devices(&enumerator()?, eCapture)?;
    Ok(list.into_iter().map(|(id, _)| (device_name(&id), id)).map(|(name, id)| (id, name)).collect())
}

/// Включено ли устройство.
pub fn is_active(endpoint: &str) -> bool {
    let state = || unsafe { enumerator()?.GetDevice(&windows_core::HSTRING::from(endpoint))?.GetState() };
    state().is_ok_and(|s: DEVICE_STATE| s == DEVICE_STATE_ACTIVE)
}

/// Куда Windows выводит обычный звук: музыку, видео, записи.
pub fn default_output() -> Result<String> {
    unsafe { Ok(take(enumerator()?.GetDefaultAudioEndpoint(eRender, eMultimedia)?.GetId()?)) }
}

/// Устройство вывода, в имени которого есть `part`.
pub fn output_named(part: &str) -> Result<String> {
    let found = outputs()?.into_iter().find(|(_, name)| name.contains(part));
    found.map(|(id, _)| id).ok_or_else(|| windows_core::Error::new(E_INVALIDARG, format!("нет вывода «{part}»")))
}

/// Устройство для связи, которое выбрано в Windows: `(микрофон, динамики)`.
pub fn default_endpoints() -> Result<(String, String)> {
    unsafe {
        let all = enumerator()?;
        let id = |flow| all.GetDefaultAudioEndpoint(flow, eCommunications).and_then(|d| Ok(take(d.GetId()?)));
        Ok((id(eCapture)?, id(eRender)?))
    }
}

struct Endpoint {
    /// Только для уведомлений о новых сеансах. Список сеансов у него не спрашиваем: пока на сеансы
    /// есть подписки, каждый такой вопрос теряет в Windows около 6 КБ.
    manager: IAudioSessionManager2,
    known: HashMap<String, (u32, IAudioSessionControl2)>,
}

/// Что показал осмотр одного сеанса.
#[derive(Default)]
struct Look {
    /// Процесс, если сеанс работает.
    active: Option<u32>,
    /// Раньше этого сеанса не было.
    new: bool,
}

impl Endpoint {
    /// Подписывается на перемены сеанса, если его процесс нам не чужой.
    fn look(
        &mut self,
        session: &IAudioSessionControl2,
        on_state: &IAudioSessionEvents,
        foreign: &HashSet<u32>,
    ) -> Result<Look> {
        unsafe {
            let state = session.GetState()?;
            let key = take(session.GetSessionInstanceIdentifier()?);
            if state == AudioSessionStateExpired {
                return Ok(Look::default());
            }
            let pid = session.GetProcessId().unwrap_or(0);
            if foreign.contains(&pid) {
                return Ok(Look::default());
            }
            let mut new = false;
            if let Entry::Vacant(e) = self.known.entry(key) {
                session.RegisterAudioSessionNotification(on_state)?;
                e.insert((pid, session.clone()));
                new = true;
            }
            // состояние перечитываем после подписки, чтобы не потерять перемену между ними
            Ok(Look { active: (session.GetState()? == AudioSessionStateActive).then_some(pid), new })
        }
    }

    /// Снимает подписку с сеансов, за которыми следить больше незачем.
    fn forget(&mut self, on_state: &IAudioSessionEvents, extra: impl Fn(u32, &IAudioSessionControl2) -> bool) {
        self.known.retain(|_, (pid, session)| {
            let extra = extra(*pid, session);
            if extra {
                let _ = unsafe { session.UnregisterAudioSessionNotification(on_state) };
            }
            !extra
        });
    }

    /// Забывает закончившиеся сеансы. Сеанс закрытой программы Windows из списка просто убирает, и без
    /// этого каждый созвон оставлял 5–8 КБ. А новый сеанс той же программы получает прежнее имя,
    /// и подписка на старый его не услышит.
    fn forget_ended(&mut self, on_state: &IAudioSessionEvents) {
        self.forget(on_state, |_, s| unsafe { s.GetState() }.is_ok_and(|s| s == AudioSessionStateExpired));
    }
}

/// Наблюдение за сеансами звука: микрофонов или устройств вывода.
struct SessionWatch {
    flow: EDataFlow,
    all: IMMDeviceEnumerator,
    endpoints: HashMap<String, Endpoint>,
    on_session: IAudioSessionNotification,
    on_state: IAudioSessionEvents,
    on_device: IMMNotificationClient,
    /// Что не удалось прочитать при осмотрах. Забирает [`MicWatch::take_errors`].
    errors: Vec<String>,
    /// Процессы, за которыми не следим.
    foreign: HashSet<u32>,
    /// Последний осмотр нашёл новый сеанс.
    found: bool,
}

impl SessionWatch {
    /// `created` — сигнал о новых сеансах, `signal` — обо всём остальном.
    fn new(flow: EDataFlow, signal: &Arc<Signal>, created: &Arc<Signal>) -> Result<Self> {
        let all = enumerator()?;
        let on_device: IMMNotificationClient = Wake(signal.clone()).into();
        unsafe { all.RegisterEndpointNotificationCallback(&on_device)? };
        Ok(Self {
            flow,
            all,
            endpoints: HashMap::new(),
            on_session: Wake(created.clone()).into(),
            on_state: Wake(signal.clone()).into(),
            on_device,
            errors: Vec::new(),
            foreign: HashSet::new(),
            found: false,
        })
    }

    /// Работающие сеансы: процесс и устройство. Заодно подписывается на новые сеансы и устройства.
    /// Windows каждый раз спрашивают через новые объекты: подписанный, бывало, переставал показывать
    /// новые сеансы, и память он теряет, см. [`Endpoint`].
    fn scan(&mut self) -> Result<Vec<(u32, String)>> {
        self.errors.clear();
        self.found = false;
        let live: HashMap<String, IMMDevice> = devices(&self.all, self.flow)?.into_iter().collect();
        let gone: Vec<String> = self.endpoints.keys().filter(|id| !live.contains_key(*id)).cloned().collect();
        for id in gone {
            self.drop_endpoint(&id);
        }
        let mut active = Vec::new();
        for (id, device) in &live {
            // одно сбойное устройство не должно ослепить остальные
            if let Err(e) = self.scan_endpoint(id, device, &mut active) {
                self.errors.push(format!("{}: {e}", device_name(id)));
            }
        }
        Ok(active)
    }

    fn scan_endpoint(&mut self, id: &str, device: &IMMDevice, active: &mut Vec<(u32, String)>) -> Result<()> {
        unsafe {
            let endpoint = match self.endpoints.entry(id.to_owned()) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => {
                    let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
                    manager.RegisterSessionNotification(&self.on_session)?;
                    // уведомления начинаются только после первого вопроса о сеансах
                    manager.GetSessionEnumerator()?.GetCount()?;
                    e.insert(Endpoint { manager, known: HashMap::new() })
                }
            };
            endpoint.forget_ended(&self.on_state);
            let list = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator()?;
            for i in 0..list.GetCount()? {
                // сбойный сеанс не должен закрыть собой остальные
                match list.GetSession(i).and_then(|s| endpoint.look(&s.cast()?, &self.on_state, &self.foreign)) {
                    Ok(look) => {
                        self.found |= look.new;
                        active.extend(look.active.map(|pid| (pid, id.to_owned())));
                    }
                    Err(e) => self.errors.push(format!("{}, сеанс {i}: {e}", device_name(id))),
                }
            }
        }
        Ok(())
    }

    fn drop_endpoint(&mut self, id: &str) {
        if let Some(e) = self.endpoints.remove(id) {
            unsafe {
                for (_, session) in e.known.values() {
                    let _ = session.UnregisterAudioSessionNotification(&self.on_state);
                }
                let _ = e.manager.UnregisterSessionNotification(&self.on_session);
            }
        }
    }
}

impl Drop for SessionWatch {
    fn drop(&mut self) {
        for id in self.endpoints.keys().cloned().collect::<Vec<_>>() {
            self.drop_endpoint(&id);
        }
        let _ = unsafe { self.all.UnregisterEndpointNotificationCallback(&self.on_device) };
    }
}

/// Кто держит микрофон. Подписки только будят, а ответ каждый раз спрашивается заново.
pub struct MicWatch {
    sessions: SessionWatch,
    /// Что показал последний осмотр.
    active: Vec<(u32, String)>,
    /// Сверка нашла сеанс, о появлении которого Windows не сообщила.
    unheard: bool,
}

/// Перемена, о которой Windows не сообщила.
#[derive(Debug)]
pub struct Missed {
    pub came: Vec<String>,
    pub gone: Vec<String>,
    /// О новом сеансе уведомления не было: наблюдение надо начать заново.
    pub blind: bool,
}

impl MicWatch {
    /// `signal` срабатывает, когда пора вызвать [`MicWatch::scan`].
    pub fn new(signal: &Arc<Signal>) -> Result<Self> {
        Ok(Self { sessions: SessionWatch::new(eCapture, signal, signal)?, active: Vec::new(), unheard: false })
    }

    /// Что не удалось прочитать при последнем осмотре.
    pub fn take_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.sessions.errors)
    }

    fn look(&mut self) -> Result<Vec<(u32, String)>> {
        let mut now = self.sessions.scan()?;
        now.sort();
        Ok(now)
    }

    pub fn scan(&mut self) -> Result<Vec<MicUse>> {
        self.active = self.look()?;
        self.unheard = false;
        if self.active.is_empty() {
            return Ok(Vec::new());
        }
        let (processes, me) = (Processes::snapshot()?, std::process::id());
        Ok(self
            .active
            .iter()
            .filter(|&&(pid, _)| pid != 0 && pid != me)
            .filter_map(|(pid, endpoint)| {
                Some(MicUse { app: processes.app_of(*pid)?, pid: *pid, endpoint: endpoint.clone() })
            })
            .collect())
    }

    /// Чем последний осмотр отличается от того, что Windows отвечает сейчас, и не ослепли ли подписки.
    pub fn missed(&mut self) -> Result<Option<Missed>> {
        let now = self.look()?;
        self.unheard |= self.sessions.found;
        if now == self.active && !self.unheard {
            return Ok(None);
        }
        let processes = Processes::snapshot()?;
        let names = |a: &[(u32, String)], b: &[(u32, String)]| {
            let new = a.iter().filter(|u| !b.contains(u));
            new.map(|(pid, _)| processes.exe(*pid).map_or_else(|| format!("процесс {pid}"), str::to_owned)).collect()
        };
        let (came, gone) = (names(&now, &self.active), names(&self.active, &now));
        Ok(Some(Missed { came, gone, blind: self.unheard }))
    }

    /// За сколькими сеансами следим.
    pub fn watched(&self) -> usize {
        self.sessions.endpoints.values().map(|e| e.known.len()).sum()
    }
}

/// Замечает, что какая-то программа открыла или закрыла вывод звука.
pub struct OutputWatch {
    sessions: SessionWatch,
    signal: Arc<Signal>,
    created: Arc<Signal>,
}

impl OutputWatch {
    pub fn new() -> Result<Self> {
        let (signal, created) = (Arc::new(Signal::new()?), Arc::new(Signal::new()?));
        let mut sessions = SessionWatch::new(eRender, &signal, &created)?;
        sessions.scan()?;
        Ok(Self { sessions, signal, created })
    }

    /// Было ли что-то с прошлого вопроса. Перемены у чужих программ не в счёт.
    pub fn changed(&mut self) -> bool {
        let (signal, created) = (self.signal.wait(Some(0)), self.created.wait(Some(0)));
        // подписаться на новый сеанс надо до того, как спросят о его состоянии
        (signal || created) && self.sessions.scan().is_ok() && (signal || self.sessions.found)
    }

    /// Перестаёт слушать чужие программы. Полный опрос сеансов стоит 15 мс процессора, и делать
    /// его на каждый их звук накладно.
    pub fn ignore_others(&mut self, seen: &OutputMeter) {
        // своя запись устройства тоже видна как сеанс
        self.sessions.foreign = seen.0.iter().filter(|o| !o.own).map(|o| o.pid).chain([std::process::id()]).collect();
        let SessionWatch { endpoints, foreign, on_state, .. } = &mut self.sessions;
        for endpoint in endpoints.values_mut() {
            endpoint.forget(on_state, |pid, _| foreign.contains(&pid));
        }
    }
}

struct Output {
    pid: u32,
    exe: String,
    /// Сеанс принадлежит программе, которую записываем.
    own: bool,
    active: bool,
    endpoint: String,
    meter: IAudioMeterInformation,
}

/// Кто сейчас звучит, по данным самой Windows. Состав сеансов — на момент открытия.
pub struct OutputMeter(Vec<Output>);

impl OutputMeter {
    /// `root` — программа, которую записываем; `None` — считать своими всех.
    pub fn open(root: Option<u32>) -> Result<Self> {
        let processes = Processes::snapshot()?;
        let (tree, me) = (root.map(|r| processes.tree(r)), std::process::id());
        let mut outputs = Vec::new();
        for (endpoint, device) in devices(&enumerator()?, eRender)? {
            unsafe {
                let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
                let list = manager.GetSessionEnumerator()?;
                for i in 0..list.GetCount()? {
                    let session: IAudioSessionControl2 = list.GetSession(i)?.cast()?;
                    let pid = session.GetProcessId().unwrap_or(0);
                    if pid == me {
                        continue;
                    }
                    let exe = processes.exe(pid).unwrap_or("?").to_owned();
                    let own = tree.as_ref().is_none_or(|t| t.contains(&pid));
                    let active = session.GetState()? == AudioSessionStateActive;
                    outputs.push(Output { pid, exe, own, active, endpoint: endpoint.clone(), meter: session.cast()? });
                }
            }
        }
        Ok(Self(outputs))
    }

    /// Все выходы программы: пик и устройство.
    pub fn all_own(&self) -> impl Iterator<Item = (f32, &str)> {
        let own = self.0.iter().filter(|o| o.own);
        own.map(|o| (unsafe { o.meter.GetPeakValue() }.unwrap_or(0.0), o.endpoint.as_str()))
    }

    /// Как громко звучит программа.
    pub fn peak(&self) -> f32 {
        self.all_own().fold(0.0, |max, (peak, _)| max.max(peak))
    }

    /// Устройства, на которых у программы открыт вывод, даже если она молчит.
    pub fn active(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter(|o| o.own && o.active).map(|o| o.endpoint.as_str())
    }

    /// Посторонние, которые сейчас звучат: пик, программа и устройство.
    pub fn others(&self) -> impl Iterator<Item = (f32, &str, &str)> {
        let others = self.0.iter().filter(|o| !o.own);
        let peaks =
            others.map(|o| (unsafe { o.meter.GetPeakValue() }.unwrap_or(0.0), o.exe.as_str(), o.endpoint.as_str()));
        peaks.filter(|(peak, ..)| *peak > 0.0)
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command, Stdio};
    use std::thread::sleep;
    use std::time::Duration;

    use super::*;
    use crate::play::Player;
    use crate::system::Com;

    /// Не проверка, а чужая программа для неё: держит открытый и молчащий вывод, пока не закроют.
    #[test]
    #[ignore = "запускает проверка ниже"]
    fn чужая_программа() {
        let _com = Com::init().unwrap();
        let _player = Player::open(&default_output().unwrap(), 0, 48_000).unwrap();
        sleep(Duration::from_secs(20));
    }

    fn program() -> Child {
        let mut own = Command::new(std::env::current_exe().unwrap());
        own.args(["--exact", "sessions::tests::чужая_программа", "--ignored"]).stdout(Stdio::null()).spawn().unwrap()
    }

    /// Ждёт, пока осмотр не покажет, что за сеансом процесса следим (`true`) или забыли его (`false`).
    fn watched(watch: &mut SessionWatch, pid: u32, want: bool) -> bool {
        (0..100).any(|_| {
            sleep(Duration::from_millis(50));
            watch.scan().unwrap();
            watch.endpoints.values().flat_map(|e| e.known.values()).any(|(p, _)| *p == pid) == want
        })
    }

    /// Каждый созвон оставлял 5–8 КБ: сеанс закрытой программы пропадает из списка, а подписка на него жила.
    #[test]
    fn сеанс_закрытой_программы_забывается() {
        let _com = Com::init().unwrap();
        if default_output().is_err() {
            return println!("пропущено: нет устройства вывода");
        }
        let signal = Arc::new(Signal::new().unwrap());
        let mut watch = SessionWatch::new(eRender, &signal, &signal).unwrap();
        for _ in 0..3 {
            let mut child = program();
            let seen = watched(&mut watch, child.id(), true);
            child.kill().unwrap();
            child.wait().unwrap();
            assert!(seen, "сеанс открытой программы не найден");
            assert!(watched(&mut watch, child.id(), false), "сеанс закрытой программы не забыт");
        }
    }
}
