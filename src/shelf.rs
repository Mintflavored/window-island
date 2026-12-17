use std::{ffi::c_void, path::PathBuf, ptr::null_mut, sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}}, thread, time::Duration};
use winit::event_loop::EventLoopProxy;
type H = *mut c_void;
#[link(name="user32")]
extern "system" {
    fn OpenClipboard(owner: H) -> i32;
    fn CloseClipboard() -> i32;
    fn GetClipboardData(format: u32) -> H;
    fn SetClipboardData(format: u32, memory: H) -> H;
    fn EmptyClipboard() -> i32;
    fn GetClipboardSequenceNumber() -> u32;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
    fn RegisterClipboardFormatW(name: *const u16) -> u32;
}
#[link(name="kernel32")]
extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> H;
    fn GlobalLock(memory: H) -> *mut c_void;
    fn GlobalUnlock(memory: H) -> i32;
    fn GlobalFree(memory: H) -> H;
    fn GlobalSize(memory: H) -> usize;
}
#[link(name="shell32")]
extern "system" { fn ShellExecuteW(hwnd: H, operation: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize; }
const LIMIT: usize = 12;
#[derive(Default)]
pub struct History { pub entries: Vec<String> }
impl History {
    fn push(&mut self, value: String) {
        if value.trim().is_empty() { return; }
        self.entries.retain(|item| item != &value);
        self.entries.insert(0, value);
        self.entries.truncate(LIMIT);
    }
}
fn wide(value: &str) -> Vec<u16> { value.encode_utf16().chain(Some(0)).collect() }
unsafe fn format(name: &str) -> u32 { RegisterClipboardFormatW(wide(name).as_ptr()) }
unsafe fn excluded() -> bool {
    for name in ["ExcludeClipboardContentFromMonitorProcessing", "Clipboard Viewer Ignore", "Password Manager"] {
        let id = format(name);
        if id != 0 && IsClipboardFormatAvailable(id) != 0 { return true; }
    }
    let id = format("CanIncludeInClipboardHistory");
    if id != 0 && IsClipboardFormatAvailable(id) != 0 {
        let h = GetClipboardData(id);
        if h.is_null() || GlobalSize(h) < 4 { return true; }
        let ptr = GlobalLock(h) as *const u32;
        if ptr.is_null() { return true; }
        let excluded = ptr.read_unaligned() == 0;
        GlobalUnlock(h);
        if excluded { return true; }
    }
    false
}
unsafe fn read_text() -> Result<Option<String>, ()> {
    if OpenClipboard(null_mut()) == 0 { return Err(()); }
    let result = (|| {
        if excluded() || IsClipboardFormatAvailable(13) == 0 { return None; }
        let h = GetClipboardData(13);
        if h.is_null() { return None; }
        let bytes = GlobalSize(h);
        if bytes < 2 || bytes > 1024 * 1024 { return None; }
        let ptr = GlobalLock(h) as *const u16;
        if ptr.is_null() { return None; }
        let data = std::slice::from_raw_parts(ptr, bytes / 2);
        let end = data.iter().position(|&c| c == 0);
        let value = end.and_then(|n| String::from_utf16(&data[..n]).ok());
        GlobalUnlock(h);
        value
    })();
    CloseClipboard();
    Ok(result)
}
// The window owns the sender until WM_NCDESTROY. The callback only wakes the
// worker so delayed rendering by another clipboard owner cannot block the UI.
unsafe fn listen_for_clipboard(hwnd: H, wake: std::sync::mpsc::SyncSender<()>) -> bool {
    use windows::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener},
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::WM_NCDESTROY,
        },
    };
    const WM_CLIPBOARDUPDATE: u32 = 0x031D;
    const SUBCLASS_ID: usize = 2;
    unsafe extern "system" fn on_message(
        hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, id: usize, data: usize,
    ) -> LRESULT {
        let wake = data as *mut std::sync::mpsc::SyncSender<()>;
        match message {
            WM_CLIPBOARDUPDATE => {
                let _ = (*wake).try_send(());
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                let _ = RemoveClipboardFormatListener(hwnd);
                if RemoveWindowSubclass(hwnd, Some(on_message), id).as_bool() {
                    drop(Box::from_raw(wake));
                }
            }
            _ => {}
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
    let hwnd = HWND(hwnd);
    let data = Box::into_raw(Box::new(wake));
    if !SetWindowSubclass(hwnd, Some(on_message), SUBCLASS_ID, data as usize).as_bool() {
        drop(Box::from_raw(data));
        return false;
    }
    AddClipboardFormatListener(hwnd).is_ok()
}

pub fn start(
    hwnd: H,
    proxy: EventLoopProxy<()>,
    enabled: Arc<AtomicBool>,
    state: Arc<Mutex<History>>,
) {
    use std::sync::mpsc::{self, RecvTimeoutError};
    let mut last = unsafe { GetClipboardSequenceNumber() };
    let (wake, changes) = mpsc::sync_channel(1);
    // Keep the channel open in fallback mode even if the subclass could not install.
    let fallback = (!unsafe { listen_for_clipboard(hwnd, wake.clone()) }).then_some(wake);
    thread::spawn(move || {
        loop {
            if fallback.is_some() {
                if matches!(changes.recv_timeout(Duration::from_millis(350)), Err(RecvTimeoutError::Disconnected)) {
                    break;
                }
            } else if changes.recv().is_err() {
                break;
            }
            let sequence = unsafe { GetClipboardSequenceNumber() };
            if sequence == 0 || sequence == last {
                continue;
            }
            for attempt in 0..5 {
                if !enabled.load(Ordering::Relaxed) {
                    break;
                }
                match unsafe { read_text() } {
                    Ok(Some(text)) => {
                        if let Ok(mut history) = state.lock() {
                            if enabled.load(Ordering::Relaxed)
                                && history.entries.first() != Some(&text)
                                && !text.trim().is_empty()
                            {
                                history.push(text);
                                if proxy.send_event(()).is_err() {
                                    return;
                                }
                            }
                        }
                        break;
                    }
                    Ok(None) => break,
                    Err(()) if attempt < 4 => thread::sleep(Duration::from_millis(35)),
                    Err(()) => break,
                }
            }
            last = sequence;
        }
    });
}
#[derive(Debug, Clone)]
pub struct FileIcon { pub width: i32, pub height: i32, pub pixels: Vec<u8> }
#[derive(Default)]
struct IconCache(std::collections::VecDeque<(PathBuf, std::time::SystemTime, u64, FileIcon)>);

impl IconCache {
    fn get(&mut self, path: &std::path::Path) -> Option<FileIcon> {
        let stamp = std::fs::metadata(path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        let Some((modified, len)) = stamp else { return load_file_icon(path) };
        if let Some(index) = self.0.iter().position(|entry| entry.0 == path) {
            let entry = self.0.remove(index)?;
            if entry.1 == modified && entry.2 == len {
                self.0.push_front(entry);
                return Some(self.0.front()?.3.clone());
            }
        }
        let icon = load_file_icon(path)?;
        // Bound cached pixels to 64 KiB per loader.
        if icon.pixels.len() <= 64 * 64 * 4 {
            if self.0.len() >= 4 { self.0.pop_back(); }
            self.0.push_front((path.to_owned(), modified, len, icon.clone()));
        }
        Some(icon)
    }
}
fn load_file_icon(path: &std::path::Path) -> Option<FileIcon> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::{BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, HGDIOBJ, DIB_RGB_COLORS};
    use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_RESIZETOFIT};
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None::<&windows::Win32::System::Com::IBindCtx>).ok()?;
        let bitmap = factory.GetImage(SIZE { cx: 64, cy: 64 }, SIIGBF_RESIZETOFIT).ok()?;
        let result = (|| {
            let mut info = BITMAP::default();
            if GetObjectW(HGDIOBJ(bitmap.0), std::mem::size_of::<BITMAP>() as i32, Some((&mut info as *mut BITMAP).cast())) == 0 { return None; }
            let width = info.bmWidth;
            let height = info.bmHeight.abs();
            if width <= 0 || height <= 0 || width > 256 || height > 256 { return None; }
            let mut pixels = vec![0u8; width as usize * height as usize * 4];
            let mut dib = BITMAPINFO::default();
            dib.bmiHeader = BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width, biHeight: -height, biPlanes: 1, biBitCount: 32, ..Default::default() };
            let dc = CreateCompatibleDC(None);
            if dc.0.is_null() { return None; }
            let lines = GetDIBits(dc, bitmap, 0, height as u32, Some(pixels.as_mut_ptr().cast()), &mut dib, DIB_RGB_COLORS);
            let _ = DeleteDC(dc);
            if lines != height { return None; }
            if pixels.chunks_exact(4).all(|p| p[3] == 0) {
                for pixel in pixels.chunks_exact_mut(4) { pixel[3] = 255; }
            }
            Some(FileIcon { width, height, pixels })
        })();
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        result
    }
}
pub type IconLoader = (
    std::sync::mpsc::Sender<PathBuf>,
    std::sync::mpsc::Receiver<(PathBuf, Option<FileIcon>)>,
);

