use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::Duration,
};
use windows::core::Interface;
use windows::Win32::{
    Foundation::CloseHandle,
    Media::Audio::{
        eCapture, eConsole, eRender, AudioSessionStateActive, AudioSessionStateExpired,
        Endpoints::IAudioEndpointVolume,
        IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
        ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    },
    System::{
        Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL},
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        },
        Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};
#[derive(Default, Clone, PartialEq, Eq)]
pub struct Status {
    pub volume: Option<(u8, bool)>,
    pub brightness: Option<u8>,
    pub sessions: Vec<Session>,
    pub applied_write: u64,
    pub app_volume: Option<(u64, Result<AppVolume, &'static str>)>,
    pub outputs: Option<Vec<crate::audio_devices::Device>>,
    pub inputs: Option<Vec<crate::audio_devices::Device>>,
    pub microphone_muted: Option<bool>,
    pub microphone_active: Option<bool>,
    pub camera_active: Option<bool>,
    pub device_error: Option<String>,
}
#[derive(Clone, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub pid: u32,
    pub name: String,
    pub volume: u8,
    pub muted: bool,
}
#[derive(Clone, PartialEq, Eq)]
pub struct AppVolume {
    pub name: String,
    pub path: Option<PathBuf>,
    pub level: u8,
    pub previous_level: u8,
    pub muted: bool,
}

pub enum Command {
    SetVolume(u8, u64),
    SetBrightness(u8, u64),
    SetSession(String, u8, u64),
    ToggleSession(String),
    AdjustWheelVolume { pid: Option<u32>, delta: i16, request: u64 },
    ToggleMute,
    ToggleMicrophone,
    SelectDevice(String),
    WatchMixer(bool),
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Brightness {
    current_brightness: u8,
}
#[derive(Deserialize)]
#[serde(rename = "WmiMonitorBrightnessMethods")]
struct BrightnessMethods {
    #[serde(rename = "__PATH")]
    path: String,
}
#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SetBrightness {
    timeout: u32,
    brightness: u8,
}
#[derive(Deserialize)]
struct MethodResult {
    #[serde(rename = "ReturnValue")]
    return_value: u32,
}
unsafe fn audio() -> windows::core::Result<IAudioEndpointVolume> {
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
    device.Activate(CLSCTX_ALL, None)
}
unsafe fn microphone() -> windows::core::Result<IAudioEndpointVolume> {
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator.GetDefaultAudioEndpoint(eCapture, eConsole)?;
    device.Activate(CLSCTX_ALL, None)
}
fn read_microphone_mute() -> Option<bool> {
    unsafe { microphone().ok()?.GetMute().ok().map(|v| v.as_bool()) }
}
fn refresh_devices(status: &mut Status) {
    status.outputs = crate::audio_devices::enumerate(crate::audio_devices::Flow::Output);
    status.inputs = crate::audio_devices::enumerate(crate::audio_devices::Flow::Input);
    status.microphone_muted = read_microphone_mute();
}
fn refresh_privacy(status: &mut Status) {
    status.microphone_active = crate::audio_devices::capability_active("microphone");
    status.camera_active = crate::audio_devices::capability_active("webcam");
}
fn read_volume() -> Option<(u8, bool)> {
    unsafe {
        let e = audio().ok()?;
        Some((
            (e.GetMasterVolumeLevelScalar().ok()?.clamp(0.0, 1.0) * 100.0).round() as u8,
            e.GetMute().ok()?.as_bool(),
        ))
    }
}
unsafe fn sessions() -> windows::core::Result<Vec<(Session, ISimpleAudioVolume)>> {
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
    device_sessions(&device, false)
}

