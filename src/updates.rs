use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read, Seek, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use url::Url;
use winit::event_loop::EventLoopProxy;

const REPO: &str = "Mintflavored/window-island";
const MAX_INSTALLER: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(super) struct Release {
    pub version: String,
    pub notes: Vec<String>,
    size: u64,
    sha256: String,
}

impl Release {
    pub fn preview() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").into(),
            notes: include_str!("../CHANGELOG.md")
                .split("\n## ")
                .skip(1)
                .filter_map(|section| {
                    section
                        .split_once('\n')
                        .map(|(_, body)| release_notes(body))
                })
                .find(|notes| !notes.is_empty())
                .unwrap_or_default(),
            size: 0,
            sha256: String::new(),
        }
    }

    fn asset_name(&self) -> String {
        format!("WindowIsland-Setup-{}-x64.exe", self.version)
    }

    pub fn page(&self) -> String {
        format!("https://github.com/{REPO}/releases/tag/v{}", self.version)
    }

    fn installer_url(&self) -> String {
        format!(
            "https://github.com/{REPO}/releases/download/v{}/{}",
            self.version,
            self.asset_name()
        )
    }
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    size: u64,
    state: String,
    digest: Option<String>,
    browser_download_url: String,
}

fn version_parts(value: &str) -> Option<(u32, u32, u32)> {
    let mut parts = value.split('.');
    let mut part = || -> Option<u32> {
        let value = parts.next()?;
        if value.is_empty()
            || (value.len() > 1 && value.starts_with('0'))
            || !value.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        value.parse().ok()
    };
    let version = (part()?, part()?, part()?);
    parts.next().is_none().then_some(version)
}

fn newer(version: &str, installed: &str) -> bool {
    version_parts(version)
        .zip(version_parts(installed))
        .is_some_and(|(new, old)| new > old)
}

fn release_notes(markdown: &str) -> Vec<String> {
    let mut notes = Vec::new();
    let mut heading = None;
    let mut fenced = false;
    let mut comment = false;
    for raw in markdown.lines() {
        let line = raw.trim();
        if comment || line.starts_with("<!--") {
            comment = !line.contains("-->");
            continue;
        }
        if line.starts_with("\x60\x60\x60") || line.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || line.is_empty() || line == "---" || line.starts_with("**Full Changelog**") {
            continue;
        }
        if line.starts_with('#') {
            let title = line.trim_start_matches('#').trim();
            // The panel already names the release. Preserve the section headings.
            heading = (!title.is_empty()
                && !matches!(
                    title,
                    "Что нового" | "Изменения" | "В разработке" | "Changelog"
                )
                && !title.starts_with("Window Island")
                && version_parts(title.trim_start_matches('v')).is_none())
            .then(|| clean_note(title));
            continue;
        }
        let item = line.strip_prefix("- ").or_else(|| line.strip_prefix("* "));
        let text = clean_note(item.unwrap_or(line));
        if text.is_empty() {
            continue;
        }
        if let Some(title) = heading.take().filter(|title| !title.is_empty()) {
            if notes.len() + 2 > 48 {
                break;
            }
            notes.push(format!("## {title}"));
        }
        notes.push(if item.is_some() {
            format!("- {text}")
        } else {
            text
        });
        if notes.len() >= 48 {
            break;
        }
    }
    notes
}

fn clean_note(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() && *ch != '\u{60}' && *ch != '*')
        .take(240)
        .collect()
}

fn parse_release(raw: GitHubRelease, installed: &str) -> Option<Release> {
    let version = raw.tag_name.strip_prefix('v')?;
    if raw.draft || raw.prerelease || !newer(version, installed) {
        return None;
    }
    let mut release = Release {
        version: version.into(),
        notes: raw.body.as_deref().map(release_notes).unwrap_or_default(),
        size: 0,
        sha256: String::new(),
    };
    let asset = raw.assets.into_iter().find(|asset| {
        asset.name == release.asset_name()
            && asset.browser_download_url == release.installer_url()
            && asset.state == "uploaded"
            && (1..=MAX_INSTALLER).contains(&asset.size)
    })?;
    let digest = asset.digest.as_deref()?.strip_prefix("sha256:")?;
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    release.size = asset.size;
    release.sha256 = digest.to_ascii_lowercase();
    Some(release)
}

