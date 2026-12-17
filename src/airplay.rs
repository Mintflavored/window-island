use std::{
    collections::HashMap,
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    mem::size_of,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, atomic::{AtomicBool, Ordering}},
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::HANDLE,
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
                SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
            Threading::CREATE_NO_WINDOW,
        },
    },
};

const NAME: &str = "Window Island";
const FALLBACK_NAME: &str = "Window Island Receiver";
const PORT: u16 = 39080;
// The first of UxPlay's three consecutive TCP ports carries the mirror video data.
// Its RTSP control port is PORT + 1 and is also opened by our readiness probe.
pub(super) const MIRROR_VIDEO_PORT: u16 = PORT;
const BACKEND_VERSION: &str = "0.3.0";

pub(super) fn autostart_enabled() -> bool {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\WindowIsland")
        .and_then(|key| key.get_value::<u32, _>("AirPlayAutostart"))
        .unwrap_or(0) != 0
}

pub(super) fn set_autostart(enabled: bool) -> io::Result<()> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(r"Software\WindowIsland")
        .and_then(|(key, _)| key.set_value("AirPlayAutostart", &u32::from(enabled)))
}

pub(super) fn mirror_client_connected(pid: u32) -> Option<bool> {
    client_connected_on_port(pid, MIRROR_VIDEO_PORT)
}

fn client_connected_on_port(pid: u32, port: u16) -> Option<bool> {
    use windows::Win32::{
        NetworkManagement::IpHelper::{MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_TCP_STATE_ESTAB},
        Networking::WinSock::{AF_INET, AF_INET6},
    };
    let established = MIB_TCP_STATE_ESTAB.0 as u32;
    let matches = |row_pid, state, local_port: u32| {
        row_pid == pid && state == established && u16::from_be(local_port as u16) == port
    };
    // Each address family uses the matching C row type returned by GetExtendedTcpTable.
    let ipv4 = unsafe { matching_tcp_rows::<MIB_TCPROW_OWNER_PID>(AF_INET.0 as u32, |row| {
        matches(row.dwOwningPid, row.dwState, row.dwLocalPort)
    }) };
    if ipv4 == Some(true) {
        return ipv4;
    }
    let ipv6 = unsafe { matching_tcp_rows::<MIB_TCP6ROW_OWNER_PID>(AF_INET6.0 as u32, |row| {
        matches(row.dwOwningPid, row.dwState, row.dwLocalPort)
    }) };
    if ipv6 == Some(true) { ipv6 } else { ipv4.zip(ipv6).map(|_| false) }
}

// Row must be the fixed-layout owner-PID row for this address family.
unsafe fn matching_tcp_rows<Row>(family: u32, mut matches: impl FnMut(Row) -> bool) -> Option<bool> {
    use windows::Win32::{
        Foundation::ERROR_INSUFFICIENT_BUFFER,
        NetworkManagement::IpHelper::{GetExtendedTcpTable, TCP_TABLE_OWNER_PID_CONNECTIONS},
    };
    let mut size = 0;
    let result = unsafe {
        GetExtendedTcpTable(None, &mut size, false, family, TCP_TABLE_OWNER_PID_CONNECTIONS, 0)
    };
    if result != ERROR_INSUFFICIENT_BUFFER.0 {
        return None;
    }
    for _ in 0..3 {
        if size < 4 || size > 4 * 1024 * 1024 {
            return None;
        }
        let mut table = vec![0_u32; (size as usize).div_ceil(4)];
        let result = unsafe {
            GetExtendedTcpTable(Some(table.as_mut_ptr().cast()), &mut size, false, family,
                TCP_TABLE_OWNER_PID_CONNECTIONS, 0)
        };
        if result == ERROR_INSUFFICIENT_BUFFER.0 {
            continue;
        }
        if result != 0 || table[0] as usize > (table.len() * 4 - 4) / size_of::<Row>() {
            return None;
        }
        // Both Win32 owner-PID tables start with a DWORD followed by fixed-size C rows.
        let rows = unsafe { table.as_ptr().add(1).cast::<Row>() };
        return Some((0..table[0] as usize).any(|index| {
            matches(unsafe { rows.add(index).read_unaligned() })
        }));
    }
    None
}

