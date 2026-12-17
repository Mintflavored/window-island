use std::{
    collections::HashMap,
    ffi::OsString,
    fs::{self, Metadata, OpenOptions},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::mpsc::Sender,
    thread,
    time::{Duration, Instant},
};

use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        Storage::FileSystem::{
            FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
        },
        System::{Com::CoTaskMemFree, Threading::WaitForSingleObject},
        UI::Shell::{
            FOLDERID_Downloads, SHGetKnownFolderPath, SHOpenFolderAndSelectItems,
            SHParseDisplayName, KF_FLAG_DEFAULT,
        },
    },
};

const CONFIRM_TRANSFER: Duration = Duration::from_millis(550);
const SETTLE: Duration = Duration::from_millis(1100);
const BROWSER_PARTIALS: [&str; 4] = ["crdownload", "part", "download", "opdownload"];

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
struct Stamp {
    bytes: u64,
    modified: u64,
}

impl Stamp {
    fn new(metadata: &Metadata) -> Self {
        Self {
            bytes: metadata.len(),
            modified: metadata.last_write_time(),
        }
    }
}

struct Pending {
    stamp: Stamp,
    since: Instant,
}

fn is_partial(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            BROWSER_PARTIALS.iter().chain(["tmp", "aria2"].iter())
                .any(|suffix| ext.eq_ignore_ascii_case(suffix))
        })
}

#[derive(Clone, PartialEq, Eq)]
pub struct Transfer {
    pub path: PathBuf,
    pub bytes: u64,
}

pub enum Event {
    Progress { active: Vec<Transfer>, canceled: Vec<PathBuf> },
    Completed(PathBuf),
    PhoneFile(PathBuf),
}

fn transfer_destination(path: &Path) -> Option<PathBuf> {
    let suffix = path.extension()?.to_str()?;
    BROWSER_PARTIALS.iter()
        .any(|ext| suffix.eq_ignore_ascii_case(ext))
        .then(|| path.with_extension(""))
}

struct TrackedTransfer {
    transfer: Transfer,
    started: Instant,
}

fn update_transfers(
    previous: &HashMap<PathBuf, Stamp>,
    current: &HashMap<PathBuf, Stamp>,
    tracked: &mut HashMap<PathBuf, TrackedTransfer>,
    now: Instant,
) -> Vec<Transfer> {
    tracked.retain(|path, _| current.get(path).is_some_and(|stamp| stamp.bytes > 0));
    for (path, stamp) in current {
        if let Some(entry) = tracked.get_mut(path) {
            entry.transfer.bytes = stamp.bytes;
        } else if stamp.bytes > 0 && previous.get(path).is_none_or(|old| old.bytes != stamp.bytes) {
            if let Some(destination) = transfer_destination(path) {
                tracked.insert(
                    path.clone(),
                    TrackedTransfer {
                        transfer: Transfer { path: destination, bytes: stamp.bytes },
                        started: now,
                    },
                );
            }
        }
    }
    let mut transfers: Vec<_> = tracked.values()
        .filter(|entry| now.duration_since(entry.started) >= CONFIRM_TRANSFER)
        .map(|entry| entry.transfer.clone())
        .collect();
    transfers.sort_by(|a, b| a.path.cmp(&b.path).then(a.bytes.cmp(&b.bytes)));
    transfers
}

fn snapshot(folder: &Path) -> Option<HashMap<PathBuf, Stamp>> {
    let mut files = HashMap::new();
    for entry in fs::read_dir(folder).ok()?.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_file()) {
            if let Ok(metadata) = entry.metadata() {
                files.insert(path, Stamp::new(&metadata));
            }
        }
    }
    Some(files)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Folder {
    Downloads,
    PhoneInbox,
}

impl Folder {
    fn accepts(self, path: &Path) -> bool {
        match self {
            Self::Downloads => !is_partial(path),
            Self::PhoneInbox => path.file_name()
                .is_some_and(|name| !name.to_string_lossy().starts_with('.')),
        }
    }
}

struct PhoneReceipts {
    path: PathBuf,
    files: HashMap<PathBuf, Stamp>,
    dirty: bool,
}

impl PhoneReceipts {
    fn open(folder: &Path, current: &HashMap<PathBuf, Stamp>) -> Self {
        let path = folder.with_file_name("phone-inbox-seen.json");
        let previous = fs::read(&path).ok().and_then(|data| {
            serde_json::from_slice::<Vec<(OsString, Stamp)>>(&data).ok()
        });
        let mut receipts = Self {
            path,
            dirty: previous.is_none(),
            files: match previous {
                Some(files) => files.into_iter().map(|(name, stamp)| (folder.join(name), stamp)).collect(),
                // Existing files may already have been dismissed by a version that kept no history.
                None => current.iter()
                    .filter(|(path, _)| Folder::PhoneInbox.accepts(path))
                    .map(|(path, &stamp)| (path.clone(), stamp))
                    .collect(),
            },
        };
        receipts.flush();
        receipts
    }