pub(super) enum Message {
    Available(Release),
    Progress(u8),
    Retrying,
    Prepared(String),
    Failed(&'static str),
}

pub(super) struct Service {
    requests: mpsc::Sender<Release>,
    pub events: mpsc::Receiver<Message>,
}

impl Service {
    pub fn start(proxy: EventLoopProxy<()>) -> Self {
        let (send, requests) = mpsc::channel::<Release>();
        let (events, receive) = mpsc::channel();
        thread::spawn(move || {
            let publish = |message| {
                if events.send(message).is_ok() {
                    let _ = proxy.send_event(());
                }
            };
            clean_abandoned_downloads();
            let mut next = Instant::now() + Duration::from_secs(5);
            let mut announced = None;
            loop {
                match requests.recv_timeout(next.saturating_duration_since(Instant::now())) {
                    Ok(release) => {
                        match prepare(
                            release,
                            |percent| publish(Message::Progress(percent)),
                            || publish(Message::Retrying),
                        ) {
                            Ok(id) => publish(Message::Prepared(id)),
                            Err(error) => publish(Message::Failed(error)),
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        next = Instant::now()
                            + match check_release() {
                                Ok(release) => {
                                    if let Some(release) =
                                        release.filter(|item| announced.as_ref() != Some(item))
                                    {
                                        announced = Some(release.clone());
                                        publish(Message::Available(release));
                                    }
                                    Duration::from_secs(30 * 60)
                                }
                                Err(_) => Duration::from_secs(5 * 60),
                            };
                    }
                }
            }
        });
        Self {
            requests: send,
            events: receive,
        }
    }

    pub fn download(&self, release: Release) -> bool {
        self.requests.send(release).is_ok()
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(6))
        .timeout_read(Duration::from_secs(20))
        .build()
}

fn check_release() -> Result<Option<Release>, &'static str> {
    fetch_release("latest", env!("CARGO_PKG_VERSION"))
}

fn fetch_release(reference: &str, installed: &str) -> Result<Option<Release>, &'static str> {
    let endpoint = format!("https://api.github.com/repos/{REPO}/releases/{reference}");
    let response = agent()
        .get(&endpoint)
        .set("User-Agent", "Window-Island-Updater")
        .set("Accept", "application/vnd.github+json")
        .set("Cache-Control", "no-cache")
        .call()
        .map_err(|_| "Не удалось проверить обновления")?;
    release_from_response(response, installed)
}

fn match_staged_release(staged: &Release, published: Release) -> io::Result<Release> {
    if published.version != staged.version
        || published.size != staged.size
        || published.sha256 != staged.sha256
    {
        return Err(io::Error::other(
            "Staged update differs from the published release",
        ));
    }
    Ok(published)
}

fn published_release(staged: &Release, installed: &str) -> io::Result<Release> {
    if !newer(&staged.version, installed) {
        return Err(io::Error::other("Target version is invalid or not newer"));
    }
    let published = fetch_release(&format!("tags/v{}", staged.version), installed)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("Published update installer is unavailable"))?;
    match_staged_release(staged, published)
}

fn release_from_response(
    response: ureq::Response,
    installed: &str,
) -> Result<Option<Release>, &'static str> {
    let raw = serde_json::from_reader(response.into_reader().take(1024 * 1024))
        .map_err(|_| "Не удалось прочитать релиз")?;
    Ok(parse_release(raw, installed))
}

fn trusted_download(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}

fn request_download(agent: &ureq::Agent, url: &Url) -> Result<ureq::Response, &'static str> {
    let request = || {
        agent
            .get(url.as_str())
            .set("User-Agent", "Window-Island-Updater")
            .call()
    };
    let mut result = request();
    for delay in [250, 750] {
        let retry = match &result {
            Err(ureq::Error::Transport(error)) => matches!(
                error.kind(),
                ureq::ErrorKind::ConnectionFailed
                    | ureq::ErrorKind::Dns
                    | ureq::ErrorKind::Io
                    | ureq::ErrorKind::BadStatus
            ),
            Err(ureq::Error::Status(status, _)) => matches!(status, 408 | 500 | 502 | 503 | 504),
            Ok(_) => false,
        };
        if !retry {
            break;
        }
        thread::sleep(Duration::from_millis(delay));
        result = request();
    }
    result.map_err(|error| {
        let detail = match &error {
            ureq::Error::Status(status, _) => format!("HTTP {status}"),
            ureq::Error::Transport(error) => format!("{:?}", error.kind()),
        };
        // Log the host and failure class without the signed query in CDN redirects.
        super::log_island_exit(
            &format!(
                "update download from {} failed: {detail}",
                url.host_str().unwrap_or_default()
            ),
            None,
        );
        "Не удалось скачать обновление"
    })
}

