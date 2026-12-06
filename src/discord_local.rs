use std::{
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{Interface, Result, BOOL, BSTR},
    Win32::{
        Foundation::{HWND, LPARAM},
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_MULTITHREADED,
        },
        UI::{
            Accessibility::*,
            WindowsAndMessaging::{
                EnumWindows, GetWindowTextLengthW, IsIconic, IsWindowVisible, SetForegroundWindow,
                ShowWindow, SW_RESTORE, SW_SHOW,
            },
        },
    },
};
use winit::event_loop::EventLoopProxy;

pub(super) fn trace(message: &str) {
    use std::{io::Write, path::PathBuf, sync::OnceLock};
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    if let Some(path) =
        PATH.get_or_init(|| std::env::var_os("WINDOW_ISLAND_DISCORD_TRACE").map(PathBuf::from))
    {
        if let Ok(mut log) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(log, "{message}");
        }
    }
}

const CONNECTED: &[&str] = &[
    "О голосовом звонке Голосовая связь подключена",
    "О голосовом звонке, Голосовая связь подключена",
    "Голосовая связь подключена",
    "Voice Connected",
    "Voice Call Info Voice Connected",
    "Voice Call Info, Voice Connected",
];
const ACCOUNT: &[&str] = &[
    "Статус и настройки пользователя",
    "User status and settings",
    "User Status and Settings",
];
const INPUT_SETTINGS: &[&str] = &[
    "Настройки ввода",
    "Настройки входа",
    "Input Settings",
    "Microphone Settings",
];
const OUTPUT_SETTINGS: &[&str] = &[
    "Настройки вывода",
    "Настройки выхода",
    "Output Settings",
    "Headphone Settings",
];
const MUTE: &[&str] = &[
    "Заглушить",
    "Откл. микрофон",
    "Отключить микрофон",
    "Mute",
    "Mute Microphone",
];
const UNMUTE: &[&str] = &[
    "Включить звук",
    "Вкл. звук",
    "Вкл. микрофон",
    "Включить микрофон",
    "Снять заглушение",
    "Unmute",
    "Unmute Microphone",
];
const DEAFEN: &[&str] = &[
    "Откл. звук",
    "Отключить звук",
    "Отключить наушники",
    "Deafen",
];
const UNDEAFEN: &[&str] = &[
    "Вкл. звук",
    "Включить звук",
    "Включить наушники",
    "Undeafen",
];
const LEAVE: &[&str] = &["Отключиться", "Disconnect"];
const STREAMING: &[&str] = &["Прекратить стрим", "Stop Streaming", "Stop Sharing"];
const SHARE: &[&str] = &[
    "Демонстрация экрана",
    "Показать экран",
    "Поделиться экраном",
    "Поделиться своим экраном",
    "Показ экрана",
    "Share your screen",
    "Share Your Screen",
    "Share Screen",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Participant {
    pub name: String,
    pub streaming: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub channel: String,
    location: String,
    pub elapsed: Option<String>,
    pub members: Option<Vec<Participant>>,
    pub muted: Option<bool>,
    pub deafened: Option<bool>,
    pub streaming: bool,
    pub can_share: bool,
    pub can_leave: bool,
}

#[derive(Clone, Copy)]
pub enum Action {
    Microphone,
    Headphones,
    Share,
    Leave,
    Open,
}

enum Request {
    Refresh,
    Act(String, Action),
}

pub struct Observer {
    commands: mpsc::SyncSender<Request>,
    state: Arc<Mutex<Option<Call>>>,
}

impl Observer {
    pub fn start(
        proxy: EventLoopProxy<()>,
        errors: mpsc::Sender<crate::screen_search::Event>,
    ) -> Self {
        let (commands, requests) = mpsc::sync_channel(2);
        let state = Arc::new(Mutex::new(None));
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            trace("observer started");
            let publish = |call| {
                if let Ok(mut current) = shared.lock() {
                    if *current == call {
                        return;
                    }
                    *current = call;
                }
                trace("observer publishing changed state");
                let _ = proxy.send_event(());
            };
            unsafe {
                if let Err(error) = CoInitializeEx(None, COINIT_MULTITHREADED).ok() {
                    trace(&format!("COM initialization failed: {:?}", error.code()));
                    return;
                }
                if let Some(reader) = Reader::wait_until_ready(&requests) {
                    let mut action = None;
                    let mut recheck_until = Instant::now();
                    let mut previous = None::<(HWND, Call, Instant)>;
                    loop {
                        let requested = action.take();
                        let preferred = previous.as_ref().map(|(hwnd, _, _)| *hwnd);
                        let fresh = reader.active_call(preferred);
                        trace(if fresh.is_some() {
                            "observer found call"
                        } else {
                            "observer found no call"
                        });
                        let action_window = fresh.as_ref().map(|(hwnd, _)| *hwnd);
                        let wait = if fresh.is_some() {
                            Duration::from_secs(2)
                        } else if previous.is_some() {
                            Duration::from_secs(1)
                        } else {
                            Duration::from_secs(4)
                        };
                        let call = if let Some((hwnd, call)) = fresh {
                            previous = Some((hwnd, call.clone(), Instant::now()));
                            Some(call)
                        } else if previous
                            .as_ref()
                            .is_some_and(|(_, _, last)| last.elapsed() < Duration::from_secs(4))
                        {
                            previous.as_ref().map(|(_, call, _)| call.indicator_only())
                        } else {
                            previous = None;
                            None
                        };
                        if let Some(request) = requested {
                            let result = action_window.and_then(|hwnd| {
                                reader.inspect(hwnd, Some(&request)).ok().flatten()
                            });
                            if let Some(updated) = result {
                                if matches!(request.1, Action::Microphone | Action::Headphones) {
                                    recheck_until = Instant::now() + Duration::from_millis(750);
                                }
                                publish(Some(updated));
                            } else {
                                let _ = errors.send("Действие в Discord недоступно".into());
                                let _ = proxy.send_event(());
                                publish(call);
                            }
                        } else {
                            publish(call);
                        }
                        // Electron may replace the button after the action returns.
                        let wait = if Instant::now() < recheck_until {
                            Duration::from_millis(85)
                        } else {
                            wait
                        };
                        match requests.recv_timeout(wait) {
                            Ok(Request::Refresh) => {}
                            Ok(Request::Act(location, command)) => {
                                action = Some((location, command))
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                        }
                    }
                }
                CoUninitialize();
                trace("observer ended");
            }
        });
        Self { commands, state }
    }

    pub fn call(&self) -> Option<Call> {
        self.state.lock().ok()?.clone()
    }

    pub fn refresh(&self) {
        let _ = self.commands.try_send(Request::Refresh);
    }

    pub fn act(&self, action: Action) -> bool {
        self.call().is_some_and(|call| {
            self.commands
                .try_send(Request::Act(call.location, action))
                .is_ok()
        })
    }
}