#[cfg(test)]
mod video_connection_tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn only_a_live_connection_to_the_matching_video_receiver_counts() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let socket = listener.local_addr().unwrap();
        let pid = std::process::id();
        assert_eq!(client_connected_on_port(pid, socket.port()), Some(false));
        let client = TcpStream::connect(socket).unwrap();
        let (accepted, _) = listener.accept().unwrap();
        assert_eq!(client_connected_on_port(pid, socket.port()), Some(true));
        assert_eq!(client_connected_on_port(0, socket.port()), Some(false));
        drop((client, accepted));
        assert_eq!(client_connected_on_port(pid, socket.port()), Some(false));
    }
}

pub struct Receiver {
    child: Child,
    _job: OwnedHandle,
    pin: u16,
    discovery: Discovery,
    ready: bool,
}

impl Receiver {
    pub fn start(wake: impl FnOnce() + Send + 'static) -> io::Result<Self> {
        let root = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LocalAppData"))?
            .join("WindowIsland")
            .join("AirPlay");
        let interface = Adapter::load(&root);
        let backend = env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|directory| directory.join("AirPlay")))
            .map(|path| path.join(BACKEND_VERSION).join("backend"))
            .filter(|path| path.join("uxplay.exe").is_file())
            .unwrap_or_else(|| root.join(BACKEND_VERSION).join("backend"));
        // Keep the built-in announcement distinct from the explicitly chosen NIC.
        let name = if interface.is_some() { FALLBACK_NAME } else { NAME };
        Self::start_backend(&backend, &root.join("receiver"), name, PORT, interface, wake)
    }

    fn start_backend(
        backend: &Path, state: &Path, name: &str, port: u16, interface: Option<Adapter>,
        wake: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        let executable = backend.join("uxplay.exe");
        if !executable.is_file() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "uxplay.exe"));
        }
        fs::create_dir_all(state)?;
        fs::write(state.join("receiver.conf"), "")?;
        let mut entropy = [0; 4];
        getrandom::fill(&mut entropy).map_err(|error| io::Error::other(error.to_string()))?;
        let pin = 1000 + (u32::from_le_bytes(entropy) % 9000) as u16;
        let pin_arg = pin.to_string();
        let ports = port.to_string();
        let job = kill_on_close_job()?;
        let identity_path = state.join("device-id.txt");
        let saved_id = fs::read_to_string(&identity_path).ok()
            .and_then(|id| normalized_device_id(id.trim()));
        let mut command = Command::new(executable);
        if let Some(id) = &saved_id {
            let mac = id.as_bytes().chunks_exact(2)
                .map(|pair| std::str::from_utf8(pair).expect("ASCII device ID"))
                .collect::<Vec<_>>().join(":");
            command.args(["-m", &mac]);
        }
        let mut child = command.args([
                "-rc",
                "receiver.conf",
                "-n",
                name,
                "-nh",
                "-p",
                &ports,
                "-pin",
                &pin_arg,
                "-reg",
                "trusted-devices.txt",
                "-key",
                "receiver.pem",
                "-vs",
                "d3d11videosink",
                "-as",
                "wasapisink",
                "-nofreeze",
            ])
            .current_dir(state)
            .env("GST_PLUGIN_PATH_1_0", backend.join("gstreamer-1.0"))
            .env("GST_PLUGIN_SYSTEM_PATH_1_0", "")
            .env(
                "GST_PLUGIN_SCANNER_1_0",
                backend.join("gst-plugin-scanner.exe"),
            )
            .env("GST_REGISTRY_1_0", state.join("gst-registry.bin"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()?;
        if let Err(error) = unsafe {
            AssignProcessToJobObject(HANDLE(job.as_raw_handle()), HANDLE(child.as_raw_handle()))
        } {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other(error));
        }
        let learn_identity = saved_id.is_none().then_some(identity_path);
        let discovery = Discovery::start(interface, port + 1, learn_identity, wake);
        Ok(Self {
            child,
            _job: job,
            pin,
            discovery,
            ready: false,
        })
    }

    pub fn process_id(&self) -> u32 {
        self.child.id()
    }

    pub fn pin(&self) -> u16 {
        self.pin
    }

    pub fn discovery_name(&self) -> &'static str {
        if self.discovery.configured && !self.discovery.published.load(Ordering::Acquire) {
            FALLBACK_NAME
        } else {
            NAME
        }
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    pub fn poll(&mut self) -> Result<bool, &'static str> {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return Err("Приёмник AirPlay остановился");
        }
        if self.ready {
            return Ok(false);
        }
        match self.discovery.ready.try_recv() {
            Ok(true) => {
                self.ready = true;
                Ok(true)
            }
            Ok(false) | Err(mpsc::TryRecvError::Disconnected) => {
                Err("AirPlay не ответил при запуске")
            }
            Err(mpsc::TryRecvError::Empty) => Ok(false),
        }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn kill_on_close_job() -> io::Result<OwnedHandle> {
    let handle = unsafe { CreateJobObjectW(None, PCWSTR::null()) }.map_err(io::Error::other)?;
    let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    unsafe {
        SetInformationJobObject(
            HANDLE(handle.as_raw_handle()),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    }
    .map_err(io::Error::other)?;
    Ok(handle)
}

// Check the local RTSP service before displaying the pairing code. On an
// explicitly selected adapter also publish UxPlay's records on that interface.
struct Adapter {
    name: Option<String>,
    address: Ipv4Addr,
    legacy_name_path: Option<PathBuf>,
}

impl Adapter {
    fn load(root: &Path) -> Option<Self> {
        let address = fs::read_to_string(root.join("interface-ip.txt")).ok()?.trim().parse().ok()?;
        let name = fs::read_to_string(root.join("interface-name.txt")).ok()
            .map(|name| name.trim_start_matches('\u{feff}').trim().to_owned()).filter(|name| !name.is_empty());
        Some(Self { legacy_name_path: name.is_none().then(|| root.join("interface-name.txt")), name, address })
    }

    fn resolve(&mut self, interfaces: &[if_addrs::Interface]) -> Option<Ipv4Addr> {
        let current = interfaces.iter().filter_map(|interface| {
            let IpAddr::V4(ip) = interface.ip() else { return None; };
            (interface.is_oper_up() && !interface.is_p2p && ip.is_private())
                .then_some((interface.name.as_str(), ip))
        });
        let (name, ip) = self.choose(current)?;
        if self.name.is_none() {
            self.name = Some(name.to_owned());
            if let Some(path) = self.legacy_name_path.take() {
                let _ = fs::write(path, name);
            }
        }
        Some(ip)
    }

    fn choose<'a>(&self, candidates: impl Iterator<Item = (&'a str, Ipv4Addr)>) -> Option<(&'a str, Ipv4Addr)> {
        candidates.filter(|(name, ip)| {
            self.name.as_ref().map_or(*ip == self.address, |selected| name.eq_ignore_ascii_case(selected))
        }).min_by_key(|(_, ip)| (*ip != self.address, *ip))
    }
}