unsafe fn device_sessions(
    device: &IMMDevice,
    active_only: bool,
) -> windows::core::Result<Vec<(Session, ISimpleAudioVolume)>> {
    let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
    let list = manager.GetSessionEnumerator()?;
    let mut result = Vec::new();
    for i in 0..list.GetCount()? {
        let Ok(control) = list.GetSession(i) else {
            continue;
        };
        let state = control.GetState().ok();
        if state == Some(AudioSessionStateExpired) || (active_only && state != Some(AudioSessionStateActive)) {
            continue;
        }
        let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
            continue;
        };
        let Ok(raw) = control2.GetSessionInstanceIdentifier() else {
            continue;
        };
        let id = raw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(raw.0 as *const _));
        if id.is_empty() {
            continue;
        }
        let Ok(volume) = control.cast::<ISimpleAudioVolume>() else {
            continue;
        };
        let Ok(level) = volume.GetMasterVolume() else {
            continue;
        };
        let muted = volume.GetMute().map(|m| m.as_bool()).unwrap_or(false);
        let pid = control2.GetProcessId().unwrap_or(0);
        let name = if active_only {
            // Wheel adjustment resolves the foreground process once after the scan.
            String::new()
        } else if pid == 0 {
            "Системные звуки".to_owned()
        } else {
            process_name(pid).unwrap_or_else(|| format!("Приложение {}", pid))
        };
        result.push((
            Session {
                id,
                pid,
                name,
                volume: (level.clamp(0.0, 1.0) * 100.0).round() as u8,
                muted,
            },
            volume,
        ));
    }
    if !active_only {
        result.sort_by_cached_key(|(session, _)| (session.name.to_lowercase(), session.id.clone()));
    }
    Ok(result)
}
unsafe fn process_name(pid: u32) -> Option<String> {
    let path = process_path(pid)?;
    Some(path.file_stem()?.to_string_lossy().into_owned())
}

unsafe fn process_path(pid: u32) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = [0u16; 1024];
    let mut size = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(
        handle,
        PROCESS_NAME_WIN32,
        windows::core::PWSTR(buf.as_mut_ptr()),
        &mut size,
    )
    .is_ok();
    let _ = CloseHandle(handle);
    if !ok {
        return None;
    }
    Some(std::ffi::OsString::from_wide(&buf[..size as usize]).into())
}

fn belongs_to_application(mut pid: u32, root: u32, parents: &HashMap<u32, u32>) -> bool {
    for _ in 0..64 {
        if pid == 0 {
            break;
        }
        if pid == root {
            return true;
        }
        pid = parents.get(&pid).copied().unwrap_or(0);
    }
    false
}

unsafe fn process_parents() -> HashMap<u32, u32> {
    let mut parents = HashMap::new();
    let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
        return parents;
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if Process32FirstW(snapshot, &mut entry).is_ok() {
        loop {
            parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            if Process32NextW(snapshot, &mut entry).is_err() {
                break;
            }
        }
    }
    let _ = CloseHandle(snapshot);
    parents
}

fn volume_after_scroll(current: u8, delta: i16) -> u8 {
    (i32::from(current) + i32::from(delta)).clamp(0, 100) as u8
}

unsafe fn adjust_application(pid: u32, delta: i16) -> Result<Option<AppVolume>, &'static str> {
    let unavailable = "Не удалось изменить громкость";
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|_| unavailable)?;
    let devices = enumerator
        .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
        .map_err(|_| unavailable)?;
    let parents = process_parents();
    let mut highest = None;
    let mut previous_level = 0;
    let mut all_muted = true;
    let mut found = false;
    for index in 0..devices.GetCount().map_err(|_| unavailable)? {
        let Ok(device) = devices.Item(index) else {
            continue;
        };
        let Ok(sessions) = device_sessions(&device, true) else {
            continue;
        };
        for (session, volume) in sessions {
            if !belongs_to_application(session.pid, pid, &parents) {
                continue;
            }
            found = true;
            let level = volume_after_scroll(session.volume, delta);
            if level == session.volume
                || volume
                    .SetMasterVolume(f32::from(level) / 100.0, std::ptr::null())
                    .is_ok()
            {
                highest = Some(highest.map_or(level, |old: u8| old.max(level)));
                previous_level = previous_level.max(session.volume);
                all_muted &= session.muted;
            }
        }
    }
    let Some(level) = highest else {
        return if found { Err(unavailable) } else { Ok(None) };
    };
    let path = process_path(pid);
    let name = path.as_deref().and_then(|path| path.file_stem())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Приложение".into());
    Ok(Some(AppVolume {
        name,
        path,
        level,
        previous_level,
        muted: all_muted,
    }))
}