unsafe fn show_call_window(hwnd: HWND) {
    if IsIconic(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_RESTORE);
    } else if !IsWindowVisible(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    let _ = SetForegroundWindow(hwnd);
}

fn discord_windows() -> Vec<HWND> {
    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
        if GetWindowTextLengthW(hwnd) > 0
            && super::discord::is_desktop_client(&super::window_executable(hwnd.0))
        {
            (&mut *(data.0 as *mut Vec<HWND>)).push(hwnd);
        }
        true.into()
    }
    let mut windows = Vec::<HWND>::new();
    unsafe {
        let _ = EnumWindows(
            Some(collect),
            LPARAM((&mut windows as *mut Vec<HWND>) as isize),
        );
    }
    windows.sort_by_key(|&hwnd| unsafe {
        !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool()
    });
    windows
}

impl Call {
    fn indicator_only(&self) -> Self {
        Self::indicator(self.channel.clone(), self.location.clone())
    }

    fn indicator(channel: String, location: String) -> Self {
        Self {
            channel,
            location,
            elapsed: None,
            members: None,
            muted: None,
            deafened: None,
            streaming: false,
            can_share: false,
            can_leave: false,
        }
    }
}

struct Reader {
    uia: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    buttons: IUIAutomationCondition,
    links: IUIAutomationCondition,
    link_names: IUIAutomationCacheRequest,
    live: IUIAutomationCondition,
    connected: IUIAutomationCondition,
    account: IUIAutomationCondition,
}