struct Discovery {
    stop: mpsc::Sender<()>,
    ready: mpsc::Receiver<bool>,
    configured: bool,
    published: Arc<AtomicBool>,
}

impl Discovery {
    fn start(
        interface: Option<Adapter>, info_port: u16, learn_identity: Option<PathBuf>,
        wake: impl FnOnce() + Send + 'static,
    ) -> Self {
        let (stop, stopped) = mpsc::channel();
        let (report, ready) = mpsc::channel();
        let configured = interface.is_some();
        let published = Arc::new(AtomicBool::new(false));
        let network_status = Arc::clone(&published);
        thread::spawn(move || {
            let started = Instant::now();
            let deadline = started + Duration::from_secs(20);
            loop {
                if let Ok((device_id, info)) = receiver_info(info_port) {
                    // Record the ID already used by UxPlay. Generating a new one
                    // on upgrade could invalidate an iPhone's existing pairing.
                    if let Some(path) = learn_identity {
                        let _ = fs::write(path, &device_id);
                    }
                    if report.send(true).is_ok() {
                        wake();
                        if let Some(adapter) = interface {
                            maintain_advertisement(adapter, info_port, &device_id, &info, stopped, &network_status);
                        }
                    }
                    return;
                }
                if Instant::now() >= deadline {
                    if report.send(false).is_ok() {
                        wake();
                    }
                    return;
                }
                let delay = if started.elapsed() < Duration::from_secs(2) { 100 } else { 350 };
                if stopped.recv_timeout(Duration::from_millis(delay))
                    != Err(mpsc::RecvTimeoutError::Timeout)
                {
                    return;
                }
            }
        });
        Self { stop, ready, configured, published }
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

fn receiver_info(info_port: u16) -> io::Result<(String, plist::Dictionary)> {
    let bad_response = || io::Error::new(io::ErrorKind::InvalidData, "AirPlay info response");
    let socket = SocketAddr::from((Ipv4Addr::LOCALHOST, info_port));
    let timeout = Duration::from_millis(450);
    let mut stream = TcpStream::connect_timeout(&socket, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    stream
        .write_all(b"GET /info?txtAirPlay&txtRAOP RTSP/1.0\r\nUser-Agent: WindowIsland\r\n\r\n")?;
    let mut reader = BufReader::new(stream.take(256 * 1024));
    let mut line = String::new();
    reader.read_line(&mut line)?;
    if !line.starts_with("RTSP/1.0 200 ") {
        return Err(bad_response());
    }
    let mut length = None;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Err(bad_response());
        }
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("Content-Length") {
                length = value
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|&len| len <= 128 * 1024);
            }
        }
    }
    let mut body = vec![0u8; length.ok_or_else(bad_response)?];
    reader.read_exact(&mut body)?;
    let value = plist::Value::from_reader(std::io::Cursor::new(body)).map_err(io::Error::other)?;
    let info = value.into_dictionary().ok_or_else(bad_response)?;
    let id = info
        .get("deviceID")
        .and_then(plist::Value::as_string)
        .and_then(normalized_device_id)
        .ok_or_else(bad_response)?;
    Ok((id, info))
}

