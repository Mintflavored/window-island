use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};
use url::Url;

/// Records only operational metadata. OAuth URLs, codes, tokens, and track names stay out of the log.
pub fn diagnostic(event: &str) {
    use std::sync::{Mutex, OnceLock};
    static LOG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let Ok(_guard) = LOG_LOCK.get_or_init(|| Mutex::new(())).lock() else {
        return;
    };
    let Some(base) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let directory = std::path::PathBuf::from(base)
        .join("WindowIsland")
        .join("logs");
    if std::fs::create_dir_all(&directory).is_err() {
        return;
    }
    let path = directory.join("spotify.log");
    if std::fs::metadata(&path)
        .map(|m| m.len() > 1_000_000)
        .unwrap_or(false)
    {
        let _ = std::fs::write(&path, b"");
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let _ = writeln!(file, "{} pid={} {}", ms, std::process::id(), event);
    }
}

#[repr(C)]
struct ShellExecuteInfo {
    size: u32,
    mask: u32,
    hwnd: *mut std::ffi::c_void,
    verb: *const u16,
    file: *const u16,
    parameters: *const u16,
    directory: *const u16,
    show: i32,
    instance: isize,
    id_list: *mut std::ffi::c_void,
    class: *const u16,
    class_key: *mut std::ffi::c_void,
    hotkey: u32,
    icon_or_monitor: *mut std::ffi::c_void,
    process: *mut std::ffi::c_void,
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteExW(info: *mut ShellExecuteInfo) -> i32;
}
#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: *mut std::ffi::c_void, flags: u32) -> i32;
    fn CoUninitialize();
}
#[link(name = "kernel32")]
extern "system" {
    fn GetLastError() -> u32;
}

// Firefox-family handlers accept the registered -osint/-url arguments directly.
fn open_waterfox(url: &str) -> Option<Result<(), String>> {
    use winreg::{
        enums::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER},
        RegKey,
    };
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let choice = user
        .open_subkey(
            r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice",
        )
        .ok()?;
    let prog_id: String = choice.get_value("ProgId").ok()?;
    diagnostic(&format!("browser handler={}", prog_id));
    if !prog_id.to_ascii_lowercase().starts_with("waterfoxurl-") {
        diagnostic("direct Waterfox launch skipped: default handler differs");
        return None;
    }
    let classes = RegKey::predef(HKEY_CLASSES_ROOT);
    let command = classes
        .open_subkey(format!(r"{}\shell\open\command", prog_id))
        .ok()?;
    let value: String = command.get_value("").ok()?;
    let path = value.strip_prefix('"')?.split('"').next()?;
    let executable = std::path::Path::new(path);
    if !executable.is_absolute()
        || !executable
            .file_name()?
            .to_string_lossy()
            .eq_ignore_ascii_case("waterfox.exe")
    {
        return None;
    }
    diagnostic(&format!(
        "direct Waterfox executable={} exists={}",
        executable.display(),
        executable.is_file()
    ));
    Some(
        match std::process::Command::new(executable)
            .args(["-osint", "-url", url])
            .spawn()
        {
            Ok(mut child) => {
                diagnostic(&format!(
                    "direct Waterfox process started pid={}",
                    child.id()
                ));
                thread::spawn(move || {
                    thread::sleep(Duration::from_secs(2));
                    match child.try_wait() {
                        Ok(Some(status)) => diagnostic(&format!(
                            "direct Waterfox process exited code={:?}",
                            status.code()
                        )),
                        Ok(None) => diagnostic("direct Waterfox process still running after 2s"),
                        Err(error) => diagnostic(&format!(
                            "direct Waterfox status failed os_code={:?}",
                            error.raw_os_error()
                        )),
                    }
                });
                Ok(())
            }
            Err(error) => {
                diagnostic(&format!(
                    "direct Waterfox spawn failed os_code={:?}",
                    error.raw_os_error()
                ));
                Err("Не удалось запустить Waterfox".to_owned())
            }
        },
    )
}