pub fn start_icon_loader(proxy: EventLoopProxy<()>) -> IconLoader {
    let (request_tx, request_rx) = std::sync::mpsc::channel::<PathBuf>();
    let (result_tx, result_rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let mut cache = IconCache::default();
        while let Ok(mut path) = request_rx.recv() {
            while let Ok(newer) = request_rx.try_recv() { path = newer; }
            let icon = if initialized { cache.get(&path) } else { None };
            if result_tx.send((path, icon)).is_err() { break; }
            let _ = proxy.send_event(());
        }
        if initialized { unsafe { CoUninitialize(); } }
    });
    (request_tx, result_rx)
}
fn file_payload(paths: &[PathBuf]) -> Option<Vec<u8>> {
    use std::os::windows::ffi::OsStrExt;
    if paths.is_empty() { return None; }
    let mut result = vec![0u8; 20];
    result[..4].copy_from_slice(&20u32.to_le_bytes());
    result[16..20].copy_from_slice(&1u32.to_le_bytes());
    for path in paths {
        for unit in path.as_os_str().encode_wide().chain(Some(0)) {
            result.extend_from_slice(&unit.to_le_bytes());
        }
    }
    result.extend_from_slice(&[0, 0]);
    Some(result)
}
pub fn put_files(paths: &[PathBuf]) -> bool {
    let Some(payload) = file_payload(paths) else { return false; };
    unsafe {
        let memory = GlobalAlloc(2, payload.len());
        if memory.is_null() { return false; }
        let ptr = GlobalLock(memory) as *mut u8;
        if ptr.is_null() { GlobalFree(memory); return false; }
        std::ptr::copy_nonoverlapping(payload.as_ptr(), ptr, payload.len());
        GlobalUnlock(memory);
        if OpenClipboard(null_mut()) == 0 { GlobalFree(memory); return false; }
        let ok = EmptyClipboard() != 0 && !SetClipboardData(15, memory).is_null();
        CloseClipboard();
        if !ok { GlobalFree(memory); }
        ok
    }
}
#[windows::core::implement(windows::Win32::System::Ole::IDropSource)]
struct FileDragSource;
impl windows::Win32::System::Ole::IDropSource_Impl for FileDragSource_Impl {
    fn QueryContinueDrag(&self, escape: windows::core::BOOL, keys: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS) -> windows::core::HRESULT {
        use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, S_OK};
        use windows::Win32::System::SystemServices::MK_LBUTTON;
        if escape.as_bool() { DRAGDROP_S_CANCEL }
        else if keys.0 & MK_LBUTTON.0 == 0 { DRAGDROP_S_DROP }
        else { S_OK }
    }
    fn GiveFeedback(&self, _: windows::Win32::System::Ole::DROPEFFECT) -> windows::core::HRESULT {
        windows::Win32::Foundation::DRAGDROP_S_USEDEFAULTCURSORS
    }
}
fn file_drag_data(path: &std::path::Path) -> windows::core::Result<windows::Win32::System::Com::IDataObject> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{CoTaskMemFree, IDataObject};
    use windows::Win32::UI::Shell::{IShellFolder, SHBindToParent, SHParseDisplayName};
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let mut pidl = null_mut();
        SHParseDisplayName(PCWSTR(path.as_ptr()), None, &mut pidl, 0, None)?;
        let mut child = null_mut();
        let parent: windows::core::Result<IShellFolder> = SHBindToParent(pidl, Some(&mut child));
        let data: windows::core::Result<IDataObject> = match parent {
            Ok(parent) => parent.GetUIObjectOf(windows::Win32::Foundation::HWND::default(), &[child as *const _], None),
            Err(error) => Err(error),
        };
        CoTaskMemFree(Some(pidl.cast()));
        data
    }
}
/// Starts a copy-only OLE drag; files remain on the shelf after a successful drop.
pub fn drag_file(path: &std::path::Path) -> windows::core::Result<bool> {
    use windows::Win32::Foundation::DRAGDROP_S_DROP;
    use windows::Win32::System::Ole::{DoDragDrop, IDropSource, DROPEFFECT, DROPEFFECT_COPY};
    let data = file_drag_data(path)?;
    unsafe {
        let source: IDropSource = FileDragSource.into();
        let mut effect = DROPEFFECT::default();
        let result = DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect);
        if result == DRAGDROP_S_DROP { Ok(effect == DROPEFFECT_COPY) }
        else if result.is_ok() { Ok(false) }
        else { Err(result.into()) }
    }
}
pub fn open_file(path: &std::path::Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe { ShellExecuteW(null_mut(), wide("open").as_ptr(), path.as_ptr(), null_mut(), null_mut(), 1) > 32 }
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn windows_extracts_a_real_file_icon() {
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap(); }
        let icon = load_file_icon(&std::env::current_exe().unwrap()).expect("shell icon");
        assert!(icon.width > 0 && icon.height > 0);
        assert_eq!(icon.pixels.len(), icon.width as usize * icon.height as usize * 4);
        assert!(icon.pixels.chunks_exact(4).any(|p| p[3] != 0));
        let directory = load_file_icon(&std::env::temp_dir()).expect("folder icon");
        assert_ne!(icon.pixels, directory.pixels, "file and folder previews should differ");
        unsafe { CoUninitialize(); }
    }
    #[test] fn file_list_encodes_unicode_paths_for_windows() {
        let paths = [PathBuf::from(r"C:\Тест\файл.txt"), PathBuf::from(r"D:\два.png")];
        let payload = file_payload(&paths).unwrap();
        assert_eq!(&payload[..4], &20u32.to_le_bytes());
        assert_eq!(&payload[16..20], &1u32.to_le_bytes());
        let units: Vec<u16> = payload[20..].chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
        let names: Vec<String> = units.split(|&c| c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect();
        assert_eq!(names, paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>());
        assert!(units.ends_with(&[0,0]));
        assert!(file_payload(&[]).is_none());
    }
    #[test] fn shell_drag_object_exposes_file_drop_format() {
        use windows::Win32::System::Com::{FORMATETC, DVASPECT_CONTENT, TYMED_HGLOBAL};
        use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
        unsafe { OleInitialize(None).unwrap(); }
        let data = file_drag_data(&std::env::current_exe().unwrap()).unwrap();
        let format = FORMATETC { cfFormat: 15, ptd: null_mut(), dwAspect: DVASPECT_CONTENT.0,
            lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
        assert!(unsafe { data.QueryGetData(&format) }.is_ok());
        let mut medium = unsafe { data.GetData(&format) }.unwrap();
        let handle = unsafe { windows::Win32::UI::Shell::HDROP(medium.u.hGlobal.0) };
        let mut buffer = vec![0u16; 32768];
        let size = unsafe { windows::Win32::UI::Shell::DragQueryFileW(handle, 0, Some(&mut buffer)) } as usize;
        let returned = String::from_utf16_lossy(&buffer[..size]);
        unsafe { windows::Win32::System::Ole::ReleaseStgMedium(&mut medium); }
        assert_eq!(std::path::PathBuf::from(returned), std::env::current_exe().unwrap());
        drop(data);
        unsafe { OleUninitialize(); }
    }
    #[test] fn history_deduplicates_and_limits() {
        let mut h=History::default();
        for i in 0..20 { h.push(i.to_string()); }
        assert_eq!(h.entries.len(), LIMIT);
        h.push("10".into()); assert_eq!(h.entries[0], "10");
        assert_eq!(h.entries.iter().filter(|s| *s == "10").count(), 1);
        h.push(" ".into()); assert_eq!(h.entries[0], "10");
    }
}

#[cfg(test)]
pub(crate) fn benchmark_file_icons(paths: &[PathBuf]) {
    for path in paths {
        std::hint::black_box(load_file_icon(path));
    }
    std::hint::black_box(file_payload(paths));
}

#[cfg(test)]
pub(crate) fn benchmark_cached_file_icons(paths: &[PathBuf]) {
    thread_local! { static CACHE: std::cell::RefCell<IconCache> = Default::default(); }
    CACHE.with_borrow_mut(|cache| {
        for path in paths { std::hint::black_box(cache.get(path)); }
    });
    std::hint::black_box(file_payload(paths));
}