unsafe fn adjust_wheel_volume(pid: Option<u32>, delta: i16) -> Result<AppVolume, &'static str> {
    if let Some(pid) = pid {
        if let Some(volume) = adjust_application(pid, delta)? {
            return Ok(volume);
        }
    }

    let unavailable = "Громкость недоступна";
    let endpoint = audio().map_err(|_| unavailable)?;
    let previous = endpoint.GetMasterVolumeLevelScalar().map_err(|_| unavailable)?;
    let previous_level = (previous.clamp(0.0, 1.0) * 100.0).round() as u8;
    let desired = volume_after_scroll(previous_level, delta);
    if desired != previous_level {
        endpoint.SetMasterVolumeLevelScalar(f32::from(desired) / 100.0, std::ptr::null())
            .map_err(|_| "Не удалось изменить громкость")?;
    }
    let level = (endpoint.GetMasterVolumeLevelScalar().map_err(|_| unavailable)?
        .clamp(0.0, 1.0) * 100.0).round() as u8;
    Ok(AppVolume {
        name: "Громкость системы".into(),
        path: None,
        level,
        previous_level,
        muted: endpoint.GetMute().map_err(|_| unavailable)?.as_bool(),
    })
}
fn read_sessions() -> Vec<Session> {
    unsafe {
        sessions()
            .unwrap_or_default()
            .into_iter()
            .map(|x| x.0)
            .collect()
    }
}
fn read_brightness(c: Option<&wmi::WMIConnection>) -> Option<u8> {
    c?.raw_query::<Brightness>(
        "SELECT CurrentBrightness FROM WmiMonitorBrightness WHERE Active = TRUE",
    )
    .ok()?
    .first()
    .map(|b| b.current_brightness.min(100))
}
fn set_brightness(c: &wmi::WMIConnection, value: u8) -> bool {
    let Ok(monitors) = c.raw_query::<BrightnessMethods>(
        "SELECT __PATH FROM WmiMonitorBrightnessMethods WHERE Active = TRUE",
    ) else {
        return false;
    };
    monitors.into_iter().any(|m| {
        c.exec_instance_method::<BrightnessMethods, MethodResult>(
            &m.path,
            "WmiSetBrightness",
            SetBrightness {
                timeout: 0,
                brightness: value,
            },
        )
        .map(|r| r.return_value == 0)
        .unwrap_or(false)
    })
}
fn publish_changed(
    status: &Status,
    previous: &mut Status,
    tx: &Sender<Status>,
    proxy: Option<&winit::event_loop::EventLoopProxy<()>>,
) -> bool {
    if status == previous {
        return true;
    }
    if tx.send(status.clone()).is_err() {
        return false;
    }
    *previous = status.clone();
    if let Some(proxy) = proxy {
        let _ = proxy.send_event(());
    }
    true
}
// Collapse only consecutive absolute writes to the same slider. Preserve
// the first unrelated command and never absorb relative wheel deltas.
fn next_command(rx: &Receiver<Command>, pending: &mut Option<Command>) -> Result<Command, RecvTimeoutError> {
    let mut command = match pending.take() {
        Some(command) => command,
        None => rx.recv_timeout(Duration::from_millis(400))?,
    };
    for _ in 0..64 {
        if !matches!(command, Command::SetVolume(..) | Command::SetBrightness(..) | Command::SetSession(..)) {
            break;
        }
        let Ok(next) = rx.try_recv() else { break };
        match (&command, &next) {
            (Command::SetVolume(..), Command::SetVolume(..))
            | (Command::SetBrightness(..), Command::SetBrightness(..)) => {}
            (Command::SetSession(a, ..), Command::SetSession(b, ..)) if a == b => {}
            _ => { *pending = Some(next); break; }
        }
        command = next;
    }
    Ok(command)
}