pub(crate) fn open_browser(url: &str) -> Result<(), String> {
    diagnostic("browser launch started");
    match open_waterfox(url) {
        Some(Ok(())) => {
            diagnostic("browser launch: direct Waterfox accepted");
            return Ok(());
        }
        Some(Err(_)) => diagnostic("browser launch: trying Windows Shell after direct failure"),
        None => diagnostic("browser launch: trying Windows Shell; direct handler unavailable"),
    }
    let operation: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
    let address: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
    let mut info: ShellExecuteInfo = unsafe { std::mem::zeroed() };
    info.size = std::mem::size_of::<ShellExecuteInfo>() as u32;
    // Keep COM initialized until the URL handler has completed its launch.
    info.mask = 0x0000_0100 | 0x0000_0400;
    info.verb = operation.as_ptr();
    info.file = address.as_ptr();
    info.show = 1;
    let (success, error) = unsafe {
        let initialized = CoInitializeEx(std::ptr::null_mut(), 2);
        let success = ShellExecuteExW(&mut info) != 0;
        let error = if success { 0 } else { GetLastError() };
        if initialized >= 0 {
            CoUninitialize();
        }
        (success, error)
    };
    diagnostic(&format!(
        "ShellExecuteEx success={} error={}",
        success, error
    ));
    if success {
        Ok(())
    } else {
        Err(format!("Не удалось открыть браузер (Windows {})", error))
    }
}