impl Reader {
    unsafe fn wait_until_ready(requests: &mpsc::Receiver<Request>) -> Option<Self> {
        loop {
            match Self::new() {
                Ok(reader) => return Some(reader),
                Err(error) => trace(&format!(
                    "UIA reader initialization failed: {:?}",
                    error.code()
                )),
            }
            if matches!(
                requests.recv_timeout(Duration::from_secs(2)),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ) {
                return None;
            }
        }
    }

    unsafe fn new() -> Result<Self> {
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        if let Ok(uia2) = uia.cast::<IUIAutomation2>() {
            let _ = uia2.SetConnectionTimeout(450);
            let _ = uia2.SetTransactionTimeout(600);
        }
        let buttons = uia.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &UIA_ButtonControlTypeId.0.into(),
        )?;
        let links = uia.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &UIA_HyperlinkControlTypeId.0.into(),
        )?;
        let link_names = uia.CreateCacheRequest()?;
        link_names.AddProperty(UIA_NamePropertyId)?;
        let live = named(&uia, &["В ЭФИРЕ", "LIVE", "Live"])?;
        let connected = uia.CreateAndCondition(&buttons, &named(&uia, CONNECTED)?)?;
        let account = named(&uia, ACCOUNT)?;
        let walker = uia.ControlViewWalker()?;
        Ok(Self {
            uia,
            walker,
            buttons,
            links,
            link_names,
            live,
            connected,
            account,
        })
    }

    unsafe fn find_button(
        &self,
        root: &IUIAutomationElement,
        labels: &[&str],
    ) -> Option<IUIAutomationElement> {
        let exact = self
            .uia
            .CreateAndCondition(&self.buttons, &named(&self.uia, labels).ok()?)
            .ok()?;
        let list = root.FindAll(TreeScope_Descendants, &exact).ok()?;
        let mut candidate = None;
        for index in 0..list.Length().ok()? {
            let element = list.GetElement(index).ok()?;
            if !element.CurrentIsEnabled().ok()?.as_bool()
                || element.CurrentIsOffscreen().ok()?.as_bool()
            {
                continue;
            }
            if candidate.is_some() {
                return None;
            }
            candidate = Some(element);
        }
        candidate
    }

    unsafe fn active_call(&self, preferred: Option<HWND>) -> Option<(HWND, Call)> {
        let windows = discord_windows();
        trace(&format!("Discord window candidates: {}", windows.len()));
        if let Some(hwnd) = preferred.filter(|hwnd| windows.contains(hwnd)) {
            if let Ok(Some(call)) = self.inspect(hwnd, None) {
                return Some((hwnd, call));
            }
        }
        let mut calls = windows
            .into_iter()
            .filter(|hwnd| Some(*hwnd) != preferred)
            .filter_map(|hwnd| {
                self.inspect(hwnd, None)
                    .ok()
                    .flatten()
                    .map(|call| (hwnd, call))
            });
        let first = calls.next()?;
        // A pop-out may expose the same call on a second surface.
        calls
            .all(|(_, call)| call.location == first.1.location)
            .then_some(first)
    }

    unsafe fn account_toggle(
        &self,
        account: &IUIAutomationElement,
        settings: &[&str],
        on: &[&str],
        off: &[&str],
    ) -> Option<IUIAutomationElement> {
        let mut element = self.find_button(account, settings)?;
        for _ in 0..4 {
            element = self.walker.GetPreviousSiblingElement(&element).ok()?;
            if element.CurrentControlType().ok()? != UIA_ButtonControlTypeId {
                continue;
            }
            let name = element.CurrentName().ok()?.to_string();
            if !matches_label(&name, on) && !matches_label(&name, off) {
                return None;
            }
            if element.CurrentIsEnabled().ok()?.as_bool()
                && !element.CurrentIsOffscreen().ok()?.as_bool()
            {
                return Some(element);
            }
            return None;
        }
        None
    }

    unsafe fn inspect(
        &self,
        hwnd: HWND,
        action: Option<&(String, Action)>,
    ) -> Result<Option<Call>> {
        let root = self.uia.ElementFromHandle(hwnd).map_err(|error| {
            trace(&format!("UIA root failed: {:?}", error.code()));
            error
        })?;
        let account = root.FindFirst(TreeScope_Descendants, &self.account).ok();
        let connected = root
            .FindFirst(TreeScope_Descendants, &self.connected)
            .ok()
            .or_else(|| {
                account
                    .as_ref()
                    .and_then(|panel| self.find_button(panel, LEAVE))
            });
        let Some(connected) = connected else {
            trace(if account.is_some() {
                "voice marker missing, account found"
            } else {
                "voice and account markers missing"
            });
            return Ok(None);
        };
        let Some((toolbar, call_link, channel, location)) = self.voice_toolbar(&connected) else {
            trace("voice marker found, call toolbar link missing");
            let location = format!("discord-window:{:x}", hwnd.0 as usize);
            if let Some((expected, command)) = action {
                if expected != &location || !matches!(command, Action::Open) {
                    return Ok(None);
                }
                show_call_window(hwnd);
            }
            return Ok(Some(Call::indicator("Голосовой звонок".into(), location)));
        };
        let mut buttons = self.call_buttons(&root, &toolbar, account.as_ref());
        if IsIconic(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            buttons.mic = None;
            buttons.headphones = None;
            buttons.share = None;
            buttons.leave = None;
        }
        if let Some((expected, action)) = action {
            if expected != &location {
                return Ok(None);
            }
            if matches!(action, Action::Open)
                || (matches!(action, Action::Share)
                    && !buttons.streaming
                    && buttons.share.is_none())
            {
                show_call_window(hwnd);
                if let Ok(link) =
                    call_link.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                {
                    let _ = link.Invoke();
                }
            } else if let Some(element) = buttons.target(*action) {
                if matches!(action, Action::Share) {
                    let _ = SetForegroundWindow(hwnd);
                }
                if let Ok(toggle) =
                    element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                {
                    toggle.Toggle()?;
                } else {
                    element
                        .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)?
                        .Invoke()?;
                }
                // A fresh read on the next sample picks up Discord's own state.
            } else {
                return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                    0x80004005u32 as i32,
                )));
            }
        }
        let (members, elapsed) = self.roster(&root, &channel).unwrap_or((None, None));
        Ok(Some(Call {
            channel,
            location,
            elapsed,
            members,
            muted: buttons
                .mic
                .as_ref()
                .and_then(|element| is_toggled(element, MUTE, UNMUTE)),
            deafened: buttons
                .headphones
                .as_ref()
                .and_then(|element| is_toggled(element, DEAFEN, UNDEAFEN)),
            streaming: buttons.streaming,
            can_share: buttons.share.is_some(),
            can_leave: buttons.leave.is_some(),
        }))
    }

    unsafe fn voice_toolbar(
        &self,
        connected: &IUIAutomationElement,
    ) -> Option<(IUIAutomationElement, IUIAutomationElement, String, String)> {
        let mut group = self.walker.GetParentElement(connected).ok()?;
        for _ in 0..5 {
            let links = group.FindAll(TreeScope_Descendants, &self.links).ok()?;
            for index in 0..links.Length().ok()?.min(10) {
                let link = links.GetElement(index).ok()?;
                let name = link.CurrentName().ok()?.to_string();
                if let Some((channel, server)) = name.rsplit_once(" / ") {
                    if !channel.is_empty() && !server.is_empty() {
                        return Some((group, link, channel.to_owned(), name));
                    }
                }
            }
            group = self.walker.GetParentElement(&group).ok()?;
        }
        None
    }

    unsafe fn call_buttons(
        &self,
        root: &IUIAutomationElement,
        toolbar: &IUIAutomationElement,
        account: Option<&IUIAutomationElement>,
    ) -> CallButtons {
        let mic =
            account.and_then(|panel| self.account_toggle(panel, INPUT_SETTINGS, MUTE, UNMUTE));
        let headphones =
            account.and_then(|panel| self.account_toggle(panel, OUTPUT_SETTINGS, DEAFEN, UNDEAFEN));
        let leave = self
            .find_button(toolbar, LEAVE)
            .or_else(|| account.and_then(|panel| self.find_button(panel, LEAVE)));
        let streaming = named(&self.uia, STREAMING)
            .and_then(|names| self.uia.CreateAndCondition(&self.buttons, &names))
            .and_then(|filter| root.FindFirst(TreeScope_Descendants, &filter))
            .is_ok();
        let share = if streaming {
            None
        } else {
            self.find_button(toolbar, SHARE)
                .or_else(|| self.find_button(root, SHARE))
        };
        CallButtons {
            mic,
            headphones,
            share,
            leave,
            streaming,
        }
    }

    unsafe fn roster(
        &self,
        root: &IUIAutomationElement,
        channel: &str,
    ) -> Option<(Option<Vec<Participant>>, Option<String>)> {
        let links = root
            .FindAllBuildCache(TreeScope_Descendants, &self.links, &self.link_names)
            .ok()?;
        let mut row = None;
        for index in 0..links.Length().ok()?.min(500) {
            let link = links.GetElement(index).ok()?;
            let label = link.CachedName().ok()?.to_string();
            let Some(details) = roster_label(channel, &label) else {
                continue;
            };
            if row.is_some() {
                return None;
            }
            row = Some((link, details.to_owned()));
        }
        let (link, details) = row?;
        let elapsed = ["продолжительность звонка:", "call duration:"]
            .iter()
            .find_map(|prefix| {
                details.split_once(prefix).map(|(_, rest)| {
                    rest.split(", Текущие")
                        .next()
                        .unwrap_or(rest)
                        .split(", Current")
                        .next()
                        .unwrap_or(rest)
                        .trim()
                        .to_owned()
                })
            });
        let panel = self.walker.GetParentElement(&link).ok()?;
        let buttons = panel.FindAll(TreeScope_Descendants, &self.buttons).ok()?;
        let mut members = Vec::new();
        for index in 0..buttons.Length().ok()?.min(100) {
            let button = buttons.GetElement(index).ok()?;
            let name = button.CurrentName().ok()?.to_string();
            if name.is_empty() || !details.split(", ").any(|part| part.trim() == name) {
                continue;
            }
            let member_row = self.walker.GetParentElement(&button).ok()?;
            let streaming = member_row
                .FindFirst(TreeScope_Descendants, &self.live)
                .is_ok();
            if !members.iter().any(|entry: &Participant| entry.name == name) {
                members.push(Participant { name, streaming });
            }
        }
        Some(((!members.is_empty()).then_some(members), elapsed))
    }
}