fn download_response(release: &Release) -> Result<ureq::Response, &'static str> {
    let mut url =
        Url::parse(&release.installer_url()).map_err(|_| "Ссылка на обновление повреждена")?;
    let agent = agent();
    for _ in 0..5 {
        if !trusted_download(&url) {
            break;
        }
        let response = request_download(&agent, &url)?;
        match response.status() {
            200 => return Ok(response),
            301 | 302 | 303 | 307 | 308 => {
                let target = response
                    .header("Location")
                    .ok_or("Ссылка на обновление повреждена")?;
                url = url
                    .join(target)
                    .map_err(|_| "Ссылка на обновление повреждена")?;
            }
            _ => break,
        }
    }
    Err("Ссылка на обновление повреждена")
}

fn stage(id: &str) -> io::Result<PathBuf> {
    if id.len() != 24 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(io::Error::other("Invalid update folder"));
    }
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|path| path.join("WindowIsland").join("updates").join(id))
        .ok_or_else(|| io::Error::other("LocalAppData unavailable"))
}

#[derive(Deserialize, Serialize)]
struct Plan {
    executable: PathBuf,
    release: Release,
}

#[derive(Debug, PartialEq, Eq)]
enum TransferError {
    Interrupted,
    Size,
    Digest,
    Write,
}

impl TransferError {
    fn message(self) -> &'static str {
        match self {
            Self::Interrupted => "Скачивание прервалось",
            Self::Size => "Размер обновления не совпал",
            Self::Digest => "Проверка обновления не прошла",
            Self::Write => "Не удалось записать обновление",
        }
    }
}

fn stream_installer(
    mut body: impl Read,
    mut file: impl Write,
    release: &Release,
    mut progress: impl FnMut(u8),
) -> Result<(), TransferError> {
    let mut total = 0;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut last = 0;
    loop {
        let read = body
            .read(&mut buffer)
            .map_err(|_| TransferError::Interrupted)?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > release.size {
            return Err(TransferError::Size);
        }
        file.write_all(&buffer[..read])
            .map_err(|_| TransferError::Write)?;
        hash.update(&buffer[..read]);
        let current = (total * 100 / release.size).min(99) as u8;
        if last != current {
            progress(current);
            last = current;
        }
    }
    if total < release.size {
        return Err(TransferError::Interrupted);
    }
    if format!("{:x}", hash.finalize()) != release.sha256 {
        return Err(TransferError::Digest);
    }
    Ok(())
}

fn prepare(
    release: Release,
    mut progress: impl FnMut(u8),
    mut retrying: impl FnMut(),
) -> Result<String, &'static str> {
    let fail = "Не удалось подготовить обновление";
    let executable = env::current_exe().map_err(|_| fail)?;
    let mut random = [0; 12];
    getrandom::fill(&mut random).map_err(|_| fail)?;
    let id = random
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let folder = stage(&id).map_err(|_| fail)?;
    fs::create_dir_all(folder.parent().ok_or(fail)?).map_err(|_| fail)?;
    fs::create_dir(&folder).map_err(|_| fail)?;
    let result = (|| {
        let path = folder.join("setup.exe");
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .map_err(|_| fail)?;
        for attempt in 0..3 {
            file.set_len(0).map_err(|_| fail)?;
            file.rewind().map_err(|_| fail)?;
            let response = download_response(&release)?;
            match stream_installer(response.into_reader(), &mut file, &release, &mut progress) {
                Ok(()) => break,
                Err(TransferError::Interrupted) if attempt < 2 => {
                    retrying();
                    thread::sleep(Duration::from_millis(500 * (attempt + 1)));
                }
                Err(error) => return Err(error.message()),
            }
        }
        file.sync_all().map_err(|_| fail)?;
        let plan = serde_json::to_vec(&Plan {
            executable,
            release,
        })
        .map_err(|_| fail)?;
        fs::write(folder.join("plan.json"), plan).map_err(|_| fail)?;
        Ok(id)
    })();
    if result.is_err() {
        discard(&folder);
    }
    result
}

fn read_plan(folder: &Path) -> io::Result<Plan> {
    let file = fs::File::open(folder.join("plan.json"))?;
    serde_json::from_reader(file.take(160 * 1024)).map_err(io::Error::other)
}

fn verify_installer(file: &Path, release: &Release) -> io::Result<fs::File> {
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

    // Prevent replacement or writes between verification and process startup.
    let mut input = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(file)?;
    if input.metadata()?.len() != release.size || !(1..=MAX_INSTALLER).contains(&release.size) {
        return Err(io::Error::other("Installer size mismatch"));
    }
    let mut hash = Sha256::new();
    io::copy(&mut input, &mut hash)?;
    if format!("{:x}", hash.finalize()) != release.sha256 {
        return Err(io::Error::other("Installer digest mismatch"));
    }
    Ok(input)
}

