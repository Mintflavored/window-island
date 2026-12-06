use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io,
    net::{TcpStream, ToSocketAddrs},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use tungstenite::{stream::MaybeTlsStream, Message, WebSocket};
use winit::event_loop::EventLoopProxy;
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

const HOST: &str = "gateway.discord.gg";
const API: &str = "https://discord.com/api/v10";

fn snowflake(value: &str) -> bool {
    !value.is_empty() && value.len() <= 20 && value.bytes().all(|byte| byte.is_ascii_digit())
}

struct Config {
    guild: String,
    channel: String,
    token: String,
}

impl Config {
    fn load() -> Option<Self> {
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\WindowIsland")
            .ok()?;
        let location: String = key.get_value("DiscordVoiceChannel").ok()?;
        let (guild, channel) = location.split_once('/')?;
        if !snowflake(guild) || !snowflake(channel) {
            return None;
        }
        let encrypted = key.get_raw_value("DiscordBotToken").ok()?.bytes;
        let token =
            String::from_utf8(crate::spotify::protect_data(&encrypted, false).ok()?).ok()?;
        if token.is_empty()
            || token.len() > 256
            || !token
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return None;
        }
        Some(Self {
            guild: guild.into(),
            channel: channel.into(),
            token,
        })
    }
}

pub fn configured() -> bool {
    Config::load().is_some()
}

pub fn channel_url() -> String {
    Config::load().map_or_else(
        || "https://discord.com/channels/@me".into(),
        |config| {
            format!(
                "https://discord.com/channels/{}/{}",
                config.guild, config.channel
            )
        },
    )
}

#[derive(Clone, Debug)]
pub struct Member {
    pub id: String,
    pub name: String,
    pub muted: bool,
    pub streaming: bool,
}

#[derive(Clone)]
pub struct Snapshot {
    pub channel: String,
    pub members: Vec<Member>,
    pub ready: bool,
    pub status: &'static str,
}

impl Snapshot {
    fn connecting() -> Self {
        Self {
            channel: String::new(),
            members: Vec::new(),
            ready: false,
            status: "Подключение к Discord…",
        }
    }
}

#[derive(Clone, Copy)]
pub enum Action {
    Mute(bool),
    Disconnect,
}

struct Command(String, Action);

pub struct Service {
    requests: mpsc::Sender<Command>,
    shared: Arc<Mutex<Snapshot>>,
}

impl Service {
    pub fn start(proxy: EventLoopProxy<()>) -> Option<Self> {
        let config = Config::load()?;
        let (requests, incoming) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Snapshot::connecting()));
        let target = Arc::clone(&shared);
        thread::spawn(move || {
            let publish = |snapshot| {
                if let Ok(mut current) = target.lock() {
                    *current = snapshot;
                }
                let _ = proxy.send_event(());
            };
            let http = ureq::AgentBuilder::new()
                .redirects(0)
                .timeout(Duration::from_secs(8))
                .build();
            let mut retry = Duration::from_secs(15);
            loop {
                let started = Instant::now();
                match gateway(&config, &http, &incoming, &publish) {
                    Ok(()) => return,
                    Err(error) => {
                        let mut snapshot = Snapshot::connecting();
                        snapshot.status = error;
                        publish(snapshot);
                        if error == "Токен бота отклонён" {
                            return;
                        }
                    }
                }
                if started.elapsed() > Duration::from_secs(120) {
                    retry = Duration::from_secs(15);
                }
                let until = Instant::now() + retry;
                retry = (retry * 2).min(Duration::from_secs(300));
                loop {
                    match incoming.recv_timeout(until.saturating_duration_since(Instant::now())) {
                        Ok(_) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        Err(mpsc::RecvTimeoutError::Timeout) => break,
                    }
                }
            }
        });
        Some(Self { requests, shared })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared
            .lock()
            .map_or_else(|_| Snapshot::connecting(), |value| value.clone())
    }

    pub fn act(&self, id: &str, action: Action) -> bool {
        self.requests.send(Command(id.into(), action)).is_ok()
    }
}

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;
const OFFLINE: &str = "Связь с Discord потеряна";

fn send(socket: &mut Socket, packet: Value) -> Result<(), &'static str> {
    socket
        .send(Message::Text(packet.to_string().into()))
        .map_err(|_| OFFLINE)
}