struct CallButtons {
    mic: Option<IUIAutomationElement>,
    headphones: Option<IUIAutomationElement>,
    share: Option<IUIAutomationElement>,
    leave: Option<IUIAutomationElement>,
    streaming: bool,
}

impl CallButtons {
    fn target(&self, action: Action) -> Option<&IUIAutomationElement> {
        match action {
            Action::Microphone => self.mic.as_ref(),
            Action::Headphones => self.headphones.as_ref(),
            Action::Share => self.share.as_ref(),
            Action::Leave => self.leave.as_ref(),
            Action::Open => None,
        }
    }
}

fn matches_label(name: &str, labels: &[&str]) -> bool {
    let name = name.trim();
    labels.iter().any(|label| {
        name == *label
            || name
                .strip_prefix(label)
                .is_some_and(|suffix| suffix.starts_with(" (") || suffix.starts_with('\n'))
    })
}

unsafe fn is_toggled(
    element: &IUIAutomationElement,
    normal: &[&str],
    inverse: &[&str],
) -> Option<bool> {
    let name = element.CurrentName().ok().map(|name| name.to_string());
    let state = element
        .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
        .ok()
        .and_then(|toggle| toggle.CurrentToggleState().ok());
    account_control_state(name.as_deref(), state, normal, inverse)
}