pub fn start(
    proxy: Option<winit::event_loop::EventLoopProxy<()>>,
) -> (Receiver<Status>, Sender<Command>) {
    let (tx, rx) = mpsc::channel();
    let (cmd_tx, cmd_rx) = mpsc::channel();
    thread::spawn(move || {
        let Ok(com) = wmi::COMLibrary::new() else {
            return;
        };
        let connection = wmi::WMIConnection::with_namespace_path("ROOT\\WMI", com).ok();
        let mut status = Status {
            volume: read_volume(),
            brightness: read_brightness(connection.as_ref()),
            sessions: read_sessions(),
            applied_write: 0,
            ..Status::default()
        };
        refresh_devices(&mut status);
        refresh_privacy(&mut status);
        let mut tick = 0u8;
        let mut last_device_refresh = std::time::Instant::now();
        let _ = tx.send(status.clone());
        let mut last_sent = status.clone();
        if let Some(proxy) = &proxy {
            let _ = proxy.send_event(());
        }
        let mut watch_mixer = false;
        let mut pending = None;
        loop {
            let command = next_command(&cmd_rx, &mut pending);
            let refresh_sessions = match &command {
                Ok(Command::SetSession(..) | Command::ToggleSession(..)) => true,
                Ok(Command::WatchMixer(visible)) => *visible,
                Ok(Command::SetVolume(..) | Command::SetBrightness(..)) => false,
                _ => watch_mixer,
            };
            match command {
                Ok(Command::SetVolume(level, id)) => unsafe {
                    status.applied_write = id;
                    if let Ok(e) = audio() {
                        let _ =
                            e.SetMasterVolumeLevelScalar(level as f32 / 100.0, std::ptr::null());
                    }
                },
                Ok(Command::SetBrightness(level, id)) => {
                    status.applied_write = id;
                    if let Some(c) = connection.as_ref() {
                        if set_brightness(c, level) {
                            status.brightness = Some(level);
                        }
                    }
                }
                Ok(Command::SetSession(id, level, write_id)) => unsafe {
                    status.applied_write = write_id;
                    if let Ok(list) = sessions() {
                        if let Some((_, v)) = list.into_iter().find(|(s, _)| s.id == id) {
                            let _ = v.SetMasterVolume(level as f32 / 100.0, std::ptr::null());
                        }
                    }
                },
                Ok(Command::AdjustWheelVolume {
                    pid,
                    delta,
                    request,
                }) => {
                    status.app_volume = Some((request, unsafe { adjust_wheel_volume(pid, delta) }));
                }
                Ok(Command::ToggleSession(id)) => unsafe {
                    if let Ok(list) = sessions() {
                        if let Some((s, v)) = list.into_iter().find(|(s, _)| s.id == id) {
                            let _ = v.SetMute(!s.muted, std::ptr::null());
                        }
                    }
                },
                Ok(Command::ToggleMute) => unsafe {
                    if let Ok(e) = audio() {
                        if let Ok(m) = e.GetMute() {
                            let _ = e.SetMute(!m.as_bool(), std::ptr::null());
                        }
                    }
                },
                Ok(Command::ToggleMicrophone) => unsafe {
                    status.device_error = match microphone().and_then(|endpoint| {
                        let muted = endpoint.GetMute()?.as_bool();
                        endpoint.SetMute(!muted, std::ptr::null())
                    }) {
                        Ok(()) => None,
                        Err(_) => Some("Не удалось изменить микрофон".into()),
                    };
                    status.microphone_muted = read_microphone_mute();
                },
                Ok(Command::SelectDevice(id)) => {
                    let known = status
                        .outputs
                        .as_ref()
                        .into_iter()
                        .flatten()
                        .chain(status.inputs.as_ref().into_iter().flatten())
                        .any(|device| device.id == id);
                    status.device_error = if known {
                        crate::audio_devices::set_default(&id).err()
                    } else {
                        Some("Устройство недоступно".into())
                    };
                    refresh_devices(&mut status);
                    if status.device_error.is_none()
                        && !status
                            .outputs
                            .as_ref()
                            .into_iter()
                            .flatten()
                            .chain(status.inputs.as_ref().into_iter().flatten())
                            .any(|d| d.id == id && d.selected)
                    {
                        status.device_error = Some("Не удалось подтвердить переключение".into());
                    }
                }
                Ok(Command::WatchMixer(visible)) => watch_mixer = visible,
                Err(RecvTimeoutError::Timeout) => {
                    tick = tick.wrapping_add(1);
                    if tick % 25 == 0 {
                        status.brightness = read_brightness(connection.as_ref());
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if last_device_refresh.elapsed() >= Duration::from_secs(2) {
                refresh_devices(&mut status);
                refresh_privacy(&mut status);
                last_device_refresh = std::time::Instant::now();
            }
            status.volume = read_volume();
            if refresh_sessions {
                status.sessions = read_sessions();
            }
            if !publish_changed(&status, &mut last_sent, &tx, proxy.as_ref()) {
                break;
            }
        }
    });
    (rx, cmd_tx)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slider_backlog_preserves_final_write_and_command_order() {
        use Command::*;
        let (tx, rx) = mpsc::channel();
        for cmd in [SetVolume(1,1), SetVolume(20,2), ToggleMute, SetBrightness(10,3),
            SetBrightness(40,4), SetSession("A".into(),10,5), SetSession("A".into(),30,6),
            SetSession("B".into(),50,7)] {
            tx.send(cmd).unwrap();
        }
        drop(tx);
        let mut pending = None;
        let mut read = || next_command(&rx, &mut pending);
        assert!(matches!(read(), Ok(SetVolume(20,2))));
        assert!(matches!(read(), Ok(ToggleMute)));
        assert!(matches!(read(), Ok(SetBrightness(40,4))));
        assert!(matches!(read(), Ok(SetSession(id,30,6)) if id == "A"));
        assert!(matches!(read(), Ok(SetSession(id,50,7)) if id == "B"));
        assert!(matches!(read(), Err(RecvTimeoutError::Disconnected)));
    }
    #[test]
    fn application_volume_matches_only_the_foreground_process_tree() {
        let parents = HashMap::from([(2, 1), (3, 2), (10, 9), (20, 21), (21, 20)]);
        assert!(belongs_to_application(1, 1, &parents));
        assert!(belongs_to_application(3, 1, &parents));
        assert!(!belongs_to_application(10, 1, &parents));
        assert!(!belongs_to_application(20, 1, &parents));
        assert!(!belongs_to_application(0, 1, &parents));
    }

    #[test]
    fn scroll_volume_stays_within_the_supported_range() {
        assert_eq!(volume_after_scroll(49, 5), 54);
        assert_eq!(volume_after_scroll(98, 5), 100);
        assert_eq!(volume_after_scroll(2, -5), 0);
    }

    #[test]
    fn wheel_command_without_app_audio_uses_the_system_endpoint() {
        let (rx, commands) = start(None);
        let initial = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        if initial.volume.is_none() {
            return;
        }
        // A zero-step command verifies the route without changing the user's volume.
        commands.send(Command::AdjustWheelVolume {
            pid: Some(std::process::id()), delta: 0, request: 1,
        }).unwrap();
        let reply = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let (id, result) = reply.app_volume.unwrap();
        let volume = result.ok().expect("system volume feedback");
        assert_eq!(id, 1);
        assert_eq!(volume.name, "Громкость системы");
        assert_eq!(volume.previous_level, volume.level);
    }

    #[test]
    fn unchanged_status_does_not_publish_but_write_confirmation_does() {
        let (tx, rx) = mpsc::channel();
        let mut previous = Status::default();
        let mut current = previous.clone();
        assert!(publish_changed(&current, &mut previous, &tx, None));
        assert!(rx.try_recv().is_err());
        current.applied_write = 1;
        assert!(publish_changed(&current, &mut previous, &tx, None));
        assert_eq!(rx.try_recv().unwrap().applied_write, 1);
        current.volume = Some((30, false));
        assert!(publish_changed(&current, &mut previous, &tx, None));
        assert_eq!(rx.try_recv().unwrap().volume, Some((30, false)));
        assert!(publish_changed(&current, &mut previous, &tx, None));
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn status_worker_responds() {
        let (rx, _commands) = start(None);
        let result = rx
            .recv_timeout(Duration::from_secs(15))
            .expect("status worker did not respond");
        if let Some((volume, _)) = result.volume {
            assert!(volume <= 100);
        }
        if let Some(brightness) = result.brightness {
            assert!(brightness <= 100);
        }
        assert!(result
            .sessions
            .iter()
            .all(|s| s.volume <= 100 && !s.id.is_empty()));
        println!(
            "audio available: {}, brightness available: {}",
            result.volume.is_some(),
            result.brightness.is_some()
        );
    }
}

#[cfg(test)]
pub(crate) fn benchmark_read(mut measure: impl FnMut(&mut dyn FnMut())) {
    let _com = wmi::COMLibrary::without_security().unwrap();
    let wmi = wmi::WMIConnection::with_namespace_path("ROOT\\WMI", _com).ok();
    measure(&mut || {
        let mut status = Status {
            volume: read_volume(),
            brightness: read_brightness(wmi.as_ref()),
            sessions: read_sessions(),
            ..Status::default()
        };
        refresh_devices(&mut status);
        refresh_privacy(&mut status);
        std::hint::black_box(status);
    });
}