    fn record(&mut self, path: PathBuf, stamp: Stamp) {
        self.files.insert(path, stamp);
        self.dirty = true;
    }

    fn retain_present(&mut self, current: &HashMap<PathBuf, Stamp>) {
        let count = self.files.len();
        self.files.retain(|path, _| current.contains_key(path));
        self.dirty |= count != self.files.len();
    }

    fn flush(&mut self) {
        if !self.dirty {
            return;
        }
        let records: Vec<_> = self.files.iter()
            .filter_map(|(path, &stamp)| path.file_name().map(|name| (name, stamp)))
            .collect();
        let Ok(data) = serde_json::to_vec(&records) else { return };
        let temporary = self.path.with_extension("tmp");
        if fs::write(&temporary, data).and_then(|()| fs::rename(&temporary, &self.path)).is_ok() {
            self.dirty = false;
        }
    }
}

fn update_pending(
    previous: &HashMap<PathBuf, Stamp>,
    current: &HashMap<PathBuf, Stamp>,
    pending: &mut HashMap<PathBuf, Pending>,
    now: Instant,
    folder: Folder,
) {
    pending.retain(|path, _| current.contains_key(path));
    if folder == Folder::Downloads {
        // A browser can replace an existing destination without a gap between snapshots.
        for partial in previous.keys().filter(|path| !current.contains_key(*path)) {
            let Some(path) = transfer_destination(partial) else { continue };
            if let Some(&stamp) = current.get(&path) {
                if folder.accepts(&path) && previous.get(&path) != Some(&stamp) {
                    pending.insert(path, Pending { stamp, since: now });
                }
            }
        }
    }
    for (path, &stamp) in current {
        if !folder.accepts(path) {
            continue;
        }
        if let Some(candidate) = pending.get_mut(path) {
            if candidate.stamp != stamp {
                *candidate = Pending { stamp, since: now };
            }
        } else if !previous.contains_key(path)
            || (folder == Folder::PhoneInbox && previous.get(path) != Some(&stamp))
            || (stamp.bytes > 0 && previous.get(path).is_some_and(|old| old.bytes == 0))
        {
            pending.insert(path.clone(), Pending { stamp, since: now });
        }
    }
}

fn ready(path: &Path, candidate: &Pending, now: Instant, folder: Folder) -> bool {
    if now.duration_since(candidate.since) < SETTLE {
        return false;
    }
    if folder == Folder::Downloads {
        // Browsers can reserve the final name with an empty file before writing a partial.
        if candidate.stamp.bytes == 0 || BROWSER_PARTIALS.iter().chain(["aria2"].iter()).any(|ext| {
            let mut name = path.as_os_str().to_os_string();
            name.push(".");
            name.push(ext);
            Path::new(&name).exists()
        }) {
            return false;
        }
    }
    // Allow readers and renames while refusing a file still open for writing.
    OpenOptions::new()
        .read(true)
        .share_mode(0x01 | 0x04)
        .open(path)
        .and_then(|file| file.metadata())
        .is_ok_and(|metadata| Stamp::new(&metadata) == candidate.stamp)
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn downloads_folder() -> windows::core::Result<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None)?;
        let folder = OsString::from_wide(path.as_wide()).into();
        CoTaskMemFree(Some(path.0.cast()));
        Ok(folder)
    }
}

pub fn start(tx: Sender<Event>, proxy: winit::event_loop::EventLoopProxy<()>) {
    let phone = std::env::var_os("LOCALAPPDATA")
        .map(|local| PathBuf::from(local).join("WindowIsland").join("iPhone"));
    if let Some(folder) = phone {
        let tx = tx.clone();
        let proxy = proxy.clone();
        thread::spawn(move || {
            retry_watch(|| Some(folder.clone()), Folder::PhoneInbox, tx, proxy);
        });
    }
    thread::spawn(move || {
        retry_watch(|| downloads_folder().ok(), Folder::Downloads, tx, proxy);
    });
}