pub(super) fn launch_helper(id: &str) -> io::Result<()> {
    let folder = stage(id)?;
    let helper = folder.join("update-helper.exe");
    fs::copy(env::current_exe()?, &helper)?;
    Command::new(helper)
        .arg("--apply-release")
        .arg(id)
        .arg(std::process::id().to_string())
        .spawn()?;
    Ok(())
}

pub(super) fn apply_release(id: &str, parent_pid: u32) -> io::Result<()> {
    let folder = stage(id)?;
    if env::current_exe()?.canonicalize()? != folder.join("update-helper.exe").canonicalize()? {
        return Err(io::Error::other("Updater is outside its staging folder"));
    }
    let plan = read_plan(&folder)?;
    if !crate::wait_for_previous_instance(parent_pid) {
        return Err(io::Error::other("Previous version is still running"));
    }
    let result = install(&folder, &plan);
    let status = if result.is_ok() {
        "--updated"
    } else {
        "--update-failed"
    };
    let _ = fs::remove_file(folder.join("setup.exe"));
    let restart = Command::new(&plan.executable).arg(status).arg(id).spawn();
    result.and(restart.map(|_| ()))
}

fn install(folder: &Path, plan: &Plan) -> io::Result<()> {
    let release = published_release(&plan.release, env!("CARGO_PKG_VERSION"))?;
    let installer = folder.join("setup.exe");
    let _verified_file = verify_installer(&installer, &release)?;
    let directory = plan
        .executable
        .parent()
        .ok_or_else(|| io::Error::other("Missing install folder"))?;
    let mut argument = std::ffi::OsString::from("/DIR=");
    argument.push(directory);
    let mut setup_log = std::ffi::OsString::from("/LOG=");
    setup_log.push(folder.join("setup.log"));
    let status = Command::new(installer)
        .args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/NOCLOSEAPPLICATIONS",
            "/SP-",
        ])
        .arg(argument)
        .arg(setup_log)
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!("Setup failed: {status}")));
    }
    let _ = fs::remove_file(folder.join("setup.log"));
    Ok(())
}

pub(super) enum ResultNotice {
    Installed(Release),
    Failed(Option<Release>),
}

pub(super) fn take_notice(id: &str, success: bool) -> Option<ResultNotice> {
    let folder = stage(id).ok()?;
    let plan = read_plan(&folder).ok()?;
    let _ = fs::remove_file(folder.join("plan.json"));
    thread::spawn(move || {
        // The helper may still hold its own executable open while the app restarts.
        for _ in 0..20 {
            discard(&folder);
            if !folder.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    });
    let installed = success && plan.release.version == env!("CARGO_PKG_VERSION");
    Some(if installed {
        ResultNotice::Installed(plan.release)
    } else {
        ResultNotice::Failed(
            newer(&plan.release.version, env!("CARGO_PKG_VERSION")).then_some(plan.release),
        )
    })
}

fn clean_abandoned_downloads() {
    let Ok(sample) = stage("000000000000000000000000") else {
        return;
    };
    let Some(root) = sample.parent() else {
        return;
    };
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let filename = entry.file_name();
        let Some(id) = filename.to_str() else {
            continue;
        };
        if stage(id).is_ok()
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|time| {
                    time.elapsed()
                        .is_ok_and(|age| age > Duration::from_secs(86_400))
                })
        {
            discard(&entry.path());
        }
    }
}