fn normalized_device_id(value: &str) -> Option<String> {
    let value = value.replace(':', "");
    (value.len() == 12 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| value.to_ascii_uppercase())
}

fn txt_properties(mut raw: &[u8]) -> Option<HashMap<String, String>> {
    let mut props = HashMap::new();
    while let Some((&length, rest)) = raw.split_first() {
        let (entry, rest) = rest.split_at_checked(length as usize)?;
        if !entry.is_empty() {
            let entry = std::str::from_utf8(entry).ok()?;
            let (key, value) = entry.split_once('=').unwrap_or((entry, ""));
            props.insert(key.to_owned(), value.to_owned());
        }
        raw = rest;
    }
    (!props.is_empty()).then_some(props)
}

fn maintain_advertisement(
    mut adapter: Adapter, port: u16, device_id: &str, info: &plist::Dictionary,
    stopped: mpsc::Receiver<()>, published: &AtomicBool,
) {
    let mut active = None;
    loop {
        if let Ok(interfaces) = if_addrs::get_if_addrs() {
            let address = adapter.resolve(&interfaces);
            if active.as_ref().map(|(ip, _)| *ip) != address {
                active = None;
                published.store(false, Ordering::Release);
                if let Some(ip) = address {
                    if let Ok(services) = advertise(ip, port, device_id, info) {
                        active = Some((ip, services));
                        published.store(true, Ordering::Release);
                    }
                }
            }
        }
        if stopped.recv_timeout(Duration::from_secs(3)) != Err(mpsc::RecvTimeoutError::Timeout) {
            break;
        }
    }
}

struct Advertisement {
    daemon: mdns_sd::ServiceDaemon,
    registered: Vec<String>,
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        for name in &self.registered {
            let _ = self.daemon.unregister(name);
        }
        let _ = self.daemon.shutdown();
    }
}