fn retry_watch(
    folder: impl Fn() -> Option<PathBuf>,
    kind: Folder,
    tx: Sender<Event>,
    proxy: winit::event_loop::EventLoopProxy<()>,
) {
    loop {
        if let Some(path) = folder() {
            if !watch(&path, kind, |event| tx.send(event).is_ok() && proxy.send_event(()).is_ok()) {
                return;
            }
        }
        thread::sleep(Duration::from_secs(5));
    }
}

// Return true when the folder needs to be watched again, false when the UI has closed.
fn watch(folder: &Path, kind: Folder, mut publish: impl FnMut(Event) -> bool) -> bool {
    let folder_wide = wide(folder);
    let watcher = unsafe {
        FindFirstChangeNotificationW(
            PCWSTR(folder_wide.as_ptr()),
            false,
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE,
        )
    };
    let Ok(watcher) = watcher else { return true };
    let retry = 'watch: {
        let Some(mut previous) = snapshot(folder) else {
            break 'watch true;
        };
        let mut pending = HashMap::new();
        let mut receipts = (kind == Folder::PhoneInbox).then(|| PhoneReceipts::open(folder, &previous));
        if let Some(saved) = &receipts {
            update_pending(&saved.files, &previous, &mut pending, Instant::now(), kind);
        }
        let mut active = HashMap::new();
        let mut last_transfers: Vec<Transfer> = Vec::new();
        let mut confirming = false;
        let mut next_scan = Instant::now();
        loop {
            // Wake once to confirm real data even if the connection has paused.
            let timeout = if pending.is_empty() && !confirming { u32::MAX } else { 550 };
            let result = unsafe { WaitForSingleObject(watcher, timeout) };
            if result == WAIT_OBJECT_0 {
                // File writes can signal every few milliseconds. Rearm after
                // coalescing so writes during the snapshot still trigger a scan.
                let wait = next_scan.saturating_duration_since(Instant::now());
                if !wait.is_zero() { thread::sleep(wait); }
                if unsafe { FindNextChangeNotification(watcher) }.is_err() {
                    break;
                }
            } else if result != WAIT_TIMEOUT {
                break;
            }
            next_scan = Instant::now() + Duration::from_millis(80);
            let Some(current) = snapshot(folder) else {
                break;
            };
            let now = Instant::now();
            update_pending(&previous, &current, &mut pending, now, kind);
            let transfers = if kind == Folder::Downloads {
                update_transfers(&previous, &current, &mut active, now)
            } else {
                Vec::new()
            };
            confirming = transfers.len() < active.len();
            if let Some(saved) = &mut receipts {
                saved.retain_present(&current);
            }
            previous = current;
            if transfers != last_transfers {
                let canceled = last_transfers.iter()
                    .filter(|old| {
                        !transfers.iter().any(|entry| entry.path == old.path)
                            && pending.get(&old.path).is_none_or(|entry| entry.stamp.bytes == 0)
                    })
                    .map(|old| old.path.clone())
                    .collect();
                last_transfers = transfers.clone();
                if !publish(Event::Progress { active: transfers, canceled }) {
                    break 'watch false;
                }
            }
            // Stale placeholders can linger after an interrupted download.
            let mut finished = Vec::new();
            pending.retain(|path, candidate| {
                if ready(path, candidate, now, kind) {
                    finished.push((candidate.stamp.modified, path.clone()));
                    return true;
                }
                now.duration_since(candidate.since) < Duration::from_secs(120)
            });
            finished.sort_unstable();
            for (_, path) in finished {
                let Some(candidate) = pending.remove(&path) else { continue };
                if let Some(saved) = &mut receipts {
                    if !publish(Event::PhoneFile(path.clone())) {
                        break 'watch false;
                    }
                    saved.record(path, candidate.stamp);
                    saved.flush();
                } else if !publish(Event::Completed(path)) {
                    break 'watch false;
                }
            }
            if let Some(saved) = &mut receipts {
                saved.flush();
            }
        }
        last_transfers.is_empty() || publish(Event::Progress {
            active: Vec::new(),
            canceled: last_transfers.into_iter().map(|transfer| transfer.path).collect(),
        })
    };
    let _ = unsafe { FindCloseChangeNotification(watcher) };
    retry
}