fn account_control_state(
    name: Option<&str>,
    state: Option<ToggleState>,
    normal: &[&str],
    inverse: &[&str],
) -> Option<bool> {
    // Discord can retain a label on a pressed button or replace it with the inverse action.
    let name = name.unwrap_or_default();
    if state == Some(ToggleState_On) || matches_label(name, inverse) {
        Some(true)
    } else if state == Some(ToggleState_Off) || matches_label(name, normal) {
        Some(false)
    } else {
        None
    }
}

unsafe fn named(uia: &IUIAutomation, labels: &[&str]) -> Result<IUIAutomationCondition> {
    let conditions = labels
        .iter()
        .map(|label| {
            uia.CreatePropertyCondition(UIA_NamePropertyId, &BSTR::from(*label).into())
                .map(Some)
        })
        .collect::<Result<Vec<_>>>()?;
    uia.CreateOrConditionFromNativeArray(&conditions)
}

fn roster_label<'a>(channel: &str, label: &'a str) -> Option<&'a str> {
    let suffix = label.strip_prefix(channel)?;
    [" (голосовой канал), ", " (voice channel), "]
        .into_iter()
        .find_map(|tag| suffix.strip_prefix(tag))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roster_matches_only_the_current_voice_channel() {
        assert_eq!(
            roster_label("Music", "Music (voice channel), Zoe"),
            Some("Zoe")
        );
        assert_eq!(roster_label("Music", "Music 2 (voice channel), Max"), None);
        assert_eq!(roster_label("Music", "Music (text channel), Zoe"), None);
    }

    #[test]
    fn account_icons_follow_pressed_state_or_the_inverse_action() {
        for (normal, inverse) in [(MUTE, UNMUTE), (DEAFEN, UNDEAFEN)] {
            assert_eq!(
                account_control_state(Some(normal[0]), Some(ToggleState_Off), normal, inverse),
                Some(false)
            );
            assert_eq!(
                account_control_state(Some(normal[0]), Some(ToggleState_On), normal, inverse),
                Some(true)
            );
            assert_eq!(
                account_control_state(Some(inverse[0]), None, normal, inverse),
                Some(true)
            );
            assert_eq!(
                account_control_state(Some(inverse[0]), Some(ToggleState_Off), normal, inverse),
                Some(true)
            );
            assert_eq!(
                account_control_state(Some("Stop Streaming"), None, normal, inverse),
                None
            );
        }

        use super::super::{App, Icon};
        let mut call = Call::indicator("Voice".into(), "channel".into());
        call.muted = account_control_state(Some("Заглушить"), Some(ToggleState_On), MUTE, UNMUTE);
        call.deafened = account_control_state(Some("Вкл. звук"), None, DEAFEN, UNDEAFEN);
        let controls = App::discord_local_controls(&call);
        assert!(matches!(controls[0].1, Icon::MicrophoneMuted));
        assert!(matches!(controls[1].1, Icon::HeadphonesOff));
    }

    #[test]
    #[ignore = "requires a live call in the local Discord desktop client"]
    fn reads_current_discord_call_without_acting() {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            let reader = Reader::new().unwrap();
            let (_, call) = reader.active_call(None).expect("connected voice call");
            assert!(call.can_leave);
            assert!(
                call.muted.is_some(),
                "account microphone control unavailable"
            );
            assert!(
                call.deafened.is_some(),
                "account output control unavailable"
            );
            eprintln!(
                "call detected; roster={}, elapsed={}, muted={:?}, deafened={:?}, stream picker={}, self streaming={}",
                call.members.as_ref().map_or(0, Vec::len),
                call.elapsed.is_some(),
                call.muted,
                call.deafened,
                call.can_share, call.streaming
            );
            drop(reader);
            CoUninitialize();
        }
    }
}
