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
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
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
const PORTS: &str = "39080";
const INFO_PORT: u16 = 39081;
const BACKEND_VERSION: &str = "0.3.0";

pub struct Receiver {
    child: Child,
    _job: OwnedHandle,
    pin: u16,
    _discovery: Option<Discovery>,
}

impl Receiver {
    pub fn start() -> io::Result<Self> {
        let root = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LocalAppData"))?
            .join("WindowIsland")
            .join("AirPlay");
        let interface = fs::read_to_string(root.join("interface-ip.txt"))
            .ok()
            .and_then(|value| value.trim().parse::<Ipv4Addr>().ok());
        // Keep UxPlay's announcement on the default interface distinct from the
        // public service name when we advertise on an explicitly chosen NIC.
        let receiver_name = if interface.is_some() {
            "Window Island Receiver"
        } else {
            NAME
        };
        let backend = env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|directory| directory.join("AirPlay")))
            .map(|path| path.join(BACKEND_VERSION).join("backend"))
            .filter(|path| path.join("uxplay.exe").is_file())
            .unwrap_or_else(|| root.join(BACKEND_VERSION).join("backend"));
        let executable = backend.join("uxplay.exe");
        if !executable.is_file() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "uxplay.exe"));
        }
        let state = root.join("receiver");
        fs::create_dir_all(&state)?;
        fs::write(state.join("receiver.conf"), "")?;
        let mut entropy = [0; 4];
        getrandom::fill(&mut entropy).map_err(|error| io::Error::other(error.to_string()))?;
        let pin = 1000 + (u32::from_le_bytes(entropy) % 9000) as u16;
        let pin_arg = pin.to_string();
        let job = receiver_job()?;
        let mut child = Command::new(executable)
            .args([
                "-rc",
                "receiver.conf",
                "-n",
                receiver_name,
                "-nh",
                "-p",
                PORTS,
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
            .current_dir(&state)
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
        let discovery = interface.map(Discovery::start);
        Ok(Self {
            child,
            _job: job,
            pin,
            _discovery: discovery,
        })
    }

    pub fn process_id(&self) -> u32 {
        self.child.id()
    }

    pub fn pin(&self) -> u16 {
        self.pin
    }

    pub fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn receiver_job() -> io::Result<OwnedHandle> {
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

// UxPlay's built-in responder can advertise on a VPN adapter. On a configured
// home Ethernet, publish the same records using the address chosen during setup.
struct Discovery(mpsc::Sender<()>);

impl Discovery {
    fn start(address: Ipv4Addr) -> Self {
        let (stop, stopped) = mpsc::channel();
        thread::spawn(move || {
            for _ in 0..16 {
                if let Ok((device_id, info)) = receiver_info() {
                    let _ = advertise(address, &device_id, &info, stopped);
                    break;
                }
                if stopped.recv_timeout(Duration::from_millis(350))
                    != Err(mpsc::RecvTimeoutError::Timeout)
                {
                    break;
                }
            }
        });
        Self(stop)
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

fn receiver_info() -> io::Result<(String, plist::Dictionary)> {
    let bad_response = || io::Error::new(io::ErrorKind::InvalidData, "AirPlay info response");
    let socket = SocketAddr::from((Ipv4Addr::LOCALHOST, INFO_PORT));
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
        .ok_or_else(bad_response)?;
    Ok((id.replace(':', "").to_ascii_uppercase(), info))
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

fn advertise(
    ip: Ipv4Addr,
    device_id: &str,
    info: &plist::Dictionary,
    stopped: mpsc::Receiver<()>,
) -> io::Result<()> {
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
            ServiceInfo::new(kind, &name, &host, IpAddr::V4(ip), INFO_PORT, txt)
                .map_err(io::Error::other)?,
        );
    }
    let daemon = ServiceDaemon::new().map_err(io::Error::other)?;
    let mut registered = Vec::new();
    let result = (|| -> mdns_sd::Result<()> {
        daemon.disable_interface(IfKind::All)?;
        daemon.enable_interface(IfKind::Addr(IpAddr::V4(ip)))?;
        for service in services {
            let name = service.get_fullname().to_owned();
            daemon.register(service)?;
            registered.push(name);
        }
        let _ = stopped.recv();
        Ok(())
    })();
    for name in registered {
        let _ = daemon.unregister(&name);
    }
    let _ = daemon.shutdown();
    result.map_err(io::Error::other)
}