pub fn show_in_folder(path: &Path) -> bool {
    let filename = wide(path);
    let Ok(_com) = wmi::COMLibrary::without_security() else {
        return false;
    };
    unsafe {
        let mut item = std::ptr::null_mut();
        if SHParseDisplayName(PCWSTR(filename.as_ptr()), None, &mut item, 0, None).is_err() {
            return false;
        }
        let result = SHOpenFolderAndSelectItems(item, None, 0).is_ok();
        CoTaskMemFree(Some(item.cast()));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn replacing_download_is_distinct_from_cancel_and_ordinary_edit() {
        let path = PathBuf::from("music.zip");
        let old = Stamp { bytes: 42, modified: 1 };
        let new = Stamp { bytes: 42, modified: 2 };
        let before = HashMap::from([(path.clone(), old), (PathBuf::from("music.zip.crdownload"), new)]);
        let canceled = HashMap::from([(path.clone(), old)]);
        let after = HashMap::from([(path.clone(), new)]);
        let mut pending = HashMap::new();
        let now = Instant::now();
        update_pending(&before, &canceled, &mut pending, now, Folder::Downloads);
        update_pending(&canceled, &after, &mut pending, now, Folder::Downloads);
        assert!(pending.is_empty());
        update_pending(&before, &after, &mut pending, now, Folder::Downloads);
        assert_eq!(pending[&path].stamp.modified, 2);
        pending.clear();
        let empty = HashMap::from([(path.clone(), Stamp { bytes: 0, ..old })]);
        update_pending(&empty, &after, &mut pending, now, Folder::Downloads);
        assert!(pending.contains_key(&path));
    }

    #[test]
    fn reports_changed_browser_transfers_without_reporting_stale_temporary_files() {
        let path = PathBuf::from("archive.zip.crdownload");
        let stale = PathBuf::from("old.txt.part");
        let initial = Stamp {
            bytes: 12,
            modified: 0,
        };
        let previous = HashMap::from([(stale.clone(), initial)]);
        let current = HashMap::from([(stale, initial), (path.clone(), initial)]);
        let mut active = HashMap::new();
        let now = Instant::now();
        assert!(update_transfers(&previous, &current, &mut active, now).is_empty());
        let confirmed = now + CONFIRM_TRANSFER;
        let transfers = update_transfers(&current, &current, &mut active, confirmed);
        assert_eq!(transfers.len(), 1);
        assert_eq!(transfers[0].path, Path::new("archive.zip"));
        let grown = HashMap::from([(
            path,
            Stamp {
                bytes: 40,
                ..initial
            },
        )]);
        assert_eq!(update_transfers(&current, &grown, &mut active, confirmed)[0].bytes, 40);
        assert!(update_transfers(&grown, &HashMap::new(), &mut active, confirmed).is_empty());
    }

    #[test]
    fn canceled_save_dialog_does_not_publish_a_transfer() {
        let path = PathBuf::from("archive.zip.crdownload");
        let reserved = HashMap::from([(path.clone(), Stamp { bytes: 0, modified: 0 })]);
        let written = HashMap::from([(path, Stamp { bytes: 30, modified: 0 })]);
        let empty = HashMap::new();
        let mut active = HashMap::new();
        let now = Instant::now();
        let prompt_closed = now + CONFIRM_TRANSFER * 2;

        assert!(update_transfers(&empty, &reserved, &mut active, now).is_empty());
        assert!(active.is_empty());
        assert!(update_transfers(&reserved, &reserved, &mut active, prompt_closed).is_empty());

        assert!(update_transfers(&reserved, &written, &mut active, prompt_closed).is_empty());
        let canceled = prompt_closed + CONFIRM_TRANSFER / 2;
        assert!(update_transfers(&written, &empty, &mut active, canceled).is_empty());
        assert!(active.is_empty());
        assert!(update_transfers(&empty, &empty, &mut active, canceled + CONFIRM_TRANSFER).is_empty());
    }

    #[test]
    fn waits_for_data_and_the_matching_browser_partial() {
        let folder = std::env::temp_dir().join(format!(
            "window-island-watch-{}-{}", std::process::id(),
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        fs::create_dir(&folder).unwrap();
        let final_path = folder.join("example.zip");
        let partial_path = final_path.with_extension("zip.opdownload");
        let now = Instant::now();
        fs::write(&final_path, []).unwrap();
        let mut candidate = Pending { stamp: Stamp::new(&fs::metadata(&final_path).unwrap()), since: now };
        let placeholder_ready = ready(&final_path, &candidate, now + SETTLE, Folder::Downloads);
        fs::write(&final_path, b"content").unwrap();
        fs::write(&partial_path, b"partial").unwrap();
        candidate.stamp = Stamp::new(&fs::metadata(&final_path).unwrap());
        let partial_ready = ready(&final_path, &candidate, now + SETTLE, Folder::Downloads);
        fs::remove_file(&partial_path).unwrap();
        let completed_ready = ready(&final_path, &candidate, now + SETTLE, Folder::Downloads);
        fs::remove_file(&final_path).unwrap();
        fs::remove_dir(&folder).unwrap();

        assert!(!placeholder_ready);
        assert!(!partial_ready);
        assert!(completed_ready);
    }

    #[test]
    fn phone_receipts_suppress_old_files_after_restart_and_accept_offline_transfers() {
        let root = std::env::temp_dir().join(format!(
            "window-island-receipts-{}-{}", std::process::id(),
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        let inbox = root.join("iPhone");
        fs::create_dir_all(&inbox).unwrap();
        let old = inbox.join("already received.jpg");
        let fresh = inbox.join("offline.jpg");
        fs::write(&old, b"old").unwrap();
        let initial = snapshot(&inbox).unwrap();
        let baseline = PhoneReceipts::open(&inbox, &initial);
        assert!(!baseline.dirty);
        assert!(baseline.files == initial);

        fs::write(&fresh, b"fresh").unwrap();
        let current = snapshot(&inbox).unwrap();
        let mut saved = PhoneReceipts::open(&inbox, &current);
        let mut pending = HashMap::new();
        let now = Instant::now();
        update_pending(&saved.files, &current, &mut pending, now, Folder::PhoneInbox);
        assert_eq!(pending.len(), 1);
        assert!(pending.contains_key(&fresh));
        saved.record(fresh.clone(), pending.remove(&fresh).unwrap().stamp);
        saved.flush();
        assert!(!saved.dirty);

        let restarted = PhoneReceipts::open(&inbox, &current);
        update_pending(&restarted.files, &current, &mut pending, now, Folder::PhoneInbox);
        assert!(pending.is_empty());
        assert!(old.is_file() && fresh.is_file());

        fs::write(&old, b"replacement").unwrap();
        let updated = snapshot(&inbox).unwrap();
        update_pending(&restarted.files, &updated, &mut pending, now, Folder::PhoneInbox);
        assert_eq!(pending.len(), 1);
        assert!(pending.contains_key(&old));

        fs::remove_file(old).unwrap();
        fs::remove_file(fresh).unwrap();
        fs::remove_file(restarted.path).unwrap();
        fs::remove_dir(inbox).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn phone_inbox_accepts_overwrites_and_ignores_hidden_metadata() {
        let visible = PathBuf::from("Фото.jpg");
        let hidden = PathBuf::from("._Фото.jpg");
        let old = Stamp { bytes: 10, modified: 0 };
        let empty = Stamp { bytes: 0, modified: 0 };
        let previous = HashMap::from([(visible.clone(), old)]);
        let current = HashMap::from([(visible.clone(), empty), (hidden, old)]);
        let mut pending = HashMap::new();
        update_pending(&previous, &current, &mut pending, Instant::now(), Folder::PhoneInbox);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[&visible].stamp.bytes, 0);
    }

    #[test]
    fn only_new_files_are_queued_and_writes_reset_the_settle_time() {
        let old = PathBuf::from("already.zip");
        let new = PathBuf::from("new.pdf");
        let stamp = Stamp {
            bytes: 4,
            modified: 0,
        };
        let previous = HashMap::from([(old.clone(), stamp)]);
        let current = HashMap::from([(old, stamp), (new.clone(), stamp)]);
        let mut pending = HashMap::new();
        let start = Instant::now();
        update_pending(&previous, &current, &mut pending, start, Folder::Downloads);
        assert_eq!(pending.len(), 1);
        let later = start + Duration::from_secs(1);
        let written = HashMap::from([(new.clone(), Stamp { bytes: 90, ..stamp })]);
        update_pending(&current, &written, &mut pending, later, Folder::Downloads);
        assert_eq!(pending[&new].since, later);
        update_pending(&written, &HashMap::new(), &mut pending, later, Folder::Downloads);
        assert!(pending.is_empty());
        assert!(is_partial(Path::new("test.ZIP.CRDOWNLOAD")));
        assert!(!is_partial(Path::new("test.zip")));
    }
}

#[cfg(test)]
pub(crate) fn benchmark_snapshot(
    directory: &Path, phone: bool, mut measure: impl FnMut(&mut dyn FnMut()),
) {
    let kind = if phone { Folder::PhoneInbox } else { Folder::Downloads };
    let mut previous = snapshot(directory).unwrap();
    let mut tracked = HashMap::new();
    let mut pending = HashMap::new();
    measure(&mut || {
        let current = snapshot(directory).unwrap();
        let now = Instant::now();
        if !phone {
            std::hint::black_box(update_transfers(&previous, &current, &mut tracked, now));
        }
        update_pending(&previous, &current, &mut pending, now, kind);
        previous = current;
    });
}