fn gateway(
    config: &Config,
    http: &ureq::Agent,
    incoming: &mpsc::Receiver<Command>,
    publish: &impl Fn(Snapshot),
) -> Result<(), &'static str> {
    let addresses = (HOST, 443).to_socket_addrs().map_err(|_| OFFLINE)?;
    let tcp = addresses
        .take(4)
        .find_map(|address| TcpStream::connect_timeout(&address, Duration::from_secs(3)).ok())
        .ok_or(OFFLINE)?;
    tcp.set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|_| OFFLINE)?;
    tcp.set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|_| OFFLINE)?;
    let (mut socket, _) = tungstenite::client_tls(format!("wss://{HOST}/?v=10&encoding=json"), tcp)
        .map_err(|_| OFFLINE)?;
    if let MaybeTlsStream::NativeTls(stream) = socket.get_mut() {
        stream
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(350)))
            .map_err(|_| OFFLINE)?;
    }
    let mut roster = Roster::default();
    let mut sequence = Value::Null;
    let mut heartbeat = None;
    let mut acknowledged = true;
    let handshake_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match incoming.try_recv() {
            Ok(Command(id, action)) => {
                if roster.channel.is_some() && roster.members.contains_key(&id) {
                    let status = moderate(config, http, &id, action);
                    publish(roster.snapshot(status));
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if heartbeat.is_none() && Instant::now() >= handshake_deadline {
            return Err(OFFLINE);
        }
        if let Some((deadline, interval)) = heartbeat {
            if Instant::now() >= deadline {
                if !acknowledged {
                    return Err(OFFLINE);
                }
                send(&mut socket, json!({"op":1,"d":sequence}))?;
                acknowledged = false;
                heartbeat = Some((Instant::now() + interval, interval));
            }
        }
        let packet = match socket.read() {
            Ok(Message::Text(body)) => {
                serde_json::from_str::<Value>(body.as_str()).map_err(|_| OFFLINE)?
            }
            Ok(Message::Close(frame))
                if frame
                    .as_ref()
                    .is_some_and(|frame| u16::from(frame.code) == 4004) =>
            {
                return Err("Токен бота отклонён")
            }
            Ok(Message::Close(_)) => return Err(OFFLINE),
            Ok(Message::Ping(_)) => {
                socket.flush().map_err(|_| OFFLINE)?;
                continue;
            }
            Ok(_) => continue,
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                continue
            }
            Err(_) => return Err(OFFLINE),
        };
        match packet["op"].as_u64() {
            Some(10) => {
                let ms = packet["d"]["heartbeat_interval"]
                    .as_u64()
                    .filter(|ms| *ms > 0 && *ms <= 120_000)
                    .ok_or(OFFLINE)?;
                let interval = Duration::from_millis(ms);
                let mut entropy = [0u8; 2];
                let _ = getrandom::fill(&mut entropy);
                let jitter = u16::from_le_bytes(entropy) as u64;
                heartbeat = Some((
                    Instant::now() + Duration::from_millis(ms * jitter / 65_536),
                    interval,
                ));
                send(
                    &mut socket,
                    json!({
                        "op": 2, "d": {
                            "token": config.token, "intents": 129,
                            "properties": {"os":"windows","browser":"Window Island","device":"Window Island"}
                        }
                    }),
                )?;
            }
            Some(0) => {
                sequence = packet["s"].clone();
                if let Some(event) = packet["t"].as_str() {
                    if roster.update(config, event, &packet["d"]) {
                        publish(roster.snapshot(""));
                    }
                }
            }
            Some(1) => send(&mut socket, json!({"op":1,"d":sequence}))?,
            Some(11) => acknowledged = true,
            Some(7 | 9) => return Err(OFFLINE),
            _ => {}
        }
    }
}

#[derive(Default)]
struct Roster {
    channel: Option<String>,
    members: BTreeMap<String, Member>,
    unavailable: Option<&'static str>,
}

impl Roster {
    fn apply_voice(&mut self, channel: &str, state: &Value, fallback: Option<&Value>) {
        let Some(id) = state["user_id"].as_str().filter(|id| snowflake(id)) else {
            return;
        };
        if state["channel_id"].as_str() != Some(channel) {
            self.members.remove(id);
            return;
        }
        let member = state
            .get("member")
            .filter(|value| value.is_object())
            .or(fallback);
        let name = member
            .and_then(|m| {
                m["nick"]
                    .as_str()
                    .or(m["user"]["global_name"].as_str())
                    .or(m["user"]["username"].as_str())
            })
            .map(str::to_owned)
            .or_else(|| self.members.get(id).map(|previous| previous.name.clone()))
            .unwrap_or_else(|| id.into());
        self.members.insert(
            id.into(),
            Member {
                id: id.into(),
                name,
                muted: state["mute"].as_bool().unwrap_or(false),
                streaming: state["self_stream"].as_bool().unwrap_or(false),
            },
        );
    }

