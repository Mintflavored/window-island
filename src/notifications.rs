use std::{
    collections::HashSet,
    future::IntoFuture,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};
use windows::UI::Notifications::{
    KnownNotificationBindings,
    Management::{UserNotificationListener, UserNotificationListenerAccessStatus},
    NotificationKinds,
};

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentPackageFullName(length: *mut u32, name: *mut u16) -> i32;
}
fn has_package_identity() -> bool {
    let mut length = 0u32;
    unsafe { GetCurrentPackageFullName(&mut length, std::ptr::null_mut()) == 122 }
}

fn diagnostic(message: &str) {
    use std::io::Write;
    let Some(base) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let directory = std::path::PathBuf::from(base)
        .join("WindowIsland")
        .join("logs");
    if std::fs::create_dir_all(&directory).is_err() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("notifications.log"))
    {
        let _ = writeln!(file, "pid={} {}", std::process::id(), message);
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Item {
    pub id: u32,
    pub created_at: i64,
    pub app_id: String,
    pub title: String,
    pub body: String,
}
pub enum Event {
    Item(Item),
    Snapshot(Vec<Item>),
    ClearFinished(bool),
    Access(bool),
    Error(String),
    CodexObserved(Option<crate::codex_reply::Question>),
    CodexApprovalObserved(bool),
    CodexWorkingObserved(bool),
    ClaudeHook(crate::claude_hook::Request),
    CodexQuestion {
        id: u32,
        result: Result<crate::codex_reply::Question, &'static str>,
    },
    CodexAnswer {
        id: u32,
        result: Result<(), &'static str>,
    },
}

pub fn is_codex_app(app_id: &str) -> bool {
    app_id.eq_ignore_ascii_case("OpenAI.Codex_2p2nqsd0c76g0!App")
}
pub fn is_claude_app(app_id: &str) -> bool {
    app_id.eq_ignore_ascii_case("Claude_pzs8sxrjxfjjc!Claude")
}
pub enum Command {
    SetEnabled(bool),
    Remove(u32),
    ClearAll,
    Open {
        id: u32,
        app_id: String,
    },
    CodexRead {
        id: u32,
    },
    CodexSend {
        id: u32,
        question: crate::codex_reply::Question,
        answer: crate::codex_reply::Answer,
    },
}
#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: *mut std::ffi::c_void,
        verb: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
    ) -> isize;
}
pub fn open_application(app_id: &str) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::{
        System::Com::{CoCreateInstance, CLSCTX_LOCAL_SERVER},
        UI::Shell::{ApplicationActivationManager, IApplicationActivationManager, AO_NONE},
    };
    if app_id.trim().is_empty()
        || app_id
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | '/' | ':'))
    {
        return false;
    }
    let wide: Vec<u16> = app_id.encode_utf16().chain(Some(0)).collect();
    let activated = unsafe {
        let manager: windows::core::Result<IApplicationActivationManager> =
            CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER);
        manager
            .and_then(|manager| {
                manager.ActivateApplication(PCWSTR(wide.as_ptr()), PCWSTR::null(), AO_NONE)
            })
            .is_ok()
    };
    if activated {
        return true;
    }
    let path: Vec<u16> = format!("shell:AppsFolder\\{}", app_id)
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let verb: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        ) > 32
    }
}
// Must be called from the UI thread, after a deliberate click.
pub fn request_access(proxy: winit::event_loop::EventLoopProxy<()>, tx: Sender<Event>) -> bool {
    diagnostic("access requested");
    if !has_package_identity() {
        diagnostic("package identity missing");
        return false;
    }
    let listener = match UserNotificationListener::Current() {
        Ok(value) => value,
        Err(error) => {
            diagnostic(&format!(
                "listener creation failed HRESULT={:#x}",
                error.code().0
            ));
            return false;
        }
    };
    diagnostic(&format!(
        "access status before request: {:?}",
        listener.GetAccessStatus()
    ));
    let operation = match listener.RequestAccessAsync() {
        Ok(value) => value,
        Err(error) => {
            diagnostic(&format!("request failed HRESULT={:#x}", error.code().0));
            return false;
        }
    };
    thread::spawn(move || {
        let result = futures::executor::block_on(operation.into_future());
        diagnostic(&format!("access request result: {:?}", result));
        let allowed = result.ok() == Some(UserNotificationListenerAccessStatus::Allowed);
        let _ = tx.send(Event::Access(allowed));
        let _ = proxy.send_event(());
    });
    true
}