fn client_id() -> Result<String, String> {
    let path = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .map(|base| base.join("WindowIsland").join("spotify-client-id.txt"));
    path.and_then(|path| std::fs::read_to_string(path).ok())
        .map(|id| id.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}').to_owned())
        .filter(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| "Укажи Client ID Spotify".to_owned())
}
const REDIRECT: &str = "http://127.0.0.1:43821/callback";
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Disconnected,
    Connecting {
        url: String,
        browser_error: bool,
    },
    Ready {
        title: String,
        artists: Vec<String>,
        uri: Option<String>,
        saved: Option<bool>,
    },
    Error(String),
    Unavailable(String),
}
pub enum Action {
    Connect,
    ToggleSaved { uri: String, saved: bool },
    Disconnect,
    TrackChanged(Option<(String, String)>),
}
#[derive(Deserialize)]
struct Token {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
}
struct Auth {
    access: String,
    refresh: Option<String>,
    expires: Instant,
}
// DPAPI binds the encrypted refresh token to the current Windows user.
#[repr(C)]
struct DataBlob {
    size: u32,
    data: *mut u8,
}
#[link(name = "crypt32")]
extern "system" {
    fn CryptProtectData(
        input: *const DataBlob,
        description: *const u16,
        entropy: *const DataBlob,
        reserved: *mut std::ffi::c_void,
        prompt: *mut std::ffi::c_void,
        flags: u32,
        output: *mut DataBlob,
    ) -> i32;
    fn CryptUnprotectData(
        input: *const DataBlob,
        description: *mut *mut u16,
        entropy: *const DataBlob,
        reserved: *mut std::ffi::c_void,
        prompt: *mut std::ffi::c_void,
        flags: u32,
        output: *mut DataBlob,
    ) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(memory: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
}
pub(crate) fn protect_data(data: &[u8], encrypt: bool) -> Result<Vec<u8>, ()> {
    let size = u32::try_from(data.len()).map_err(|_| ())?;
    let input = DataBlob {
        size,
        data: data.as_ptr() as *mut u8,
    };
    let mut output = DataBlob {
        size: 0,
        data: std::ptr::null_mut(),
    };
    let success = unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                1,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                1,
                &mut output,
            )
        }
    };
    if success == 0 || output.data.is_null() {
        return Err(());
    }
    let result = unsafe { std::slice::from_raw_parts(output.data, output.size as usize).to_vec() };
    unsafe {
        LocalFree(output.data.cast());
    }
    Ok(result)
}
fn token_path() -> Option<std::path::PathBuf> {
    Some(
        std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("WindowIsland")
            .join("spotify-session.dat"),
    )
}
fn save_refresh_token(token: &str) -> Result<(), ()> {
    let path = token_path().ok_or(())?;
    let encrypted = protect_data(token.as_bytes(), true)?;
    std::fs::create_dir_all(path.parent().ok_or(())?).map_err(|_| ())?;
    std::fs::write(path, encrypted).map_err(|_| ())
}
fn load_refresh_token() -> Option<String> {
    let data = std::fs::read(token_path()?).ok()?;
    let token = String::from_utf8(protect_data(&data, false).ok()?).ok()?;
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}
fn remove_refresh_token() {
    if let Some(path) = token_path() {
        if let Err(error) = std::fs::remove_file(path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                diagnostic("failed to remove saved session");
            }
        }
    }
}
fn persist_auth(auth: &Auth) {
    if let Some(token) = &auth.refresh {
        if save_refresh_token(token).is_err() {
            diagnostic("failed to save encrypted session");
        }
    } else {
        diagnostic("authorization response contained no refresh token");
    }
}
fn send(proxy: &winit::event_loop::EventLoopProxy<()>, tx: &Sender<State>, state: State) {
    if tx.send(state).is_ok() {
        let _ = proxy.send_event(());
    }
}
fn random_string(size: usize) -> Result<String, String> {
    let mut data = vec![0u8; size];
    getrandom::fill(&mut data).map_err(|_| "Не удалось создать ключ авторизации".to_owned())?;
    Ok(URL_SAFE_NO_PAD.encode(data))
}
fn token_request(form: &[(&str, &str)]) -> Result<Token, String> {
    let response = ureq::post("https://accounts.spotify.com/api/token")
        .timeout(Duration::from_secs(12))
        .send_form(form)
        .map_err(|e| {
            match &e {
                ureq::Error::Status(code, _) => {
                    diagnostic(&format!("token endpoint HTTP status={}", code))
                }
                ureq::Error::Transport(error) => {
                    diagnostic(&format!("token endpoint transport kind={:?}", error.kind()))
                }
            }
            if let ureq::Error::Status(400, response) = e {
                if response
                    .into_json::<serde_json::Value>()
                    .ok()
                    .and_then(|v| v["error"].as_str().map(str::to_owned))
                    .as_deref()
                    == Some("invalid_grant")
                {
                    return "Spotify: требуется повторный вход".to_owned();
                }
            }
            "Spotify: ошибка авторизации".to_owned()
        })?;
    response
        .into_json()
        .map_err(|_| "Spotify: неверный ответ авторизации".to_owned())
}
fn authorize(
    proxy: &winit::event_loop::EventLoopProxy<()>,
    tx: &Sender<State>,
) -> Result<Auth, String> {
    let client_id = client_id()?;
    let verifier = random_string(64)?;
    let state = random_string(24)?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    diagnostic("authorization started");
    let listener = TcpListener::bind("127.0.0.1:43821").map_err(|error| {
        diagnostic(&format!(
            "callback bind failed os_code={:?}",
            error.raw_os_error()
        ));
        "Порт 43821 занят".to_owned()
    })?;
    diagnostic("callback listener ready at 127.0.0.1:43821");
    listener
        .set_nonblocking(true)
        .map_err(|_| "Ошибка локального сервера".to_owned())?;
    let mut url = Url::parse("https://accounts.spotify.com/authorize").unwrap();
    url.query_pairs_mut()
        .append_pair("client_id", &client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", REDIRECT)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", &challenge)
        .append_pair("state", &state)
        .append_pair(
            "scope",
            "user-read-currently-playing user-library-read user-library-modify",
        );
    let address = url.to_string();
    send(
        proxy,
        tx,
        State::Connecting {
            url: address.clone(),
            browser_error: false,
        },
    );
    diagnostic("authorization URL prepared; browser thread starting");
    let (browser_tx, browser_rx) = mpsc::channel();
    let browser_address = address.clone();
    thread::spawn(move || {
        let _ = browser_tx.send(open_browser(&browser_address));
    });
    let deadline = Instant::now() + Duration::from_secs(180);
    while Instant::now() < deadline {
        if let Ok(Err(_)) = browser_rx.try_recv() {
            diagnostic("browser launch failed; manual link remains available");
            send(
                proxy,
                tx,
                State::Connecting {
                    url: address.clone(),
                    browser_error: true,
                },
            );
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                diagnostic("callback connection received");
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut buffer = [0u8; 8192];
                let n = stream
                    .read(&mut buffer)
                    .map_err(|_| "Ошибка ответа браузера".to_owned())?;
                let request = std::str::from_utf8(&buffer[..n]).unwrap_or("");
                let target = request
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("");
                let parsed = Url::parse(&format!("http://127.0.0.1:43821{}", target))
                    .map_err(|_| "Неверный ответ авторизации".to_owned())?;
                let pairs: std::collections::HashMap<String, String> = parsed
                    .query_pairs()
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                if parsed.path() != "/callback" || pairs.get("state") != Some(&state) {
                    diagnostic("callback rejected: invalid path or state");
                    let _=stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                diagnostic(if pairs.contains_key("code") {
                    "callback verified: authorization code received"
                } else {
                    "callback verified: authorization denied or missing code"
                });
                let message = if pairs.contains_key("code") {
                    "Request received. Return to Window Island to check the connection."
                } else {
                    "Spotify authorization was cancelled. You may close this tab."
                };
                let response=format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",message.len(),message);
                let _ = stream.write_all(response.as_bytes());
                let code = pairs
                    .get("code")
                    .ok_or_else(|| "Доступ Spotify отклонён".to_owned())?;
                diagnostic("token exchange started");
                let token = token_request(&[
                    ("grant_type", "authorization_code"),
                    ("code", code),
                    ("redirect_uri", REDIRECT),
                    ("client_id", &client_id),
                    ("code_verifier", &verifier),
                ])?;
                diagnostic("token exchange succeeded");
                return Ok(Auth {
                    access: token.access_token,
                    refresh: token.refresh_token,
                    expires: Instant::now()
                        + Duration::from_secs(token.expires_in.saturating_sub(60)),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(100))
            }
            Err(_) => return Err("Ошибка локального сервера".to_owned()),
        }
    }
    diagnostic("authorization timed out after 180s");
    Err("Время входа Spotify истекло".to_owned())
}
fn refresh(auth: &mut Auth) -> Result<(), String> {
    if Instant::now() < auth.expires {
        return Ok(());
    }
    let refresh = auth
        .refresh
        .as_deref()
        .ok_or("Требуется повторный вход Spotify")?;
    let client_id = client_id()?;
    let t = token_request(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh),
        ("client_id", &client_id),
    ])?;
    auth.access = t.access_token;
    auth.expires = Instant::now() + Duration::from_secs(t.expires_in.saturating_sub(60));
    if t.refresh_token.is_some() {
        auth.refresh = t.refresh_token;
        persist_auth(auth);
    }
    Ok(())
}
#[derive(Debug)]
struct ApiError {
    message: String,
    status: Option<u16>,
    retry_after: Option<Duration>,
}
fn request(auth: &Auth, method: &str, url: &str) -> Result<ureq::Response, ApiError> {
    let request = ureq::request(method, url)
        .set("Authorization", &format!("Bearer {}", auth.access))
        .timeout(Duration::from_secs(10));
    let response = if method == "PUT" || method == "DELETE" {
        request.send_bytes(&[])
    } else {
        request.call()
    };
    response.map_err(|err| match err {
        ureq::Error::Status(status, response) => {
            diagnostic(&format!(
                "Spotify API method={} HTTP status={}",
                method, status
            ));
            let retry_after = if status == 429 {
                Some(Duration::from_secs(
                    response
                        .header("Retry-After")
                        .and_then(|v| v.parse::<u64>().ok())
                        .unwrap_or(30)
                        .clamp(1, 604800),
                ))
            } else {
                None
            };
            let quota = status == 429
                && response
                    .into_json::<serde_json::Value>()
                    .ok()
                    .is_some_and(|body| {
                        body["reason"].as_str() == Some("QUOTA_EXCEEDED")
                            || body["error"]["reason"].as_str() == Some("QUOTA_EXCEEDED")
                    });
            if status == 429 {
                diagnostic(&format!(
                    "Spotify limit endpoint={} retry_seconds={} quota={}",
                    Url::parse(url)
                        .ok()
                        .map(|u| u.path().to_owned())
                        .unwrap_or_default(),
                    retry_after.unwrap_or_default().as_secs(),
                    quota
                ));
            }
            let message = match status {
                401 => "Spotify: срок входа истёк".to_owned(),
                403 => "Spotify: доступ не разрешён".to_owned(),
                429 if quota => "Spotify: исчерпана квота приложения".to_owned(),
                429 => "Spotify: пауза из-за лимита".to_owned(),
                _ => format!("Spotify: ошибка HTTP {}", status),
            };
            ApiError {
                message,
                status: Some(status),
                retry_after,
            }
        }
        ureq::Error::Transport(error) => {
            diagnostic(&format!(
                "Spotify API method={} transport kind={:?}",
                method,
                error.kind()
            ));
            ApiError {
                message: "Spotify: ошибка соединения".to_owned(),
                status: None,
                retry_after: None,
            }
        }
    })
}
type SavedCache = Option<(String, bool, Instant)>;
fn current(
    auth: &Auth,
    cache: &mut SavedCache,
    expected: &(String, String),
) -> Result<(String, Vec<String>, Option<String>, Option<bool>), ApiError> {
    let response = request(
        auth,
        "GET",
        "https://api.spotify.com/v1/me/player/currently-playing",
    )?;
    if response.status() == 204 {
        return Ok(("Нет активного трека".into(), Vec::new(), None, None));
    }
    let json: serde_json::Value = response.into_json().map_err(|_| ApiError {
        message: "Spotify: неверный ответ".into(),
        status: None,
        retry_after: None,
    })?;
    let item = &json["item"];
    let title = item["name"]
        .as_str()
        .unwrap_or("Нет активного трека")
        .to_owned();
    let artists: Vec<String> = item["artists"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|artist| artist["name"].as_str())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if !track_matches_identity(expected, &title, &artists) {
        return Ok((title, artists, None, None));
    }
    let uri = item["uri"]
        .as_str()
        .filter(|v| v.starts_with("spotify:track:"))
        .map(str::to_owned);
    let saved = if let Some(uri) = &uri {
        if let Some((cached_uri, value, checked)) = cache.as_ref() {
            if cached_uri == uri && checked.elapsed() < Duration::from_secs(60) {
                return Ok((title, artists, Some(uri.clone()), Some(*value)));
            }
        }
        let mut url = Url::parse("https://api.spotify.com/v1/me/library/contains").unwrap();
        url.query_pairs_mut().append_pair("uris", uri);
        let response = request(auth, "GET", url.as_str())?;
        let value = response
            .into_json::<Vec<bool>>()
            .ok()
            .and_then(|v| v.first().copied())
            .ok_or_else(|| ApiError {
                message: "Spotify: неверный ответ медиатеки".into(),
                status: None,
                retry_after: None,
            })?;
        *cache = Some((uri.clone(), value, Instant::now()));
        Some(value)
    } else {
        None
    };
    Ok((title, artists, uri, saved))
}
fn authenticated_request(
    auth: &mut Auth,
    method: &str,
    url: &str,
) -> Result<ureq::Response, ApiError> {
    refresh(auth).map_err(|message| ApiError {
        message,
        status: None,
        retry_after: None,
    })?;
    match request(auth, method, url) {
        Err(error) if error.status == Some(401) => {
            auth.expires = Instant::now();
            refresh(auth).map_err(|message| ApiError {
                message,
                status: None,
                retry_after: None,
            })?;
            request(auth, method, url)
        }
        other => other,
    }
}
fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn load_cooldown() -> u64 {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\WindowIsland")
        .ok()
        .and_then(|key| key.get_value::<u64, _>("SpotifyRetryAfter").ok())
        .unwrap_or(0)
}
fn save_cooldown(deadline: u64) {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    if RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(r"Software\WindowIsland")
        .and_then(|(key, _)| key.set_value("SpotifyRetryAfter", &deadline))
        .is_err()
    {
        diagnostic("failed to persist Spotify retry deadline");
    }
}
fn track_matches_identity(identity: &(String, String), title: &str, artists: &[String]) -> bool {
    identity.0.trim().eq_ignore_ascii_case(title.trim())
        && artists.iter().any(|artist| {
            !artist.trim().is_empty()
                && identity
                    .1
                    .to_lowercase()
                    .contains(&artist.trim().to_lowercase())
        })
}
fn permitted_poll_at(deadline: u64) -> Instant {
    Instant::now() + Duration::from_secs(deadline.saturating_sub(now_epoch()).min(604800))
}
pub fn start(proxy: winit::event_loop::EventLoopProxy<()>) -> (Receiver<State>, Sender<Action>) {
    let (tx, rx) = mpsc::channel();
    let (commands, inputs) = mpsc::channel();
    thread::spawn(move || {
        let mut auth = load_refresh_token().map(|refresh| Auth {
            access: String::new(),
            refresh: Some(refresh),
            expires: Instant::now(),
        });
        let mut snapshot = if auth.is_some() {
            State::Ready {
                title: String::new(),
                artists: Vec::new(),
                uri: None,
                saved: None,
            }
        } else {
            State::Disconnected
        };
        send(&proxy, &tx, snapshot.clone());
        let mut next_poll: Option<Instant> = None;
        let mut cooldown = load_cooldown();
        let mut rate_failures = 0u32;
        let mut saved_cache: SavedCache = None;
        let mut identity: Option<(String, String)> = None;
        let mut stale_retries = 0u8;
        loop {
            let wait = next_poll
                .map(|deadline| deadline.saturating_duration_since(Instant::now()))
                .unwrap_or(Duration::from_secs(3600));
            match inputs.recv_timeout(wait) {
                Ok(Action::TrackChanged(track)) => {
                    if identity != track {
                        identity = track;
                        stale_retries = 0;
                        if auth.is_some() {
                            snapshot = if identity.is_some() && cooldown > now_epoch() {
                                State::Unavailable("Spotify: ожидание после ограничения".into())
                            } else {
                                State::Ready {
                                    title: String::new(),
                                    artists: Vec::new(),
                                    uri: None,
                                    saved: None,
                                }
                            };
                            send(&proxy, &tx, snapshot.clone());
                            next_poll = identity.as_ref().map(|_| permitted_poll_at(cooldown));
                        }
                    }
                }
                Ok(Action::Connect) => {
                    if auth.is_some() {
                        continue;
                    }
                    match authorize(&proxy, &tx) {
                        Ok(value) => {
                            persist_auth(&value);
                            auth = Some(value);
                            snapshot = State::Ready {
                                title: String::new(),
                                artists: Vec::new(),
                                uri: None,
                                saved: None,
                            };
                            send(&proxy, &tx, snapshot.clone());
                            next_poll = identity.as_ref().map(|_| permitted_poll_at(cooldown));
                        }
                        Err(e) => {
                            snapshot = State::Error(e);
                            send(&proxy, &tx, snapshot.clone());
                        }
                    }
                }
                Ok(Action::Disconnect) => {
                    auth = None;
                    remove_refresh_token();
                    saved_cache = None;
                    next_poll = None;
                    snapshot = State::Disconnected;
                    send(&proxy, &tx, snapshot.clone());
                }
                Ok(Action::ToggleSaved { uri, saved }) => {
                    let valid = matches!(&snapshot, State::Ready { uri: Some(current), saved: Some(value), .. } if *current == uri && *value == saved);
                    if valid && cooldown <= now_epoch() {
                        if let Some(token) = auth.as_mut() {
                            let mut url =
                                Url::parse("https://api.spotify.com/v1/me/library").unwrap();
                            url.query_pairs_mut().append_pair("uris", &uri);
                            match authenticated_request(
                                token,
                                if saved { "DELETE" } else { "PUT" },
                                url.as_str(),
                            ) {
                                Ok(_) => {
                                    saved_cache = Some((uri, !saved, Instant::now()));
                                    if let State::Ready { saved: value, .. } = &mut snapshot {
                                        *value = Some(!saved);
                                    }
                                    send(&proxy, &tx, snapshot.clone());
                                }
                                Err(error) => {
                                    if error.status == Some(429) {
                                        let delay = error
                                            .retry_after
                                            .unwrap_or(Duration::from_secs(30))
                                            .max(Duration::from_secs(30));
                                        cooldown = now_epoch().saturating_add(delay.as_secs());
                                        save_cooldown(cooldown);
                                    }
                                    next_poll = identity
                                        .as_ref()
                                        .map(|_| permitted_poll_at(cooldown.max(now_epoch() + 10)));
                                    snapshot = State::Unavailable(error.message);
                                    send(&proxy, &tx, snapshot.clone());
                                }
                            }
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if auth.is_some()
                && identity.is_some()
                && next_poll.is_some_and(|deadline| Instant::now() >= deadline)
            {
                next_poll = None;
                let token = auth.as_mut().unwrap();
                let result = match refresh(token) {
                    Ok(()) => match current(token, &mut saved_cache, identity.as_ref().unwrap()) {
                        Err(error) if error.status == Some(401) => {
                            token.expires = Instant::now();
                            refresh(token)
                                .map_err(|message| ApiError {
                                    message,
                                    status: None,
                                    retry_after: None,
                                })
                                .and_then(|_| {
                                    current(token, &mut saved_cache, identity.as_ref().unwrap())
                                })
                        }
                        other => other,
                    },
                    Err(message) => Err(ApiError {
                        message,
                        status: None,
                        retry_after: None,
                    }),
                };
                let next = match result {
                    Ok((title, artists, uri, saved)) => {
                        rate_failures = 0;
                        if !track_matches_identity(identity.as_ref().unwrap(), &title, &artists)
                            && stale_retries < 3
                        {
                            stale_retries += 1;
                            next_poll = Some(Instant::now() + Duration::from_secs(3));
                        }
                        State::Ready {
                            title,
                            artists,
                            uri,
                            saved,
                        }
                    }
                    Err(error) => {
                        let delay = if error.status == Some(429) {
                            rate_failures = rate_failures.saturating_add(1);
                            let backoff = Duration::from_secs(
                                30 * (1u64 << rate_failures.saturating_sub(1).min(7)),
                            );
                            let delay = error.retry_after.unwrap_or(Duration::ZERO).max(backoff);
                            cooldown = now_epoch().saturating_add(delay.as_secs());
                            save_cooldown(cooldown);
                            delay
                        } else {
                            Duration::from_secs(30)
                        };
                        diagnostic(&format!("Spotify next attempt in {}s", delay.as_secs()));
                        if error.message == "Spotify: требуется повторный вход"
                        {
                            auth = None;
                            remove_refresh_token();
                            State::Error(error.message)
                        } else {
                            next_poll = Some(Instant::now() + delay);
                            State::Unavailable(error.message)
                        }
                    }
                };
                if next != snapshot {
                    snapshot = next;
                    send(&proxy, &tx, snapshot.clone());
                }
            }
        }
    });
    (rx, commands)
}
#[cfg(test)]
mod diagnostic_tests {
    #[test]
    fn track_identity_guards_library_lookup() {
        let identity = ("Song".into(), "Artist, Guest".into());
        assert!(super::track_matches_identity(
            &identity,
            "song",
            &["Artist".into()]
        ));
        assert!(!super::track_matches_identity(
            &identity,
            "different",
            &["Artist".into()]
        ));
        assert!(!super::track_matches_identity(
            &identity,
            "song",
            &["Other".into()]
        ));
    }
    #[test]
    fn future_deadline_is_respected() {
        let deadline = super::now_epoch() + 90;
        let remaining =
            super::permitted_poll_at(deadline).saturating_duration_since(std::time::Instant::now());
        assert!(remaining.as_secs() >= 88 && remaining.as_secs() <= 90);
    }
    #[test]
    fn rate_limit_preserves_retry_after() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            thread,
            time::{Duration, Instant},
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0; 2048];
            let _ = stream.read(&mut buffer);
            stream.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 42\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let auth = super::Auth {
            access: "test".into(),
            refresh: None,
            expires: Instant::now() + Duration::from_secs(60),
        };
        let error = super::request(&auth, "GET", &format!("http://{address}/")).unwrap_err();
        assert_eq!(error.status, Some(429));
        assert_eq!(error.retry_after, Some(Duration::from_secs(42)));
        server.join().unwrap();
    }
    #[test]
    fn quota_error_is_distinguished_from_rate_limit() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            thread,
            time::{Duration, Instant},
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0; 2048];
            let _ = stream.read(&mut buffer);
            let body = r#"{"error":{"reason":"QUOTA_EXCEEDED"}}"#;
            write!(stream, "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
        });
        let auth = super::Auth {
            access: "test".into(),
            refresh: None,
            expires: Instant::now() + Duration::from_secs(60),
        };
        let error = super::request(&auth, "GET", &format!("http://{address}/")).unwrap_err();
        assert!(error.message.contains("квота") || error.message.contains("квоту"));
        server.join().unwrap();
    }
    #[test]
    fn windows_encryption_round_trip() {
        let original = b"test refresh token: not a real credential";
        let protected = super::protect_data(original, true).unwrap();
        assert!(!protected
            .windows(original.len())
            .any(|part| part == original));
        assert_eq!(super::protect_data(&protected, false).unwrap(), original);
    }

    #[test]
    fn library_mutations_send_empty_body_length() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            thread,
            time::{Duration, Instant},
        };
        for method in ["PUT", "DELETE"] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 2048];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let size = stream.read(&mut buffer).unwrap();
                    assert!(size > 0);
                    request.extend_from_slice(&buffer[..size]);
                }
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
                String::from_utf8(request).unwrap()
            });
            let auth = super::Auth {
                access: "test".into(),
                refresh: None,
                expires: Instant::now() + Duration::from_secs(60),
            };
            let url = format!("http://{}/me/library?uris=spotify%3Atrack%3Atest", address);
            assert!(super::request(&auth, method, &url).is_ok());
            let wire = server.join().unwrap().to_ascii_lowercase();
            assert!(
                wire.contains("content-length: 0\r\n"),
                "missing zero length for {}",
                method
            );
        }
    }

    #[test]
    fn creates_log_in_local_app_data() {
        super::diagnostic("diagnostic test");
        let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap())
            .join("WindowIsland")
            .join("logs")
            .join("spotify.log");
        assert!(
            path.is_file(),
            "diagnostic file was not created at {}",
            path.display()
        );
    }
}