    fn update(&mut self, config: &Config, event: &str, data: &Value) -> bool {
        let guild = config.guild.as_str();
        let channel = config.channel.as_str();
        match event {
            "READY" => {
                if data["guilds"].as_array().is_some_and(|guilds| {
                    !guilds
                        .iter()
                        .any(|entry| entry["id"].as_str() == Some(guild))
                }) {
                    self.unavailable = Some("Добавь бота на сервер");
                    return true;
                }
            }
            "GUILD_CREATE" if data["id"].as_str() == Some(guild) => {
                self.channel = data["channels"]
                    .as_array()
                    .and_then(|channels| {
                        channels.iter().find(|entry| {
                            entry["id"].as_str() == Some(channel)
                                && matches!(entry["type"].as_u64(), Some(2 | 13))
                        })
                    })
                    .and_then(|entry| entry["name"].as_str())
                    .map(str::to_owned);
                self.unavailable = self
                    .channel
                    .is_none()
                    .then_some("Голосовой канал недоступен");
                self.members.clear();
                if let Some(states) = data["voice_states"]
                    .as_array()
                    .filter(|_| self.channel.is_some())
                {
                    let members: BTreeMap<_, _> = data["members"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|member| Some((member["user"]["id"].as_str()?, member)))
                        .collect();
                    for state in states {
                        self.apply_voice(
                            channel,
                            state,
                            state["user_id"]
                                .as_str()
                                .and_then(|id| members.get(id).copied()),
                        );
                    }
                }
                return true;
            }
            "VOICE_STATE_UPDATE"
                if data["guild_id"].as_str() == Some(guild) && self.channel.is_some() =>
            {
                self.apply_voice(channel, data, None);
                return true;
            }
            "CHANNEL_UPDATE"
                if data["guild_id"].as_str() == Some(guild)
                    && data["id"].as_str() == Some(channel) =>
            {
                self.channel = data["name"].as_str().map(str::to_owned);
                self.unavailable = self
                    .channel
                    .is_none()
                    .then_some("Голосовой канал недоступен");
                return true;
            }
            "CHANNEL_DELETE" | "GUILD_DELETE"
                if (event == "GUILD_DELETE" && data["id"].as_str() == Some(guild))
                    || (event == "CHANNEL_DELETE" && data["id"].as_str() == Some(channel)) =>
            {
                *self = Self {
                    unavailable: Some("Голосовой канал недоступен"),
                    ..Self::default()
                };
                return true;
            }
            _ => {}
        }
        false
    }

    fn snapshot(&self, status: &'static str) -> Snapshot {
        let mut members: Vec<_> = self.members.values().cloned().collect();
        members.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.id.cmp(&b.id))
        });
        Snapshot {
            channel: self.channel.clone().unwrap_or_default(),
            ready: self.channel.is_some(),
            members,
            status: if status.is_empty() {
                self.unavailable.unwrap_or("")
            } else {
                status
            },
        }
    }
}

fn moderate(config: &Config, http: &ureq::Agent, id: &str, action: Action) -> &'static str {
    let auth = format!("Bot {}", config.token);
    let voice = format!("{API}/guilds/{}/voice-states/{id}", config.guild);
    let state = match http.get(&voice).set("Authorization", &auth).call() {
        Ok(response) => response.into_json::<Value>().ok(),
        Err(ureq::Error::Status(404, _)) => None,
        Err(error) => return moderation_error(error),
    };
    if state
        .as_ref()
        .and_then(|value| value["channel_id"].as_str())
        != Some(&config.channel)
    {
        return "Участник уже покинул канал";
    }
    let body = match action {
        Action::Mute(mute) => json!({"mute": mute}),
        Action::Disconnect => json!({"channel_id": null}),
    };
    match http
        .request(
            "PATCH",
            &format!("{API}/guilds/{}/members/{id}", config.guild),
        )
        .set("Authorization", &auth)
        .set("X-Audit-Log-Reason", "Window%20Island%20voice%20moderation")
        .send_json(body)
    {
        Ok(_) => "",
        Err(error) => moderation_error(error),
    }
}