pub fn start(
    proxy: winit::event_loop::EventLoopProxy<()>,
) -> (Sender<Event>, Receiver<Event>, Sender<Command>) {
    let (tx, rx) = mpsc::channel();
    let (commands, inputs) = mpsc::channel::<Command>();
    let out = tx.clone();
    crate::codex_reply::watch(proxy.clone(), tx.clone());
    crate::claude_hook::start(proxy.clone(), tx.clone());
    thread::spawn(move || {
        let identity = has_package_identity();
        if !identity {
            diagnostic("monitor: no package identity");
            let _ = out.send(Event::Access(false));
            let _ = proxy.send_event(());
        } else {
            diagnostic("monitor started with package identity");
        }
        let Ok(_com) = wmi::COMLibrary::without_security() else {
            return;
        };
        let mut monitor_enabled = crate::quick_access::notifications_enabled();
        let mut previous: Option<HashSet<u32>> = None;
        let mut codex_ids: HashSet<u32> = HashSet::new();
        let mut reported_error = false;
        let mut last_snapshot: Option<Vec<Item>> = None;
        let mut last_access: Option<bool> = None;
        loop {
            let command = match inputs.recv_timeout(Duration::from_secs(2)) {
                Ok(command) => Some(command),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            // Assistant requests do not depend on Windows notification access.
            let command = match command {
                Some(Command::SetEnabled(enabled)) => {
                    monitor_enabled = enabled;
                    previous = None;
                    codex_ids.clear();
                    last_snapshot = None;
                    if !enabled {
                        let _ = out.send(Event::Snapshot(Vec::new()));
                        let _ = proxy.send_event(());
                    }
                    continue;
                }
                Some(Command::CodexRead { id: 0 }) => {
                    let sender = out.clone();
                    let wake = proxy.clone();
                    thread::spawn(move || {
                        let result = crate::codex_reply::read();
                        let _ = sender.send(Event::CodexQuestion { id: 0, result });
                        let _ = wake.send_event(());
                    });
                    continue;
                }
                Some(Command::CodexSend {
                    id: 0,
                    question,
                    answer,
                }) => {
                    let sender = out.clone();
                    let wake = proxy.clone();
                    thread::spawn(move || {
                        let result = crate::codex_reply::answer(&question, &answer);
                        let _ = sender.send(Event::CodexAnswer { id: 0, result });
                        let _ = wake.send_event(());
                    });
                    continue;
                }
                Some(Command::ClearAll) => {
                    let cleared = identity && monitor_enabled
                        && UserNotificationListener::Current()
                            .and_then(|listener| listener.ClearNotifications())
                            .is_ok();
                    let _ = out.send(Event::ClearFinished(cleared));
                    let _ = proxy.send_event(());
                    None
                }
                other => other,
            };
            if !identity || !monitor_enabled {
                continue;
            }
            let listener = match UserNotificationListener::Current() {
                Ok(value) => value,
                Err(error) => {
                    if !reported_error {
                        diagnostic(&format!("monitor listener HRESULT={:#x}", error.code().0));
                        reported_error = true;
                    }
                    continue;
                }
            };
            let allowed = listener.GetAccessStatus().ok()
                == Some(UserNotificationListenerAccessStatus::Allowed);
            if last_access != Some(allowed) {
                last_access = Some(allowed);
                let _ = out.send(Event::Access(allowed));
                let _ = proxy.send_event(());
            }
            if !allowed {
                previous = None;
                codex_ids.clear();
                last_snapshot = None;
                continue;
            }
            if let Some(command) = command {
                let result = match command {
                    Command::CodexRead { id } if id == 0 || codex_ids.contains(&id) => {
                        let sender = out.clone();
                        let wake = proxy.clone();
                        thread::spawn(move || {
                            let result = crate::codex_reply::read();
                            let _ = sender.send(Event::CodexQuestion { id, result });
                            let _ = wake.send_event(());
                        });
                        true
                    }
                    Command::CodexSend {
                        id,
                        question,
                        answer,
                    } if id == 0 || codex_ids.contains(&id) => {
                        let sender = out.clone();
                        let wake = proxy.clone();
                        thread::spawn(move || {
                            let result = crate::codex_reply::answer(&question, &answer);
                            let _ = sender.send(Event::CodexAnswer { id, result });
                            let _ = wake.send_event(());
                        });
                        true
                    }
                    Command::CodexRead { id } => {
                        let _ = out.send(Event::CodexQuestion {
                            id,
                            result: Err("Уведомление уже недоступно"),
                        });
                        let _ = proxy.send_event(());
                        true
                    }
                    Command::CodexSend { id, .. } => {
                        let _ = out.send(Event::CodexAnswer {
                            id,
                            result: Err("Уведомление уже недоступно"),
                        });
                        let _ = proxy.send_event(());
                        true
                    }
                    Command::Remove(id)
                        if previous.as_ref().is_some_and(|ids| ids.contains(&id)) =>
                    {
                        listener.RemoveNotification(id).is_ok()
                    }
                    Command::Open { id, app_id }
                        if previous.as_ref().is_some_and(|ids| ids.contains(&id)) =>
                    {
                        if open_application(&app_id) {
                            listener.RemoveNotification(id).is_ok()
                        } else {
                            false
                        }
                    }
                    _ => false,
                };
                if !result {
                    let _ = out.send(Event::Error("Не удалось выполнить действие".into()));
                    let _ = proxy.send_event(());
                }
            }
            let operation = match listener.GetNotificationsAsync(NotificationKinds::Toast) {
                Ok(value) => value,
                Err(error) => {
                    if !reported_error {
                        diagnostic(&format!("monitor query HRESULT={:#x}", error.code().0));
                        reported_error = true;
                    }
                    continue;
                }
            };
            let items = match futures::executor::block_on(operation.into_future()) {
                Ok(value) => value,
                Err(error) => {
                    if !reported_error {
                        diagnostic(&format!("monitor result HRESULT={:#x}", error.code().0));
                        reported_error = true;
                    }
                    continue;
                }
            };
            if previous.is_none() {
                diagnostic("monitor initialized");
            }
            reported_error = false;
            let mut current = HashSet::new();
            let mut current_codex = HashSet::new();
            let mut snapshot = Vec::new();
            for item in items {
                let Ok(id) = item.Id() else {
                    continue;
                };
                current.insert(id);
                let is_new = previous.as_ref().is_some_and(|ids| !ids.contains(&id));
                let app_id = item
                    .AppInfo()
                    .ok()
                    .and_then(|app| app.AppUserModelId().ok())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                if is_codex_app(&app_id) {
                    current_codex.insert(id);
                }
                let timestamp = item
                    .CreationTime()
                    .ok()
                    .map(|t| t.UniversalTime)
                    .unwrap_or(0);
                let Some(binding) = item
                    .Notification()
                    .ok()
                    .and_then(|n| n.Visual().ok())
                    .and_then(|v| {
                        KnownNotificationBindings::ToastGeneric()
                            .ok()
                            .and_then(|key| v.GetBinding(&key).ok())
                    })
                else {
                    continue;
                };
                let Ok(texts) = binding.GetTextElements() else {
                    continue;
                };
                let texts: Vec<String> = texts
                    .into_iter()
                    .filter_map(|v| v.Text().ok().map(|s| s.to_string()))
                    .filter(|s| !s.trim().is_empty())
                    .collect();
                if texts.is_empty() {
                    continue;
                }
                let item = Item {
                    id,
                    created_at: timestamp,
                    app_id,
                    title: texts[0].clone(),
                    body: texts.get(1).cloned().unwrap_or_default(),
                };
                if is_new {
                    diagnostic("new notification accepted");
                    if out.send(Event::Item(item.clone())).is_err() {
                        return;
                    }
                    let _ = proxy.send_event(());
                }
                snapshot.push((timestamp, id, item));
            }
            snapshot.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            let snapshot: Vec<Item> = snapshot
                .into_iter()
                .take(100)
                .map(|(_, _, item)| item)
                .collect();
            if last_snapshot.as_ref() != Some(&snapshot) {
                diagnostic(&format!(
                    "notification list updated count={}",
                    snapshot.len()
                ));
                last_snapshot = Some(snapshot.clone());
                if out.send(Event::Snapshot(snapshot)).is_err() {
                    return;
                }
                let _ = proxy.send_event(());
            }
            codex_ids = current_codex;
            previous = Some(current);
        }
    });
    (tx, rx, commands)
}