fn discard(folder: &Path) {
    for name in ["setup.exe", "update-helper.exe", "plan.json"] {
        let _ = fs::remove_file(folder.join(name));
    }
    let _ = fs::remove_dir(folder);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> GitHubRelease {
        let asset = "WindowIsland-Setup-0.10.0-x64.exe";
        GitHubRelease {
            tag_name: "v0.10.0".into(),
            draft: false,
            prerelease: false,
            body: Some("## Что нового\n- Новый экран".into()),
            assets: vec![GitHubAsset {
                name: asset.into(),
                size: 100,
                state: "uploaded".into(),
                digest: Some(format!("sha256:{}", "ab".repeat(32))),
                browser_download_url: format!(
                    "https://github.com/{REPO}/releases/download/v0.10.0/{asset}"
                ),
            }],
        }
    }

    #[test]
    fn only_a_newer_verified_stable_release_is_offered() {
        assert!(parse_release(fixture(), "0.9.9").is_some());
        assert!(parse_release(fixture(), "0.10.0").is_none());
        assert!(parse_release(fixture(), "0.11.0").is_none());
        let mut prerelease = fixture();
        prerelease.prerelease = true;
        assert!(parse_release(prerelease, "0.9.9").is_none());
        let mut unverified = fixture();
        unverified.assets[0].digest = None;
        assert!(parse_release(unverified, "0.9.9").is_none());
        let mut redirected = fixture();
        redirected.assets[0].browser_download_url = "https://example.com/installer.exe".into();
        assert!(parse_release(redirected, "0.9.9").is_none());
    }

    #[test]
    #[ignore = "downloads the current public Windows installer from GitHub without running it"]
    fn public_release_download_passes_integrity_check() {
        let endpoint = format!("https://api.github.com/repos/{REPO}/releases/latest");
        let response = agent()
            .get(&endpoint)
            .set("User-Agent", "Window-Island-Updater")
            .call()
            .expect("public release metadata");
        let release = release_from_response(response, "0.0.0")
            .unwrap()
            .expect("published installer");
        let id = prepare(release.clone(), |_| {}, || {}).expect("prepare official installer");
        let folder = stage(&id).unwrap();
        let verified = published_release(&release, "0.0.0")
            .and_then(|published| verify_installer(&folder.join("setup.exe"), &published))
            .is_ok();
        discard(&folder);
        assert!(verified);
        eprintln!("Verified {} ({} bytes)", release.asset_name(), release.size);
    }

    #[test]
    fn requires_a_matching_published_installer_but_allows_edited_release_notes() {
        let staged = parse_release(fixture(), "0.9.9").unwrap();
        let mut published = staged.clone();
        published.notes.push("Edited on GitHub".into());
        assert_eq!(
            match_staged_release(&staged, published.clone())
                .unwrap()
                .notes,
            published.notes
        );

        let mut changed = published.clone();
        changed.sha256 = "11".repeat(32);
        assert!(match_staged_release(&staged, changed).is_err());
        let mut changed = published.clone();
        changed.size += 1;
        assert!(match_staged_release(&staged, changed).is_err());
        published.version = "0.11.0".into();
        assert!(match_staged_release(&staged, published).is_err());
    }

    #[test]
    fn keeps_changelog_structure_and_ignores_release_boilerplate() {
        let markdown = "# Window Island 1.2.3\n### Новое\n- **Новый** режим\n\
                        ### Пустой раздел\n### Исправления\n* Исправлен таймер\n\
                        <!-- комментарий\nскрытая строка\n-->\n\
                        ```text\nкоманда\n```\n**Full Changelog**: https://example.com";
        assert_eq!(
            release_notes(markdown),
            [
                "## Новое",
                "- Новый режим",
                "## Исправления",
                "- Исправлен таймер"
            ]
        );
        assert_eq!(
            release_notes("## Что нового\n- Прошлый релиз"),
            ["- Прошлый релиз"]
        );
    }

    #[test]
    fn identifies_interrupted_and_invalid_installer_downloads() {
        let bytes = b"example";
        let mut release = parse_release(fixture(), "0.9.9").unwrap();
        release.size = bytes.len() as u64;
        release.sha256 = format!("{:x}", Sha256::digest(bytes));
        let mut received = Vec::new();
        let mut progress = Vec::new();
        assert_eq!(
            stream_installer(&bytes[..3], &mut received, &release, |_| {}),
            Err(TransferError::Interrupted)
        );
        received.clear();
        assert_eq!(
            stream_installer(&bytes[..], &mut received, &release, |value| progress
                .push(value)),
            Ok(())
        );
        assert_eq!(received, bytes);
        assert_eq!(progress, [99]);
        assert_eq!(
            stream_installer(&b"corrupt"[..], io::sink(), &release, |_| {}),
            Err(TransferError::Digest)
        );
        assert_eq!(
            stream_installer(&b"oversize"[..], io::sink(), &release, |_| {}),
            Err(TransferError::Size)
        );
    }

    #[test]
    fn download_redirects_require_an_exact_github_https_host() {
        for url in [
            "http://github.com/installer.exe",
            "https://github.com.example.com/installer.exe",
            "https://user@github.com/installer.exe",
            "https://github.com:444/installer.exe",
        ] {
            assert!(!trusted_download(&Url::parse(url).unwrap()));
        }
        assert!(trusted_download(
            &Url::parse("https://release-assets.githubusercontent.com/payload").unwrap()
        ));
    }
}