fn moderation_error(error: ureq::Error) -> &'static str {
    match error {
        ureq::Error::Status(401, _) => "Токен бота отклонён",
        ureq::Error::Status(403, _) => "У бота нет прав на это действие",
        ureq::Error::Status(429, _) => "Discord просит подождать",
        _ => "Discord не выполнил действие",
    }
}

pub fn is_desktop_client(executable: &str) -> bool {
    executable.rsplit(['\\', '/']).next().is_some_and(|name| {
        ["Discord.exe", "DiscordPTB.exe", "DiscordCanary.exe"]
            .iter()
            .any(|expected| name.eq_ignore_ascii_case(expected))
    })
}

// A click only opens Discord's native chooser. It never picks a source or
// clicks Go Live, and it never runs while the island is idle.
pub fn open(window: Option<usize>, stream: bool) -> Option<&'static str> {
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE},
    };
    if let Some(window) = window {
        let hwnd = HWND(window as *mut _);
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
        if stream && !open_stream_picker(hwnd) {
            return Some("Открой показ экрана в голосовом канале Discord");
        }
        return None;
    }
    let link = channel_url();
    let desktop = link.replacen("https://discord.com/", "discord://-/", 1);
    let ok = crate::shelf::open_file(std::path::Path::new(&desktop))
        || crate::spotify::open_browser(&link).is_ok();
    if !ok {
        Some("Не удалось открыть Discord")
    } else if stream {
        Some("Открой показ экрана в голосовом канале Discord")
    } else {
        None
    }
}

fn open_stream_picker(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::{
        core::BSTR,
        Win32::{
            System::Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
                COINIT_MULTITHREADED,
            },
            UI::Accessibility::*,
        },
    };
    unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            return false;
        }
        let invoke = || -> windows::core::Result<bool> {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let root = automation.ElementFromHandle(hwnd)?;
            let buttons = automation.CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &UIA_ButtonControlTypeId.0.into(),
            )?;
            for label in [
                "Share Your Screen",
                "Share your screen",
                "Share Screen",
                "Поделиться экраном",
                "Демонстрация экрана",
                "Показать экран",
            ] {
                let name = automation
                    .CreatePropertyCondition(UIA_NamePropertyId, &BSTR::from(label).into())?;
                let condition = automation.CreateAndCondition(&buttons, &name)?;
                let matches = root.FindAll(TreeScope_Descendants, &condition)?;
                if matches.Length()? != 1 {
                    continue;
                }
                let element = matches.GetElement(0)?;
                if element.CurrentIsOffscreen()?.as_bool() || !element.CurrentIsEnabled()?.as_bool()
                {
                    continue;
                }
                let pattern: IUIAutomationInvokePattern =
                    element.GetCurrentPatternAs(UIA_InvokePatternId)?;
                pattern.Invoke()?;
                return Ok(true);
            }
            Ok(false)
        };
        let result = invoke().unwrap_or(false);
        CoUninitialize();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roster_tracks_only_the_configured_channel() {
        let config = Config {
            guild: "1".into(),
            channel: "2".into(),
            token: String::new(),
        };
        let mut roster = Roster::default();
        assert!(roster.update(
            &config,
            "GUILD_CREATE",
            &json!({
                "id": "1", "channels": [{"id":"2","type":2,"name":"Voice"}],
                "voice_states": [{"user_id":"3","channel_id":"2"},{"user_id":"4","channel_id":"9"}],
                "members": [{"nick":"Tester","user":{"id":"3","username":"fallback"}}]
            })
        ));
        assert_eq!(roster.snapshot("").members[0].name, "Tester");
        assert!(!roster.update(
            &config,
            "VOICE_STATE_UPDATE",
            &json!({"guild_id":"9","user_id":"3","channel_id":null})
        ));
        assert!(roster.update(
            &config,
            "VOICE_STATE_UPDATE",
            &json!({"guild_id":"1","user_id":"3","channel_id":"2","self_stream":true,"mute":true})
        ));
        let snapshot = roster.snapshot("");
        assert_eq!(snapshot.members.len(), 1);
        assert!(snapshot.members[0].streaming && snapshot.members[0].muted);
        assert_eq!(snapshot.members[0].name, "Tester");
        assert!(roster.update(
            &config,
            "VOICE_STATE_UPDATE",
            &json!({"guild_id":"1","user_id":"3","channel_id":"9"})
        ));
        assert!(roster.snapshot("").members.is_empty());
    }
}