fn advertise(
    ip: Ipv4Addr,
    port: u16,
    device_id: &str,
    info: &plist::Dictionary,
) -> io::Result<Advertisement> {
    use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
    let host: String = env::var("COMPUTERNAME")
        .unwrap_or_else(|_| "window-island".into())
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    let host = format!("window-island-airplay-{host}.local.");
    let mut services = Vec::new();
    for (kind, name, field) in [
        ("_airplay._tcp.local.", NAME.to_owned(), "txtAirPlay"),
        (
            "_raop._tcp.local.",
            format!("{device_id}@{NAME}"),
            "txtRAOP",
        ),
    ] {
        let txt = info
            .get(field)
            .and_then(plist::Value::as_data)
            .and_then(txt_properties)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, field))?;
        services.push(
            ServiceInfo::new(kind, &name, &host, IpAddr::V4(ip), port, txt)
                .map_err(io::Error::other)?,
        );
    }
    let daemon = ServiceDaemon::new().map_err(io::Error::other)?;
    let mut advertisement = Advertisement { daemon, registered: Vec::new() };
    advertisement.daemon.disable_interface(IfKind::All).map_err(io::Error::other)?;
    advertisement.daemon.enable_interface(IfKind::Addr(IpAddr::V4(ip))).map_err(io::Error::other)?;
    for service in services {
        let name = service.get_fullname().to_owned();
        advertisement.daemon.register(service).map_err(io::Error::other)?;
        advertisement.registered.push(name);
    }
    Ok(advertisement)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_prefers_the_saved_address_and_stays_on_the_selected_adapter() {
        let old = Ipv4Addr::new(192, 168, 1, 21);
        let new = Ipv4Addr::new(192, 168, 1, 30);
        let mut adapter = Adapter { name: None, address: old, legacy_name_path: None };
        assert_eq!(adapter.choose([("Ethernet", new)].into_iter()), None);
        assert_eq!(adapter.choose([("Wi-Fi", old)].into_iter()), Some(("Wi-Fi", old)));
        adapter.name = Some("Wi-Fi".into());
        assert_eq!(adapter.choose([("VPN", old), ("wi-fi", new)].into_iter()), Some(("wi-fi", new)));
        assert_eq!(adapter.choose([("wi-fi", new), ("wi-fi", old)].into_iter()), Some(("wi-fi", old)));
    }

    #[test]
    #[ignore = "requires the installed UxPlay runtime and free test ports 39180–39182"]
    fn installed_receiver_reports_ready_and_keeps_identity_after_restart() {
        let backend = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap())
            .join("WindowIsland").join("AirPlay").join(BACKEND_VERSION).join("backend");
        let state = env::temp_dir().join(format!("window-island-airplay-test-{}", std::process::id()));
        let mut first_identity = None;
        let mut first_key = None;
        for _ in 0..2 {
            let started = Instant::now();
            let (wake, ready) = mpsc::channel();
            let mut receiver = Receiver::start_backend(&backend, &state, "Window Island Test", 39180, None, move || {
                let _ = wake.send(());
            }).expect("start installed receiver");
            assert!(!receiver.ready());
            ready.recv_timeout(Duration::from_secs(22)).expect("receiver readiness notification");
            assert!(receiver.poll().expect("poll installed receiver"));
            assert!(receiver.ready());
            eprintln!("airplay_ready_ms={}", started.elapsed().as_millis());
            assert!(!receiver.poll().unwrap(), "readiness is reported once");
            let (identity, _) = receiver_info(39181).expect("query running receiver");
            let saved = fs::read_to_string(state.join("device-id.txt")).expect("saved identity");
            assert_eq!(identity, saved);
            let key = fs::read(state.join("receiver.pem")).expect("pairing key");
            if let Some(first) = &first_identity {
                assert_eq!(&identity, first);
                assert!(first_key.as_ref() == Some(&key), "pairing key changed after restart");
            } else {
                first_identity = Some(identity);
                first_key = Some(key);
            }
        }
    }
}
