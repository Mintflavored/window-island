#![windows_subsystem = "windows"]
mod airplay;
mod discord;
mod discord_local;
mod music_light_show;
mod airplay_window;
mod updates;
mod updates_ui;
mod assistant_status;
mod audio_devices;
mod audio_meter;
mod autostart;
mod claude_hook;
mod codex_reply;
mod cover_gradient;
mod downloads;
mod gpu_renderer;
mod focus;
mod island_geometry;
mod lyrics;
mod media;
mod notifications;
mod quick_access;
mod raster_renderer;
mod screen_ocr;
mod screen_search;
mod screen_translation;
mod shelf;
mod spotify;
mod system_status;
mod text_fallback;
mod timers;

use cover_gradient::{GradientMotion, Palette};
use gpu_renderer::RendererMode;
use island_geometry::{DisplayLayout, IslandShape, WindowRegion};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use skia_safe::{font_style::FontStyle, Color, Font, Paint, RRect, Rect};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::{
    ffi::c_void,
    ptr::null_mut,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::{ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, NamedKey},
    platform::windows::WindowAttributesExtWindows,
    window::{Window, WindowAttributes, WindowId, WindowLevel},
};
type H = *mut c_void;
static TARGET_WINDOW: AtomicIsize = AtomicIsize::new(0);
thread_local! {
    static HIT_SHAPE: std::cell::Cell<IslandShape> = const { std::cell::Cell::new(IslandShape::DEFAULT) };
}
#[repr(C)]
struct WinPoint { x: i32, y: i32 }
#[repr(C)]
struct WinRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[link(name = "user32")]
extern "system" {
    fn SystemParametersInfoW(action: u32, param: u32, value: *mut c_void, flags: u32) -> i32;
    fn GetWindowRect(h: H, r: *mut WinRect) -> i32;
    fn GetCursorPos(point: *mut WinPoint) -> i32;
    fn ReleaseCapture() -> i32;
    fn SetWindowRgn(h: H, region: H, redraw: i32) -> i32;
    fn MessageBeep(kind: u32) -> i32;
    fn GetForegroundWindow() -> H;
    fn EnumWindows(
        callback: Option<unsafe extern "system" fn(H, isize) -> i32>,
        data: isize,
    ) -> i32;
    fn GetAncestor(h: H, flags: u32) -> H;
    fn GetShellWindow() -> H;
    fn IsWindow(h: H) -> i32;
    fn IsWindowVisible(h: H) -> i32;
    fn IsZoomed(h: H) -> i32;
    fn IsIconic(h: H) -> i32;
    fn GetWindowLongPtrW(h: H, index: i32) -> isize;
    fn GetWindowThreadProcessId(h: H, process: *mut u32) -> u32;
    fn GetWindowTextW(h: H, buffer: *mut u16, capacity: i32) -> i32;
    fn ShowWindowAsync(h: H, command: i32) -> i32;
}
#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(owner: H) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, memory: H) -> H;
    fn CloseClipboard() -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> H;
    fn GlobalLock(memory: H) -> *mut std::ffi::c_void;
    fn GlobalUnlock(memory: H) -> i32;
    fn GlobalFree(memory: H) -> H;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> H;
    fn QueryFullProcessImageNameW(process: H, flags: u32, name: *mut u16, size: *mut u32) -> i32;
    fn CloseHandle(handle: H) -> i32;
}
fn copy_link(owner: H, value: &str) -> bool {
    let text: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let memory = GlobalAlloc(0x0002, text.len() * std::mem::size_of::<u16>());
        if memory.is_null() {
            return false;
        }
        let buffer = GlobalLock(memory) as *mut u16;
        if buffer.is_null() {
            GlobalFree(memory);
            return false;
        }
        std::ptr::copy_nonoverlapping(text.as_ptr(), buffer, text.len());
        GlobalUnlock(memory);
        if OpenClipboard(owner) == 0 {
            GlobalFree(memory);
            return false;
        }
        let copied = EmptyClipboard() != 0 && !SetClipboardData(13, memory).is_null();
        CloseClipboard();
        if !copied {
            GlobalFree(memory);
        }
        copied
    }
}
#[link(name = "gdi32")]
extern "system" {
    fn CreateRoundRectRgn(
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        width: i32,
        height: i32,
    ) -> H;
    fn DeleteObject(object: H) -> i32;
}

fn make_island_region(region: WindowRegion) -> H {
    unsafe {
        CreateRoundRectRgn(
            region.left, region.top, region.right, region.bottom, region.diameter, region.diameter,
        )
    }
}
#[link(name = "comctl32")]
extern "system" {
    fn SetWindowSubclass(
        h: H,
        proc: Option<unsafe extern "system" fn(H, u32, usize, isize, usize, usize) -> isize>,
        id: usize,
        data: usize,
    ) -> i32;
    fn DefSubclassProc(h: H, msg: u32, w: usize, l: isize) -> isize;
}
unsafe extern "system" fn hit_test(
    h: H,
    msg: u32,
    w: usize,
    l: isize,
    _id: usize,
    _data: usize,
) -> isize {
    if msg == 0x0006 && w & 0xffff != 0 && l != 0 {
        let previous = GetAncestor(l as H, 2);
        if valid_target(previous, h) {
            TARGET_WINDOW.store(previous as isize, Ordering::Relaxed);
        }
    }
    if msg == 0x0021 {
        // WM_MOUSEACTIVATE arrives before the island takes focus.
        let foreground = GetForegroundWindow();
        let root = GetAncestor(foreground, 2);
        if valid_target(root, h) {
            TARGET_WINDOW.store(root as isize, Ordering::Relaxed);
        }
    }
    if msg == 0x0084 {
        let mut r = WinRect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(h, &mut r) != 0 {
            // The packed Win32 coordinates wrap at 16 bits on wide virtual desktops.
            let x = (l as i16).wrapping_sub(r.left as i16);
            let y = ((l >> 16) as i16).wrapping_sub(r.top as i16);
            if !HIT_SHAPE.with(|shape| shape.get().contains(f32::from(x) + 0.5, f32::from(y) + 0.5)) {
                return -1;
            }
        }
    }
    DefSubclassProc(h, msg, w, l)
}

fn valid_target(target: H, island: H) -> bool {
    if target.is_null() || target == island {
        return false;
    }
    unsafe {
        if IsWindow(target) == 0 || IsWindowVisible(target) == 0 || target == GetShellWindow() {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(target, &mut pid);
        pid != 0 && pid != std::process::id()
    }
}
fn keep_island_above_normal_windows(island: H) {
    use windows::Win32::{
        Foundation::{HWND, POINT},
        UI::WindowsAndMessaging::{
            SetWindowPos, WindowFromPoint, HWND_TOPMOST, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, WS_EX_TOPMOST,
        },
    };

    let mut bounds = WinRect { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe {
        if IsWindowVisible(island) == 0 || IsIconic(island) != 0
            || GetWindowRect(island, &mut bounds) == 0
        {
            return;
        }
        let (sample_x, sample_y) = HIT_SHAPE.with(|shape| shape.get().sample_point());
        let covered_by = GetAncestor(WindowFromPoint(POINT {
            x: bounds.left + sample_x,
            y: bounds.top + sample_y,
        }).0, 2);
        // Leave system menus and other deliberately topmost windows above the island.
        if !covered_by.is_null() && covered_by != island
            && GetWindowLongPtrW(covered_by, -20) & WS_EX_TOPMOST.0 as isize == 0
        {
            let _ = SetWindowPos(
                HWND(island), Some(HWND_TOPMOST), 0, 0, 0, 0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

fn target_window(island: H) -> H {
    let target = TARGET_WINDOW.load(Ordering::Relaxed) as H;
    if valid_target(target, island) {
        target
    } else {
        null_mut()
    }
}
const WINDOW_PAGE_SIZE: usize = 4;
fn window_list_top() -> f32 {
    PANEL_TOP + 54.0
}
fn window_list_footer(count: usize) -> f32 {
    window_list_row(count.clamp(1, WINDOW_PAGE_SIZE) - 1).bottom
}
fn window_view_height(count: usize) -> f32 {
    list_panel_height(window_list_footer(count), count > WINDOW_PAGE_SIZE)
}
fn window_list_row(index: usize) -> Rect {
    Rect::from_xywh(
        LEFT,
        window_list_top() + index as f32 * LIST_STEP,
        RIGHT - LEFT,
        32.0,
    )
}
fn is_windows_input_host(executable: &str, title: &str) -> bool {
    let name = executable.rsplit(['\\', '/']).next().unwrap_or(executable);
    name.eq_ignore_ascii_case("TextInputHost.exe")
        || name.eq_ignore_ascii_case(
            "WindowsInternal.ComposableShell.Experiences.TextInput.InputApp.exe",
        )
        || title.eq_ignore_ascii_case("Окно ввода Windows")
        || title.eq_ignore_ascii_case("Windows Input Experience")
}
fn window_executable(hwnd: H) -> String {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    let mut path = [0u16; 2048];
    let mut len = path.len() as u32;
    let process = unsafe { OpenProcess(0x1000, 0, pid) };
    let mut executable = String::new();
    if !process.is_null() {
        if unsafe { QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len) } != 0 {
            executable = String::from_utf16_lossy(&path[..len as usize]);
        }
        unsafe {
            CloseHandle(process);
        }
    }
    executable
}
fn is_input_window(hwnd: H, title: &str) -> bool {
    is_windows_input_host(&window_executable(hwnd), title)
}
fn list_windows(island: H) -> Vec<H> {
    struct Context {
        island: H,
        windows: Vec<H>,
    }
    unsafe extern "system" fn enumerate(hwnd: H, data: isize) -> i32 {
        let context = &mut *(data as *mut Context);
        if valid_target(hwnd, context.island)
            && GetAncestor(hwnd, 2) == hwnd
            && GetWindowLongPtrW(hwnd, -20) as u32 & 0x80 == 0
        {
            let mut text = [0u16; 512];
            let length = GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32);
            if length > 0 {
                let title = String::from_utf16_lossy(&text[..length as usize]);
                if !is_input_window(hwnd, &title) {
                    context.windows.push(hwnd);
                }
            }
        }
        1
    }
    let mut context = Context {
        island,
        windows: Vec::new(),
    };
    unsafe {
        EnumWindows(Some(enumerate), &mut context as *mut Context as isize);
    }
    context.windows
}
fn target_title(target: H) -> String {
    if target.is_null() {
        return "Нет активного окна".to_owned();
    }
    let mut text = [0u16; 512];
    let len = unsafe { GetWindowTextW(target, text.as_mut_ptr(), text.len() as i32) };
    if len <= 0 {
        "Окно без названия".to_owned()
    } else {
        String::from_utf16_lossy(&text[..len as usize])
    }
}
fn window_action(target: H, maximize: bool) {
    if target.is_null() {
        return;
    }
    unsafe {
        let style = GetWindowLongPtrW(target, -16) as u32;
        if maximize {
            if IsZoomed(target) != 0 || IsIconic(target) != 0 {
                ShowWindowAsync(target, 9);
            } else if style & 0x00010000 != 0 {
                ShowWindowAsync(target, 3);
            }
        } else if IsIconic(target) == 0 && style & 0x00020000 != 0 {
            ShowWindowAsync(target, 6);
        }
    }
}
#[repr(C)]
struct SysTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}
#[repr(C)]
struct Power {
    ac: u8,
    flags: u8,
    percent: u8,
    status: u8,
    lifetime: u32,
    full: u32,
}
#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(t: *mut SysTime);
    fn GetSystemPowerStatus(p: *mut Power) -> i32;
}
fn current_clock_text() -> String {
    let mut time: SysTime = unsafe { std::mem::zeroed() };
    let mut power: Power = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut time) };
    let has_power = unsafe { GetSystemPowerStatus(&mut power) } != 0;
    if has_power && power.flags != 255 && power.flags & 128 == 0 && power.percent <= 100 {
        format!(
            "{:02}:{:02}  ·  {}%",
            time.hour, time.minute, power.percent
        )
    } else {
        format!("{:02}:{:02}", time.hour, time.minute)
    }
}

struct ClockDisplay {
    text: String,
    width: f32,
    sampled_at: Instant,
}

impl ClockDisplay {
    fn new(font: &Font, now: Instant) -> Self {
        let text = current_clock_text();
        let width = font.measure_str(&text, None).0;
        Self { text, width, sampled_at: now }
    }

    fn refresh(&mut self, font: &Font, now: Instant) {
        if now.duration_since(self.sampled_at) < Duration::from_secs(1) {
            return;
        }
        self.sampled_at = now;
        let text = current_clock_text();
        if self.text != text {
            self.width = font.measure_str(&text, None).0;
            self.text = text;
        }
    }
}

const W: i32 = 480;
const HT: i32 = 840;
const PAGE_SIZE: usize = 4;
#[derive(Clone, PartialEq)]
enum Drag {
    Master,
    Brightness,
    Session(String),
}
fn draw_label(canvas: &skia_safe::Canvas, font: &Font, text: &str, x: f32, y: f32, color: Color) {
    let mut p = Paint::default();
    p.set_anti_alias(true);
    p.set_color(color);
    text_fallback::draw(canvas, font, text, (x, y), &p);
}
const LEFT: f32 = 60.0;
const RIGHT: f32 = 420.0;
const TRACK_END: f32 = 364.0;
const CONTROL_GAP: f32 = 8.0;
const SECTION_GAP: f32 = 12.0;
const PANEL_BOTTOM_PAD: f32 = 12.0;
const ROW: f32 = 44.0;
const LIST_STEP: f32 = BUTTON_SIZE + CONTROL_GAP;
const HEADER_HEIGHT: f32 = 46.0;
const PANEL_TOP: f32 = HEADER_HEIGHT + SECTION_GAP;
const TOOLBAR_LIST_TOP: f32 = PANEL_TOP + LIST_STEP;
const SHORTCUT_ROW_STEP: f32 = BUTTON_SIZE + SECTION_GAP;

#[derive(Default)]
struct Motion {
    value: f32,
    velocity: f32,
}
impl Motion {
    // Analytic critically damped spring; changing target preserves velocity.
    fn step(&mut self, target: f32, dt: f32, speed: f32, reduce: bool) {
        let distance = self.value - target;
        let slope = self.velocity + speed * distance;
        let decay = (-speed * dt).exp();
        self.value = target + (distance + slope * dt) * decay;
        self.velocity = (self.velocity - speed * slope * dt) * decay;
        if reduce || ((self.value - target).abs() < 0.001 && self.velocity.abs() < 0.025) {
            self.value = target;
            self.velocity = 0.0;
        }
    }
}
fn reduced_motion() -> bool {
    let mut enabled = 1i32;
    unsafe { SystemParametersInfoW(0x1042, 0, (&mut enabled as *mut i32).cast(), 0) };
    enabled == 0
}
struct Panel {
    brightness: bool,
    sessions: usize,
    media: bool,
    master: bool,
    mixer_visible: bool,
    inline_windows: bool,
    windows_count: usize,
    shortcut_offset: f32,
}
impl Panel {
    fn pages(&self) -> usize {
        self.sessions.div_ceil(PAGE_SIZE).max(1)
    }
    fn base(&self) -> f32 {
        PANEL_TOP + self.shortcut_offset
    }
    fn top(&self) -> f32 {
        self.base() + if self.media { 94.0 } else { 0.0 }
    }
    fn brightness_top(&self) -> f32 {
        self.top() + if self.master { ROW } else { 0.0 }
    }
    fn mixer(&self) -> f32 {
        self.top() + ROW * (self.master as u8 + self.brightness as u8) as f32 + 8.0
    }
    fn row(&self, index: usize) -> f32 {
        self.mixer() + 14.0 + index as f32 * ROW
    }
    fn footer(&self) -> f32 {
        self.row(self.sessions.clamp(1, PAGE_SIZE) - 1) + ROW
    }
    fn content_height(&self) -> f32 {
        if self.mixer_visible {
            list_panel_height(self.footer(), self.pages() > 1)
        } else {
            self.top() + ROW * (self.master as u8 + self.brightness as u8) as f32 + PANEL_BOTTOM_PAD
        }
    }
    fn inline_windows_row(&self, index: usize) -> Rect {
        Rect::from_xywh(
            LEFT,
            self.content_height() + 24.0 + index as f32 * LIST_STEP,
            RIGHT - LEFT,
            32.0,
        )
    }
    fn inline_windows_footer(&self) -> f32 {
        self.inline_windows_row(self.windows_count.clamp(1, 2) - 1).bottom
    }
    fn height(&self) -> f32 {
        if self.inline_windows {
            list_panel_height(self.inline_windows_footer(), self.windows_count > 2)
        } else {
            self.content_height()
        }
    }
}
fn mask_lyric_capsule(canvas: &skia_safe::Canvas, shape: RRect) {
    // Apply coverage once after the background, gradient and lyrics have been composed.
    let mut outside = skia_safe::Path::new();
    outside.add_rrect(shape, None);
    outside.set_fill_type(skia_safe::PathFillType::InverseWinding);
    let mut mask = Paint::default();
    mask.set_anti_alias(true);
    mask.set_blend_mode(skia_safe::BlendMode::DstOut);
    canvas.draw_path(&outside, &mask);
}

fn rounded(canvas: &skia_safe::Canvas, rect: Rect, radius: f32, color: Color) {
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(color);
    canvas.draw_round_rect(rect, radius, radius, &paint);
}
const BUTTON_SIZE: f32 = 32.0;
const FOOTER_GAP: f32 = SECTION_GAP;

fn list_panel_height(last_bottom: f32, paginated: bool) -> f32 {
    let end = if paginated { page_buttons(last_bottom).1.bottom } else { last_bottom };
    end + PANEL_BOTTOM_PAD
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Icon {
    Play,
    Pause,
    Speaker(u8),
    Muted,
    Previous,
    Next,
    SkipPrevious,
    SkipNext,
    ChevronDown,
    ChevronUp,
    Plus,
    Check,
    Settings,
    Search,
    ScreenText,
    ScreenTranslate,
    ScreenMirror,
    Discord,
    Headphones,
    HeadphonesOff,
    AudioDevices,
    Notifications,
    NotificationsOff,
    Assistants,
    ChatGpt,
    Codex,
    Claude,
    Send,
    Close,
    Trash,
    Download,
    OpenExternal,
    Eye,
    EyeOff,
    More,
    Hourglass,
    Timer,
    Minus,
    Reset,
    MusicNote,
    MusicMode,
    Brightness,
    Mixer,
    Window,
    Lyrics,
    Spotify,
    Clipboard,
    Files,
    File,
    CopyPath,
    Microphone,
    MicrophoneMuted,
    Minimize,
    Maximize,
    Restore,
}
fn button_rect(x: f32, y: f32) -> Rect {
    Rect::from_xywh(x, y, BUTTON_SIZE, BUTTON_SIZE)
}
fn mute_button(y: f32) -> Rect {
    button_rect(RIGHT - BUTTON_SIZE, y + (ROW - BUTTON_SIZE) / 2.0)
}
fn trailing_button(right: f32, top: f32, index: usize) -> Rect {
    button_rect(right - BUTTON_SIZE - index as f32 * LIST_STEP, top)
}
fn page_buttons(y: f32) -> (Rect, Rect) {
    let center = W as f32 / 2.0;
    (
        button_rect(center - 62.0, y + FOOTER_GAP),
        button_rect(center + 30.0, y + FOOTER_GAP),
    )
}
fn windows_button() -> Rect {
    button_rect(LEFT, 7.0)
}
fn window_minimize_button() -> Rect {
    trailing_button(RIGHT, PANEL_TOP + 12.0, 1)
}
fn window_maximize_button() -> Rect {
    trailing_button(RIGHT, PANEL_TOP + 12.0, 0)
}
const DEVICE_PAGE_SIZE: usize = 3;
fn devices_button() -> Rect {
    button_rect(LEFT, 7.0)
}
fn microphone_button() -> Rect {
    button_rect(LEFT, PANEL_TOP + 4.0)
}
fn device_output_top() -> f32 {
    microphone_button().bottom + SECTION_GAP + LIST_STEP
}
fn device_input_top(outputs: usize) -> f32 {
    device_row(device_output_top(), outputs.clamp(1, DEVICE_PAGE_SIZE) - 1).bottom
        + SECTION_GAP + LIST_STEP
}
fn device_row(top: f32, index: usize) -> Rect {
    Rect::from_xywh(LEFT, top + index as f32 * LIST_STEP, RIGHT - LEFT, 32.0)
}
fn device_pages(count: usize) -> usize {
    count.div_ceil(DEVICE_PAGE_SIZE).max(1)
}
fn device_nav(top: f32) -> (Rect, Rect) {
    (
        trailing_button(RIGHT, top - LIST_STEP, 1),
        trailing_button(RIGHT, top - LIST_STEP, 0),
    )
}
fn devices_height(outputs: usize, inputs: usize, error: bool) -> f32 {
    let end = device_row(device_input_top(outputs), inputs.clamp(1, DEVICE_PAGE_SIZE) - 1).bottom;
    end + PANEL_BOTTOM_PAD + if error { 24.0 } else { 0.0 }
}
fn settings_button() -> Rect {
    button_rect(RIGHT - 24.0, 7.0)
}
const SETTINGS_GROUP_PAD: f32 = CONTROL_GAP;
const SETTINGS_GROUP_GAP: f32 = SECTION_GAP;
const SETTINGS_INSET: f32 = 8.0;
const SETTINGS_ROW_STEP: f32 = BUTTON_SIZE + 6.0;
const PLACEMENT_ROW_GAP: f32 = 4.0;
const PLACEMENT_ROW_HEIGHT: f32 = 28.0;
const SHORTCUT_PREVIEW_STEP: f32 = BUTTON_SIZE + PLACEMENT_ROW_GAP;
const SETTINGS_NEXT_GROUP: f32 = BUTTON_SIZE + SETTINGS_GROUP_PAD * 2.0 + SETTINGS_GROUP_GAP;
const SETTINGS_RIGHT: f32 = RIGHT - SETTINGS_INSET;
const SETTINGS_LABEL_LEFT: f32 = LEFT + 12.0;
const MUSIC_SETTINGS_TOP: f32 = PANEL_TOP + SETTINGS_GROUP_PAD;
const MUSIC_SETTINGS_TOGGLES_TOP: f32 = MUSIC_SETTINGS_TOP + SETTINGS_ROW_STEP;
const SETTINGS_SYSTEM_TOP: f32 = MUSIC_SETTINGS_TOGGLES_TOP + SETTINGS_NEXT_GROUP;
const RENDERER_TOP: f32 = SETTINGS_SYSTEM_TOP + SETTINGS_ROW_STEP;
const OCR_LANGUAGE_TOP: f32 = RENDERER_TOP + SETTINGS_ROW_STEP;
const SETTINGS_PLACEMENT_TOP: f32 = OCR_LANGUAGE_TOP + SETTINGS_NEXT_GROUP;

fn settings_group(first_top: f32, last_bottom: f32) -> Rect {
    Rect::new(LEFT, first_top - SETTINGS_GROUP_PAD, RIGHT, last_bottom + SETTINGS_GROUP_PAD)
}

fn draw_settings_group(canvas: &skia_safe::Canvas, bounds: Rect, alpha: u8) {
    rounded(canvas, bounds, 14.0, Color::from_argb(alpha, 16, 19, 26));
}

fn music_settings_bounds() -> Rect {
    settings_group(MUSIC_SETTINGS_TOP, MUSIC_SETTINGS_TOGGLES_TOP + BUTTON_SIZE)
}

fn system_settings_bounds() -> Rect {
    settings_group(SETTINGS_SYSTEM_TOP, OCR_LANGUAGE_TOP + BUTTON_SIZE)
}
fn account_button() -> Rect {
    Rect::from_xywh(SETTINGS_RIGHT - 94.0, MUSIC_SETTINGS_TOP, 94.0, BUTTON_SIZE)
}
fn paired_settings_rows(top: f32) -> (Rect, Rect) {
    let width = (RIGHT - LEFT) / 2.0;
    (
        Rect::from_xywh(LEFT, top, width, BUTTON_SIZE),
        Rect::from_xywh(LEFT + width, top, width, BUTTON_SIZE),
    )
}
fn music_setting_rows() -> (Rect, Rect) {
    paired_settings_rows(MUSIC_SETTINGS_TOGGLES_TOP)
}
fn settings_icon_button(row: Rect) -> Rect {
    button_rect(row.right - BUTTON_SIZE - SETTINGS_INSET, row.top)
}
fn notifications_setting_row() -> Rect {
    paired_settings_rows(SETTINGS_SYSTEM_TOP).0
}
fn autostart_row() -> Rect {
    paired_settings_rows(SETTINGS_SYSTEM_TOP).1
}

const RENDERER_BUTTON_GAP: f32 = 8.0;

fn renderer_buttons() -> [(RendererMode, Rect, &'static str); 2] {
    let gpu = Rect::from_xywh(SETTINGS_RIGHT - 56.0, RENDERER_TOP, 56.0, BUTTON_SIZE);
    let light = Rect::from_xywh(
        gpu.left - RENDERER_BUTTON_GAP - 86.0, RENDERER_TOP, 86.0, BUTTON_SIZE,
    );
    [(RendererMode::Light, light, "Лёгкий"), (RendererMode::Gpu, gpu, "GPU")]
}

fn renderer_restart_button() -> Rect {
    let [(_, light, _), _] = renderer_buttons();
    let width = 122.0;
    Rect::from_xywh(light.left - RENDERER_BUTTON_GAP - width, light.top, width, BUTTON_SIZE)
}

fn ocr_language_buttons() -> [(screen_ocr::LanguageChoice, Rect, &'static str); 3] {
    use screen_ocr::LanguageChoice;
    let english = Rect::from_xywh(SETTINGS_RIGHT - 76.0, OCR_LANGUAGE_TOP, 76.0, BUTTON_SIZE);
    let russian = Rect::from_xywh(english.left - 84.0, OCR_LANGUAGE_TOP, 76.0, BUTTON_SIZE);
    let system = Rect::from_xywh(russian.left - 84.0, OCR_LANGUAGE_TOP, 76.0, BUTTON_SIZE);
    [
        (LanguageChoice::Auto, system, "Авто"),
        (LanguageChoice::Russian, russian, "Русский"),
        (LanguageChoice::English, english, "English"),
    ]
}

fn placement_button() -> Rect {
    Rect::from_xywh(LEFT, SETTINGS_PLACEMENT_TOP, RIGHT - LEFT, BUTTON_SIZE)
}
fn shortcut_setting_row(index: usize, overflow: f32) -> Rect {
    let gap = 8.0;
    let width = (RIGHT - LEFT - 2.0 * SETTINGS_INSET - gap) / 2.0;
    let x = LEFT + SETTINGS_INSET + (index % 2) as f32 * (width + gap);
    let preview_rows = 1.0 + overflow / SHORTCUT_ROW_STEP;
    let y = placement_button().bottom + 2.0 * CONTROL_GAP + (preview_rows - 1.0) * SHORTCUT_PREVIEW_STEP + BUTTON_SIZE
        + (index / 2) as f32 * (PLACEMENT_ROW_HEIGHT + PLACEMENT_ROW_GAP);
    Rect::from_xywh(x, y, width, PLACEMENT_ROW_HEIGHT)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AssistantRequestRoute {
    Show,
    Queue,
    Return,
}
fn claude_request_route(
    hidden: bool,
    fits: bool,
    expanded: bool,
    already_pending: bool,
) -> AssistantRequestRoute {
    if hidden || !fits || already_pending {
        AssistantRequestRoute::Return
    } else if !expanded {
        AssistantRequestRoute::Show
    } else {
        AssistantRequestRoute::Queue
    }
}
fn placement_settings_bounds(open: bool, overflow: f32) -> Rect {
    let header = placement_button();
    let bottom = if open {
        shortcut_setting_row(quick_access::Shortcut::ALL.len() - 1, overflow).bottom
    } else {
        header.bottom
    };
    settings_group(header.top, bottom)
}
fn settings_height(open: bool, overflow: f32) -> f32 {
    placement_settings_bounds(open, overflow).bottom + PANEL_BOTTOM_PAD
}
fn shortcut_preview_rect(rect: Rect) -> Rect {
    let center = W as f32 / 2.0;
    let x = center + (rect.center_x() - center) * 0.90 - rect.width() / 2.0;
    let row = (rect.top - 7.0) / SHORTCUT_ROW_STEP;
    let y = row * SHORTCUT_PREVIEW_STEP;
    Rect::from_xywh(x, placement_button().bottom + CONTROL_GAP + y, rect.width(), rect.height())
}
fn shortcut_quick_button(tile: Rect) -> Rect {
    let eye = shortcut_visibility_button(tile);
    Rect::from_xywh(eye.left - 24.0, tile.top, 24.0, tile.height())
}
fn shortcut_visibility_button(tile: Rect) -> Rect {
    Rect::from_xywh(tile.right - BUTTON_SIZE, tile.top, BUTTON_SIZE, tile.height())
}
fn shortcut_positions(count: usize, clock_width: f32) -> (Vec<Rect>, usize, f32) {
    let center = W as f32 / 2.0;
    let clock_left = center - clock_width / 2.0 - 8.0;
    let clock_right = center + clock_width / 2.0 + 8.0;
    let mut slots = Vec::new();
    // Settings occupies the outer right slot; fill the remaining seven from the edges.
    const HEADER_BUTTON: f32 = BUTTON_SIZE;
    for (left, right) in [(52.0, Some(356.0)), (92.0, Some(316.0)),
        (132.0, Some(276.0)), (172.0, None)] {
        if left + HEADER_BUTTON <= clock_left {
            slots.push(Rect::from_xywh(left, 7.0, HEADER_BUTTON, HEADER_BUTTON));
        }
        if let Some(right) = right.filter(|&x| x >= clock_right) {
            slots.push(Rect::from_xywh(right, 7.0, HEADER_BUTTON, HEADER_BUTTON));
        }
    }
    let header = count.min(slots.len());
    slots.truncate(header);
    const SLOTS_PER_ROW: usize = 8;
    let extra = count - header;
    for index in 0..extra {
        let row = index / SLOTS_PER_ROW + 1;
        let slot = index % SLOTS_PER_ROW;
        let left = 52.0 + (slot / 2) as f32 * LIST_STEP;
        let x = if slot % 2 == 0 { left } else { W as f32 - left - BUTTON_SIZE };
        slots.push(button_rect(x, 7.0 + row as f32 * SHORTCUT_ROW_STEP));
    }
    (slots, header, extra.div_ceil(SLOTS_PER_ROW) as f32 * SHORTCUT_ROW_STEP)
}

fn more_tools_button(base_height: f32) -> Rect {
    trailing_button(RIGHT, base_height - PANEL_BOTTOM_PAD + CONTROL_GAP, 0)
}
fn more_tool_row(base_height: f32, index: usize) -> Rect {
    const COLUMNS: usize = 8;
    let x = LEFT + (index % COLUMNS) as f32 * LIST_STEP;
    let y = more_tools_button(base_height).bottom + CONTROL_GAP + (index / COLUMNS) as f32 * LIST_STEP;
    button_rect(x, y)
}
fn more_tools_height(base: f32, count: usize, open: bool) -> f32 {
    if count == 0 {
        return base;
    }
    let bottom = if open { more_tool_row(base, count - 1).bottom } else { more_tools_button(base).bottom };
    bottom + PANEL_BOTTOM_PAD
}
fn secondary_shortcuts(shortcuts: quick_access::Shortcuts, notifications: bool) -> Vec<quick_access::Shortcut> {
    use quick_access::Shortcut;
    Shortcut::DEFAULT_QUICK.into_iter().filter(|&shortcut| {
        !shortcuts.hidden(shortcut) && !shortcuts.in_quick_access(shortcut)
            && (shortcut != Shortcut::Notifications || notifications)
    }).collect()
}
fn ordered_shortcuts(
    order: &[quick_access::Shortcut], shortcuts: quick_access::Shortcuts, notifications_enabled: bool,
) -> Vec<quick_access::Shortcut> {
    use quick_access::Shortcut;
    let visible = |shortcut| !shortcuts.hidden(shortcut) && shortcuts.in_quick_access(shortcut)
        && (shortcut != Shortcut::Notifications || notifications_enabled);
    let mut actions: Vec<_> = order.iter().copied()
        .filter(|&shortcut| shortcuts.has(shortcut) && visible(shortcut))
        .collect();
    actions.extend(Shortcut::DEFAULT_QUICK.into_iter()
        .filter(|&shortcut| !shortcuts.has(shortcut) && visible(shortcut)));
    actions
}

fn header_message_width(rects: &[(quick_access::Shortcut, Rect)]) -> f32 {
    let center = W as f32 / 2.0;
    let mut left = LEFT;
    let mut right = settings_button().left;
    for (_, rect) in rects.iter().filter(|(_, rect)| rect.top < HEADER_HEIGHT) {
        if rect.right <= center {
            left = left.max(rect.right);
        } else if rect.left >= center {
            right = right.min(rect.left);
        }
    }
    ((center - left).min(right - center) * 2.0 - 12.0).max(1.0)
}
fn shortcut_icon(shortcut: quick_access::Shortcut) -> Icon {
    match shortcut {
        quick_access::Shortcut::Music => Icon::MusicNote,
        quick_access::Shortcut::Volume => Icon::Speaker(65),
        quick_access::Shortcut::Brightness => Icon::Brightness,
        quick_access::Shortcut::Mixer => Icon::Mixer,
        quick_access::Shortcut::Windows => Icon::Window,
        quick_access::Shortcut::Lyrics => Icon::Lyrics,
        quick_access::Shortcut::Spotify => Icon::Spotify,
        quick_access::Shortcut::Search => Icon::Search,
        quick_access::Shortcut::ScreenText => Icon::ScreenText,
        quick_access::Shortcut::ScreenTranslate => Icon::ScreenTranslate,
        quick_access::Shortcut::AudioDevices => Icon::AudioDevices,
        quick_access::Shortcut::Timer => Icon::Timer,
        quick_access::Shortcut::Notifications => Icon::Notifications,
        quick_access::Shortcut::Assistants => Icon::Assistants,
        quick_access::Shortcut::Codex => Icon::Codex,
        quick_access::Shortcut::Claude => Icon::Claude,
        quick_access::Shortcut::Clipboard => Icon::Clipboard,
        quick_access::Shortcut::Files => Icon::Files,
        quick_access::Shortcut::ScreenMirror => Icon::ScreenMirror,
        quick_access::Shortcut::Discord => Icon::Discord,
    }
}
fn inline_window_buttons(row: Rect) -> (Rect, Rect) {
    (
        trailing_button(row.right, row.top, 1),
        trailing_button(row.right, row.top, 0),
    )
}
fn file_animation_targets(expanded: bool, hidden: bool, hover: bool, has_files: bool, notice: bool) -> (f32, f32) {
    let hover_target = if hover && !hidden { 1.0 } else { 0.0 };
    let shelf_target = if !expanded && !hidden && !hover && !notice && has_files { 1.0 } else { 0.0 };
    (hover_target, shelf_target)
}
fn drag_hint_phase(elapsed: f32, reduce: bool) -> f32 {
    if reduce { 0.0 } else { (elapsed / 1.25).rem_euclid(1.0) }
}
fn file_hover_geometry(width: f32, height: f32, hover: f32) -> (f32, f32) {
    let t = hover.clamp(0.0, 1.0);
    (width + 100.0 * t, (height + 44.0 * t).min(HT as f32))
}
fn file_island_reveal(reveal: f32, lyrics: f32) -> f32 {
    reveal.clamp(0.0, 1.0) * (1.0 - 0.5 * lyrics.clamp(0.0, 1.0))
}
fn file_island_geometry(base_width: f32, reveal: f32, side: i32) -> (f32, f32) {
    let extra = 32.0 * reveal.clamp(0.0, 1.0);
    let width = base_width + extra;
    let left = (W as f32 - base_width) / 2.0 - if side < 0 { extra } else { 0.0 };
    (left, width)
}
fn file_chip_rect(left: f32, width: f32, side: i32) -> Rect {
    let x = if side < 0 { left + 8.0 } else { left + width - 40.0 };
    button_rect(x, 7.0)
}
fn compact_file_chip(left: f32, width: f32, side: i32, music: f32) -> Rect {
    let chip = file_chip_rect(left, width, side);
    button_rect(chip.left, chip.top + 8.0 * music)
}
fn downloads_tab_button() -> Rect {
    trailing_button(RIGHT, PANEL_TOP, 0)
}
fn airplay_power_button() -> Rect {
    trailing_button(RIGHT, PANEL_TOP, 0)
}
fn airplay_autostart_row() -> Rect {
    Rect::from_xywh(LEFT, TOOLBAR_LIST_TOP + 48.0, RIGHT - LEFT, BUTTON_SIZE)
}
fn download_actions(row: Rect) -> (Rect, Rect) {
    (
        trailing_button(row.right, row.top, 1),
        trailing_button(row.right, row.top, 0),
    )
}
const DISCORD_ROW_HEIGHT: f32 = 26.0;
const DISCORD_ROW_GAP: f32 = 4.0;

fn discord_row(index: usize) -> Rect {
    let y = PANEL_TOP + BUTTON_SIZE + CONTROL_GAP
        + index as f32 * (DISCORD_ROW_HEIGHT + DISCORD_ROW_GAP);
    Rect::from_xywh(LEFT, y, RIGHT - LEFT, DISCORD_ROW_HEIGHT)
}

fn discord_row_button(right: f32, top: f32, index: usize) -> Rect {
    let x = right - DISCORD_ROW_HEIGHT - index as f32 * (DISCORD_ROW_HEIGHT + DISCORD_ROW_GAP);
    Rect::from_xywh(x, top, DISCORD_ROW_HEIGHT, DISCORD_ROW_HEIGHT)
}

fn discord_page_buttons() -> (Rect, Rect) {
    let top = discord_row(PAGE_SIZE - 1).bottom + DISCORD_ROW_GAP;
    (discord_row_button(RIGHT, top, 1), discord_row_button(RIGHT, top, 0))
}

fn discord_height(count: usize) -> f32 {
    let bottom = match count {
        0 => PANEL_TOP + BUTTON_SIZE,
        1..=PAGE_SIZE => discord_row(count - 1).bottom,
        _ => discord_page_buttons().1.bottom,
    };
    bottom + PANEL_BOTTOM_PAD
}

fn discord_call_title(bot_available: bool) -> Rect {
    let first = if bot_available { PAGE_SIZE } else { PAGE_SIZE - 1 };
    let right = trailing_button(RIGHT, PANEL_TOP, first).left - CONTROL_GAP;
    Rect::from_xywh(LEFT, PANEL_TOP, right - LEFT, BUTTON_SIZE)
}

fn discord_elapsed(text: &str) -> Option<String> {
    let mut total = 0u32;
    let mut found = false;
    for part in text.split(',') {
        let mut words = part.split_whitespace();
        let value = words.next()?.parse::<u32>().ok()?;
        let unit = words.next()?;
        let factor = match unit {
            "день" | "дня" | "дней" | "day" | "days" => 86_400,
            "час" | "часа" | "часов" | "hour" | "hours" => 3_600,
            "минута" | "минуты" | "минут" | "minute" | "minutes" => 60,
            "секунда" | "секунды" | "секунд" | "second" | "seconds" => 1,
            _ => return None,
        };
        total = total.checked_add(value.checked_mul(factor)?)?;
        found = true;
    }
    found.then(|| if total >= 3600 {
        format!("{}:{:02}:{:02}", total / 3_600, (total / 60) % 60, total % 60)
    } else {
        format!("{:02}:{:02}", total / 60, total % 60)
    })
}
fn shelf_row(index: usize) -> Rect {
    Rect::from_xywh(LEFT, TOOLBAR_LIST_TOP + index as f32 * LIST_STEP, RIGHT - LEFT, BUTTON_SIZE)
}
fn shelf_footer(count: usize) -> f32 {
    shelf_row(count.clamp(1, 4) - 1).bottom
}
fn shelf_height(count: usize) -> f32 {
    list_panel_height(shelf_footer(count), count > 4)
}
fn quick_mixer_row(index: usize) -> f32 {
    PANEL_TOP + 32.0 + index as f32 * ROW
}
fn quick_mixer_footer(sessions: usize) -> f32 {
    quick_mixer_row(sessions.clamp(1, PAGE_SIZE) - 1) + ROW
}
fn quick_height(view: quick_access::Shortcut, sessions: usize) -> f32 {
    match view {
        quick_access::Shortcut::Music => PANEL_TOP + 106.0,
        quick_access::Shortcut::Volume | quick_access::Shortcut::Brightness => {
            slider_panel_top() + ROW + PANEL_BOTTOM_PAD
        }
        quick_access::Shortcut::Mixer => {
            list_panel_height(quick_mixer_footer(sessions), sessions > PAGE_SIZE)
        }
        quick_access::Shortcut::Timer => timer_value_rect().bottom + PANEL_BOTTOM_PAD,
        quick_access::Shortcut::ScreenTranslate => translation_buttons()[0].1.bottom + PANEL_BOTTOM_PAD,
        quick_access::Shortcut::ScreenMirror => airplay_autostart_row().bottom + PANEL_BOTTOM_PAD,
        quick_access::Shortcut::Assistants => assistant_row(sessions.clamp(1, 2) - 1).bottom + PANEL_BOTTOM_PAD,
        quick_access::Shortcut::Clipboard | quick_access::Shortcut::Files => PANEL_TOP + 230.0,
        _ => 174.0,
    }
}
fn translation_buttons() -> [(screen_search::TranslationMode, Rect, &'static str); 3] {
    use screen_search::TranslationMode;
    let width = (RIGHT - LEFT - 2.0 * CONTROL_GAP) / 3.0;
    let choices = [
        (TranslationMode::Once, "Один раз"),
        (TranslationMode::Area, "Живая область"),
        (TranslationMode::Monitor, "Живой монитор"),
    ];
    std::array::from_fn(|index| {
        let (mode, label) = choices[index];
        let left = LEFT + index as f32 * (width + CONTROL_GAP);
        (mode, Rect::from_xywh(left, PANEL_TOP + 25.0, width, BUTTON_SIZE), label)
    })
}

fn slider_panel_top() -> f32 {
    PANEL_TOP + 28.0
}
const NOTIFICATION_PAGE_SIZE: usize = 3;
fn notification_row(index: usize) -> Rect {
    let height = 48.0;
    Rect::from_xywh(
        LEFT,
        TOOLBAR_LIST_TOP + index as f32 * (height + CONTROL_GAP),
        RIGHT - LEFT,
        height,
    )
}
fn notification_clear_button() -> Rect {
    trailing_button(RIGHT, PANEL_TOP, 0)
}
fn notification_focus_button() -> Rect {
    trailing_button(RIGHT, PANEL_TOP, 1)
}
fn notification_focus_preset(index: usize) -> Rect {
    let focus = notification_focus_button();
    let width = 50.0;
    Rect::from_xywh(
        focus.left - (2 - index) as f32 * (width + CONTROL_GAP),
        focus.top + 2.0, width, 28.0,
    )
}
fn notification_remove_button(row: Rect) -> Rect {
    button_rect(row.right - BUTTON_SIZE - CONTROL_GAP, row.top + CONTROL_GAP)
}
fn notification_footer(count: usize) -> f32 {
    notification_row(count.clamp(1, NOTIFICATION_PAGE_SIZE) - 1).bottom
}
fn notification_panel_height(count: usize) -> f32 {
    list_panel_height(notification_footer(count), count > NOTIFICATION_PAGE_SIZE)
}
const CODEX_LEFT: f32 = 80.0;
const CODEX_RIGHT: f32 = 400.0;
struct CodexReplyLayout {
    question_lines: Vec<String>,
    options: Vec<(Rect, Vec<String>)>,
    input: Option<Rect>,
    send: Rect,
    height: f32,
}
fn wrap_full_text(font: &Font, text: &str, width: f32, max_lines: usize) -> Option<Vec<String>> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let candidate = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{} {}", line, word)
        };
        if text_fallback::width(font, &candidate) <= width {
            line = candidate;
            continue;
        }
        if line.is_empty() {
            return None;
        }
        lines.push(std::mem::take(&mut line));
        if lines.len() >= max_lines || text_fallback::width(font, word) > width {
            return None;
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    if lines.len() > max_lines {
        None
    } else {
        Some(lines)
    }
}
fn wrap_reply_input(font: &Font, value: &str, width: f32, max_lines: usize) -> Option<Vec<String>> {
    if value.is_empty() {
        return Some(Vec::new());
    }
    let mut lines = Vec::new();
    let mut line = String::new();
    for ch in value.chars() {
        let mut candidate = line.clone();
        candidate.push(ch);
        if text_fallback::width(font, &candidate) > width {
            if line.is_empty() || lines.len() + 1 >= max_lines {
                return None;
            }
            lines.push(std::mem::take(&mut line));
            line.push(ch);
            if text_fallback::width(font, &line) > width {
                return None;
            }
        } else {
            line = candidate;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    Some(lines)
}
fn codex_reply_layout(font: &Font, question: &codex_reply::Question) -> Option<CodexReplyLayout> {
    let mut body = font.clone();
    body.set_size(14.0);
    let mut label = font.clone();
    label.set_size(12.0);
    let question_lines =
        wrap_full_text(&body, &question.question, CODEX_RIGHT - CODEX_LEFT - 8.0, 5)?;
    if question_lines.is_empty() || question.options.len() > 3 {
        return None;
    }
    let mut after_options = PANEL_TOP + 32.0 + question_lines.len() as f32 * 18.0;
    let mut options = Vec::new();
    for option in &question.options {
        let lines = wrap_full_text(&label, option, CODEX_RIGHT - CODEX_LEFT - 28.0, 3)?;
        if lines.is_empty() {
            return None;
        }
        let height = (lines.len() as f32 * 16.0 + 16.0).max(32.0);
        options.push((
            Rect::from_xywh(CODEX_LEFT, after_options, CODEX_RIGHT - CODEX_LEFT, height),
            lines,
        ));
        after_options += height + CONTROL_GAP;
    }
    let input = question.text.then(|| {
        Rect::from_xywh(
            CODEX_LEFT,
            after_options + 4.0,
            CODEX_RIGHT - CODEX_LEFT - 44.0,
            58.0,
        )
    });
    let send_y = if question.text {
        after_options + 17.0
    } else {
        after_options + 4.0
    };
    let send = button_rect(CODEX_RIGHT - BUTTON_SIZE, send_y);
    let height = if let Some(rect) = input {
        rect.bottom.max(send.bottom) + 12.0
    } else {
        send.bottom + 12.0
    };
    if height >= HT as f32 {
        return None;
    }
    Some(CodexReplyLayout {
        question_lines,
        options,
        input,
        send,
        height,
    })
}
fn codex_option_rect(layout: &CodexReplyLayout, index: usize) -> Rect {
    layout.options[index].0
}
fn timer_tab(index: usize) -> Rect {
    button_rect(204.0 + index as f32 * 40.0, PANEL_TOP + 2.0)
}
fn timer_value_rect() -> Rect {
    Rect::from_xywh(152.0, timer_tab(0).bottom + SECTION_GAP, 80.0, BUTTON_SIZE)
}
fn timer_buttons(_mode: timers::Mode) -> [Rect; 4] {
    let y = timer_value_rect().top;
    [
        button_rect(112.0, y),
        button_rect(240.0, y),
        button_rect(280.0, y),
        button_rect(320.0, y),
    ]
}
const FOCUS_SIDE_WIDTH: f32 = 30.0;

const FOCUS_GAP: f32 = 6.0;
const FOCUS_HIT_WIDTH: f32 = 24.0;

fn compact_focus_bounds(
    outer_right: f32, side: f32, clock_width: f32,
    media: &CompactMediaLayout, media_visibility: f32,
) -> Rect {
    let near_clock = W as f32 / 2.0 + clock_width / 2.0 + 21.0;
    let after_spectrum = media.bar_start + 8.0 * media.bar_gap + media.bar_width
        + FOCUS_GAP + FOCUS_HIT_WIDTH / 2.0;
    let inline = near_clock + (after_spectrum - near_clock) * media_visibility;
    let near_edge = outer_right - FOCUS_SIDE_WIDTH / 2.0;
    let center = inline + (near_edge - inline) * side;
    let y = 23.0 + (media.center_y - 23.0) * media_visibility;
    Rect::from_xywh(center - FOCUS_HIT_WIDTH / 2.0, y - 12.0, FOCUS_HIT_WIDTH, 24.0)
}
fn assistant_row(index: usize) -> Rect {
    Rect::from_xywh(LEFT, PANEL_TOP + 32.0 + index as f32 * (36.0 + CONTROL_GAP), RIGHT - LEFT, 36.0)
}
fn assistant_open_button(row: Rect) -> Rect {
    let size = 28.0;
    Rect::from_xywh(row.right - size - 6.0, row.center_y() - size / 2.0, size, size)
}
fn assistant_status_rgb(state: assistant_status::State) -> [u8; 3] {
    use assistant_status::State;
    match state {
        State::Working => [165, 195, 238],
        State::Waiting => [236, 186, 126],
        State::Done => [148, 213, 182],
    }
}
fn matching_spotify_track(track: Option<&media::Track>, state: &spotify::State) -> bool {
    match (track, state) {
        (
            Some(track),
            spotify::State::Ready {
                title,
                artists,
                uri: Some(_),
                saved: Some(_),
                ..
            },
        ) => spotify_track_matches(track, title, artists),
        _ => false,
    }
}
fn is_spotify_source(source: &str) -> bool {
    source.to_ascii_lowercase().contains("spotify")
}
fn spotify_track_matches(track: &media::Track, title: &str, artists: &[String]) -> bool {
    if !is_spotify_source(&track.source) {
        return false;
    }
    let displayed_artist = track.artist.to_lowercase();
    track.title.trim().eq_ignore_ascii_case(title.trim())
        && !displayed_artist.trim().is_empty()
        && artists.iter().any(|artist| {
            !artist.trim().is_empty() && displayed_artist.contains(&artist.trim().to_lowercase())
        })
}
fn spotify_lyrics_id<'a>(track: &media::Track, state: &'a spotify::State) -> Option<&'a str> {
    match state {
        spotify::State::Ready { title, artists, uri: Some(uri), .. }
            if spotify_track_matches(track, title, artists) => lyrics::spotify_track_id(uri),
        _ => None,
    }
}
fn media_lyrics_query(track: &media::Track) -> Option<lyrics::Query> {
    let source = track.source.to_ascii_lowercase();
    if !(is_spotify_source(&source) || source.contains("dotify"))
        || track.title.trim().is_empty()
        || track.artist.trim().is_empty()
        || track.end <= track.start
    {
        return None;
    }
    Some(lyrics::Query {
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        duration: ((track.end - track.start) as u64) / 10_000_000,
    })
}
fn contains(rect: Rect, cursor: (f64, f64)) -> bool {
    (rect.left..rect.right).contains(&(cursor.0 as f32))
        && (rect.top..rect.bottom).contains(&(cursor.1 as f32))
}
#[derive(Default)]
struct HoverRegions {
    cursor: (f64, f64),
    rects: Vec<Rect>,
}

impl HoverRegions {
    fn begin_frame(&mut self, cursor: (f64, f64)) {
        self.cursor = cursor;
        self.rects.clear();
    }

    fn hit(&mut self, rect: Rect) -> bool {
        self.rects.push(rect);
        contains(rect, self.cursor)
    }

    fn changed(&self, previous: (f64, f64), current: (f64, f64)) -> bool {
        self.rects.iter().any(|&rect| contains(rect, previous) != contains(rect, current))
    }
}

#[derive(Default)]
struct ButtonAnimation {
    hover: Motion,
    press: Motion,
    icon: Option<Icon>,
    previous_icon: Option<Icon>,
    icon_progress: f32,
}
#[derive(Default)]
struct ButtonAnimations {
    states: std::collections::HashMap<(i32, i32), ButtonAnimation>,
    pressed_at: Option<(f64, f64)>,
    hot: Option<Rect>,
    dt: f32,
    reduce: bool,
    moving: bool,
}
impl ButtonAnimations {
    fn begin_frame(&mut self, dt: f32, reduce: bool) {
        self.dt = dt;
        self.reduce = reduce;
        self.moving = false;
        self.hot = None;
    }
    fn press(&mut self, cursor: (f64, f64)) {
        self.pressed_at = Some(cursor);
        if !self.reduce {
            if let Some(rect) = self.hot.filter(|rect| contains(*rect, cursor)) {
                let key = (rect.left.round() as i32, rect.top.round() as i32);
                let press = &mut self.states.entry(key).or_default().press;
                press.value = 0.65;
                press.velocity = 0.0;
            }
        }
    }
    fn release(&mut self) {
        self.pressed_at = None;
    }
    fn icon_transition(&mut self, rect: Rect, icon: Icon) -> (Option<Icon>, f32) {
        let icon = match icon {
            Icon::Speaker(value) => Icon::Speaker(match value {
                0 => 0,
                1..=33 => 1,
                34..=66 => 34,
                _ => 67,
            }),
            _ => icon,
        };
        let key = (rect.left.round() as i32, rect.top.round() as i32);
        let state = self.states.entry(key).or_default();
        match state.icon {
            None => {
                state.icon = Some(icon);
                state.icon_progress = 1.0;
            }
            Some(current) if current != icon => {
                state.previous_icon = Some(current);
                state.icon = Some(icon);
                state.icon_progress = 0.0;
            }
            _ => {}
        }
        if self.reduce {
            state.icon_progress = 1.0;
        } else {
            state.icon_progress = (state.icon_progress + self.dt / 0.22).min(1.0);
        }
        if state.icon_progress >= 1.0 {
            state.previous_icon = None;
        }
        self.moving |= state.previous_icon.is_some();
        let t = state.icon_progress;
        (state.previous_icon, t * t * (3.0 - 2.0 * t))
    }
    fn values(&mut self, rect: Rect, hovered: bool) -> (f32, f32) {
        let key = (rect.left.round() as i32, rect.top.round() as i32);
        if hovered {
            self.hot = Some(rect);
        }
        let state = self.states.entry(key).or_default();
        let hover_target = if hovered { 1.0 } else { 0.0 };
        let press_target = if hovered && self.pressed_at.is_some_and(|p| contains(rect, p)) {
            1.0
        } else {
            0.0
        };
        state.hover.step(hover_target, self.dt, 32.0, self.reduce);
        state.press.step(press_target, self.dt, 45.0, self.reduce);
        self.moving |= state.hover.value != hover_target || state.press.value != press_target;
        (
            state.hover.value.clamp(0.0, 1.0),
            state.press.value.clamp(0.0, 1.0),
        )
    }
}
const SELECTED_BUTTON: [u8; 3] = [54, 60, 70];
const SELECTED_BUTTON_HOVER: [u8; 3] = [69, 77, 90];

fn begin_button(
    canvas: &skia_safe::Canvas,
    rect: Rect,
    alpha: u8,
    hovered: bool,
    muted: bool,
    animations: &mut ButtonAnimations,
) {
    let (hover, press) = animations.values(rect, hovered);
    let scale = 1.0 + 0.025 * hover - 0.075 * press;
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    canvas.save();
    canvas.translate((cx, cy));
    canvas.scale((scale, scale));
    canvas.translate((-cx, -cy));
    let base = if muted { SELECTED_BUTTON } else { [25, 27, 33] };
    let target = if muted { SELECTED_BUTTON_HOVER } else { [46, 52, 64] };
    let channel = |i: usize| {
        let start = f32::from(base[i]);
        (start + (f32::from(target[i]) - start) * hover + 5.0 * press) as u8
    };
    rounded(
        canvas,
        rect,
        10.0,
        Color::from_argb(alpha, channel(0), channel(1), channel(2)),
    );
}
fn begin_list_row(
    canvas: &skia_safe::Canvas,
    rect: Rect,
    alpha: u8,
    hovered: bool,
    selected: bool,
    animations: &mut ButtonAnimations,
) {
    let (hover, press) = animations.values(rect, hovered);
    let scale = 1.0 - 0.025 * press;
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    canvas.save();
    canvas.translate((cx, cy));
    canvas.scale((scale, scale));
    canvas.translate((-cx, -cy));
    let opacity = if selected {
        0.85 + 0.15 * hover
    } else {
        0.42 + 0.35 * hover
    };
    if opacity > 0.001 {
        let [r, g, b] = if selected { SELECTED_BUTTON } else { [25, 27, 33] };
        rounded(
            canvas,
            rect,
            10.0,
            Color::from_argb((alpha as f32 * opacity) as u8, r, g, b),
        );
    }
}
fn keycap(
    canvas: &skia_safe::Canvas,
    rect: Rect,
    icon: Icon,
    alpha: u8,
    hovered: bool,
    animations: &mut ButtonAnimations,
) {
    begin_button(
        canvas,
        rect,
        alpha,
        hovered,
        matches!(icon, Icon::Muted),
        animations,
    );
    animate_button_icon(canvas, rect, icon, alpha, animations);
    canvas.restore();
}

fn animate_button_icon(
    canvas: &skia_safe::Canvas, rect: Rect, icon: Icon, alpha: u8,
    animations: &mut ButtonAnimations,
) {
    let (previous, t) = animations.icon_transition(rect, icon);
    if let Some(old) = previous {
        if matches!(
            (old, icon),
            (Icon::Plus, Icon::Check) | (Icon::Check, Icon::Plus)
        ) {
            let check_amount = if icon == Icon::Check { t } else { 1.0 - t };
            draw_save_morph(canvas, rect, alpha, check_amount);
        } else {
            draw_button_icon(
                canvas,
                rect,
                old,
                (alpha as f32 * (1.0 - t)) as u8,
                1.0 - 0.15 * t,
            );
            draw_button_icon(
                canvas,
                rect,
                icon,
                (alpha as f32 * t) as u8,
                0.85 + 0.15 * t,
            );
        }
    } else {
        draw_button_icon(canvas, rect, icon, alpha, 1.0);
    }
}

fn draw_tray_button(
    canvas: &skia_safe::Canvas, rect: Rect, icon: Icon, alpha: u8, hovered: bool,
    animations: &mut ButtonAnimations,
) {
    let (hover, press) = animations.values(rect, hovered);
    let emphasis = (hover + 0.6 * press).min(1.0);
    if emphasis > 0.0 {
        rounded(canvas, rect, 9.0, Color::from_argb(
            (alpha as f32 * emphasis) as u8, 48, 48, 50,
        ));
    }
    canvas.save();
    let scale = 1.0 - 0.13 * press;
    canvas.translate((rect.center_x(), rect.center_y()));
    canvas.scale((scale, scale));
    canvas.translate((-rect.center_x(), -rect.center_y()));
    animate_button_icon(canvas, rect, icon, alpha, animations);
    canvas.restore();
}

fn draw_save_morph(canvas: &skia_safe::Canvas, rect: Rect, alpha: u8, t: f32) {
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_stroke_width(1.6);
    paint.set_stroke_cap(skia_safe::paint::Cap::Round);
    paint.set_color(Color::from_argb(alpha, 228, 234, 248));
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let lerp =
        |a: (f32, f32), b: (f32, f32)| (cx + a.0 + (b.0 - a.0) * t, cy + a.1 + (b.1 - a.1) * t);
    canvas.draw_line(
        lerp((-5.0, 0.0), (-5.5, 0.0)),
        lerp((5.0, 0.0), (-1.5, 4.0)),
        &paint,
    );
    canvas.draw_line(
        lerp((0.0, -5.0), (-1.5, 4.0)),
        lerp((0.0, 5.0), (6.0, -4.5)),
        &paint,
    );
}
fn draw_codex_mark(canvas: &skia_safe::Canvas, center: (f32, f32), scale: f32, paint: &Paint) {
    thread_local! {
        // Source: https://devicons.io/devicons/icons/codex-icon.svg
        static CODEX_PATH: Option<skia_safe::Path> = {
            let svg = include_str!("../assets/codex-icon.svg");
            svg.split(" d=\"").nth(1).and_then(|part| part.split('"').next()).and_then(skia_safe::Path::from_svg)
        };
    }
    CODEX_PATH.with(|path| {
        if let Some(path) = path {
            canvas.save();
            canvas.translate(center);
            canvas.scale((scale, scale));
            canvas.translate((-12.0, -12.0));
            canvas.draw_path(path, paint);
            canvas.restore();
        }
    });
}

fn draw_download_arrow(canvas: &skia_safe::Canvas, center: (f32, f32), scale: f32, paint: &Paint) {
    let point = |x: f32, y: f32| (center.0 + x * scale, center.1 + y * scale);
    let mut arrow = skia_safe::Path::new();
    arrow.move_to(point(0.0, -6.6));
    arrow.line_to(point(0.0, 1.8));
    arrow.move_to(point(-4.0, -2.1));
    arrow.line_to(point(0.0, 1.9));
    arrow.line_to(point(4.0, -2.1));
    canvas.draw_path(&arrow, paint);
}

fn compact_discord_icon(canvas: &skia_safe::Canvas, slot: Rect, alpha: u8) {
    let scale = ((slot.width() - 8.0) / 17.5).clamp(0.0, 0.94);
    if scale > 0.0 {
        draw_button_icon(canvas, slot, Icon::Discord, alpha, scale);
    }
}

fn draw_button_icon(canvas: &skia_safe::Canvas, rect: Rect, icon: Icon, alpha: u8, scale: f32) {
    let center = (
        (rect.left + rect.right) * 0.5,
        (rect.top + rect.bottom) * 0.5,
    );
    canvas.save();
    canvas.translate(center);
    canvas.scale((scale, scale));
    canvas.translate((-center.0, -center.1));
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_stroke_width(1.6);
    paint.set_stroke_cap(skia_safe::paint::Cap::Round);
    paint.set_color(Color::from_argb(alpha, 228, 234, 248));
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let mut outline = paint.clone();
    outline.set_style(skia_safe::PaintStyle::Stroke);
    outline.set_stroke_join(skia_safe::paint::Join::Round);
    let outline_path = |points: &[(f32, f32)], closed: bool| {
        let mut path = skia_safe::Path::new();
        path.move_to((cx + points[0].0, cy + points[0].1));
        for &(x, y) in &points[1..] {
            path.line_to((cx + x, cy + y));
        }
        if closed {
            path.close();
        }
        canvas.draw_path(&path, &outline);
    };
    let stroke = |points: &[(f32, f32)]| outline_path(points, false);
    let box_outline = |x, y, width, height, radius| {
        canvas.draw_round_rect(
            Rect::from_xywh(cx + x, cy + y, width, height),
            radius, radius, &outline,
        );
    };
    match icon {
        Icon::Send => {
            stroke(&[(-5.5, 0.0), (5.5, 0.0)]);
            stroke(&[(1.5, -4.0), (5.5, 0.0), (1.5, 4.0)]);
        }
        Icon::Close => {
            stroke(&[(-4.5, -4.5), (4.5, 4.5)]);
            stroke(&[(-4.5, 4.5), (4.5, -4.5)]);
        }

        Icon::Download => {
            draw_download_arrow(canvas, (cx, cy), 1.0, &outline);
            let mut tray = skia_safe::Path::new();
            tray.move_to((cx - 6.0, cy + 2.5));
            tray.line_to((cx - 6.0, cy + 4.5));
            tray.quad_to((cx - 6.0, cy + 6.0), (cx - 4.5, cy + 6.0));
            tray.line_to((cx + 4.5, cy + 6.0));
            tray.quad_to((cx + 6.0, cy + 6.0), (cx + 6.0, cy + 4.5));
            tray.line_to((cx + 6.0, cy + 2.5));
            canvas.draw_path(&tray, &outline);
        }
        Icon::OpenExternal => {
            stroke(&[(0.0, -6.0), (6.0, -6.0), (6.0, 0.0)]);
            stroke(&[(-1.0, 1.0), (6.0, -6.0)]);
            stroke(&[(-2.0, -4.0), (-6.0, -4.0), (-6.0, 6.0), (4.0, 6.0), (4.0, 2.0)]);
        }
        Icon::Trash => {
            stroke(&[(-7.0, -4.5), (7.0, -4.5)]);
            stroke(&[(-2.5, -4.5), (-2.5, -7.0), (2.5, -7.0), (2.5, -4.5)]);
            stroke(&[(-5.0, -1.5), (-4.3, 6.0), (4.3, 6.0), (5.0, -1.5)]);
        }
        Icon::Assistants => {
            stroke(&[(0.0, -7.0), (2.1, -2.1), (7.0, 0.0), (2.1, 2.1),
                (0.0, 7.0), (-2.1, 2.1), (-7.0, 0.0), (-2.1, -2.1), (0.0, -7.0)]);
            canvas.draw_circle((cx + 6.3, cy - 6.2), 1.15, &paint);
        }
        Icon::ChatGpt | Icon::Claude => {
            thread_local! {
                static CHATGPT_ICON: Option<skia_safe::Image> = skia_safe::Image::from_encoded(
                    skia_safe::Data::new_copy(include_bytes!("../assets/chatgpt-icon.png"))
                ).map(image_with_mipmaps);
                static CLAUDE_ICON: Option<skia_safe::Image> = skia_safe::Image::from_encoded(
                    skia_safe::Data::new_copy(include_bytes!("../assets/claude-icon.png"))
                ).map(image_with_mipmaps);
            }
            let image = if icon == Icon::ChatGpt { &CHATGPT_ICON } else { &CLAUDE_ICON };
            image.with(|image| {
                if let Some(image) = image {
                    let mut image_paint = Paint::default();
                    image_paint.set_anti_alias(true);
                    image_paint.set_alpha(alpha);
                    canvas.draw_image_rect_with_sampling_options(
                        image,
                        None,
                        Rect::from_xywh(cx - 9.0, cy - 9.0, 18.0, 18.0),
                        image_sampling(),
                        &image_paint,
                    );
                }
            });
        }
        Icon::Codex => draw_codex_mark(canvas, (cx, cy), 0.9, &paint),
        Icon::Notifications | Icon::NotificationsOff => {
            let mut outline = Paint::default();
            outline.set_anti_alias(true);
            outline.set_style(skia_safe::PaintStyle::Stroke);
            outline.set_stroke_width(1.6);
            outline.set_stroke_cap(skia_safe::paint::Cap::Round);
            outline.set_color(Color::from_argb(alpha, 228, 234, 248));
            let mut path = skia_safe::Path::new();
            path.move_to((cx - 5.5, cy + 4.0));
            path.line_to((cx - 4.5, cy + 2.0));
            path.line_to((cx - 4.5, cy - 1.5));
            path.cubic_to(
                (cx - 4.5, cy - 7.5),
                (cx + 4.5, cy - 7.5),
                (cx + 4.5, cy - 1.5),
            );
            path.line_to((cx + 4.5, cy + 2.0));
            path.line_to((cx + 5.5, cy + 4.0));
            path.close();
            canvas.draw_path(&path, &outline);
            stroke(&[(-1.5, 6.0), (1.5, 6.0)]);
            if matches!(icon, Icon::NotificationsOff) {
                stroke(&[(-7.0, -7.0), (7.0, 7.0)]);
            }
        }
        Icon::More => {
            for dx in [-5.0, 0.0, 5.0] {
                canvas.draw_circle((cx + dx, cy), 1.2, &paint);
            }
        }
        Icon::Eye | Icon::EyeOff => {
            let mut outline = Paint::default();
            outline.set_anti_alias(true);
            outline.set_style(skia_safe::PaintStyle::Stroke);
            outline.set_stroke_width(1.6);
            outline.set_color(Color::from_argb(alpha, 228, 234, 248));
            let mut path = skia_safe::Path::new();
            path.move_to((cx - 7.0, cy));
            path.quad_to((cx, cy - 8.0), (cx + 7.0, cy));
            path.quad_to((cx, cy + 8.0), (cx - 7.0, cy));
            canvas.draw_path(&path, &outline);
            canvas.draw_circle((cx, cy), 2.0, &outline);
            if icon == Icon::EyeOff {
                stroke(&[(-6.0, -7.0), (6.0, 7.0)]);
            }
        }
        Icon::Hourglass => {
            stroke(&[(-5.0, -7.0), (5.0, -7.0)]);
            stroke(&[(-5.0, 7.0), (5.0, 7.0)]);
            stroke(&[
                (-4.0, -7.0),
                (-4.0, -4.5),
                (0.0, 0.0),
                (4.0, -4.5),
                (4.0, -7.0),
            ]);
            stroke(&[(-4.0, 7.0), (-4.0, 4.5), (0.0, 0.0), (4.0, 4.5), (4.0, 7.0)]);
        }
        Icon::Timer => {
            let mut p = Paint::default();
            p.set_anti_alias(true);
            p.set_style(skia_safe::PaintStyle::Stroke);
            p.set_stroke_width(1.6);
            p.set_stroke_cap(skia_safe::paint::Cap::Round);
            p.set_color(Color::from_argb(alpha, 228, 234, 248));
            canvas.draw_circle((cx, cy + 1.0), 6.0, &p);
            stroke(&[(0.0, 1.0), (0.0, -2.5)]);
            stroke(&[(-2.0, -7.0), (2.0, -7.0)]);
        }
        Icon::Minus => stroke(&[(-5.0, 0.0), (5.0, 0.0)]),
        Icon::Headphones | Icon::HeadphonesOff => {
            let mut arch = skia_safe::Path::new();
            arch.move_to((cx - 6.0, cy + 2.0));
            arch.line_to((cx - 6.0, cy - 0.5));
            arch.cubic_to((cx - 6.0, cy - 8.0), (cx + 6.0, cy - 8.0), (cx + 6.0, cy - 0.5));
            arch.line_to((cx + 6.0, cy + 2.0));
            canvas.draw_path(&arch, &outline);
            box_outline(-7.0, 0.0, 3.5, 6.0, 1.4);
            box_outline(3.5, 0.0, 3.5, 6.0, 1.4);
            if icon == Icon::HeadphonesOff {
                stroke(&[(-7.0, -7.0), (7.0, 7.0)]);
            }
        }
        Icon::Discord => {
            thread_local! {
                // Clyde symbol from https://discord.com/branding
                static DISCORD_PATH: Option<skia_safe::Path> = include_str!("../assets/discord-icon.svg")
                    .split_once(" d=\"").and_then(|(_, data)| data.split_once('"'))
                    .and_then(|(path, _)| skia_safe::Path::from_svg(path));
            }
            DISCORD_PATH.with(|path| {
                if let Some(path) = path {
                    let mut paint = Paint::default();
                    paint.set_anti_alias(true);
                    paint.set_color(Color::from_argb(alpha, 255, 255, 255));
                    canvas.save();
                    canvas.translate((cx, cy));
                    let bounds = path.bounds();
                    let scale = 17.5 / bounds.width();
                    canvas.scale((scale, scale));
                    canvas.translate((-bounds.center_x(), -bounds.center_y()));
                    canvas.draw_path(path, &paint);
                    canvas.restore();
                }
            });
        }
        Icon::ScreenMirror => {
            let mut rear = skia_safe::Path::new();
            rear.move_to((cx - 2.5, cy + 2.0));
            rear.line_to((cx - 5.5, cy + 2.0));
            rear.quad_to((cx - 7.0, cy + 2.0), (cx - 7.0, cy + 0.5));
            rear.line_to((cx - 7.0, cy - 4.5));
            rear.quad_to((cx - 7.0, cy - 6.0), (cx - 5.5, cy - 6.0));
            rear.line_to((cx + 2.0, cy - 6.0));
            rear.quad_to((cx + 3.5, cy - 6.0), (cx + 3.5, cy - 4.5));
            rear.line_to((cx + 3.5, cy - 3.5));
            canvas.draw_path(&rear, &outline);
            box_outline(0.0, -1.0, 7.0, 7.0, 1.5);
        }
        Icon::Reset => {
            let mut p = Paint::default();
            p.set_anti_alias(true);
            p.set_style(skia_safe::PaintStyle::Stroke);
            p.set_stroke_width(1.6);
            p.set_stroke_cap(skia_safe::paint::Cap::Round);
            p.set_color(Color::from_argb(alpha, 228, 234, 248));
            canvas.draw_arc(
                Rect::from_xywh(cx - 5.5, cy - 5.5, 11.0, 11.0),
                -130.0,
                300.0,
                false,
                &p,
            );
            stroke(&[(-5.5, -5.0), (-5.5, -1.5), (-2.0, -1.5)]);
        }
        Icon::MusicMode => {
            stroke(&[(-7.0, 0.0), (-4.7, 0.0), (-2.7, -5.0), (0.0, 5.0),
                (2.8, -3.5), (4.8, 0.0), (7.0, 0.0)]);
        }
        Icon::MusicNote => {
            stroke(&[(-2.0, 4.5), (-2.0, -4.5), (6.0, -6.5), (6.0, 2.5)]);
            for (x, y) in [(-4.0, 4.5), (4.0, 2.5)] {
                canvas.draw_oval(Rect::from_xywh(cx + x - 2.0, cy + y - 1.4, 4.0, 2.8), &paint);
            }
        }
        Icon::Brightness => {
            let mut ring = Paint::default();
            ring.set_anti_alias(true);
            ring.set_style(skia_safe::PaintStyle::Stroke);
            ring.set_stroke_width(1.6);
            ring.set_color(Color::from_argb(alpha, 228, 234, 248));
            canvas.draw_circle((cx, cy), 3.5, &ring);
            for (a, b) in [
                ((-7.0, 0.0), (-5.5, 0.0)),
                ((5.5, 0.0), (7.0, 0.0)),
                ((0.0, -7.0), (0.0, -5.5)),
                ((0.0, 5.5), (0.0, 7.0)),
                ((-5.0, -5.0), (-4.0, -4.0)),
                ((4.0, 4.0), (5.0, 5.0)),
                ((5.0, -5.0), (4.0, -4.0)),
                ((-4.0, 4.0), (-5.0, 5.0)),
            ] {
                stroke(&[a, b]);
            }
        }
        Icon::Mixer => {
            for (x, y) in [(-5.0, -2.5), (0.0, 2.0), (5.0, -1.0)] {
                stroke(&[(x, -6.5), (x, y - 1.9)]);
                stroke(&[(x, y + 1.9), (x, 6.5)]);
                stroke(&[(x - 1.6, y), (x + 1.6, y)]);
            }
        }
        Icon::Window => {
            box_outline(-6.5, -5.5, 13.0, 11.0, 1.7);
            stroke(&[(-6.0, -2.0), (6.0, -2.0)]);
        }
        Icon::Lyrics => {
            stroke(&[(-6.0, -5.0), (6.0, -5.0)]);
            stroke(&[(-6.0, -1.5), (6.0, -1.5)]);
            stroke(&[(-6.0, 2.0), (3.0, 2.0)]);
            stroke(&[(-6.0, 5.5), (1.0, 5.5)]);
        }
        Icon::Spotify => {
            let mut outline = Paint::default();
            outline.set_anti_alias(true);
            outline.set_style(skia_safe::PaintStyle::Stroke);
            outline.set_stroke_width(1.5);
            outline.set_stroke_cap(skia_safe::paint::Cap::Round);
            outline.set_color(Color::from_argb(alpha, 228, 234, 248));
            canvas.draw_circle((cx, cy), 7.0, &outline);
            canvas.draw_arc(
                Rect::from_xywh(cx - 5.0, cy - 2.8, 10.0, 5.5),
                220.0,
                100.0,
                false,
                &outline,
            );
            canvas.draw_arc(
                Rect::from_xywh(cx - 4.0, cy - 0.3, 8.0, 4.0),
                220.0,
                100.0,
                false,
                &outline,
            );
            canvas.draw_arc(
                Rect::from_xywh(cx - 3.0, cy + 1.8, 6.0, 2.5),
                220.0,
                100.0,
                false,
                &outline,
            );
        }
        Icon::Clipboard | Icon::Files | Icon::File | Icon::CopyPath => {
            let mut outline = paint.clone();
            outline.set_style(skia_safe::PaintStyle::Stroke);
            outline.set_stroke_join(skia_safe::paint::Join::Round);
            let mut path = skia_safe::Path::new();
            match icon {
                Icon::Clipboard => {
                    path.move_to((cx - 3.0, cy - 5.0));
                    path.line_to((cx - 4.5, cy - 5.0));
                    path.quad_to((cx - 6.5, cy - 5.0), (cx - 6.5, cy - 3.0));
                    path.line_to((cx - 6.5, cy + 5.0));
                    path.quad_to((cx - 6.5, cy + 7.0), (cx - 4.5, cy + 7.0));
                    path.line_to((cx + 4.5, cy + 7.0));
                    path.quad_to((cx + 6.5, cy + 7.0), (cx + 6.5, cy + 5.0));
                    path.line_to((cx + 6.5, cy - 3.0));
                    path.quad_to((cx + 6.5, cy - 5.0), (cx + 4.5, cy - 5.0));
                    path.line_to((cx + 3.0, cy - 5.0));
                    canvas.draw_path(&path, &outline);
                    canvas.draw_round_rect(Rect::from_xywh(cx - 3.0, cy - 7.0, 6.0, 3.5), 1.25, 1.25, &outline);
                    stroke(&[(-3.0, 0.5), (3.0, 0.5)]);
                    stroke(&[(-3.0, 3.5), (1.0, 3.5)]);
                }
                Icon::Files => {
                    path.move_to((cx - 7.0, cy - 4.0));
                    path.quad_to((cx - 7.0, cy - 6.0), (cx - 5.0, cy - 6.0));
                    path.line_to((cx - 2.3, cy - 6.0));
                    path.line_to((cx - 0.5, cy - 4.0));
                    path.line_to((cx + 5.0, cy - 4.0));
                    path.quad_to((cx + 7.0, cy - 4.0), (cx + 7.0, cy - 2.0));
                    path.line_to((cx + 7.0, cy + 5.0));
                    path.quad_to((cx + 7.0, cy + 7.0), (cx + 5.0, cy + 7.0));
                    path.line_to((cx - 5.0, cy + 7.0));
                    path.quad_to((cx - 7.0, cy + 7.0), (cx - 7.0, cy + 5.0));
                    path.close();
                    canvas.draw_path(&path, &outline);
                }
                Icon::File => {
                    path.move_to((cx - 3.5, cy - 7.0));
                    path.line_to((cx + 1.5, cy - 7.0));
                    path.line_to((cx + 5.5, cy - 3.0));
                    path.line_to((cx + 5.5, cy + 5.0));
                    path.quad_to((cx + 5.5, cy + 7.0), (cx + 3.5, cy + 7.0));
                    path.line_to((cx - 3.5, cy + 7.0));
                    path.quad_to((cx - 5.5, cy + 7.0), (cx - 5.5, cy + 5.0));
                    path.line_to((cx - 5.5, cy - 5.0));
                    path.quad_to((cx - 5.5, cy - 7.0), (cx - 3.5, cy - 7.0));
                    canvas.draw_path(&path, &outline);
                    stroke(&[(1.5, -7.0), (1.5, -3.0), (5.5, -3.0)]);
                }
                Icon::CopyPath => {
                    path.move_to((cx - 1.0, cy - 4.5));
                    path.line_to((cx + 0.5, cy - 6.0));
                    path.cubic_to((cx + 2.0, cy - 7.5), (cx + 4.4, cy - 7.5), (cx + 5.8, cy - 6.0));
                    path.cubic_to((cx + 7.2, cy - 4.5), (cx + 7.2, cy - 2.2), (cx + 5.8, cy - 0.8));
                    path.line_to((cx + 4.0, cy + 1.0));
                    path.move_to((cx + 1.0, cy + 4.5));
                    path.line_to((cx - 0.5, cy + 6.0));
                    path.cubic_to((cx - 2.0, cy + 7.5), (cx - 4.4, cy + 7.5), (cx - 5.8, cy + 6.0));
                    path.cubic_to((cx - 7.2, cy + 4.5), (cx - 7.2, cy + 2.2), (cx - 5.8, cy + 0.8));
                    path.line_to((cx - 4.0, cy - 1.0));
                    canvas.draw_path(&path, &outline);
                    stroke(&[(-2.5, 2.5), (2.5, -2.5)]);
                }
                _ => unreachable!(),
            }
        }
        Icon::Microphone | Icon::MicrophoneMuted => {
            let mut outline = Paint::default();
            outline.set_anti_alias(true);
            outline.set_style(skia_safe::PaintStyle::Stroke);
            outline.set_stroke_width(1.6);
            outline.set_stroke_cap(skia_safe::paint::Cap::Round);
            outline.set_color(Color::from_argb(alpha, 228, 234, 248));
            canvas.draw_round_rect(
                Rect::from_xywh(cx - 3.0, cy - 6.5, 6.0, 9.0),
                3.0,
                3.0,
                &outline,
            );
            canvas.draw_arc(
                Rect::from_xywh(cx - 5.5, cy - 4.5, 11.0, 11.0),
                0.0,
                180.0,
                false,
                &outline,
            );
            stroke(&[(0.0, 6.5), (0.0, 8.0)]);
            if matches!(icon, Icon::MicrophoneMuted) {
                let mut gap = outline.clone();
                gap.set_color(Color::from_argb(alpha, 25, 27, 33));
                gap.set_stroke_width(4.0);
                canvas.draw_line((cx - 7.0, cy + 7.0), (cx + 7.0, cy - 7.0), &gap);
                stroke(&[(-7.0, 7.0), (7.0, -7.0)]);
            }
        }
        Icon::AudioDevices => {
            let mut outline = Paint::default();
            outline.set_anti_alias(true);
            outline.set_style(skia_safe::PaintStyle::Stroke);
            outline.set_stroke_width(1.6);
            outline.set_stroke_cap(skia_safe::paint::Cap::Round);
            outline.set_color(Color::from_argb(alpha, 228, 234, 248));
            canvas.draw_arc(
                Rect::from_xywh(cx - 6.0, cy - 6.0, 12.0, 12.0),
                180.0,
                180.0,
                false,
                &outline,
            );
            canvas.draw_round_rect(Rect::from_xywh(cx - 7.0, cy, 3.5, 6.0), 1.5, 1.5, &outline);
            canvas.draw_round_rect(Rect::from_xywh(cx + 3.5, cy, 3.5, 6.0), 1.5, 1.5, &outline);
        }
        Icon::ScreenText => {
            stroke(&[(-7.0, -3.5), (-7.0, -7.0), (-3.5, -7.0)]);
            stroke(&[(3.5, -7.0), (7.0, -7.0), (7.0, -3.5)]);
            stroke(&[(-7.0, 3.5), (-7.0, 7.0), (-3.5, 7.0)]);
            stroke(&[(3.5, 7.0), (7.0, 7.0), (7.0, 3.5)]);
            stroke(&[(-3.5, -2.5), (3.5, -2.5)]);
            stroke(&[(-3.5, 2.5), (1.5, 2.5)]);
        }
        Icon::ScreenTranslate => {
            stroke(&[(-8.0, -3.0), (0.0, -3.0)]);
            stroke(&[(-4.0, -6.5), (-4.0, -3.0)]);
            stroke(&[(-6.5, -3.0), (-4.5, 0.5), (-1.0, 3.0)]);
            stroke(&[(-1.5, -3.0), (-3.5, 0.0), (-7.5, 3.5)]);
            stroke(&[(0.0, 6.5), (4.0, -1.0), (8.0, 6.5)]);
            stroke(&[(1.5, 4.0), (6.5, 4.0)]);
        }
        Icon::Search => {
            let mut ring = Paint::default();
            ring.set_anti_alias(true);
            ring.set_style(skia_safe::PaintStyle::Stroke);
            ring.set_stroke_width(1.6);
            ring.set_color(Color::from_argb(alpha, 228, 234, 248));
            canvas.draw_circle((cx - 1.5, cy - 1.5), 4.5, &ring);
            stroke(&[(2.0, 2.0), (6.0, 6.0)]);
        }
        Icon::Maximize => box_outline(-5.5, -5.5, 11.0, 11.0, 1.5),
        Icon::Restore => {
            let mut rear = skia_safe::Path::new();
            rear.move_to((cx - 2.5, cy - 5.5));
            rear.line_to((cx + 4.0, cy - 5.5));
            rear.quad_to((cx + 5.5, cy - 5.5), (cx + 5.5, cy - 4.0));
            rear.line_to((cx + 5.5, cy + 2.5));
            canvas.draw_path(&rear, &outline);
            box_outline(-5.5, -2.0, 7.5, 7.5, 1.5);
        }
        Icon::Minimize => stroke(&[(-5.0, 4.0), (5.0, 4.0)]),
        Icon::Plus => {
            stroke(&[(-5.0, 0.0), (5.0, 0.0)]);
            stroke(&[(0.0, -5.0), (0.0, 5.0)]);
        }
        Icon::Check => stroke(&[(-5.5, 0.0), (-1.5, 4.0), (6.0, -4.5)]),
        Icon::Settings => {
            let mut teeth = [(0.0, 0.0); 24];
            for (index, point) in teeth.iter_mut().enumerate() {
                let tooth = index / 4;
                let edge = index % 4;
                let angle = -90.0 + tooth as f32 * 60.0 + [-19.0, -12.0, 12.0, 19.0][edge];
                let (y, x) = angle.to_radians().sin_cos();
                let radius = [5.3, 7.0, 7.0, 5.3][edge];
                *point = (x * radius, y * radius);
            }
            outline_path(&teeth, true);
            canvas.draw_circle((cx, cy), 2.2, &outline);
        }
        Icon::Play => outline_path(&[(-3.0, -6.0), (5.5, 0.0), (-3.0, 6.0)], true),
        Icon::Pause => {
            stroke(&[(-3.0, -5.0), (-3.0, 5.0)]);
            stroke(&[(3.0, -5.0), (3.0, 5.0)]);
        }
        Icon::ChevronDown => stroke(&[(-4.0, -2.0), (0.0, 2.0), (4.0, -2.0)]),
        Icon::ChevronUp => stroke(&[(-4.0, 2.0), (0.0, -2.0), (4.0, 2.0)]),
        Icon::SkipPrevious => {
            stroke(&[(-5.5, -5.0), (-5.5, 5.0)]);
            outline_path(&[(5.0, -5.0), (-2.5, 0.0), (5.0, 5.0)], true);
        }
        Icon::SkipNext => {
            stroke(&[(5.5, -5.0), (5.5, 5.0)]);
            outline_path(&[(-5.0, -5.0), (2.5, 0.0), (-5.0, 5.0)], true);
        }
        Icon::Previous => stroke(&[(2.0, -4.0), (-2.0, 0.0), (2.0, 4.0)]),
        Icon::Next => stroke(&[(-2.0, -4.0), (2.0, 0.0), (-2.0, 4.0)]),
        Icon::Speaker(_) | Icon::Muted => {
            let waves = match icon {
                Icon::Speaker(1..=33) => 1,
                Icon::Speaker(34..=66) => 2,
                Icon::Speaker(67..) => 3,
                _ => 0,
            };
            let shift = match icon {
                Icon::Speaker(0) => 4.0,
                Icon::Muted => 0.0,
                _ => (3 - waves) as f32 * 0.9,
            };
            let body = [
                (-7.0, -2.5), (-4.5, -2.5), (-1.0, -5.5),
                (-1.0, 5.5), (-4.5, 2.5), (-7.0, 2.5),
            ].map(|(x, y)| (x + shift, y));
            outline_path(&body, true);
            if icon == Icon::Muted {
                stroke(&[(3.6, -2.1), (7.8, 2.1)]);
                stroke(&[(3.6, 2.1), (7.8, -2.1)]);
            }
            for wave in 0..waves {
                let radius = 3.3 + wave as f32 * 2.65;
                let origin = cx - 1.2 + shift;
                canvas.draw_arc(
                    Rect::from_xywh(origin - radius, cy - radius, radius * 2.0, radius * 2.0),
                    -49.0,
                    98.0,
                    false,
                    &outline,
                );
            }
        }
    }
    canvas.restore();
}
fn lyric_lines(font: &Font, value: &str, width: f32) -> Vec<String> {
    let value = value.trim();
    if value.is_empty() {
        return Vec::new();
    }
    if text_fallback::width(font, value) <= width {
        return vec![value.to_owned()];
    }
    let mut end = 0;
    let mut last_space = None;
    for (index, ch) in value.char_indices() {
        let next = index + ch.len_utf8();
        if text_fallback::width(font, &value[..next]) > width {
            break;
        }
        end = next;
        if ch.is_whitespace() {
            last_space = Some(index);
        }
    }
    if end == 0 {
        return vec![fit_label(font, value, width)];
    }
    let split = last_space.filter(|&space| space > 0).unwrap_or(end);
    let first = value[..split].trim().to_owned();
    let rest = value[split..].trim();
    if rest.is_empty() {
        vec![first]
    } else {
        vec![first, fit_label(font, rest, width)]
    }
}
#[derive(Default)]
struct LyricTransition {
    current: String,
    previous: String,
    progress: f32,
}
impl LyricTransition {
    fn set(&mut self, text: &str, reduce: bool) {
        if self.current == text {
            return;
        }
        if self.current.is_empty() || reduce {
            self.current = text.to_owned();
            self.previous.clear();
            self.progress = 1.0;
        } else {
            if self.progress >= 0.5 || self.previous.is_empty() {
                self.previous = self.current.clone();
            }
            self.current = text.to_owned();
            self.progress = 0.0;
        }
    }
    fn step(&mut self, dt: f32, reduce: bool) -> bool {
        if self.previous.is_empty() {
            self.progress = 1.0;
            return false;
        }
        self.progress = if reduce {
            1.0
        } else {
            (self.progress + dt / 0.18).min(1.0)
        };
        if self.progress >= 1.0 {
            self.previous.clear();
        }
        !self.previous.is_empty()
    }
    fn eased(&self) -> f32 {
        let t = self.progress.clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}
#[derive(Default)]
struct NotificationTransition {
    previous: Option<notifications::Item>,
    progress: f32,
}
impl NotificationTransition {
    fn replace(&mut self, current: Option<&notifications::Item>, reduce: bool) {
        if reduce || current.is_none() {
            self.previous = None;
            self.progress = 1.0;
        } else {
            if self.progress >= 0.5 || self.previous.is_none() {
                self.previous = current.cloned();
            }
            self.progress = 0.0;
        }
    }
    fn step(&mut self, dt: f32, reduce: bool) -> bool {
        if self.previous.is_none() {
            self.progress = 1.0;
            return false;
        }
        self.progress = if reduce {
            1.0
        } else {
            (self.progress + dt / 0.34).min(1.0)
        };
        if self.progress >= 1.0 {
            self.previous = None;
        }
        self.previous.is_some()
    }
    fn eased(&self) -> f32 {
        let t = self.progress.clamp(0.0, 1.0);
        t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
    }
}
fn windows_timestamp_now() -> i64 {
    let ticks = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        / 100;
    (ticks + 116_444_736_000_000_000).min(i64::MAX as u128) as i64
}
fn codex_banner_is_already_answered(
    notice: &notifications::Item,
    answered_at: Option<i64>,
) -> bool {
    notifications::is_codex_app(&notice.app_id)
        && answered_at.is_some_and(|cutoff| notice.created_at <= cutoff)
}
fn notice_matches_codex_question(notice: &notifications::Item, question: &str) -> bool {
    if !notifications::is_codex_app(&notice.app_id) {
        return false;
    }
    let normalized = |value: &str| value.split_whitespace().collect::<Vec<_>>().join(" ");
    let question = normalized(question);
    if question.is_empty() {
        return false;
    }
    [notice.title.as_str(), notice.body.as_str()]
        .iter()
        .any(|text| normalized(text).contains(&question))
}
fn smooth_unit(value: f32) -> f32 {
    let t = value.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
fn retire_notification_on_open(
    was_expanded: bool,
    expanded: bool,
    has_notice: bool,
    slide: f32,
) -> bool {
    !was_expanded && expanded && has_notice && slide < 0.99
}
fn notification_visuals(slide: f32, active: bool) -> (f32, f32) {
    if !active {
        return (0.0, 0.0);
    }
    let position = slide.clamp(-1.0, 1.0);
    let width = if position >= 0.0 {
        smooth_unit((1.0 - position) * 1.4)
    } else {
        1.0 - smooth_unit((-position - 0.85) / 0.15)
    };
    let opacity = 1.0 - smooth_unit((position.abs() - 0.72) / 0.28);
    (width, opacity)
}
fn mask_music_notice(canvas: &skia_safe::Canvas, header: Rect, moving_panel: Rect, amount: f32) {
    let mut mask = Paint::default();
    mask.set_anti_alias(true);
    mask.set_alpha_f(amount);
    mask.set_blend_mode(skia_safe::BlendMode::DstOut);
    canvas.save();
    canvas.clip_rect(header, skia_safe::ClipOp::Intersect, true);
    canvas.draw_rect(moving_panel, &mask);
    canvas.restore();
}
#[derive(Clone, Copy)]
struct NoticeLayout {
    veil: Rect,
    tile: Rect,
    icon: Rect,
    text_left: f32,
    text_right: f32,
    music: f32,
}

fn compact_notice_layout(header: Rect, slide: f32, music: f32) -> NoticeLayout {
    let veil = Rect::from_xywh(header.left + slide + 5.0, 5.0, header.width() - 10.0, header.height() - 10.0);
    let pad = 13.0;
    let tile_left = 74.0 + slide + (veil.left + pad - 74.0 - slide) * music;
    let tile = Rect::from_xywh(tile_left, header.center_y() - 14.0, 28.0, 28.0);
    let icon = Rect::from_xywh(tile.left + 4.0, tile.top + 4.0, 20.0, 20.0);
    let text_left = tile.right + 4.0 + 6.0 * music;
    let text_right = 384.0 + slide + (veil.right - pad - 384.0 - slide) * music;
    NoticeLayout { veil, tile, icon, text_left, text_right, music }
}

fn draw_notification_text(
    canvas: &skia_safe::Canvas,
    font: &Font,
    notice: &notifications::Item,
    layout: NoticeLayout,
    opacity: f32,
    offset: f32,
) {
    let mut title = font.clone();
    title.set_size(13.0 + layout.music);
    let mut body = font.clone();
    body.set_size(12.0);
    let is_codex = notifications::is_codex_app(&notice.app_id);
    let heading = if is_codex {
        "Codex"
    } else if notifications::is_claude_app(&notice.app_id) {
        "Claude"
    } else {
        notice.title.trim()
    };
    let detail = notice.body.trim();
    let compact_single = layout.music > 0.001 && (heading.is_empty() || detail.is_empty());
    let width = (layout.text_right - layout.text_left).max(1.0);
    let x = layout.text_left + offset * (1.0 - layout.music);
    let center_y = layout.tile.center_y();
    let step = 16.0;
    let title_metrics = title.metrics().1;
    let body_metrics = body.metrics().1;
    let ink_center = if compact_single {
        (title_metrics.descent - title_metrics.cap_height) / 2.0
    } else {
        (step + body_metrics.descent - title_metrics.cap_height) / 2.0
    };
    let baseline = center_y - 4.0
        + (4.0 - ink_center + offset * (6.0 / 42.0)) * layout.music;
    let alpha = opacity.clamp(0.0, 1.0);
    let title_color = if is_codex {
        Color::from_argb((alpha * 235.0) as u8, 173, 220, 207)
    } else {
        Color::from_argb((alpha * 235.0) as u8, 235, 238, 245)
    };

    canvas.save();
    if layout.music > 0.001 {
        canvas.clip_rect(Rect::from_xywh(layout.text_left, layout.veil.top, width, layout.veil.height()),
            skia_safe::ClipOp::Intersect, true);
    }
    let title_text = fit_label(&title, if heading.is_empty() && compact_single { detail } else { heading }, width);
    draw_label(canvas, &title, &title_text, x, baseline, title_color);
    if !compact_single {
        let body_text = fit_label(&body, detail, width);
        let secondary = Color::from_argb(
            (alpha * 220.0) as u8,
            (165.0 + 37.0 * layout.music) as u8,
            (173.0 + 34.0 * layout.music) as u8,
            (188.0 + 26.0 * layout.music) as u8,
        );
        draw_label(canvas, &body, &body_text, x, baseline + step, secondary);
    }
    canvas.restore();
}
const MUSIC_MODE_WIDTH: f32 = 344.0;
const MUSIC_MODE_EXTRA_HEIGHT: f32 = 16.0;
const MUSIC_TEXT_LEFT: f32 = 143.0;
const MUSIC_TEXT_MAX_WIDTH: f32 = 158.0;


struct MusicLabels {
    title: String,
    artist: String,
    title_font: Font,
    artist_font: Font,
    song: String,
    performer: String,
    width: f32,
}

impl MusicLabels {
    fn new(font: &Font, track: &media::Track) -> Self {
        let mut title_font = font.clone();
        title_font.set_size(15.0);
        let mut artist_font = font.clone();
        artist_font.set_size(12.0);
        let song = fit_label(&title_font, &track.title, MUSIC_TEXT_MAX_WIDTH);
        let performer = fit_label(&artist_font, &track.artist, MUSIC_TEXT_MAX_WIDTH);
        let width = text_fallback::width(&title_font, &song)
            .max(text_fallback::width(&artist_font, &performer));
        Self { title: track.title.clone(), artist: track.artist.clone(), title_font, artist_font, song, performer, width }
    }

    fn matches(&self, track: &media::Track) -> bool {
        self.title == track.title && self.artist == track.artist
    }
}

fn draw_music_mode_button(
    canvas: &skia_safe::Canvas, rect: Rect, alpha: u8, hovered: bool, selected: bool,
    animations: &mut ButtonAnimations,
) {
    begin_button(canvas, rect, alpha, hovered, selected, animations);
    draw_button_icon(canvas, rect, Icon::MusicMode, alpha, if selected { 1.12 } else { 1.0 });
    canvas.restore();
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
enum MusicStyle {
    Classic = 1,
    Glow,
    Pulse,
    Wave,
    Spectrum,
}
impl MusicStyle {
    const ALL: [Self; 5] = [Self::Classic, Self::Glow, Self::Pulse, Self::Wave, Self::Spectrum];

    fn label(self) -> &'static str {
        match self {
            Self::Classic => "Классика",
            Self::Glow => "Свечение",
            Self::Pulse => "Пульс",
            Self::Wave => "Волна",
            Self::Spectrum => "Спектр",
        }
    }

    fn intensity(self) -> f32 {
        (self as u32 - 1) as f32 * 0.25
    }
}

fn save_music_mode(style: Option<MusicStyle>) -> std::io::Result<()> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(r"Software\WindowIsland")?;
    key.set_value("MusicModeV2", &style.map_or(0, |style| style as u32))
}

fn decode_music_mode(value: Option<u32>, legacy: bool) -> Option<MusicStyle> {
    match value {
        Some(value) => MusicStyle::ALL.into_iter().find(|style| *style as u32 == value),
        None => legacy.then_some(MusicStyle::Classic),
    }
}

fn load_music_mode() -> Option<MusicStyle> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\WindowIsland").ok()?;
    decode_music_mode(key.get_value::<u32, _>("MusicModeV2").ok(),
        key.get_value::<u32, _>("MusicMode").is_ok_and(|value| value != 0))
}

const MUSIC_STYLE_EXTRA_WIDTH: f32 = 30.0;
const MUSIC_STYLE_EXTRA_HEIGHT: f32 = 12.0;

fn music_style_back() -> Rect {
    button_rect(LEFT, PANEL_TOP)
}
fn music_style_off() -> Rect {
    Rect::from_xywh(RIGHT - 68.0, PANEL_TOP, 68.0, BUTTON_SIZE)
}
fn music_style_row(index: usize) -> Rect {
    Rect::from_xywh(LEFT, TOOLBAR_LIST_TOP + index as f32 * (BUTTON_SIZE + 4.0), RIGHT - LEFT, BUTTON_SIZE)
}
fn music_style_menu_height() -> f32 {
    music_style_row(MusicStyle::ALL.len() - 1).bottom + PANEL_BOTTOM_PAD
}

struct CompactMediaLayout {
    cover_center_x: f32,
    cover_extra: f32,
    bar_start: f32,
    bar_gap: f32,
    bar_width: f32,
    bar_amplitude: f32,
    center_y: f32,
}
fn compact_media_layout(lyrics: f32, island_width: f32, title_width: f32) -> CompactMediaLayout {
    let t = lyrics.clamp(0.0, 1.0);
    let center = W as f32 / 2.0;
    let bar_gap = 6.7 + 2.6 * t;
    let bar_width = 3.2 + 0.9 * t;
    let target_cover = center - (island_width + title_width) / 4.0;
    let target_wave_center = center + (island_width + title_width) / 4.0;
    let target_wave_start = target_wave_center - (8.0 * bar_gap + bar_width) / 2.0;
    CompactMediaLayout {
        cover_center_x: (center - 88.0) * (1.0 - t) + target_cover * t,
        cover_extra: 8.0 * t,
        bar_start: (center + 54.0) * (1.0 - t) + target_wave_start * t,
        bar_gap,
        bar_width,
        bar_amplitude: 31.0 + 7.0 * t,
        center_y: 23.0 + 4.0 * t,
    }
}
fn music_mode_layout(
    layout: CompactMediaLayout, amount: f32, intensity: f32, text_width: f32,
) -> CompactMediaLayout {
    let mix = |a: f32, b: f32| a + (b - a) * amount;
    let bar_start = (MUSIC_TEXT_LEFT + text_width + COMPACT_MEDIA_GAP + SPECTRUM_REVEAL_SHIFT).max(288.0);
    let bar_width = 5.0 + 0.5 * intensity;
    let bar_end = (W as f32 + MUSIC_MODE_WIDTH + MUSIC_STYLE_EXTRA_WIDTH * intensity) / 2.0 - 14.0;
    let bar_gap = (bar_end - bar_start - bar_width) / 8.0;
    CompactMediaLayout {
        cover_center_x: mix(layout.cover_center_x, 105.0 - 7.0 * intensity),
        cover_extra: mix(layout.cover_extra, 16.0 + 6.0 * intensity),
        bar_start: mix(layout.bar_start, bar_start),
        bar_gap: mix(layout.bar_gap, bar_gap),
        bar_width: mix(layout.bar_width, bar_width),
        bar_amplitude: mix(layout.bar_amplitude, 43.0 + 10.0 * intensity),
        center_y: mix(layout.center_y, 31.0 + 6.0 * intensity),
    }
}

fn spectrum_bar_count(span: f32) -> usize {
    if span >= 76.0 {
        audio_meter::VISUAL_BANDS
    } else if span >= 66.0 {
        13
    } else if span >= 52.0 {
        11
    } else {
        9
    }
}

const SPECTRUM_REVEAL_SHIFT: f32 = 5.0;
const COMPACT_MEDIA_GAP: f32 = 8.0;

fn fit_compact_media(
    media: &mut CompactMediaLayout, title_width: f32, right: f32, focus_inline: f32,
) {
    let center = W as f32 / 2.0;
    let half_cover = (34.0 + media.cover_extra) / 2.0;
    media.cover_center_x = media.cover_center_x.min(
        center - title_width / 2.0 - COMPACT_MEDIA_GAP - half_cover,
    );

    let start = center + title_width / 2.0 + COMPACT_MEDIA_GAP + SPECTRUM_REVEAL_SHIFT;
    let end = right - COMPACT_MEDIA_GAP - (FOCUS_HIT_WIDTH + FOCUS_GAP) * focus_inline;
    fit_spectrum(media, start, end);
}

fn fit_spectrum(media: &mut CompactMediaLayout, start: f32, end: f32) {
    let span = 8.0 * media.bar_gap + media.bar_width;
    let scale = if span > 0.0 { ((end - start) / span).clamp(0.0, 1.0) } else { 0.0 };
    media.bar_gap *= scale;
    media.bar_width *= scale;
    media.bar_start = media.bar_start.min(end - span * scale).max(start);
}

fn draw_lyric(canvas: &skia_safe::Canvas, font: &Font, value: &str, width: f32, alpha: u8) {
    let available = (width - 48.0).max(1.0);
    let lines = lyric_lines(font, value, available);
    canvas.save();
    canvas.clip_rect(
        Rect::from_xywh((W as f32 - available) / 2.0, 45.0, available, 44.0),
        skia_safe::ClipOp::Intersect,
        true,
    );
    for (i, line) in lines.iter().enumerate() {
        let text_width = text_fallback::width(font, line);
        let baseline = if lines.len() == 1 {
            70.0
        } else {
            62.0 + 17.0 * i as f32
        };
        draw_label(
            canvas,
            font,
            line,
            (W as f32 - text_width) / 2.0,
            baseline,
            Color::from_argb(alpha, 235, 238, 245),
        );
    }
    canvas.restore();
}
fn fit_label(font: &Font, value: &str, max: f32) -> String {
    if text_fallback::width(font, value) <= max {
        return value.to_owned();
    }
    let ellipsis_width = text_fallback::width(font, "…");
    if ellipsis_width > max {
        return String::new();
    }
    let boundaries: Vec<_> = value.char_indices().map(|(index, _)| index).collect();
    let fits = boundaries.partition_point(|&end| {
        text_fallback::width(font, &value[..end]) + ellipsis_width <= max
    });
    let end = boundaries.get(fits.saturating_sub(1)).copied().unwrap_or(0);
    format!("{}…", value[..end].trim_end())
}
struct Row<'a> {
    label: &'a str,
    level: Option<f32>,
    muted: Option<bool>,
}
fn draw_row(
    canvas: &skia_safe::Canvas,
    font: &Font,
    y: f32,
    row: Row<'_>,
    alpha: u8,
    hover: &mut HoverRegions,
    animations: &mut ButtonAnimations,
) {
    let Row {
        label,
        level,
        muted,
    } = row;
    let x = TRACK_END;
    let name = fit_label(font, label, 235.0);
    draw_label(
        canvas,
        font,
        &name,
        LEFT,
        y + 15.0,
        Color::from_argb(alpha, 235, 238, 245),
    );
    if let Some(level) = level {
        let text = format!("{:.0}%", level * 100.0);
        let (width, _) = font.measure_str(&text, None);
        draw_label(
            canvas,
            font,
            &text,
            x - width,
            y + 15.0,
            Color::from_argb(alpha, 165, 173, 188),
        );
        let track_width = TRACK_END - LEFT;
        let fill = track_width * level;
        rounded(
            canvas,
            Rect::from_xywh(LEFT, y + 25.0, track_width, 5.0),
            2.5,
            Color::from_argb(alpha, 39, 43, 52),
        );
        let color = if muted == Some(true) {
            Color::from_argb(alpha, 112, 119, 136)
        } else {
            Color::from_argb(alpha, 190, 190, 190)
        };
        if fill > 0.0 {
            rounded(
                canvas,
                Rect::from_xywh(LEFT, y + 25.0, fill, 5.0),
                2.5,
                color,
            );
        }
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(color);
        canvas.draw_circle(
            (LEFT + fill, y + 27.5),
            if hover.hit(row_hover_rect(y)) { 5.5 } else { 4.0 },
            &paint,
        );
    } else {
        draw_label(
            canvas,
            font,
            "Нет устройства",
            LEFT,
            y + 32.0,
            Color::from_argb(alpha, 165, 173, 188),
        );
    }
    if let Some(muted) = muted {
        let rect = mute_button(y);
        keycap(
            canvas,
            rect,
            if muted {
                Icon::Muted
            } else {
                Icon::Speaker((level.unwrap_or_default() * 100.0).round() as u8)
            },
            alpha,
            hover.hit(rect),
            animations,
        );
    }
}
fn row_hover(cursor: (f64, f64), top: f32) -> bool {
    contains(row_hover_rect(top), cursor)
}

fn row_hover_rect(top: f32) -> Rect {
    Rect::new(LEFT - 5.0, top + 8.0, TRACK_END + 5.0, top + ROW)
}
const COVER_TRANSITION: Duration = Duration::from_millis(420);

fn image_with_mipmaps(image: skia_safe::Image) -> skia_safe::Image {
    image.with_default_mipmaps().unwrap_or(image)
}

fn image_sampling() -> skia_safe::SamplingOptions {
    skia_safe::SamplingOptions::new(skia_safe::FilterMode::Linear, skia_safe::MipmapMode::Linear)
}

fn paint_cover(canvas: &skia_safe::Canvas, image: &skia_safe::Image, rect: Rect, opacity: f32) {
    if opacity <= 0.001 {
        return;
    }
    let width = image.width() as f32;
    let height = image.height() as f32;
    let side = width.min(height);
    if side <= 0.0 {
        return;
    }
    let source = Rect::from_xywh((width - side) / 2.0, (height - side) / 2.0, side, side);
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_alpha_f(opacity.clamp(0.0, 1.0));
    canvas.draw_image_rect_with_sampling_options(
        image,
        Some((&source, skia_safe::canvas::SrcRectConstraint::Fast)),
        rect,
        image_sampling(),
        &paint,
    );
}
fn cover_fill_source(
    image_width: f32,
    image_height: f32,
    target_width: f32,
    target_height: f32,
) -> Option<Rect> {
    if image_width <= 0.0 || image_height <= 0.0 || target_width <= 0.0 || target_height <= 0.0 {
        return None;
    }
    let target_aspect = target_width / target_height;
    let (width, height) = if image_width / image_height > target_aspect {
        (image_height * target_aspect, image_height)
    } else {
        (image_width, image_width / target_aspect)
    };
    Some(Rect::from_xywh(
        (image_width - width) / 2.0,
        (image_height - height) / 2.0,
        width,
        height,
    ))
}
// Prepare a small blurred bitmap only when the track changes, not on every frame.
fn blurred_cover(image: &skia_safe::Image) -> Option<skia_safe::Image> {
    let mut surface = skia_safe::surfaces::raster_n32_premul((96, 96))?;
    let canvas = surface.canvas();
    canvas.clear(Color::TRANSPARENT);
    let source = cover_fill_source(image.width() as f32, image.height() as f32, 96.0, 96.0)?;
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_image_filter(skia_safe::image_filters::blur(
        (4.5, 4.5),
        skia_safe::TileMode::Clamp,
        None,
        None,
    ));
    canvas.draw_image_rect_with_sampling_options(
        image,
        Some((&source, skia_safe::canvas::SrcRectConstraint::Strict)),
        Rect::from_wh(96.0, 96.0),
        image_sampling(),
        &paint,
    );
    Some(surface.image_snapshot())
}
fn lyrics_layout_visible(
    expanded: bool,
    enabled: bool,
    playing: bool,
    has_visible_line: bool,
) -> bool {
    !expanded && enabled && playing && has_visible_line
}
fn paint_cover_background(
    canvas: &skia_safe::Canvas,
    image: &skia_safe::Image,
    rect: Rect,
    opacity: f32,
) {
    if opacity <= 0.001 {
        return;
    }
    let Some(source) = cover_fill_source(
        image.width() as f32,
        image.height() as f32,
        rect.width(),
        rect.height(),
    ) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_alpha_f(opacity.clamp(0.0, 1.0));
    canvas.draw_image_rect_with_sampling_options(
        image,
        Some((&source, skia_safe::canvas::SrcRectConstraint::Strict)),
        rect,
        image_sampling(),
        &paint,
    );
}
const FEEDBACK_IN: Duration = Duration::from_millis(270);
const FEEDBACK_OUT: Duration = Duration::from_millis(340);
const DOWNLOAD_MARK: Duration = Duration::from_millis(500);
const DOWNLOAD_START_HOLD: Duration = Duration::from_millis(1050);
const DISCORD_SIDE_WIDTH: f32 = 32.0;
const DOWNLOAD_SIDE_WIDTH: f32 = 44.0;
const DOWNLOAD_SIDE_INSET: f32 = 28.0;
const FEEDBACK_ROW: f32 = 76.0;
const FEEDBACK_CARD: f32 = 62.0;

enum CompactFeedbackKind {
    Volume(Result<system_status::AppVolume, &'static str>),
    Download(std::path::PathBuf),
    Downloading(downloads::Transfer),
}

struct CompactFeedback {
    kind: CompactFeedbackKind,
    started: Instant,
    expires: Instant,
    icon: Option<skia_safe::Image>,
    level: Motion,
    mark_started: Instant,
    dock: Motion,
    hover: Motion,
    show_details: Option<bool>,
}

fn feedback_ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl CompactFeedback {
    fn new(kind: CompactFeedbackKind, now: Instant, duration: Duration) -> Self {
        let value = match &kind {
            CompactFeedbackKind::Volume(Ok(volume)) => f32::from(volume.previous_level) / 100.0,
            _ => 0.0,
        };
        Self {
            kind,
            started: now,
            expires: now + duration,
            icon: None,
            mark_started: now,
            dock: Motion::default(),
            hover: Motion::default(),
            show_details: None,
            level: Motion { value, velocity: 0.0 },
        }
    }

    fn complete_download(&mut self, path: &std::path::Path, now: Instant) -> bool {
        if !matches!(&self.kind, CompactFeedbackKind::Downloading(transfer) if transfer.path == path) {
            return false;
        }
        self.kind = CompactFeedbackKind::Download(path.to_owned());
        self.mark_started = now;
        self.expires = now + Duration::from_secs(4);
        true
    }

    fn phase(&self, now: Instant) -> f32 {
        let entered = now.saturating_duration_since(self.started).as_secs_f32()
            / FEEDBACK_IN.as_secs_f32();
        let remaining = self.expires.saturating_duration_since(now).as_secs_f32()
            / FEEDBACK_OUT.as_secs_f32();
        entered.min(remaining).clamp(0.0, 1.0)
    }

    fn phase_visible(&self, now: Instant, reduce: bool) -> f32 {
        if reduce { u8::from(now < self.expires) as f32 } else { self.phase(now) }
    }

    fn download_dock(&self) -> f32 {
        self.dock.value.clamp(0.0, 1.0)
    }

    fn download_dock_target(&self, now: Instant) -> f32 {
        match self.kind {
            CompactFeedbackKind::Downloading(_) => {
                let details = self.show_details
                    .unwrap_or(now < self.started + DOWNLOAD_START_HOLD);
                u8::from(!details) as f32
            }
            _ => 0.0,
        }
    }

    fn step(&mut self, now: Instant, dt: f32, reduce: bool) -> bool {
        let settling = if let CompactFeedbackKind::Volume(Ok(volume)) = &self.kind {
            let target = f32::from(volume.level) / 100.0;
            self.level.step(target, dt, 20.0, reduce);
            self.level.value != target
        } else {
            false
        };
        let entrance = if matches!(self.kind, CompactFeedbackKind::Download(_)) {
            DOWNLOAD_MARK
        } else {
            FEEDBACK_IN
        };
        let dock_target = self.download_dock_target(now);
        self.dock.step(dock_target, dt, 15.0, reduce);
        let docking = self.dock.value != dock_target || self.dock.velocity != 0.0;
        settling || docking || (!reduce && (now < self.started + FEEDBACK_IN
            || now < self.mark_started + entrance
            || now >= self.expires - FEEDBACK_OUT))
    }

    fn width(&self) -> f32 {
        match self.kind {
            CompactFeedbackKind::Volume(_) => 356.0,
            CompactFeedbackKind::Download(_) | CompactFeedbackKind::Downloading(_) => 380.0,
        }
    }
}

fn compact_feedback_bounds(base_width: f32, base_height: f32, phase: f32, exiting: bool) -> Rect {
    let width = base_width - 24.0;
    let travel = (1.0 - feedback_ease(phase)) * if exiting { -8.0 } else { 12.0 };
    Rect::from_xywh((W as f32 - width) / 2.0, base_height + 5.0 + travel, width, FEEDBACK_CARD)
}

fn fit_island_left(left: f32, width: f32) -> f32 {
    left.clamp(2.0, W as f32 - width - 2.0)
}

fn island_geometry(base: f32, file: f32, side: i32, right_side: f32, left_side: f32) -> (f32, f32, f32, f32) {
    let available = W as f32 - 4.0 - left_side;
    let base = base.min(available - 32.0 * file - right_side);
    let (left, file_width) = file_island_geometry(base, file, side);
    let width = (file_width + right_side).min(available);
    let total = (width + left_side).min(W as f32 - 4.0);
    let left = fit_island_left(left - left_side, total) + left_side;
    (base, left, file_width.min(width), width)
}

const DISCORD_ANCHOR_GAP: f32 = 2.0;

fn discord_extra_width(width: f32, content_left: f32, target_left: f32) -> f32 {
    (content_left + width + DISCORD_ANCHOR_GAP - target_left).clamp(0.0, width)
}

fn discord_inline_left(slot_left: f32, anchor: f32, width: f32, centering: f32) -> f32 {
    let beside_anchor = (anchor - width - DISCORD_ANCHOR_GAP).max(slot_left);
    let centered = ((slot_left + anchor - width) / 2.0).max(slot_left);
    beside_anchor + (centered - beside_anchor) * centering
}

fn music_discord_left(slot_left: f32, cover_left: f32, file_left: Option<f32>, width: f32) -> f32 {
    let right = file_left.map_or(cover_left, |file_left| file_left.min(cover_left));
    discord_inline_left(slot_left, right, width, 1.0)
}

fn update_slot_badge(content_left: f32, reserved: f32, center_y: f32) -> Rect {
    let center_x = content_left - reserved / 2.0;
    button_rect(center_x - BUTTON_SIZE / 2.0, center_y - BUTTON_SIZE / 2.0)
}

fn music_download_lift(dock: f32) -> f32 {
    smooth_unit((dock - 0.50) / 0.50)
}

fn download_badge_bounds(card: Rect, outer_right: f32, dock: f32, music: f32, dock_y: f32) -> Rect {
    let from_x = card.left + 32.0;
    let to_x = outer_right - DOWNLOAD_SIDE_INSET;
    let ordinary_horizontal = dock * dock * (2.0 - dock);
    // In the taller music header the badge heads toward its side slot before it crosses the lyrics.
    let music_horizontal = smooth_unit(dock / 0.60);
    let horizontal = ordinary_horizontal + (music_horizontal - ordinary_horizontal) * music;
    let ordinary_vertical = dock * (2.0 - dock);
    let vertical = ordinary_vertical + (music_download_lift(dock) - ordinary_vertical) * music;
    let x = from_x + (to_x - from_x) * horizontal;
    let y = card.center_y() + (dock_y - card.center_y()) * vertical;
    let size = 40.0 - 16.0 * dock;
    Rect::from_xywh(x - size / 2.0, y - size / 2.0, size, size)
}

#[derive(Clone, Copy)]
struct FeedbackColors {
    music: f32,
    accent: [f32; 3],
}

impl FeedbackColors {
    const ORDINARY: Self = Self { music: 0.0, accent: [0.0; 3] };

    fn tint(self, alpha: u8, neutral: [u8; 3]) -> Color {
        let [r, g, b] = std::array::from_fn(|i| {
            let value = f32::from(neutral[i]);
            let accent = 168.0 + self.accent[i] * (80.0 / 255.0);
            (value + (accent - value) * self.music).round() as u8
        });
        Color::from_argb(alpha, r, g, b)
    }
}

fn draw_download_badge(
    canvas: &skia_safe::Canvas, badge: Rect, alpha: u8, dock: f32,
    hover: f32, phase: f32, check: f32, colors: FeedbackColors,
) {
    let opacity = f32::from(alpha);
    let cx = badge.center_x();
    let cy = badge.center_y();
    let hover_alpha = (opacity * feedback_ease(dock) * hover * 0.85) as u8;
    let tint_alpha = (opacity * feedback_ease(dock) * colors.music * (0.10 + hover * 0.18)) as u8;
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    if hover_alpha > 0 {
        paint.set_color(Color::from_argb(hover_alpha, 40, 40, 40));
        canvas.draw_circle((cx, cy), badge.width() * 0.46, &paint);
    }

    if tint_alpha > 0 {
        paint.set_color(colors.tint(tint_alpha, [190; 3]));
        canvas.draw_circle((cx, cy), badge.width() * 0.48, &paint);
    }
    let size = badge.width() / 24.0;
    paint.set_stroke(true);
    paint.set_stroke_width(1.6 * size);
    paint.set_stroke_cap(skia_safe::paint::Cap::Round);
    paint.set_stroke_join(skia_safe::paint::Join::Round);
    let point = |x: f32, y: f32| (cx + x * size, cy + y * size);
    if check > 0.0 {
        paint.set_color(colors.tint((opacity * check) as u8, [235; 3]));
        let mut mark = skia_safe::Path::new();
        mark.move_to(point(-4.5, 0.0));
        mark.line_to(point(-1.3, 3.2));
        mark.line_to(point(5.0, -3.6));
        canvas.draw_path(&mark, &paint);
    }

    let glyph_alpha = opacity * (1.0 - check);
    if glyph_alpha < 1.0 {
        return;
    }
    let movement = (phase * std::f32::consts::TAU).sin();
    let tip = movement * 0.65;
    let arrow_scale = size * (1.0 + 0.15 * dock);
    paint.set_color(colors.tint(glyph_alpha as u8, [235; 3]));
    draw_download_arrow(canvas, point(0.0, tip), arrow_scale, &paint);
    paint.set_color(colors.tint((glyph_alpha * 0.25) as u8, [190; 3]));
    canvas.draw_line(point(-6.0, 6.0), point(6.0, 6.0), &paint);
    let segment = movement * 3.2;
    paint.set_color(colors.tint(glyph_alpha as u8, [190; 3]));
    canvas.draw_line(point(segment - 2.0, 6.0), point(segment + 2.0, 6.0), &paint);
}

fn filename(path: &std::path::Path) -> std::borrow::Cow<'_, str> {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy()
}

fn file_icon_image(icon: shelf::FileIcon) -> Option<skia_safe::Image> {
    let info = skia_safe::ImageInfo::new(
        (icon.width, icon.height), skia_safe::ColorType::BGRA8888, skia_safe::AlphaType::Premul, None,
    );
    skia_safe::images::raster_from_data(&info, skia_safe::Data::new_copy(&icon.pixels),
        icon.width as usize * 4).map(image_with_mipmaps)
}

fn transfer_size(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} ГиБ", bytes / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024.0 * 1024.0 {
        format!("{:.1} МиБ", bytes / (1024.0 * 1024.0))
    } else if bytes >= 1024.0 {
        format!("{:.0} КиБ", bytes / 1024.0)
    } else {
        format!("{bytes:.0} Б")
    }
}

fn draw_compact_feedback(
    canvas: &skia_safe::Canvas,
    feedback: &CompactFeedback,
    font: &Font,
    bounds: Rect,
    alpha: u8,
    transfer_phase: f32,
    colors: FeedbackColors,
) {
    let is_download = !matches!(feedback.kind, CompactFeedbackKind::Volume(_));
    let (primary, secondary) = if is_download {
        (Color::from_argb(alpha, 235, 235, 235), Color::from_argb(alpha, 166, 166, 166))
    } else {
        (Color::from_argb(alpha, 239, 240, 244), Color::from_argb(alpha, 171, 175, 185))
    };
    let ink = |opacity: f32| (f32::from(alpha) * opacity) as u8;
    let badge = Rect::from_xywh(bounds.left + 12.0, bounds.center_y() - 20.0, 40.0, 40.0);
    let text_left = badge.right + 12.0;
    let text_right = bounds.right - 14.0;
    let text_width = (text_right - text_left).max(1.0);

    let panel_alpha = ink(1.0 - colors.music);
    let background = if is_download {
        Color::from_argb(panel_alpha, 21, 21, 21)
    } else {
        Color::from_argb(panel_alpha, 19, 20, 23)
    };
    rounded(canvas, bounds, 17.0, background);
    let veil = ink(0.072 * colors.music);
    if veil > 0 {
        rounded(canvas, bounds, 17.0, colors.tint(veil, [210; 3]));
    }
    let mut outline = Paint::default();
    outline.set_anti_alias(true);
    outline.set_stroke(true);
    outline.set_stroke_width(1.0);
    let outline_color = if is_download { (54, 54, 54) } else { (54, 56, 62) };
    outline.set_color(Color::from_argb(ink(0.65 * (1.0 - colors.music)), outline_color.0, outline_color.1, outline_color.2));
    canvas.draw_rrect(RRect::new_rect_xy(bounds, 17.0, 17.0), &outline);

    if !is_download {
        rounded(canvas, badge, 12.0, Color::from_argb(panel_alpha, 38, 41, 49));
        if colors.music > 0.0 {
            rounded(canvas, badge, 12.0, colors.tint(ink(0.15 * colors.music), [190; 3]));
        }
    }
    let mut label = font.clone();
    label.set_size(14.0);
    match &feedback.kind {
        CompactFeedbackKind::Volume(Ok(volume)) => {
            if let Some(icon) = &feedback.icon {
                let size = 27.0;
                let dest = Rect::from_xywh(badge.center_x() - size / 2.0, badge.center_y() - size / 2.0, size, size);
                let mut paint = Paint::default();
                paint.set_alpha(alpha);
                canvas.draw_image_rect_with_sampling_options(icon, None, dest, image_sampling(), &paint);
            } else {
                let icon = if volume.muted { Icon::Muted } else { Icon::Speaker(volume.level) };
                draw_button_icon(canvas, badge, icon, alpha, 1.35);
            }

            let mut value_font = font.clone();
            value_font.set_size(24.0);
            let value = format!("{}%", if volume.muted { volume.level } else {
                (feedback.level.value.clamp(0.0, 1.0) * 100.0).round() as u8
            });
            let value_x = text_right - value_font.measure_str(&value, None).0;
            let name_width = (value_x - text_left - 10.0).max(1.0);
            let name = fit_label(&label, &volume.name, name_width);
            draw_label(canvas, &label, &name, text_left, bounds.top + 25.0, primary);
            draw_label(canvas, &value_font, &value, value_x, bounds.top + 28.0, primary);

            let thickness = 8.0 - 3.0 * colors.music;
            let track = Rect::from_xywh(text_left, bounds.top + 42.0 - thickness / 2.0 + 1.0, text_width, thickness);
            let radius = thickness / 2.0;
            rounded(canvas, track, radius, Color::from_argb(panel_alpha, 47, 48, 55));
            rounded(canvas, track, radius, colors.tint(ink(0.21 * colors.music), [190; 3]));
            let filled = track.width() * feedback.level.value.clamp(0.0, 1.0);
            if filled > 0.5 {
                let bar = Rect::from_xywh(track.left, track.top, filled, track.height());
                let color = if volume.muted { Color::from_argb(alpha, 123, 126, 134) } else { colors.tint(alpha, [239, 240, 244]) };
                rounded(canvas, bar, (filled / 2.0).min(radius), color);
            }
        }
        CompactFeedbackKind::Volume(Err(message)) => {
            draw_button_icon(canvas, badge, Icon::Speaker(65), alpha, 1.35);
            let message = fit_label(&label, message, text_width);
            draw_label(canvas, &label, &message, text_left, bounds.center_y() + 5.0, secondary);
        }
        CompactFeedbackKind::Downloading(transfer) => {
            let mut caption = font.clone();
            caption.set_size(12.0);
            let size = transfer_size(transfer.bytes);
            let size_x = text_right - caption.measure_str(&size, None).0;
            let heading = if feedback.show_details == Some(true) { "Скачивается" } else { "Загрузка началась" };
            let heading = fit_label(&caption, heading, (size_x - text_left - 8.0).max(1.0));
            draw_label(canvas, &caption, &heading, text_left, bounds.top + 18.0, secondary);
            draw_label(canvas, &caption, &size, size_x, bounds.top + 18.0, secondary);
            label.set_size(16.0);
            let name = fit_label(&label, &filename(&transfer.path), text_width);
            draw_label(canvas, &label, &name, text_left, bounds.top + 39.0, primary);
            let track = Rect::from_xywh(text_left, bounds.top + 49.0, text_width, 3.0);
            rounded(canvas, track, 1.5, Color::from_argb(panel_alpha, 47, 47, 47));
            rounded(canvas, track, 1.5, colors.tint(ink(0.21 * colors.music), [190; 3]));
            let segment = track.width() * 0.27;
            let x = track.left + (track.width() + segment) * transfer_phase - segment;
            canvas.save();
            canvas.clip_rrect(RRect::new_rect_xy(track, 1.5, 1.5), skia_safe::ClipOp::Intersect, true);
            rounded(canvas, Rect::from_xywh(x, track.top, segment, track.height()), 1.5,
                colors.tint(alpha, [190; 3]));
            canvas.restore();
        }
        CompactFeedbackKind::Download(path) => {
            let mut caption_font = font.clone();
            caption_font.set_size(12.0);
            draw_label(canvas, &caption_font, "Загрузка завершена", text_left, bounds.top + 23.0, secondary);
            let open = Rect::from_xywh(text_right - 23.0, bounds.center_y() - 11.5, 23.0, 23.0);
            draw_button_icon(canvas, open, Icon::Next, ink(0.72), 0.83);
            label.set_size(17.0);
            let name = fit_label(&label, &filename(path), (open.left - text_left - 7.0).max(1.0));
            draw_label(canvas, &label, &name, text_left, bounds.top + 46.0, primary);
        }
    }
}

struct App {
    window: Option<Window>,
    gpu: Option<gpu_renderer::Gpu>,
    renderer_retry: Option<Instant>,
    renderer: RendererMode,
    preferred_renderer: RendererMode,
    ocr_language: screen_ocr::LanguageChoice,
    autostart_enabled: bool,
    hwnd: H,
    window_region: Option<WindowRegion>,
    display: DisplayLayout,
    display_dirty: bool,
    last_visibility_check: Option<Instant>,
    expanded: bool,
    settings: bool,
    settings_placement_open: bool,
    more_tools_open: bool,
    shortcut_order: Vec<quick_access::Shortcut>,
    reorder_selected: Option<quick_access::Shortcut>,
    windows_view: bool,
    devices_view: bool,
    output_page: usize,
    input_page: usize,
    search_proxy: winit::event_loop::EventLoopProxy<()>,
    search_tx: std::sync::mpsc::Sender<screen_search::Event>,
    search_rx: std::sync::mpsc::Receiver<screen_search::Event>,
    search_busy: std::sync::Arc<std::sync::atomic::AtomicBool>,
    search_status: Option<(String, Instant)>,
    discord: Option<discord::Service>,
    discord_local: Option<discord_local::Observer>,
    discord_call: Option<discord_local::Call>,
    discord_button_hit: Option<Rect>,
    discord_badge: Motion,
    discord_bot_available: bool,
    discord_admin_view: bool,
    discord_snapshot: Option<discord::Snapshot>,
    discord_disconnect: Option<(String, Instant)>,
    timers: timers::Timers,
    timer_edit: Option<String>,
    focus: focus::Focus,
    assistant_tasks: Vec<assistant_status::Task>,
    assistant_status_read: Option<Instant>,
    focus_motion: Motion,
    focus_hit: Option<Rect>,
    focus_options_open: bool,
    quick_view: Option<quick_access::Shortcut>,
    shortcuts: quick_access::Shortcuts,
    clipboard_history: std::sync::Arc<std::sync::Mutex<shelf::History>>,
    clipboard_enabled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    dropped_files: Vec<std::path::PathBuf>,
    file_icon_tx: std::sync::mpsc::Sender<std::path::PathBuf>,
    file_icon_rx: std::sync::mpsc::Receiver<(std::path::PathBuf, Option<shelf::FileIcon>)>,
    file_icon: Option<skia_safe::Image>,
    file_icon_visibility: Motion,
    file_hover: bool,
    file_hover_started: Option<Instant>,
    file_side: i32,
    file_hover_visibility: Motion,
    file_visibility: Motion,
    file_press: Option<(f64, f64)>,
    right_pressed_inside: bool,
    windows: Vec<H>,
    window_page: usize,
    buttons: ButtonAnimations,
    hover_regions: HoverRegions,
    hover_dirty: bool,
    hovered: bool,
    opening: Motion,
    highlight: Motion,
    media_visibility: Motion,
    backdrop_visibility: Motion,
    lyrics_visibility: Motion,
    notification_visibility: Motion,
    notification_slide: Motion,
    notification_transition: NotificationTransition,
    notification_retiring: bool,
    notification_retire_fade: Motion,
    notification_was_expanded: bool,
    notification: Option<(notifications::Item, Instant)>,
    notification_items: Vec<notifications::Item>,
    notification_clear_pending: bool,
    notification_access: Option<bool>,
    notification_loaded: bool,
    notifications_enabled: bool,
    codex_answered_at: Option<i64>,
    claude_answered_at: Option<i64>,
    codex_auto_id: Option<u32>,
    codex_pending_question: Option<codex_reply::Question>,
    codex_pending_approval: bool,
    codex_working_observed: bool,
    codex_open_on_missing: bool,
    claude_pending: Option<(claude_hook::Request, Instant)>,
    codex_reply_id: Option<u32>,
    claude_reply_active: bool,
    claude_hook_reply: Option<std::sync::mpsc::Sender<Option<codex_reply::Answer>>>,
    codex_question: Option<codex_reply::Question>,
    codex_reply_busy: bool,
    codex_choice: Option<usize>,
    codex_input: String,
    codex_editing: bool,
    notification_tx: std::sync::mpsc::Sender<notifications::Event>,
    notification_commands: std::sync::mpsc::Sender<notifications::Command>,
    notification_rx: std::sync::mpsc::Receiver<notifications::Event>,
    lyric_line_visibility: Motion,
    lyrics_enabled: bool,
    lyrics_requested: Option<lyrics::Query>,
    lyrics_data: Option<lyrics::ResultSet>,
    lyrics_amll_requested: Option<String>,
    lyrics_transition: LyricTransition,
    lyrics_tx: std::sync::mpsc::Sender<lyrics::Request>,
    lyrics_rx: std::sync::mpsc::Receiver<lyrics::ResultSet>,
    height: Motion,
    compact_width: Motion,
    reduce: bool,
    moving: bool,
    last: Instant,
    frame: Duration,
    font: Font,
    clock: ClockDisplay,
    music_labels: Option<MusicLabels>,
    status_rx: std::sync::mpsc::Receiver<system_status::Status>,
    status: system_status::Status,
    media_rx: std::sync::mpsc::Receiver<Option<media::Track>>,
    media_tx: std::sync::Arc<std::sync::mpsc::Sender<media::Action>>,
    track: Option<media::Track>,
    spotify_rx: std::sync::mpsc::Receiver<spotify::State>,
    spotify_tx: std::sync::mpsc::Sender<spotify::Action>,
    spotify_state: spotify::State,
    spotify_link_copied: bool,
    cover: Option<skia_safe::Image>,
    previous_cover: Option<skia_safe::Image>,
    blurred_cover: Option<skia_safe::Image>,
    previous_blurred_cover: Option<skia_safe::Image>,
    cover_palette: Palette,
    previous_palette: Palette,
    cover_transition: Option<Instant>,
    gradient_motion: GradientMotion,
    meter: Option<audio_meter::Meter>,
    startup_proxy: Option<winit::event_loop::EventLoopProxy<()>>,
    download_tx: std::sync::mpsc::Sender<downloads::Event>,
    download_rx: std::sync::mpsc::Receiver<downloads::Event>,
    active_downloads: Vec<downloads::Transfer>,
    recent_downloads: Vec<std::path::PathBuf>,
    pending_downloads: std::collections::VecDeque<std::path::PathBuf>,
    downloads_view: bool,
    airplay: Option<airplay::Receiver>,
    mirror_observer: Option<airplay_window::Observer>,
    mirror_reveal: Option<airplay_window::Reveal>,
    airplay_error: Option<&'static str>,
    airplay_check_at: Option<Instant>,
    airplay_autostart: bool,
    compact_feedback: Option<CompactFeedback>,
    updates: updates_ui::UpdateUi,
    download_banner_hit: Option<Rect>,
    download_presented: Option<(std::path::PathBuf, Instant)>,
    file_chip_hit: Option<Rect>,
    app_volume_request: u64,
    app_volume_seen: u64,
    volume_icons: Option<shelf::IconLoader>,
    visual_levels: [f32; audio_meter::VISUAL_BANDS],
    music_mode: Option<MusicStyle>,
    music_styles_open: bool,
    music_style_motion: Motion,
    light_show_visibility: Motion,
    light_show: Option<music_light_show::LightShow>,
    music_mode_visibility: Motion,
    bass_pulse: audio_meter::BassPulse,
    commands: std::sync::mpsc::Sender<system_status::Command>,
    watching_mixer: bool,
    cursor: (f64, f64),
    drag: Option<Drag>,
    last_drag: Instant,
    preview: Option<(Drag, f32)>,
    sent_level: Option<u8>,
    write_id: u64,
    page: usize,
}
impl App {
    fn new(proxy: winit::event_loop::EventLoopProxy<()>) -> Self {
        let typeface = skia_safe::FontMgr::default()
            .match_family_style("Segoe UI", FontStyle::normal())
            .unwrap();
        let (_, status_rx) = std::sync::mpsc::channel();
        let (_, media_rx) = std::sync::mpsc::channel();
        let (commands, _) = std::sync::mpsc::channel();
        let (media_tx, _) = std::sync::mpsc::channel();
        let (_, spotify_rx) = std::sync::mpsc::channel();
        let (spotify_tx, _) = std::sync::mpsc::channel();
        let (search_tx, search_rx) = std::sync::mpsc::channel();
        let (download_tx, download_rx) = std::sync::mpsc::channel();
        let (notification_tx, notification_rx) = std::sync::mpsc::channel();
        let (notification_commands, _) = std::sync::mpsc::channel();
        let (lyrics_tx, _) = std::sync::mpsc::channel();
        let (_, lyrics_rx) = std::sync::mpsc::channel();
        let shortcuts = quick_access::Shortcuts::load();
        let (file_icon_tx, file_icon_rx) = shelf::start_icon_loader(proxy.clone());
        let clipboard_enabled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(!shortcuts.hidden(quick_access::Shortcut::Clipboard)));
        let renderer = RendererMode::load();
        let music_mode = load_music_mode();
        let font = Font::from_typeface(typeface, 18.0);
        let clock = ClockDisplay::new(&font, Instant::now());
        Self {
            window: None,
            gpu: None,
            renderer_retry: None,
            renderer,
            preferred_renderer: renderer,
            ocr_language: screen_ocr::LanguageChoice::load(),
            autostart_enabled: autostart::enabled(),
            hwnd: null_mut(),
            window_region: None,
            display: DisplayLayout::default(),
            display_dirty: false,
            last_visibility_check: None,
            expanded: false,
            settings: false,
            settings_placement_open: false,
            more_tools_open: false,
            shortcut_order: quick_access::load_order(),
            reorder_selected: None,
            windows_view: false,
            devices_view: false,
            output_page: 0,
            input_page: 0,
            search_proxy: proxy.clone(),
            search_tx,
            search_rx,
            search_busy: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            search_status: None,
            discord: None,
            discord_local: None,
            discord_call: None,
            discord_button_hit: None,
            discord_badge: Motion::default(),
            discord_bot_available: false,
            discord_admin_view: false,
            discord_snapshot: None,
            discord_disconnect: None,
            timers: timers::Timers::default(),
            timer_edit: None,
            focus: focus::Focus::default(),
            assistant_tasks: Vec::new(),
            assistant_status_read: None,
            focus_motion: Motion::default(),
            focus_hit: None,
            focus_options_open: false,
            quick_view: None,
            shortcuts,
            clipboard_history: Default::default(),
            clipboard_enabled,
            dropped_files: Vec::new(),
            file_icon_tx,
            file_icon_rx,
            file_icon: None,
            file_icon_visibility: Motion::default(),
            file_hover: false,
            file_hover_started: None,
            file_side: 1,
            file_hover_visibility: Motion::default(),
            file_visibility: Motion::default(),
            file_press: None,
            right_pressed_inside: false,
            windows: Vec::new(),
            window_page: 0,
            buttons: ButtonAnimations::default(),
            hover_regions: HoverRegions::default(),
            hover_dirty: false,
            hovered: false,
            opening: Motion::default(),
            highlight: Motion::default(),
            media_visibility: Motion::default(),
            backdrop_visibility: Motion::default(),
            lyrics_visibility: Motion::default(),
            notification_visibility: Motion::default(),
            notification_slide: Motion {
                value: 1.0,
                velocity: 0.0,
            },
            notification_transition: NotificationTransition::default(),
            notification_retiring: false,
            notification_retire_fade: Motion::default(),
            notification_was_expanded: false,
            notification: None,
            notification_items: Vec::new(),
            notification_clear_pending: false,
            notification_access: None,
            notification_loaded: false,
            notifications_enabled: quick_access::notifications_enabled(),
            codex_answered_at: None,
            claude_answered_at: None,
            codex_auto_id: None,
            codex_pending_question: None,
            codex_pending_approval: false,
            codex_working_observed: false,
            codex_open_on_missing: false,
            claude_pending: None,
            codex_reply_id: None,
            claude_reply_active: false,
            claude_hook_reply: None,
            codex_question: None,
            codex_reply_busy: false,
            codex_choice: None,
            codex_input: String::new(),
            codex_editing: false,
            notification_tx,
            notification_rx,
            notification_commands,
            lyric_line_visibility: Motion::default(),
            lyrics_enabled: lyrics::enabled(),
            lyrics_requested: None,
            lyrics_data: None,
            lyrics_amll_requested: None,
            lyrics_transition: LyricTransition::default(),
            lyrics_tx,
            lyrics_rx,
            height: Motion {
                value: 46.0 / HT as f32,
                velocity: 0.0,
            },
            compact_width: Motion::default(),
            reduce: reduced_motion(),
            moving: false,
            last: Instant::now(),
            frame: Duration::from_millis(16),
            font,
            clock,
            music_labels: None,
            status_rx,
            media_rx,
            media_tx: std::sync::Arc::new(media_tx),
            track: None,
            spotify_rx,
            spotify_tx,
            spotify_state: spotify::State::Disconnected,
            spotify_link_copied: false,
            cover: None,
            previous_cover: None,
            blurred_cover: None,
            previous_blurred_cover: None,
            cover_palette: Palette::NEUTRAL,
            previous_palette: Palette::NEUTRAL,
            cover_transition: None,
            gradient_motion: GradientMotion::default(),
            meter: None,
            startup_proxy: Some(proxy),
            download_tx,
            download_rx,
            active_downloads: Vec::new(),
            recent_downloads: Vec::new(),
            pending_downloads: std::collections::VecDeque::new(),
            downloads_view: false,
            airplay: None,
            mirror_observer: None,
            mirror_reveal: None,
            airplay_error: None,
            airplay_check_at: None,
            airplay_autostart: airplay::autostart_enabled(),
            compact_feedback: None,
            updates: updates_ui::UpdateUi::default(),
            download_banner_hit: None,
            download_presented: None,
            file_chip_hit: None,
            app_volume_request: 0,
            app_volume_seen: 0,
            volume_icons: None,
            visual_levels: [0.0; audio_meter::VISUAL_BANDS],
            music_mode,
            music_styles_open: false,
            music_style_motion: Motion { value: music_mode.map_or(0.0, MusicStyle::intensity), ..Motion::default() },
            music_mode_visibility: Motion::default(),
            light_show_visibility: Motion::default(),
            light_show: None,
            bass_pulse: audio_meter::BassPulse::default(),
            commands,
            watching_mixer: false,
            cursor: (0.0, 0.0),
            drag: None,
            last_drag: Instant::now(),
            preview: None,
            sent_level: None,
            write_id: 0,
            page: 0,
            status: system_status::Status::default(),
        }
    }
    fn refresh_windows(&mut self) {
        self.windows = list_windows(self.hwnd);
        let selected = target_window(self.hwnd);
        if !self.windows.contains(&selected) {
            TARGET_WINDOW.store(
                self.windows.first().copied().unwrap_or(null_mut()) as isize,
                Ordering::Relaxed,
            );
        }
        self.window_page = 0;
    }
    fn shortcut_layout(&self) -> (Vec<(quick_access::Shortcut, Rect)>, f32) {
        let shortcuts = ordered_shortcuts(
            &self.shortcut_order, self.shortcuts, self.notifications_enabled,
        );
        let clock_width = self.clock.width;
        let (rects, _, extra_rows_height) = shortcut_positions(shortcuts.len(), clock_width);
        (shortcuts.into_iter().zip(rects).collect(), extra_rows_height)
    }
    fn clear_notification_banner(&mut self) {
        self.notification = None;
        self.notification_retiring = false;
        self.notification_retire_fade.value = 0.0;
        self.notification_retire_fade.velocity = 0.0;
        self.notification_transition.previous = None;
        self.notification_visibility.value = 0.0;
        self.notification_visibility.velocity = 0.0;
        self.notification_slide.value = -1.0;
        self.notification_slide.velocity = 0.0;
    }
    fn close_codex_reply(&mut self) {
        if let Some(reply) = self.claude_hook_reply.take() {
            let _ = reply.send(None);
        }
        self.codex_reply_id = None;
        self.codex_open_on_missing = false;
        self.claude_reply_active = false;
        self.codex_question = None;
        self.codex_reply_busy = false;
        self.codex_choice = None;
        self.codex_input.clear();
        self.codex_editing = false;
        if !self.notifications_enabled
            && self.quick_view == Some(quick_access::Shortcut::Notifications)
        {
            self.quick_view = None;
        }
    }
    fn send_codex_reply(&mut self) {
        if self.codex_reply_busy {
            return;
        }
        let (Some(id), Some(question)) = (self.codex_reply_id, self.codex_question.clone()) else {
            return;
        };
        if codex_reply_layout(&self.font, &question).is_none() {
            return;
        }
        let answer = if let Some(index) = self.codex_choice {
            codex_reply::Answer::Choice(index)
        } else if !self.codex_input.trim().is_empty() {
            codex_reply::Answer::Text(self.codex_input.clone())
        } else {
            return;
        };
        if self.claude_reply_active {
            if let codex_reply::Answer::Text(value) = &answer {
                if !claude_hook::accepts_text(value) {
                    self.search_status =
                        Some(("Недопустимый символ в ответе".into(), Instant::now()));
                    return;
                }
            }
            let sent = self
                .claude_hook_reply
                .take()
                .is_some_and(|reply| reply.send(Some(answer)).is_ok());
            if sent {
                self.claude_answered_at = Some(windows_timestamp_now());
                self.codex_reply_busy = true;
                self.codex_editing = false;
                if self
                    .notification
                    .as_ref()
                    .is_some_and(|(notice, _)| notifications::is_claude_app(&notice.app_id))
                {
                    self.clear_notification_banner();
                }
                self.expanded = false;
                self.search_status = Some(("Ответ отправлен".into(), Instant::now()));
            } else {
                self.search_status = Some(("Запрос Claude истёк".into(), Instant::now()));
                self.expanded = false;
            }
            return;
        }
        self.codex_reply_busy = self
            .notification_commands
            .send(notifications::Command::CodexSend {
                id,
                question,
                answer,
            })
            .is_ok();
        if self.codex_reply_busy {
            self.codex_editing = false;
        }
    }
    fn assistant_state(&self, claude: bool) -> Option<assistant_status::State> {
        use assistant_status::State;
        let pending = if claude {
            self.claude_pending.is_some() || self.claude_reply_active
        } else {
            self.codex_pending_question.is_some() || self.codex_pending_approval
        };
        if pending {
            return Some(State::Waiting);
        }
        if !claude && self.codex_working_observed {
            return Some(State::Working);
        }
        self.assistant_tasks.iter().find(|task| task.claude == claude)
            .map(|task| task.state)
    }

    fn show_assistant_status(&mut self) {
        self.close_codex_reply();
        self.settings = false;
        self.windows_view = false;
        self.devices_view = false;
        self.quick_view = Some(quick_access::Shortcut::Assistants);
        self.assistant_status_read = None;
        self.expanded = true;
        self.kick();
    }

    fn assistant_has_request(&self, claude: bool) -> bool {
        if claude {
            self.claude_pending.is_some()
        } else {
            self.codex_pending_question.is_some() || self.codex_pending_approval
        }
    }

    fn open_assistant(&self, claude: bool) {
        let tx = self.search_tx.clone();
        let proxy = self.search_proxy.clone();
        std::thread::spawn(move || {
            let _com = wmi::COMLibrary::without_security().ok();
            let app_id = if claude {
                "Claude_pzs8sxrjxfjjc!Claude"
            } else {
                "OpenAI.Codex_2p2nqsd0c76g0!App"
            };
            if !notifications::open_application(app_id) {
                let _ = tx.send(
                    if claude {
                        "Не удалось открыть Claude"
                    } else {
                        "Не удалось открыть ChatGPT"
                    }
                    .into(),
                );
                let _ = proxy.send_event(());
            }
        });
    }
    fn present_claude_request(&mut self, request: claude_hook::Request) {
        self.close_codex_reply();
        self.codex_reply_id = Some(0);
        self.claude_reply_active = true;
        self.claude_hook_reply = Some(request.reply);
        self.codex_question = Some(request.question);
        self.quick_view = Some(quick_access::Shortcut::Notifications);
        self.expanded = true;
    }
    fn add_file_to_shelf(&mut self, path: std::path::PathBuf) {
        self.dropped_files.retain(|item| item != &path);
        self.file_icon = None;
        self.file_icon_visibility.value = 0.0;
        self.file_icon_visibility.velocity = 0.0;
        let _ = self.file_icon_tx.send(path.clone());
        self.dropped_files.insert(0, path);
        self.dropped_files.truncate(12);
    }

    fn stop_airplay(&mut self) {
        self.airplay_check_at = None;
        self.mirror_reveal = None;
        self.mirror_observer = None;
        self.airplay = None;
    }

    fn toggle_airplay(&mut self) {
        if self.airplay.is_some() {
            self.stop_airplay();
            self.airplay_error = None;
            return;
        }
        self.start_airplay();
    }

    fn start_airplay(&mut self) {
        let proxy = self.search_proxy.clone();
        match airplay::Receiver::start(move || { let _ = proxy.send_event(()); }) {
            Ok(receiver) => {
                self.mirror_observer = Some(
                    airplay_window::Observer::start(receiver.process_id(), self.search_proxy.clone()),
                );
                self.airplay = Some(receiver);
                self.airplay_check_at = Some(Instant::now());
                self.airplay_error = None;
            }
            Err(error) => {
                self.airplay_error = Some(if error.kind() == std::io::ErrorKind::NotFound {
                    "Приёмник AirPlay не установлен"
                } else {
                    "Не удалось включить AirPlay"
                });
            }
        }
    }

    fn poll_airplay(&mut self, now: Instant) {
        const INTERVAL: Duration = Duration::from_millis(500);
        if !self.airplay_check_at.is_some_and(|due| now >= due) {
            return;
        }
        self.airplay_check_at = Some(now + INTERVAL);
        self.update_airplay_state();
        if let Some(observer) = &self.mirror_observer {
            observer.recover_window();
        }
    }

    fn update_airplay_state(&mut self) {
        let Some(receiver) = self.airplay.as_mut() else { return; };
        match receiver.poll() {
            Ok(true) => self.kick(),
            Ok(false) => {}
            Err(message) => {
                self.stop_airplay();
                self.airplay_error = Some(message);
                self.kick();
            }
        }
    }

    fn open_update(&mut self) {
        self.close_codex_reply();
        self.settings = false;
        self.windows_view = false;
        self.devices_view = false;
        self.quick_view = None;
        self.expanded = true;
        self.updates.start();
        self.kick();
    }

    fn show_downloads(&mut self) {
        self.settings = false;
        self.windows_view = false;
        self.devices_view = false;
        self.quick_view = Some(quick_access::Shortcut::Files);
        self.downloads_view = true;
        self.pending_downloads.clear();
        self.expanded = true;
        self.page = 0;
        if let Some(feedback) = &mut self.compact_feedback {
            feedback.expires = feedback.expires.min(Instant::now() + FEEDBACK_OUT);
        }
        self.kick();
    }

    fn adjust_foreground_volume(&mut self, delta: i16) {
        let foreground = unsafe { GetAncestor(GetForegroundWindow(), 2) };
        let target = if foreground == self.hwnd {
            target_window(self.hwnd)
        } else {
            foreground
        };
        let mut pid = 0;
        if valid_target(target, self.hwnd) {
            unsafe { GetWindowThreadProcessId(target, &mut pid); }
        }
        if pid == 0 {
            self.show_app_volume(Err("Нет активного приложения"), Instant::now());
            self.kick();
            return;
        }
        self.app_volume_request += 1;
        if self.commands.send(system_status::Command::AdjustApplication {
            pid, delta, request: self.app_volume_request,
        }).is_err() {
            self.show_app_volume(Err("Громкость недоступна"), Instant::now());
            self.kick();
        }
    }

    fn show_app_volume(&mut self, volume: Result<system_status::AppVolume, &'static str>, now: Instant) {
        let mut feedback = CompactFeedback::new(
            CompactFeedbackKind::Volume(volume), now, Duration::from_millis(1850),
        );
        let mut same_app = false;
        if let Some(previous) = self.compact_feedback.take() {
            let previous_phase = previous.phase_visible(now, self.reduce);
            feedback.started = now - FEEDBACK_IN.mul_f32(previous_phase);
            match previous.kind {
                CompactFeedbackKind::Volume(previous_volume) => {
                    if let CompactFeedbackKind::Volume(current_volume) = &feedback.kind {
                        same_app = current_volume.as_ref().ok().and_then(|volume| volume.path.as_ref())
                            == previous_volume.as_ref().ok().and_then(|volume| volume.path.as_ref());
                        if same_app {
                            feedback.icon = previous.icon;
                            feedback.level = previous.level;
                        }
                    }
                }
                CompactFeedbackKind::Download(path) if now < previous.expires => {
                    self.pending_downloads.push_front(path);
                }
                _ => {}
            }
        }
        if !same_app {
            if let CompactFeedbackKind::Volume(Ok(volume)) = &feedback.kind {
                if let Some(path) = &volume.path {
                    let loader = self.volume_icons.get_or_insert_with(|| {
                        shelf::start_icon_loader(self.search_proxy.clone())
                    });
                    let _ = loader.0.send(path.clone());
                }
            }
        }
        self.compact_feedback = Some(feedback);
    }

    fn discord_local_call(&self) -> Option<&discord_local::Call> {
        if self.discord_admin_view { None } else { self.discord_call.as_ref() }
    }

    fn discord_admin_button(&self) -> Rect {
        if self.discord_admin_view { trailing_button(RIGHT, PANEL_TOP, 1) }
        else { trailing_button(RIGHT, PANEL_TOP, PAGE_SIZE) }
    }

    fn discord_local_controls(call: &discord_local::Call) -> [(Rect, Icon, Option<discord_local::Action>); 4] {
        use discord_local::Action;
        [
            (trailing_button(RIGHT, PANEL_TOP, 3), if call.muted == Some(true) { Icon::MicrophoneMuted } else { Icon::Microphone }, call.muted.map(|_| Action::Microphone)),
            (trailing_button(RIGHT, PANEL_TOP, 2), if call.deafened == Some(true) { Icon::HeadphonesOff } else { Icon::Headphones }, call.deafened.map(|_| Action::Headphones)),
            (trailing_button(RIGHT, PANEL_TOP, 1), Icon::ScreenMirror, (!call.streaming).then_some(if call.can_share { Action::Share } else { Action::Open })),
            (trailing_button(RIGHT, PANEL_TOP, 0), Icon::Close, call.can_leave.then_some(Action::Leave)),
        ]
    }

    fn draw_discord_call(
        canvas: &skia_safe::Canvas, call: &discord_local::Call, font: &Font, alpha: u8,
        page: usize, bot_available: bool, hover: &mut HoverRegions, buttons: &mut ButtonAnimations,
    ) {
        for (rect, icon, action) in Self::discord_local_controls(call) {
            keycap(canvas, rect, icon, if action.is_some() { alpha } else { alpha / 3 },
                action.is_some() && hover.hit(rect), buttons);
        }
        if bot_available {
            let admin = trailing_button(RIGHT, PANEL_TOP, PAGE_SIZE);
            keycap(canvas, admin, Icon::Mixer, alpha, hover.hit(admin), buttons);
        }
        let title = discord_call_title(bot_available);
        if hover.hit(title) {
            rounded(canvas, title, 8.0, Color::from_argb(alpha / 12, 235, 238, 245));
        }
        let label_color = Color::from_argb(alpha, 165, 173, 188);
        let text_color = Color::from_argb(alpha, 235, 238, 245);
        let channel = fit_label(font, &call.channel, title.width() - 8.0);
        let elapsed = call.elapsed.as_deref().map(|text| discord_elapsed(text)
            .unwrap_or_else(|| fit_label(font, text, title.width() - 8.0)));
        let baseline = if elapsed.is_some() { title.top + 13.0 } else { title.center_y() + 4.0 };
        draw_label(canvas, font, &channel, title.left + 4.0, baseline, text_color);
        if let Some(elapsed) = elapsed {
            draw_label(canvas, font, &elapsed, title.left + 4.0, title.bottom - 3.0, label_color);
        }
        let Some(members) = call.members.as_ref() else { return };
        let pages = members.len().div_ceil(PAGE_SIZE).max(1);
        let page = page.min(pages - 1);
        let stream_label = "В эфире";
        let stream_width = text_fallback::width(font, stream_label);
        for (index, member) in members.iter().skip(page * PAGE_SIZE).take(PAGE_SIZE).enumerate() {
            let row = discord_row(index);
            let name_limit = row.width() - if member.streaming { stream_width + CONTROL_GAP } else { 0.0 };
            let name = fit_label(font, &member.name, name_limit);
            draw_label(canvas, font, &name, row.left, row.center_y() + 4.0, text_color);
            if member.streaming {
                draw_label(canvas, font, stream_label, row.right - stream_width,
                    row.center_y() + 4.0, label_color);
            }
        }
        if pages > 1 {
            let (previous, next) = discord_page_buttons();
            for (rect, icon, enabled) in [(previous, Icon::Previous, page > 0), (next, Icon::Next, page + 1 < pages)] {
                keycap(canvas, rect, icon, if enabled { alpha } else { alpha / 3 }, enabled && hover.hit(rect), buttons);
            }
        }
    }

    fn click_discord(&mut self) {
        if self.discord_call.is_some() && self.discord_bot_available
            && contains(self.discord_admin_button(), self.cursor)
        {
            self.discord_admin_view = !self.discord_admin_view;
            self.page = 0;
            if self.discord_admin_view && self.discord.is_none() {
                self.discord = discord::Service::start(self.search_proxy.clone());
                self.discord_snapshot = self.discord.as_ref().map(discord::Service::snapshot);
            }
            return;
        }
        if let Some(call) = self.discord_local_call() {
            if let Some(action) = Self::discord_local_controls(call).into_iter().find_map(|(rect, _, action)| {
                if contains(rect, self.cursor) { action } else { None }
            }) {
                if !self.discord_local.as_ref().is_some_and(|observer| observer.act(action)) {
                    self.search_status = Some(("Discord пока недоступен".into(), Instant::now()));
                }
                return;
            }
            if let Some(members) = call.members.as_ref().filter(|members| members.len() > 4) {
                let pages = members.len().div_ceil(4);
                let (previous, next) = discord_page_buttons();
                if contains(previous, self.cursor) {
                    self.page = self.page.min(pages - 1).saturating_sub(1);
                } else if contains(next, self.cursor) {
                    self.page = (self.page + 1).min(pages - 1);
                }
            }
            if contains(discord_call_title(self.discord_bot_available), self.cursor)
                && !self.discord_local.as_ref().is_some_and(|observer| observer.act(discord_local::Action::Open))
            {
                self.search_status = Some(("Discord пока недоступен".into(), Instant::now()));
            }
            return;
        }
        let stream = self.discord_call.is_none() && contains(trailing_button(RIGHT, PANEL_TOP, 1), self.cursor);
        if stream || contains(trailing_button(RIGHT, PANEL_TOP, 0), self.cursor) {
            let window = list_windows(self.hwnd).into_iter().find(|&hwnd| {
                discord::is_desktop_client(&window_executable(hwnd))
            });
            let window = window.map(|handle| handle as usize);
            let tx = self.search_tx.clone();
            let proxy = self.search_proxy.clone();
            std::thread::spawn(move || {
                let status = discord::open(window, stream);
                if let Some(status) = status {
                    let _ = tx.send(status.into());
                    let _ = proxy.send_event(());
                }
            });
            return;
        }
        let Some(snapshot) = self.discord_snapshot.as_ref() else { return };
        let Some(service) = self.discord.as_ref() else { return };
        let pages = snapshot.members.len().div_ceil(4).max(1);
        let page = self.page.min(pages - 1);
        let (previous, next) = discord_page_buttons();
        if pages > 1 && contains(previous, self.cursor) {
            self.page = page.saturating_sub(1);
        } else if pages > 1 && contains(next, self.cursor) {
            self.page = (page + 1).min(pages - 1);
        } else {
            for (index, member) in snapshot.members.iter().skip(page * 4).take(4).enumerate() {
                let row = discord_row(index);
                if contains(discord_row_button(row.right, row.top, 1), self.cursor) {
                    self.discord_disconnect = None;
                    if !service.act(&member.id, discord::Action::Mute(!member.muted)) {
                        self.search_status = Some(("Discord недоступен".into(), Instant::now()));
                    }
                    break;
                }
                if contains(discord_row_button(row.right, row.top, 0), self.cursor) {
                    if self.discord_disconnect.as_ref().is_some_and(|(id, at)| {
                        id == &member.id && at.elapsed() < Duration::from_secs(8)
                    }) {
                        self.discord_disconnect = None;
                        if !service.act(&member.id, discord::Action::Disconnect) {
                            self.search_status = Some(("Discord недоступен".into(), Instant::now()));
                        }
                    } else {
                        self.discord_disconnect = Some((member.id.clone(), Instant::now()));
                    }
                    break;
                }
            }
        }
    }

    fn click_more_tools(&mut self, height: f32) -> bool {
        let tools = secondary_shortcuts(self.shortcuts, self.notifications_enabled);
        if tools.is_empty() {
            return false;
        }
        if contains(more_tools_button(height), self.cursor) {
            self.more_tools_open = !self.more_tools_open;
            return true;
        }
        if self.more_tools_open {
            for (index, shortcut) in tools.into_iter().enumerate() {
                if contains(more_tool_row(height, index), self.cursor) {
                    self.activate_shortcut(shortcut);
                    return true;
                }
            }
        }
        false
    }

    fn activate_shortcut(&mut self, shortcut: quick_access::Shortcut) {
        use quick_access::Shortcut;
        if self.shortcuts.hidden(shortcut) { return; }
        if shortcut == Shortcut::Files {
            self.downloads_view = false;
        }
        match shortcut {
            Shortcut::Search | Shortcut::ScreenText => {
                let mode = match shortcut {
                    Shortcut::ScreenText => screen_search::Mode::Text(self.ocr_language),
                    _ => screen_search::Mode::Lens,
                };
                screen_search::start(
                    mode,
                    self.search_proxy.clone(),
                    self.search_tx.clone(),
                    self.search_busy.clone(),
                );
            }
            Shortcut::ScreenTranslate => {
                if screen_translation::live_active() {
                    screen_translation::stop_live();
                } else if !self.search_busy.load(Ordering::Acquire) {
                    self.quick_view = Some(shortcut);
                }
            }
            Shortcut::Discord => {
                if let Some(observer) = &self.discord_local {
                    self.discord_call = observer.call();
                    observer.refresh();
                }
                self.page = 0;
                self.quick_view = Some(shortcut);
                self.discord_disconnect = None;
                self.discord_admin_view = false;
                self.discord_bot_available = discord::configured();
                if self.discord_call.is_none() && self.discord.is_none() && self.discord_bot_available {
                    self.discord = discord::Service::start(self.search_proxy.clone());
                }
                self.discord_snapshot = self.discord.as_ref().map(discord::Service::snapshot);
            }
            Shortcut::ScreenMirror => {
                self.quick_view = Some(shortcut);
                if self.airplay.is_none() {
                    self.start_airplay();
                }
            }
            Shortcut::Assistants => self.show_assistant_status(),
            Shortcut::Codex => {
                if self.codex_pending_question.is_some() {
                    self.close_codex_reply();
                    self.codex_reply_id = Some(0);
                    self.codex_open_on_missing = true;
                    self.quick_view = Some(quick_access::Shortcut::Notifications);
                    self.codex_reply_busy = self
                        .notification_commands
                        .send(notifications::Command::CodexRead { id: 0 })
                        .is_ok();
                    if !self.codex_reply_busy {
                        self.codex_open_on_missing = false;
                        self.close_codex_reply();
                        self.quick_view = None;
                        self.open_assistant(false);
                    }
                } else if self.assistant_state(false).is_some() {
                    self.show_assistant_status();
                } else {
                    self.open_assistant(false);
                }
            }
            quick_access::Shortcut::Claude => {
                if let Some((request, started)) = self.claude_pending.take() {
                    if started.elapsed() < Duration::from_secs(50) {
                        self.present_claude_request(request);
                    } else {
                        let _ = request.reply.send(None);
                        self.open_assistant(true);
                    }
                } else if self.assistant_state(true).is_some() {
                    self.show_assistant_status();
                } else {
                    self.open_assistant(true);
                }
            }
            quick_access::Shortcut::Notifications if self.notifications_enabled => {
                self.quick_view = Some(shortcut);
                self.page = 0;
                if self.notification_access != Some(true)
                    && !notifications::request_access(
                        self.search_proxy.clone(),
                        self.notification_tx.clone(),
                    )
                {
                    self.notification_access = Some(false);
                }
            }
            quick_access::Shortcut::AudioDevices => {
                self.devices_view = true;
                self.output_page = 0;
                self.input_page = 0;
            }
            quick_access::Shortcut::Windows => {
                self.windows_view = true;
                self.windows = list_windows(self.hwnd);
                let selected = target_window(self.hwnd);
                let index = self
                    .windows
                    .iter()
                    .position(|&h| h == selected)
                    .unwrap_or(0);
                if let Some(&hwnd) = self.windows.get(index) {
                    TARGET_WINDOW.store(hwnd as isize, Ordering::Relaxed);
                }
                self.window_page = index / WINDOW_PAGE_SIZE;
            }
            quick_access::Shortcut::Lyrics | quick_access::Shortcut::Spotify => {
                self.settings = true;
                self.music_styles_open = false;
            }
            _ => {
                self.quick_view = Some(shortcut);
                self.page = 0;
            }
        }
        self.kick();
    }
    fn panel(&self) -> Panel {
        use quick_access::Shortcut;
        Panel {
            brightness: !self.shortcuts.hidden(Shortcut::Brightness)
                && self.status.brightness.is_some()
                && (!self.shortcuts.has(Shortcut::Brightness)
                    || self.quick_view == Some(Shortcut::Brightness)),
            sessions: if !self.shortcuts.hidden(Shortcut::Mixer)
                && (!self.shortcuts.has(Shortcut::Mixer)
                    || self.quick_view == Some(Shortcut::Mixer))
            {
                self.status.sessions.len()
            } else {
                0
            },
            media: !self.shortcuts.hidden(Shortcut::Music)
                && self.track.is_some()
                && (!self.shortcuts.has(Shortcut::Music)
                    || self.quick_view == Some(Shortcut::Music)),
            master: !self.shortcuts.hidden(Shortcut::Volume)
                && (!self.shortcuts.has(Shortcut::Volume)
                    || self.quick_view == Some(Shortcut::Volume)),
            mixer_visible: !self.shortcuts.hidden(Shortcut::Mixer)
                && (!self.shortcuts.has(Shortcut::Mixer)
                    || self.quick_view == Some(Shortcut::Mixer)),
            inline_windows: !self.shortcuts.hidden(Shortcut::Windows)
                && !self.shortcuts.has(Shortcut::Windows)
                && self.quick_view.is_none(),
            windows_count: self.windows.len(),
            shortcut_offset: if self.quick_view.is_none() {
                self.shortcut_layout().1
            } else {
                0.0
            },
        }
    }
    fn commit_timer_edit(&mut self) -> bool {
        let Some(text) = self.timer_edit.as_ref() else {
            return true;
        };
        if text.is_empty() {
            self.timer_edit = None;
            return true;
        }
        if text
            .parse::<u32>()
            .ok()
            .is_some_and(|value| self.timers.set_minutes(value))
        {
            self.timer_edit = None;
            true
        } else {
            false
        }
    }
    fn level(&self, target: &Drag, confirmed: Option<u8>) -> Option<f32> {
        self.preview
            .as_ref()
            .filter(|(drag, _)| drag == target)
            .map(|(_, level)| *level)
            .or_else(|| confirmed.map(|level| f32::from(level) / 100.0))
    }

    fn set_drag_value(&mut self, force: bool) {
        use system_status::Command;
        let Some(drag) = self.drag.clone() else {
            return;
        };
        let fraction = ((self.cursor.0 as f32 - LEFT) / (TRACK_END - LEFT)).clamp(0.0, 1.0);
        let value = (fraction * 100.0).round() as u8;
        self.preview = Some((drag.clone(), fraction));
        if (force || self.last_drag.elapsed() >= Duration::from_millis(50))
            && self.sent_level != Some(value)
        {
            let id = self.write_id + 1;
            let command = match drag {
                Drag::Master => Command::SetVolume(value, id),
                Drag::Brightness => Command::SetBrightness(value, id),
                Drag::Session(session) => Command::SetSession(session, value, id),
            };
            if self.commands.send(command).is_ok() {
                self.write_id = id;
                self.sent_level = Some(value);
                self.last_drag = Instant::now();
            } else {
                self.preview = None;
            }
        }
        self.window.as_ref().unwrap().request_redraw();
    }

    fn finish_drag(&mut self) {
        if self.drag.is_some() {
            self.set_drag_value(true);
            self.drag = None;
            self.sent_level = None;
        }
    }
    fn kick(&mut self) {
        if !self.moving {
            self.last = Instant::now() - self.frame;
        }
        self.window.as_ref().unwrap().request_redraw();
    }
    fn set_music_mode(&mut self, style: Option<MusicStyle>) {
        if save_music_mode(style).is_ok() {
            self.music_mode = style;
        } else {
            self.search_status = Some(("Не удалось сохранить режим музыки".into(), Instant::now()));
        }
    }

    fn activate_row(&mut self, top: f32, drag: Drag, toggle: system_status::Command) {
        if row_hover(self.cursor, top) {
            self.drag = Some(drag);
        }
        if contains(mute_button(top), self.cursor) {
            let _ = self.commands.send(toggle);
        }
    }
    fn create_renderer(&mut self) -> bool {
        let size = self.display.size;
        let mut renderer = gpu_renderer::Gpu::new(self.hwnd, size.width, size.height, self.renderer);
        if let Err(error) = &renderer {
            if self.renderer == RendererMode::Gpu {
                log_island_exit(&format!("GPU initialization failed, using Light: {}", error.code()), None);
                self.renderer = RendererMode::Light;
                renderer = gpu_renderer::Gpu::new(self.hwnd, size.width, size.height, self.renderer);
            }
        }
        match renderer {
            Ok(renderer) => {
                self.gpu = Some(renderer);
                self.renderer_retry = None;
                true
            }
            Err(error) => {
                if self.renderer_retry.is_none() {
                    log_island_exit(&format!("renderer initialization failed: {}", error.code()), None);
                }
                self.renderer_retry = Some(Instant::now() + Duration::from_secs(1));
                false
            }
        }
    }

    fn sync_display(&mut self) {
        self.display_dirty = false;
        let Some(window) = self.window.as_ref() else { return };
        let Some(monitor) = window.current_monitor().or_else(|| window.primary_monitor()) else {
            return;
        };
        let Some(layout) = DisplayLayout::for_monitor(&monitor) else { return };
        if let Some(millihertz) = monitor.refresh_rate_millihertz().filter(|&rate| rate > 0) {
            self.frame = Duration::from_secs_f64(1000.0 / f64::from(millihertz));
        }
        let changed = layout != self.display;
        if window.inner_size() != layout.size {
            let _ = window.request_inner_size(layout.size);
        }
        if window.outer_position().ok() != Some(layout.position) {
            window.set_outer_position(layout.position);
        }
        if changed {
            let resize = self.display.size != layout.size;
            self.display = layout;
            self.window_region = None;
            self.cursor = (-1000.0, -1000.0);
            if resize {
                drop(self.gpu.take());
                self.renderer_retry = None;
            }
            self.kick();
        }
    }

    fn render(&mut self) {
        if self.display_dirty {
            self.sync_display();
        }
        let now = Instant::now();
        if self.gpu.is_none() && (self.renderer_retry.is_some_and(|retry| now < retry)
            || !self.create_renderer())
        {
            return;
        }
        let mut elapsed = now - self.last;
        if self.hover_dirty && !self.moving {
            elapsed = elapsed.min(self.frame);
        }
        self.hover_dirty = false;
        let dt = elapsed.as_secs_f32().min(0.05);
        self.last = now;
        self.updates.poll(now);
        if self.updates.advance_preview(now) {
            self.open_update();
        }
        self.focus.update(now);
        self.clock.refresh(&self.font, now);
        if self.expanded && self.quick_view == Some(quick_access::Shortcut::Assistants)
            && self.assistant_status_read.is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_secs(1))
        {
            self.assistant_tasks = assistant_status::read();
            self.assistant_status_read = Some(now);
        }
        if self.timers.update(now) && !self.shortcuts.hidden(quick_access::Shortcut::Timer) {
            unsafe {
                MessageBeep(0x40);
            }
        }
        while let Ok(status) = self.status_rx.try_recv() {
            if let Some((request, result)) = &status.app_volume {
                if *request > self.app_volume_seen {
                    self.app_volume_seen = *request;
                    if !self.expanded {
                        self.show_app_volume(result.clone(), now);
                    }
                }
            }
            self.status = status;
        }
        while let Ok((path, icon)) = self.file_icon_rx.try_recv() {
            if self.dropped_files.first() == Some(&path) {
                self.file_icon = icon.and_then(file_icon_image);
            }
        }
        if let Some((_, icons)) = &self.volume_icons {
            while let Ok((path, icon)) = icons.try_recv() {
                if let Some(feedback) = self.compact_feedback.as_mut().filter(|feedback| {
                    matches!(&feedback.kind, CompactFeedbackKind::Volume(Ok(value)) if value.path.as_ref() == Some(&path))
                }) {
                    feedback.icon = icon.and_then(file_icon_image);
                }
            }
        }
        let show_download_banners = self.notifications_enabled
            && !self.shortcuts.hidden(quick_access::Shortcut::Files);
        let mut check_window_order = false;
        while let Ok(event) = self.download_rx.try_recv() {
            let path = match event {
                downloads::Event::Progress { active, canceled } => {
                    check_window_order |= !active.is_empty() && self.active_downloads.is_empty();
                    if let Some(feedback) = self.compact_feedback.as_mut().filter(|feedback| {
                        matches!(&feedback.kind, CompactFeedbackKind::Downloading(transfer)
                            if canceled.contains(&transfer.path))
                    }) {
                        let hide_at = if self.reduce { now } else { now + FEEDBACK_OUT };
                        feedback.expires = feedback.expires.min(hide_at);
                    }
                    if self.download_presented.as_ref().is_some_and(|(path, _)| {
                        !active.iter().any(|transfer| transfer.path == *path)
                    }) {
                        self.download_presented = None;
                    }
                    self.active_downloads = active;
                    continue;
                }
                downloads::Event::Completed(path) => path,
                downloads::Event::PhoneFile(path) => {
                    if !self.shortcuts.hidden(quick_access::Shortcut::Files) {
                        self.add_file_to_shelf(path);
                    }
                    continue;
                }
            };
            check_window_order = true;
            let transitioned = show_download_banners && !self.expanded
                && self.compact_feedback.as_mut().is_some_and(|feedback| feedback.complete_download(&path, now));
            self.recent_downloads.retain(|previous| previous != &path);
            self.recent_downloads.insert(0, path.clone());
            self.recent_downloads.truncate(12);
            if show_download_banners && !transitioned
                && !(self.expanded && self.downloads_view && self.quick_view == Some(quick_access::Shortcut::Files))
            {
                self.pending_downloads.retain(|previous| previous != &path);
                if self.pending_downloads.len() >= 12 {
                    self.pending_downloads.pop_front();
                }
                self.pending_downloads.push_back(path);
            }
        }
        if !show_download_banners {
            self.pending_downloads.clear();
        }
        if let Some(feedback) = &mut self.compact_feedback {
            if let CompactFeedbackKind::Downloading(current) = &mut feedback.kind {
                if let Some(transfer) = self.active_downloads.iter().find(|transfer| transfer.path == current.path) {
                    current.bytes = transfer.bytes;
                    // Leave time for the final name to settle after the browser renames the file.
                    feedback.expires = now + Duration::from_secs(3);
                }
            }
        }
        if self.compact_feedback.as_ref().is_some_and(|feedback| {
            now >= feedback.expires || (!show_download_banners && matches!(feedback.kind,
                CompactFeedbackKind::Download(_) | CompactFeedbackKind::Downloading(_)))
        }) {
            self.compact_feedback = None;
        }
        while let Ok(track) = self.media_rx.try_recv() {
            let old_data = self.track.as_ref().and_then(|t| t.cover.as_ref());
            let new_data = track.as_ref().and_then(|t| t.cover.as_ref());
            let changed_track = match (self.track.as_ref(), track.as_ref()) {
                (Some(old), Some(new)) => {
                    old.title != new.title || old.artist != new.artist || old.album != new.album || old.source != new.source
                }
                (None, None) => false,
                _ => true,
            };
            if changed_track || old_data != new_data {
                let elapsed = self
                    .cover_transition
                    .map(|t| {
                        (t.elapsed().as_secs_f32() / COVER_TRANSITION.as_secs_f32()).clamp(0.0, 1.0)
                    })
                    .unwrap_or(1.0);
                let eased = elapsed * elapsed * (3.0 - 2.0 * elapsed);
                self.previous_palette = self.previous_palette.blend(self.cover_palette, eased);
                self.previous_cover = self.cover.clone();
                self.previous_blurred_cover = self.blurred_cover.clone();
                self.cover = new_data.map(|cover| cover.image.clone());
                self.blurred_cover = new_data.and_then(|cover| cover.blurred.clone())
                    .or_else(|| self.cover.clone());
                self.cover_palette = new_data.map_or(Palette::NEUTRAL, |cover| cover.palette);
                self.cover_transition = if self.reduce { None } else { Some(now) };
                if self.reduce {
                    self.previous_cover = None;
                    self.previous_blurred_cover = None;
                    self.previous_palette = self.cover_palette;
                }
            }
            if changed_track {
                let identity = track
                    .as_ref()
                    .filter(|track| is_spotify_source(&track.source))
                    .map(|track| (track.title.clone(), track.artist.clone()));
                let _ = self
                    .spotify_tx
                    .send(spotify::Action::TrackChanged(identity));
            }
            self.track = track;
        }
        while let Ok(event) = self.search_rx.try_recv() {
            let status = match event {
                screen_search::Event::Status(message) => message,
                screen_search::Event::CopyText(text) => {
                    if copy_link(self.hwnd, &text) { "Текст скопирован" } else { "Буфер занят" }.into()
                }
                screen_search::Event::ClearStatus => {
                    self.search_status = None;
                    continue;
                }
            };
            self.search_status = Some((status, now));
        }
        if self
            .search_status
            .as_ref()
            .is_some_and(|(_, started)| now.duration_since(*started) > Duration::from_secs(4))
            && !self.search_busy.load(Ordering::Acquire)
        {
            self.search_status = None;
        }
        while let Ok(state) = self.spotify_rx.try_recv() {
            if !matches!(&state, spotify::State::Connecting { .. }) {
                self.spotify_link_copied = false;
            }
            self.spotify_state = state;
        }
        while let Ok(event) = self.notification_rx.try_recv() {
            match event {
                notifications::Event::Item(item) => {
                    if codex_banner_is_already_answered(&item, self.codex_answered_at)
                        || (notifications::is_claude_app(&item.app_id)
                            && self
                                .claude_answered_at
                                .is_some_and(|time| item.created_at <= time))
                    {
                        continue;
                    }
                    if self.notifications_enabled && !self.shortcuts.hidden(quick_access::Shortcut::Notifications) {
                        if self.focus.active() {
                            self.focus.received = self.focus.received.saturating_add(1);
                            continue;
                        }
                        // A new arrival during expansion is queued independently from the retiring banner.
                        if self.notification_retiring {
                            self.clear_notification_banner();
                        }
                        if self.notification.is_none() {
                            self.notification_slide.value = 1.0;
                            self.notification_slide.velocity = 0.0;
                        }
                        self.notification_transition.replace(
                            self.notification.as_ref().map(|(item, _)| item),
                            self.reduce,
                        );
                        if !self.expanded
                            && !self.shortcuts.hidden(quick_access::Shortcut::Codex)
                            && notifications::is_codex_app(&item.app_id)
                        {
                            self.codex_auto_id = Some(item.id);
                            if self
                                .notification_commands
                                .send(notifications::Command::CodexRead { id: item.id })
                                .is_err()
                            {
                                self.codex_auto_id = None;
                            }
                        } else {
                            self.codex_auto_id = None;
                        }
                        self.notification = Some((item, now));
                    }
                }
                notifications::Event::Snapshot(items) => {
                    if self
                        .notification
                        .as_ref()
                        .is_some_and(|(notice, _)| !items.iter().any(|item| item.id == notice.id))
                    {
                        self.clear_notification_banner();
                    }
                    if self
                        .notification_transition
                        .previous
                        .as_ref()
                        .is_some_and(|notice| !items.iter().any(|item| item.id == notice.id))
                    {
                        self.notification_transition.previous = None;
                    }
                    self.notification_items = items;
                    self.notification_loaded = true;
                    if self.quick_view == Some(quick_access::Shortcut::Notifications) {
                        self.page = self.page.min(
                            self.notification_items
                                .len()
                                .div_ceil(NOTIFICATION_PAGE_SIZE)
                                .saturating_sub(1),
                        );
                    }
                }
                notifications::Event::CodexObserved(question) => {
                    self.codex_pending_question = question.clone();
                    if let Some(question) = question {
                        if !self.expanded
                            && !self.shortcuts.hidden(quick_access::Shortcut::Codex)
                            && codex_reply_layout(&self.font, &question).is_some()
                        {
                            self.close_codex_reply();
                            self.codex_reply_id = Some(0);
                            self.codex_question = Some(question);
                            self.quick_view = Some(quick_access::Shortcut::Notifications);
                            self.expanded = true;
                        }
                    }
                }
                notifications::Event::CodexWorkingObserved(working) => {
                    self.codex_working_observed = working;
                }
                notifications::Event::CodexApprovalObserved(pending) => {
                    self.codex_pending_approval = pending;
                    if pending
                        && self.expanded
                        && !self.shortcuts.hidden(quick_access::Shortcut::Codex)
                    {
                        self.search_status = Some(("Подтверждение в Codex".into(), now));
                    }
                }
                notifications::Event::ClaudeHook(request) => {
                    match claude_request_route(
                        self.shortcuts.hidden(quick_access::Shortcut::Claude),
                        codex_reply_layout(&self.font, &request.question).is_some(),
                        self.expanded,
                        self.claude_pending.is_some(),
                    ) {
                        AssistantRequestRoute::Show => self.present_claude_request(request),
                        AssistantRequestRoute::Queue => {
                            self.claude_pending = Some((request, now));
                            self.search_status = Some(("Запрос Claude".into(), now));
                        }
                        AssistantRequestRoute::Return => {
                            let _ = request.reply.send(None);
                        }
                    }
                }
                notifications::Event::CodexQuestion { id, result } => {
                    if self.codex_auto_id == Some(id) {
                        self.codex_auto_id = None;
                        if !self.expanded
                            && self
                                .notification
                                .as_ref()
                                .is_some_and(|(item, _)| item.id == id)
                        {
                            if let Ok(question) = &result {
                                if codex_reply_layout(&self.font, question).is_some() {
                                    self.close_codex_reply();
                                    self.codex_reply_id = Some(id);
                                    self.codex_question = Some(question.clone());
                                    self.quick_view = Some(quick_access::Shortcut::Notifications);
                                    self.expanded = true;
                                }
                            }
                        }
                    }
                    if self.codex_reply_id == Some(id)
                        && !self.claude_reply_active
                        && self.quick_view == Some(quick_access::Shortcut::Notifications)
                    {
                        self.codex_reply_busy = false;
                        let open_on_missing = std::mem::take(&mut self.codex_open_on_missing);
                        match result {
                            Ok(question) if codex_reply_layout(&self.font, &question).is_some() => {
                                self.codex_question = Some(question)
                            }
                            Ok(_) => {
                                self.close_codex_reply();
                                if open_on_missing {
                                    self.quick_view = None;
                                    self.open_assistant(false);
                                } else {
                                    self.search_status =
                                        Some(("Открой полный вопрос в Codex".into(), now));
                                }
                            }
                            Err(error) => {
                                self.close_codex_reply();
                                if open_on_missing {
                                    self.quick_view = None;
                                    self.open_assistant(false);
                                } else {
                                    self.search_status = Some((error.into(), now));
                                }
                            }
                        }
                    }
                }
                notifications::Event::CodexAnswer { id, result } => {
                    if result.is_ok() && id != 0 {
                        let _ = self
                            .notification_commands
                            .send(notifications::Command::Remove(id));
                    }
                    if self.codex_reply_id == Some(id) && !self.claude_reply_active {
                        match result {
                            Ok(()) => {
                                let answered_at = windows_timestamp_now();
                                self.codex_answered_at = Some(answered_at);
                                let banner_is_answered =
                                    self.notification.as_ref().is_some_and(|(notice, _)| {
                                        (id != 0 && notice.id == id)
                                            || codex_banner_is_already_answered(
                                                notice,
                                                Some(answered_at),
                                            )
                                            || (id == 0
                                                && self.codex_question.as_ref().is_some_and(|q| {
                                                    notice_matches_codex_question(
                                                        notice,
                                                        &q.question,
                                                    )
                                                }))
                                    });
                                if banner_is_answered {
                                    self.clear_notification_banner();
                                }
                                // Keep the reply visible during the closing animation.
                                self.expanded = false;
                                self.codex_editing = false;
                                self.search_status = Some(("Ответ отправлен".into(), now));
                            }
                            Err(error) => {
                                self.codex_reply_busy = false;
                                self.search_status = Some((error.into(), now));
                            }
                        }
                    }
                }
                notifications::Event::ClearFinished(cleared) => {
                    self.notification_clear_pending = false;
                    if !cleared {
                        self.search_status = Some(("Не удалось очистить уведомления".into(), now));
                    }
                }
                notifications::Event::Error(message) => {
                    self.search_status = Some((message, now));
                }
                notifications::Event::Access(allowed) => {
                    self.notification_access = Some(allowed);
                    if !allowed {
                        self.notification_items.clear();
                        self.notification_loaded = false;
                    }
                }
            }
        }
        if self
            .claude_pending
            .as_ref()
            .is_some_and(|(_, started)| now.duration_since(*started) >= Duration::from_secs(50))
        {
            if let Some((request, _)) = self.claude_pending.take() {
                let _ = request.reply.send(None);
            }
        }
        if !self.expanded && self.opening.value == 0.0 && self.codex_reply_id.is_none() {
            if let Some((request, _)) = self.claude_pending.take() {
                self.present_claude_request(request);
            }
        }
        // Notifications visible on the current page of the open centre are already read.
        if self.expanded
            && self.quick_view == Some(quick_access::Shortcut::Notifications)
            && self.codex_reply_id.is_none()
            && self.notification.as_ref().is_some_and(|(notice, _)| {
                self.notification_items
                    .iter()
                    .skip(self.page * NOTIFICATION_PAGE_SIZE)
                    .take(NOTIFICATION_PAGE_SIZE)
                    .any(|item| item.id == notice.id)
            })
        {
            self.clear_notification_banner();
        }
        if retire_notification_on_open(
            self.notification_was_expanded,
            self.expanded,
            self.notification.is_some(),
            self.notification_slide.value,
        ) {
            self.notification_retiring = true;
            self.notification_retire_fade.value = 1.0;
            self.notification_retire_fade.velocity = 0.0;
            self.notification_slide.velocity = 0.0;
        }
        self.notification_was_expanded = self.expanded;
        if self.notification_retiring {
            self.notification_retire_fade
                .step(0.0, dt, 22.0, self.reduce);
            if self.notification_retire_fade.value == 0.0 {
                self.clear_notification_banner();
            }
        }
        if self.expanded && !self.notification_retiring {
            if let Some((_, started)) = &mut self.notification {
                *started = now;
            }
        }
        let notice_target = if !self.expanded
            && self
                .notification
                .as_ref()
                .is_some_and(|(_, start)| now.duration_since(*start) < Duration::from_secs(6))
        {
            1.0
        } else {
            0.0
        };
        self.notification_visibility
            .step(notice_target, dt, 11.5, self.reduce);
        let slide_target = if self.expanded {
            self.notification_slide.value
        } else if notice_target > 0.0 {
            0.0
        } else {
            -1.0
        };
        if self.notification.is_some() && !self.expanded && !self.notification_retiring {
            let slide_speed = if slide_target < 0.0 { 6.5 } else { 11.5 };
            self.notification_slide
                .step(slide_target, dt, slide_speed, self.reduce);
        }
        let notification_transition_moving = self.notification_transition.step(dt, self.reduce);
        if !self.expanded
            && notice_target == 0.0
            && self.notification_visibility.value == 0.0
            && self.notification_slide.value == -1.0
        {
            self.notification = None;
            self.notification_transition.previous = None;
        }
        let query = if self.lyrics_enabled && !self.shortcuts.hidden(quick_access::Shortcut::Lyrics) {
            self.track.as_ref().and_then(media_lyrics_query)
        } else {
            None
        };
        if query != self.lyrics_requested {
            self.lyrics_requested = query.clone();
            self.lyrics_data = None;
            self.lyrics_amll_requested = None;
            if let Some(query) = query {
                let _ = self.lyrics_tx.send(lyrics::Request { query, source: lyrics::Source::Lrclib });
            }
        }
        let amll_id = self.track.as_ref().and_then(|track| spotify_lyrics_id(track, &self.spotify_state));
        while let Ok(result) = self.lyrics_rx.try_recv() {
            if self.lyrics_requested.as_ref() != Some(&result.request.query) {
                continue;
            }
            match &result.request.source {
                lyrics::Source::Lrclib => self.lyrics_data = Some(result),
                lyrics::Source::Amll(id) if self.lyrics_amll_requested.as_ref() == Some(id)
                    && amll_id.is_none_or(|current| current == id) && !result.lines.is_empty() =>
                {
                    self.lyrics_data = Some(result);
                }
                _ => {}
            }
        }
        if let Some(data) = self.lyrics_data.as_ref().filter(|data| data.needs_fallback()) {
            if let Some(id) = amll_id.filter(|id| self.lyrics_amll_requested.as_deref() != Some(id)) {
                self.lyrics_amll_requested = Some(id.to_owned());
                let _ = self.lyrics_tx.send(lyrics::Request {
                    query: data.request.query.clone(),
                    source: lyrics::Source::Amll(id.to_owned()),
                });
            }
        }
        let playing = self.track.as_ref().is_some_and(|track| track.playing);
        let music_mode_available = self.music_mode.is_some() && playing
            && !self.shortcuts.hidden(quick_access::Shortcut::Music);
        let timer_header = (!self.expanded && !self.shortcuts.hidden(quick_access::Shortcut::Timer))
            .then(|| self.timers.compact_display(now)).flatten();
        let music_mode_target = music_mode_available && !self.expanded && timer_header.is_none();
        let current_lyric = if !self.expanded
            && self.lyrics_enabled
            && (self.notification.is_none() || music_mode_target)
            && !self.shortcuts.hidden(quick_access::Shortcut::Lyrics)
        {
            self.track
                .as_ref()
                .filter(|track| track.playing)
                .and_then(|track| {
                    self.lyrics_data.as_ref().and_then(|data| {
                        lyrics::current_line(
                            &data.lines,
                            ((track.position - track.start).max(0) as u64) / 10_000,
                        )
                    })
                })
                .map(str::to_owned)
        } else {
            None
        };
        if let Some(text) = &current_lyric {
            self.lyrics_transition.set(text, self.reduce);
        }
        let lyric_transition_moving = self.lyrics_transition.step(dt, self.reduce);
        let lyrics_target = if lyrics_layout_visible(
            self.expanded,
            self.lyrics_enabled,
            self.track.as_ref().is_some_and(|track| track.playing),
            current_lyric.is_some(),
        ) {
            1.0
        } else {
            0.0
        };
        let line_target = if current_lyric.is_some() { 1.0 } else { 0.0 };
        self.lyrics_visibility
            .step(lyrics_target, dt, 20.0, self.reduce);
        self.lyric_line_visibility
            .step(line_target, dt, 25.0, self.reduce);
        if self.drag.is_none() && self.status.applied_write >= self.write_id {
            self.preview = None;
        }
        let panel = self.panel();
        let watch_mixer = self.expanded && !self.settings && !self.windows_view && !self.devices_view
            && (self.quick_view == Some(quick_access::Shortcut::Mixer)
                || (self.quick_view.is_none() && panel.mixer_visible));
        if watch_mixer != self.watching_mixer
            && self.commands.send(system_status::Command::WatchMixer(watch_mixer)).is_ok()
        {
            self.watching_mixer = watch_mixer;
        }
        let pages = if self.quick_view == Some(quick_access::Shortcut::Notifications) {
            self.notification_items
                .len()
                .div_ceil(NOTIFICATION_PAGE_SIZE)
                .max(1)
        } else {
            panel.pages()
        };
        self.page = self.page.min(pages - 1);
        self.output_page = self
            .output_page
            .min(device_pages(self.status.outputs.as_ref().map_or(0, Vec::len)) - 1);
        self.input_page = self
            .input_page
            .min(device_pages(self.status.inputs.as_ref().map_or(0, Vec::len)) - 1);
        let target = if self.expanded { 1.0 } else { 0.0 };
        let hover_target = if self.hovered && !self.expanded {
            1.0
        } else {
            0.0
        };
        self.music_mode_visibility.step(u8::from(music_mode_target) as f32, dt, 21.0, self.reduce);
        let music_mix = self.music_mode_visibility.value.clamp(0.0, 1.0);
        let light_show_target = if !self.reduce && music_mode_target
            && self.music_mode == Some(MusicStyle::Spectrum) && !self.file_hover
            && self.notification.is_none() && self.compact_feedback.is_none()
        { 1.0 } else { 0.0 };
        self.light_show_visibility.step(light_show_target, dt, 15.0, self.reduce);
        let style_target = self.music_mode.map_or(0.0, MusicStyle::intensity);
        self.music_style_motion.step(style_target, dt, 18.0, self.reduce);
        let music_intensity = self.music_style_motion.value.clamp(0.0, 1.0);
        let music_height = MUSIC_MODE_EXTRA_HEIGHT + MUSIC_STYLE_EXTRA_HEIGHT * music_intensity;
        let music_width = MUSIC_MODE_WIDTH + MUSIC_STYLE_EXTRA_WIDTH * music_intensity;
        let assistant_enabled = [quick_access::Shortcut::Codex, quick_access::Shortcut::Claude]
            .map(|shortcut| !self.shortcuts.hidden(shortcut));
        let assistant_panel_statuses = std::array::from_fn::<_, 2, _>(|index| {
            assistant_enabled[index].then(|| self.assistant_state(index == 1)).flatten()
        });
        let assistant_panel_requests = std::array::from_fn::<_, 2, _>(|index| {
            assistant_enabled[index] && self.assistant_has_request(index == 1)
        });
        let assistant_replyable = [
            assistant_enabled[0] && self.codex_pending_question.is_some(),
            assistant_enabled[1] && self.claude_pending.is_some(),
        ];
        let assistant_hub_pending = assistant_panel_requests.into_iter().any(|pending| pending);
        let focus_visible = self.focus.visible(now) && self.notifications_enabled
            && !self.shortcuts.hidden(quick_access::Shortcut::Notifications);
        if self.quick_view != Some(quick_access::Shortcut::Notifications) || self.codex_reply_id.is_some() {
            self.focus_options_open = false;
        }
        let focus_target = f32::from(u8::from(!self.expanded && focus_visible));
        self.focus_motion.step(focus_target, dt, 20.0, self.reduce);

        let (shortcut_layout, extra_rows_height) = if self.expanded || self.opening.value > 0.0 {
            self.shortcut_layout()
        } else {
            (Vec::new(), 0.0)
        };
        let height_target = if self.expanded {
            if self.updates.open {
                self.updates.panel_height(&self.font)
            } else if self.devices_view {
                devices_height(
                    self.status.outputs.as_ref().map_or(0, Vec::len),
                    self.status.inputs.as_ref().map_or(0, Vec::len),
                    self.status.device_error.is_some(),
                )
            } else if self.windows_view {
                window_view_height(self.windows.len())
            } else if self.settings && self.music_styles_open {
                music_style_menu_height()
            } else if self.settings {
                settings_height(self.settings_placement_open, extra_rows_height)
            } else if self.quick_view == Some(quick_access::Shortcut::Notifications) {
                if self.codex_reply_id.is_some() {
                    self.codex_question
                        .as_ref()
                        .and_then(|q| codex_reply_layout(&self.font, q))
                        .map_or(PANEL_TOP + 92.0, |layout| layout.height)
                } else {
                    notification_panel_height(self.notification_items.len())
                }
            } else if self.quick_view == Some(quick_access::Shortcut::Clipboard) {
                shelf_height(self.clipboard_history.lock().map(|h| h.entries.len()).unwrap_or(0))
            } else if self.quick_view == Some(quick_access::Shortcut::Files) {
                shelf_height(if self.downloads_view {
                    self.recent_downloads.len()
                } else {
                    self.dropped_files.len()
                })
            } else if let Some(view) = self.quick_view {
                if view == quick_access::Shortcut::Discord {
                    if let Some(call) = self.discord_local_call() {
                        discord_height(call.members.as_ref().map_or(0, Vec::len))
                    } else {
                        discord_height(self.discord_snapshot.as_ref().map_or(1, |snapshot| snapshot.members.len().max(1)))
                    }
                } else {
                    let rows = if view == quick_access::Shortcut::Assistants {
                        self.shortcuts.assistants().count()
                    } else {
                        self.status.sessions.len()
                    };
                    quick_height(view, rows)
                }
            } else {
                let tools = secondary_shortcuts(self.shortcuts, self.notifications_enabled);
                more_tools_height(panel.height(), tools.len(), self.more_tools_open)
            }
        } else {
            46.0 + 48.0 * self.lyrics_visibility.value.clamp(0.0, 1.0)
                + music_height * music_mix
        };
        let speed = if self.expanded { 22.0 } else { 29.0 };
        self.opening.step(target, dt, speed, self.reduce);
        // Keep the current view until its closing transition has finished.
        if !self.expanded && self.opening.value == 0.0 {
            self.close_codex_reply();
            self.settings = false;
            self.windows_view = false;
            self.devices_view = false;
            self.quick_view = None;
        }
        self.height
            .step(height_target / HT as f32, dt, speed, self.reduce);
        self.highlight.step(hover_target, dt, 42.0, self.reduce);
        let (file_hover_target, file_target) = file_animation_targets(
            self.expanded, self.shortcuts.hidden(quick_access::Shortcut::Files),
            self.file_hover, !self.dropped_files.is_empty(),
            self.notification.is_some() && !music_mode_target);
        self.file_hover_visibility.step(file_hover_target, dt, 22.0, self.reduce);
        self.file_visibility.step(file_target, dt, 16.0, self.reduce);
        let icon_target = if self.file_icon.is_some() { 1.0 } else { 0.0 };
        self.file_icon_visibility.step(icon_target, dt, 18.0, self.reduce);
        let compact_target = if self.quick_view == Some(quick_access::Shortcut::Timer) {
            1.0
        } else if self.quick_view == Some(quick_access::Shortcut::Notifications)
            && self.codex_reply_id.is_some()
        {
            40.0 / 112.0
        } else {
            0.0
        };
        self.compact_width
            .step(compact_target, dt, speed, self.reduce);
        let media_target = if playing && !self.expanded && !self.shortcuts.hidden(quick_access::Shortcut::Music) { 1.0 } else { 0.0 };
        self.media_visibility
            .step(media_target, dt, 19.0, self.reduce);
        let backdrop_target = if playing
            && self.expanded
            && !self.settings
            && !self.windows_view
            && !self.devices_view
            && self.quick_view.is_none()
        {
            1.0
        } else {
            0.0
        };
        self.backdrop_visibility
            .step(backdrop_target, dt, 19.0, self.reduce);
        let transition = self
            .cover_transition
            .map(|start| {
                (now.duration_since(start).as_secs_f32() / COVER_TRANSITION.as_secs_f32())
                    .clamp(0.0, 1.0)
            })
            .unwrap_or(1.0);
        if transition >= 1.0 {
            self.cover_transition = None;
            self.previous_cover = None;
            self.previous_blurred_cover = None;
        }
        let transition = transition * transition * (3.0 - 2.0 * transition);
        let palette = self.previous_palette.blend(self.cover_palette, transition);
        let wave_color = palette.primary();
        self.moving = self.cover_transition.is_some()
            || self.media_visibility.value != media_target
            || self.music_mode_visibility.value != u8::from(music_mode_target) as f32
            || self.music_style_motion.value != style_target
            || self.light_show_visibility.value != light_show_target
            || self.backdrop_visibility.value != backdrop_target
            || self.focus_motion.value != focus_target
            || self.opening.value != target
            || self.height.value != height_target / HT as f32
            || self.compact_width.value != compact_target
            || self.highlight.value != hover_target
            || self.file_visibility.value != file_target
            || self.file_icon_visibility.value != icon_target
            || self.file_hover_visibility.value != file_hover_target
            || (self.file_hover && !self.reduce)
            || notification_transition_moving
            || self.notification_retiring
            || (self.notification.is_some()
                && !self.notification_retiring
                && self.notification_slide.value != slide_target)
            || self.notification_visibility.value != notice_target
            || self.lyrics_visibility.value != lyrics_target
            || self.lyric_line_visibility.value != line_target
            || lyric_transition_moving;
        if self.compact_feedback.is_none() && !self.expanded && self.opening.value == 0.0
            && self.notification.is_none() && !self.file_hover && !self.focus.active()
        {
            let next = self.pending_downloads.pop_front()
                .map(|path| (CompactFeedbackKind::Download(path), Duration::from_secs(4)))
                .or_else(|| {
                    if !show_download_banners {
                        return None;
                    }
                    self.active_downloads.first().cloned()
                        .map(|transfer| (CompactFeedbackKind::Downloading(transfer), Duration::from_secs(3)))
                });
            if let Some((kind, duration)) = next {
                check_window_order = true;
                let mut feedback = CompactFeedback::new(kind, now, duration);
                if let CompactFeedbackKind::Downloading(transfer) = &feedback.kind {
                    if let Some((_, started)) = self.download_presented.as_ref()
                        .filter(|(path, _)| path == &transfer.path)
                    {
                        feedback.started = *started;
                        feedback.dock.value = feedback.download_dock_target(now);
                    } else {
                        self.download_presented = Some((transfer.path.clone(), now));
                    }
                }
                self.compact_feedback = Some(feedback);
            }
        }
        self.moving |= self.compact_feedback.as_mut().is_some_and(|feedback| feedback.step(now, dt, self.reduce));
        let progress = self.opening.value.clamp(0.0, 1.0);
        let hover = self.highlight.value.clamp(0.0, 1.0);
        let master_level = self.level(&Drag::Master, self.status.volume.map(|v| v.0));
        let brightness_level = self.level(&Drag::Brightness, self.status.brightness);
        let preview = self.preview.as_ref();
        let update_gate = (1.0 - progress).powi(2) * (1.0 - self.file_hover_visibility.value.clamp(0.0, 1.0));
        let can_announce_update = !self.expanded && progress < 0.02 && self.notification.is_none()
            && self.compact_feedback.is_none() && !self.file_hover && !self.focus.active();
        let update_compact = self.updates.compact(now, update_gate, can_announce_update, self.reduce);
        self.moving |= update_compact.moving | self.updates.step(now, dt, self.reduce);
        let compact_visible = !self.expanded && self.file_hover_visibility.value < 0.999;
        let gradient_active = (music_mode_target && compact_visible)
            || (music_mode_available && backdrop_target > 0.0);
        let meter_active = playing && !self.reduce && (compact_visible || gradient_active);
        if let Some(meter) = &self.meter {
            meter.set_enabled(meter_active);
        }
        let spectrum = if meter_active {
            self.meter.as_ref().map_or([0.0; 9], |meter| meter.levels())
        } else {
            [0.0; 9]
        };
        let pulse = if gradient_active && !self.reduce {
            let (pulse, onset) = self.bass_pulse.step(spectrum, dt);
            self.gradient_motion.step(dt, onset, music_intensity, spectrum);
            if let Some(strength) = onset.filter(|_| light_show_target > 0.0) {
                self.gradient_motion.start_beat_beam(strength);
            }
            pulse
        } else {
            self.bass_pulse = audio_meter::BassPulse::default();
            self.gradient_motion.settle(dt);
            0.0
        };
        let visual_bands = if meter_active {
            self.meter.as_ref().map_or([0.0; audio_meter::VISUAL_BANDS], audio_meter::Meter::visual_levels)
        } else {
            [0.0; audio_meter::VISUAL_BANDS]
        };
        for (current, target) in self.visual_levels.iter_mut().zip(visual_bands) {
            let speed = if target > *current { 30.0 } else { 9.0 };
            *current += (target - *current) * (1.0 - (-speed * dt).exp());
        }
        self.buttons.begin_frame(dt, self.reduce);
        self.hover_regions.begin_frame(self.cursor);
        let gpu = self.gpu.as_mut().expect("GPU renderer");
        let canvas = gpu.canvas();
        canvas.clear(Color::TRANSPARENT);
        canvas.save();
        let scale = self.display.scale;
        canvas.scale((scale, scale));
        let (notice_width, notice_opacity) =
            notification_visuals(self.notification_slide.value, self.notification.is_some());
        let ordinary_width = 240.0 + 100.0 * self.lyrics_visibility.value.max(notice_width).clamp(0.0, 1.0);
        let compact_width = ordinary_width + (music_width - ordinary_width) * music_mix;
        let compact_base_width = 240.0
            + (160.0 - 112.0 * self.compact_width.value.clamp(0.0, 1.0)) * progress
            + (compact_width - 240.0 + 8.0 * hover) * (1.0 - progress);
        let drag_hint = self.file_hover_visibility.value.clamp(0.0, 1.0);
        let hover_expand = drag_hint * (1.0 - progress);
        let music_strength = music_mix * (1.0 - progress) * (1.0 - hover_expand);
        let detail = music_intensity * music_strength;
        let music_center_offset = 6.0 * detail;
        let normal_height = (self.height.value * HT as f32).clamp(46.0, HT as f32);
        let feedback_phase = self.compact_feedback.as_ref()
            .map_or(0.0, |feedback| feedback.phase_visible(now, self.reduce));
        let suppressed_download = self.focus.active() && self.compact_feedback.as_ref()
            .is_some_and(|feedback| !matches!(feedback.kind, CompactFeedbackKind::Volume(_)));
        let feedback_gate = if suppressed_download { 0.0 } else {
            (1.0 - progress).powi(2) * (1.0 - hover_expand)
        };
        let dock = self.compact_feedback.as_ref().map_or(0.0, CompactFeedback::download_dock);
        let feedback_visibility = feedback_ease(feedback_phase) * feedback_gate;
        let feedback_extent = feedback_visibility * (1.0 - dock);
        let footer_fold = dock + (music_download_lift(dock) - dock) * music_strength;
        let feedback_height = feedback_visibility * (1.0 - footer_fold);
        let feedback_alpha = feedback_ease((feedback_phase - 0.18) / 0.82) * feedback_gate * (1.0 - footer_fold);
        let side_reveal = dock + (smooth_unit(dock / 0.50) - dock) * music_strength;
        let download_side = DOWNLOAD_SIDE_WIDTH * side_reveal * feedback_visibility;
        let feedback_width = self.compact_feedback.as_ref().map_or(compact_base_width, CompactFeedback::width);
        let (base_width, height) = file_hover_geometry(
            compact_base_width + (feedback_width - compact_base_width).max(0.0) * feedback_extent,
            (normal_height + FEEDBACK_ROW * feedback_height).min(HT as f32),
            hover_expand,
        );
        let file_visibility = self.file_visibility.value.clamp(0.0, 1.0)
            * (1.0 - progress) * (1.0 - hover_expand);
        let file_reveal = file_island_reveal(
            file_visibility,
            self.lyrics_visibility.value * (1.0 - progress) * (1.0 - music_strength),
        );
        let media_visibility = self.media_visibility.value.clamp(0.0, 1.0) * (1.0 - progress) * (1.0 - hover_expand);
        let focus_opacity = self.focus_motion.value.clamp(0.0, 1.0) * (1.0 - progress) * (1.0 - hover_expand);
        let focus_edge = music_strength.max(notice_opacity);
        let focus_side = FOCUS_SIDE_WIDTH * focus_opacity * focus_edge;
        let right_file = if self.file_side > 0 { file_visibility } else { 0.0 };
        let has_timer = timer_header.is_some();
        let title = timer_header.as_deref().unwrap_or(&self.clock.text);
        let tw = if has_timer { self.font.measure_str(title, None).0 } else { self.clock.width };
        let focus_inline_media = focus_opacity * media_visibility * (1.0 - focus_edge);
        let inline_clearance = 16.0 * (1.0 - self.lyrics_visibility.value.clamp(0.0, 1.0))
            * (right_file + f32::from(u8::from(title.ends_with('%')))) * focus_inline_media;
        let base_width = base_width + inline_clearance;
        let update_side = update_compact.side_width();
        let discord_target = if self.discord_call.is_some() && !self.shortcuts.hidden(quick_access::Shortcut::Discord)
            && !self.file_hover && notice_opacity < 0.1 { 1.0 } else { 0.0 };
        self.discord_badge.step(discord_target, dt, 22.0, self.reduce);
        self.moving |= self.discord_badge.value != discord_target;
        let discord_reveal = self.discord_badge.value.clamp(0.0, 1.0) * (1.0 - progress);
        let discord_width = DISCORD_SIDE_WIDTH * discord_reveal;
        let left_file = self.file_side < 0 && file_reveal >= 0.001;
        let inline_discord = !left_file;
        let compact_lyrics = self.lyrics_visibility.value.clamp(0.0, 1.0) * (1.0 - progress);
        let discord_side = if inline_discord && music_strength < 1.0 && discord_width > 8.0 {
            let (_, content_left, _, _) = island_geometry(
                base_width, file_reveal, self.file_side, download_side + focus_side, update_side,
            );
            let clock_left = (W as f32 - tw) / 2.0;
            let anchor = if media_visibility > 0.001 && (self.cover.is_some() || self.previous_cover.is_some()) {
                let media = compact_media_layout(compact_lyrics, compact_base_width, tw);
                let cover_size = 34.0 + media.cover_extra + 5.0 * pulse;
                (media.cover_center_x - cover_size / 2.0).min(clock_left - COMPACT_MEDIA_GAP - cover_size)
            } else {
                clock_left
            };
            let ordinary = discord_extra_width(discord_width, content_left, anchor);
            ordinary + (discord_width - ordinary) * music_strength
        } else {
            discord_width
        };
        let left_side = update_side + discord_side;
        let (base_width, content_left, file_width, content_width) = island_geometry(
            base_width, file_reveal, self.file_side, download_side + focus_side, left_side,
        );
        let left = content_left - left_side;
        let width = content_width + left_side;
        let footer_height = update_compact.footer_height();
        let update_footer = Rect::from_xywh(content_left + 12.0, height + 4.0, content_width - 24.0, update_compact.card_height());
        let height = (height + footer_height).min(HT as f32);
        let mut file_chip = compact_file_chip(content_left, file_width, self.file_side, music_strength);
        file_chip.offset((0.0, music_center_offset));
        self.file_chip_hit = (!self.expanded && !self.file_hover && file_target > 0.0
            && file_visibility > 0.8).then_some(file_chip);
        let main_left = content_left + if self.file_side < 0 { file_width - base_width } else { 0.0 };
        let music_shift = (main_left + base_width / 2.0 - W as f32 / 2.0) * music_strength;
        let rect = Rect::from_xywh(left, 0.0, width, height);
        let radius = (23.0 + 7.0 * progress + 4.0 * music_mix * (1.0 - progress)
            + 2.0 * detail + 6.0 * compact_lyrics)
            .min(width / 2.0).min(height / 2.0);
        if self.light_show.is_some() || self.light_show_visibility.value > 0.015 {
            let beam_opacity = self.light_show_visibility.value.clamp(0.0, 1.0)
                * (1.0 - progress) * (1.0 - hover_expand) * music_mix
                * self.gradient_motion.spotlight_visibility(pulse);
            music_light_show::LightShow::render(
                &mut self.light_show, windows::Win32::Foundation::HWND(self.hwnd),
                self.display, rect, radius, palette, &self.gradient_motion, pulse, beam_opacity, now,
            );
        }
        if let Some(window) = self.mirror_observer.as_ref().and_then(airplay_window::Observer::take_window) {
            self.mirror_reveal = Some(airplay_window::Reveal::new(window, now));
        }
        let (mirror_moving, mirror_neck) = self.mirror_reveal.as_mut()
            .and_then(|reveal| reveal.frame(now, windows::Win32::Foundation::HWND(self.hwnd), self.display, rect, self.reduce))
            .unwrap_or((false, None));
        self.moving |= mirror_moving;
        if !mirror_moving {
            self.mirror_reveal = None;
        }
        let contour = IslandShape::scaled(left, width, height, radius, scale);
        HIT_SHAPE.with(|shape| shape.set(contour));
        let mask_lyrics = compact_lyrics > 0.001 && mirror_neck.is_none();
        let dimensions = contour.window_region(mask_lyrics);
        if self.window_region != Some(dimensions) || mirror_neck.is_some() {
            let region = make_island_region(dimensions);
            if !region.is_null() {
                let extended = mirror_neck.is_some_and(|neck| {
                    neck.extend_region(windows::Win32::Graphics::Gdi::HRGN(region), scale)
                });
                if unsafe { SetWindowRgn(self.hwnd, region, 1) } != 0 {
                    self.window_region = (!extended).then_some(dimensions);
                } else {
                    unsafe {
                        DeleteObject(region);
                    }
                }
            }
        }
        let shape = RRect::new_rect_xy(rect, radius, radius);
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(Color::BLACK);
        if mask_lyrics {
            let mut background = rect;
            background.outset((1.0, 1.0));
            canvas.draw_rect(background, &paint);
        } else {
            canvas.draw_rrect(shape, &paint);
        }
        paint.set_style(skia_safe::PaintStyle::Stroke);
        paint.set_stroke_width(1.0);
        let v = (20.0 + 24.0 * hover + 70.0 * self.file_hover_visibility.value.clamp(0.0, 1.0)) as u8;
        paint.set_color(Color::from_argb(255, v, v, v));
        if mask_lyrics {
            let mut border = rect;
            border.inset((0.55, 0.55));
            let corner = (radius - 0.55).max(0.0);
            canvas.draw_round_rect(border, corner, corner, &paint);
        } else {
            canvas.draw_rrect(shape, &paint);
        }
        if let Some(neck) = mirror_neck {
            neck.draw(canvas);
        }
        paint.set_style(skia_safe::PaintStyle::Fill);
        paint.set_color(Color::WHITE);
        let visual = media_visibility > 0.001 && !self.reduce;
        let mut compact_layout = compact_media_layout(compact_lyrics, compact_base_width, tw);
        fit_compact_media(
            &mut compact_layout, tw, main_left + base_width - 8.0 * right_file, focus_inline_media,
        );
        let music_labels = self.track.as_ref().filter(|_| music_strength > 0.001).and_then(|track| {
            if self.music_labels.as_ref().is_none_or(|labels| !labels.matches(track)) {
                self.music_labels = Some(MusicLabels::new(&self.font, track));
            }
            self.music_labels.as_ref()
        });
        let music_text_width = music_labels.map_or(MUSIC_TEXT_MAX_WIDTH, |labels| labels.width);
        let mut compact_layout = music_mode_layout(compact_layout, music_strength, music_intensity, music_text_width);
        compact_layout.cover_center_x += music_shift;
        compact_layout.bar_start += music_shift;
        let update_badge = update_slot_badge(content_left - discord_side, update_side, compact_layout.center_y);
        if music_strength > 0.001 {
            let start = compact_layout.bar_start;
            let right = main_left + base_width - COMPACT_MEDIA_GAP -
                (FOCUS_HIT_WIDTH + FOCUS_GAP) * focus_inline_media;
            fit_spectrum(&mut compact_layout, start, right);
        }
        if right_file > 0.0 {
            let start = compact_layout.bar_start;
            let end = start + 8.0 * compact_layout.bar_gap + compact_layout.bar_width;
            let file_end = file_chip.left - COMPACT_MEDIA_GAP;
            let limit = end + (file_end - end).min(0.0) * right_file;
            fit_spectrum(&mut compact_layout, start, limit);
        }
        let focus_bounds = compact_focus_bounds(left + width, focus_edge, tw, &compact_layout, media_visibility);
        let feedback_bounds = compact_feedback_bounds(
            base_width,
            normal_height,
            feedback_phase,
            self.compact_feedback.as_ref().is_some_and(|feedback| now >= feedback.expires - FEEDBACK_OUT),
        );
        let download_badge = download_badge_bounds(
            feedback_bounds, left + width - focus_side, dock, music_strength, compact_layout.center_y,
        );
        self.download_banner_hit = self.compact_feedback.as_ref().and_then(|feedback| {
            if self.expanded || self.file_hover {
                return None;
            }
            match feedback.kind {
                CompactFeedbackKind::Downloading(_) if dock >= 0.9 && feedback_visibility > 0.65 => {
                    let hit = button_rect(download_badge.center_x() - BUTTON_SIZE / 2.0,
                        download_badge.center_y() - BUTTON_SIZE / 2.0);
                    Some(hit)
                }
                CompactFeedbackKind::Downloading(_) | CompactFeedbackKind::Download(_)
                    if feedback_alpha > 0.42 && dock < 0.28 =>
                {
                    let visible = Rect::from_ltrb(
                        feedback_bounds.left, feedback_bounds.top.max(normal_height),
                        feedback_bounds.right, feedback_bounds.bottom.min(height),
                    );
                    (visible.height() > 8.0).then_some(visible)
                }
                _ => None,
            }
        });
        let download_hover = self.compact_feedback.as_mut().map_or(0.0, |feedback| {
            let hovered = self.download_banner_hit.is_some_and(|hit| self.hover_regions.hit(hit));
            let target = f32::from(u8::from(hovered));
            feedback.hover.step(target, dt, 24.0, self.reduce);
            self.moving |= feedback.hover.value != target;
            feedback.hover.value.clamp(0.0, 1.0)
        });
        // Grow the artwork out of the compact cover and into the panel background.
        let expanded_backdrop = self.backdrop_visibility.value.clamp(0.0, 1.0);
        let gradient_backdrop = if self.music_mode.is_some() && !self.shortcuts.hidden(quick_access::Shortcut::Music) {
            expanded_backdrop
        } else {
            0.0
        };
        let backdrop_alpha = (expanded_backdrop - gradient_backdrop) * 0.28;
        if backdrop_alpha > 0.001
            && (self.blurred_cover.is_some() || self.previous_blurred_cover.is_some())
        {
            let artwork_size = 34.0 + compact_layout.cover_extra;
            let start = Rect::from_xywh(
                compact_layout.cover_center_x - artwork_size / 2.0,
                compact_layout.center_y - artwork_size / 2.0,
                artwork_size,
                artwork_size,
            );
            let morph = progress * progress * (3.0 - 2.0 * progress);
            let lerp = |a: f32, b: f32| a + (b - a) * morph;
            let dest = Rect::from_ltrb(
                lerp(start.left, rect.left),
                lerp(start.top, rect.top),
                lerp(start.right, rect.right),
                lerp(start.bottom, rect.bottom),
            );
            canvas.save();
            canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            let artwork_radius = lerp(artwork_size * 0.29, radius);
            canvas.clip_rrect(
                RRect::new_rect_xy(dest, artwork_radius, artwork_radius),
                skia_safe::ClipOp::Intersect,
                true,
            );
            if let Some(previous) = &self.previous_blurred_cover {
                paint_cover_background(canvas, previous, dest, backdrop_alpha * (1.0 - transition));
            }
            if let Some(current) = &self.blurred_cover {
                paint_cover_background(canvas, current, dest, backdrop_alpha * transition);
            }
            canvas.restore();
        }
        let gradient_opacity = 1.0 - (1.0 - music_strength) * (1.0 - gradient_backdrop);
        if gradient_opacity > 0.001 {
            canvas.save();
            if !mask_lyrics {
                canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            }
            let still = GradientMotion::default();
            let motion = if self.reduce { &still } else { &self.gradient_motion };
            palette.draw(canvas, rect, motion, pulse, gradient_opacity, music_intensity);
            if let Some(style) = self.music_mode {
                palette.draw_effect(canvas, rect, radius, motion, pulse, gradient_opacity, style);

            }
            let mut border = Paint::default();
            border.set_anti_alias(true);
            border.set_stroke(true);
            border.set_stroke_width(1.0 + pulse);
            border.set_color(Color::from_argb(
                (gradient_opacity * (30.0 + 22.0 * music_intensity + (100.0 + 45.0 * music_intensity) * pulse)) as u8,
                wave_color[0] as u8, wave_color[1] as u8, wave_color[2] as u8,
            ));
            canvas.draw_rrect(shape, &border);
            canvas.restore();
        }
        // The file occupies only the newly revealed side of the capsule.
        let file_alpha = (file_visibility * 255.0) as u8;
        if file_alpha > 0 {
            let chip = file_chip;
            canvas.save();
            canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            rounded(canvas, chip, 10.0, Color::from_argb(file_alpha / 5, 190, 190, 195));
            let icon_fade = self.file_icon_visibility.value.clamp(0.0, 1.0);
            if icon_fade < 1.0 {
                draw_button_icon(canvas, chip, Icon::File, (file_alpha as f32 * (1.0 - icon_fade)) as u8, 0.9);
            }
            if let Some(icon) = &self.file_icon {
                let fit = (24.0 / icon.width() as f32).min(24.0 / icon.height() as f32);
                let w = icon.width() as f32 * fit;
                let h = icon.height() as f32 * fit;
                let dest = Rect::from_xywh(chip.center_x() - w / 2.0, chip.center_y() - h / 2.0, w, h);
                let mut icon_paint = Paint::default();
                icon_paint.set_anti_alias(true);
                icon_paint.set_alpha((file_alpha as f32 * icon_fade) as u8);
                canvas.save();
                canvas.clip_rrect(RRect::new_rect_xy(dest, 3.0, 3.0), skia_safe::ClipOp::Intersect, true);
                canvas.draw_image_rect_with_sampling_options(icon, None, dest, image_sampling(), &icon_paint);
                canvas.restore();
            }
            canvas.restore();
        }
        let notice_alpha = notice_opacity * (1.0 - hover_expand)
            * if self.notification_retiring {
                self.notification_retire_fade.value.clamp(0.0, 1.0)
            } else {
                1.0 - progress
            };
        let header_height = 46.0 + music_height * music_strength;
        let file_inset = 8.0 * file_visibility * music_strength;
        let header_left = main_left + if self.file_side < 0 { file_inset } else { 0.0 };
        let notice_header = Rect::from_xywh(header_left, 0.0, base_width - file_inset, header_height);
        let notice_travel = base_width.max(340.0);
        let slide_x = self.notification_slide.value.clamp(-1.0, 1.0) * notice_travel;
        let music_notice_alpha = notice_alpha * music_strength;
        let notice_panel = Rect::from_xywh(header_left + slide_x, 0.0, notice_travel + file_inset, header_height);
        let mask_media = music_notice_alpha > 0.001;
        if mask_media {
            // Compose only the media row separately so the slide can hide it without hiding the palette.
            canvas.save_layer_alpha_f(Rect::from_xywh(left, 0.0, width, header_height), 1.0);
        }
        // Cover, clock and visualizer occupy independent regions.
        let title_x = (W as f32 - tw) / 2.0;
        let mut discord_cover_left = None;
        if self.expanded && self.search_status.is_some() {
            let mut status_font = self.font.clone();
            status_font.set_size(12.0);
            let status_width = if !self.settings
                && !self.windows_view
                && !self.devices_view
                && self.quick_view.is_none()
            {
                header_message_width(&shortcut_layout)
            } else {
                200.0
            };
            let text = fit_label(
                &status_font,
                &self.search_status.as_ref().unwrap().0,
                status_width,
            );
            let status_width = text_fallback::width(&status_font, &text);
            text_fallback::draw(
                canvas, &status_font, &text, ((W as f32 - status_width) / 2.0, 28.0), &paint,
            );
        } else {
            if has_timer && self.timers.finished {
                paint.set_color(Color::from_rgb(255, 185, 120));
            }
            paint.set_alpha(((1.0 - hover_expand) * (1.0 - music_strength) * 255.0) as u8);
            canvas.draw_str(title, (title_x, 29.0), &self.font, &paint);
            paint.set_alpha(255);
            if has_timer {
                draw_button_icon(
                    canvas,
                    Rect::from_xywh(title_x - 20.0, 15.0, 16.0, 16.0),
                    Icon::Timer,
                    (220.0 * (1.0 - hover_expand) * (1.0 - music_strength)) as u8,
                    0.7,
                );
            }
        }
        if let Some(labels) = music_labels {
            draw_label(canvas, &labels.title_font, &labels.song, MUSIC_TEXT_LEFT + music_shift, 27.0,
                Color::from_argb((music_strength * 245.0) as u8, 246, 246, 246));
            draw_label(canvas, &labels.artist_font, &labels.performer, MUSIC_TEXT_LEFT + music_shift, 45.0,
                Color::from_argb((music_strength * 200.0) as u8, 212, 212, 212));
        }
        if media_visibility > 0.001
            && (self.cover.is_some() || self.previous_cover.is_some() || music_strength > 0.001)
        {
            let cover_reveal = (media_visibility / 0.82).clamp(0.0, 1.0);
            let cover_reveal = cover_reveal * cover_reveal * (3.0 - 2.0 * cover_reveal);
            let size = 26.0 + (8.0 + compact_layout.cover_extra) * cover_reveal + (5.0 + 3.0 * detail) * pulse;
            let cover_center = compact_layout.cover_center_x + 6.0 * (1.0 - cover_reveal);
            let mut cover_rect = Rect::from_xywh(
                cover_center - size / 2.0, compact_layout.center_y - size / 2.0, size, size,
            );
            if left_side > 0.001 && cover_rect.left < main_left + COMPACT_MEDIA_GAP {
                let left_limit = main_left + COMPACT_MEDIA_GAP;
                let music_title_x = MUSIC_TEXT_LEFT + music_shift;
                let right_limit = title_x + (music_title_x - title_x) * music_strength - COMPACT_MEDIA_GAP;
                let fitted = size.min((right_limit - left_limit).max(0.0));
                cover_rect = Rect::from_xywh(left_limit, compact_layout.center_y - fitted / 2.0, fitted, fitted);
            }
            discord_cover_left = Some(cover_rect.left);
            canvas.save();
            canvas.clip_rrect(
                RRect::new_rect_xy(cover_rect, cover_rect.width() * 0.29, cover_rect.height() * 0.29),
                skia_safe::ClipOp::Intersect,
                true,
            );
            if let Some(previous) = &self.previous_cover {
                paint_cover(
                    canvas,
                    previous,
                    cover_rect,
                    cover_reveal * (1.0 - transition),
                );
            }
            if let Some(current) = &self.cover {
                paint_cover(canvas, current, cover_rect, cover_reveal * transition);
            } else if self.previous_cover.is_none() {
                let alpha = (music_strength * 255.0) as u8;
                rounded(canvas, cover_rect, cover_rect.width() * 0.29, Color::from_argb(alpha, 27, 27, 27));
                draw_button_icon(canvas, cover_rect, Icon::MusicNote, alpha, 1.25);
            }
            canvas.restore();
        }

        if visual || music_strength > 0.001 {
            let x0 = compact_layout.bar_start;
            let span = 8.0 * compact_layout.bar_gap + compact_layout.bar_width;
            let count = spectrum_bar_count(span);
            let pitch = span / (count as f32 - 1.0 + 0.55);
            let width = pitch * 0.55;
            let mut bar = Paint::default();
            bar.set_anti_alias(true);
            let spectrum_tint = palette.spectrum_tint();
            // Narrow layouts combine neighboring bands while preserving their peaks.
            for index in 0..count {
                let position = index as f32 / (count - 1) as f32;
                let offset = position * 0.20;
                let reveal = ((media_visibility - offset) / (1.0 - offset)).clamp(0.0, 1.0);
                let reveal = reveal * reveal * (3.0 - 2.0 * reveal);
                let level = if self.reduce {
                    [0.22, 0.34, 0.48, 0.39, 0.58, 0.47, 0.29, 0.36, 0.20][(position * 8.0).round() as usize]
                        * music_strength
                } else {
                    let first = index * audio_meter::VISUAL_BANDS / count;
                    let end = (index + 1) * audio_meter::VISUAL_BANDS / count;
                    let level = self.visual_levels[first..end].iter().copied().fold(0.0, f32::max).clamp(0.0, 1.0);
                    let emphasis = level.powf(0.83 - 0.10 * detail) * (0.95 + 0.06 * detail)
                        + pulse * (0.24 + 0.12 * detail - 0.176 * position);
                    (level + (emphasis - level) * music_strength).clamp(0.0, 1.0)
                };
                let height = (2.5 + compact_layout.bar_amplitude * level) * reveal;
                let intensity = 0.72 + 0.28 * level;
                let [r, g, b] = std::array::from_fn::<_, 3, _>(|channel| {
                    let ordinary = wave_color[channel] * intensity;
                    let highlight = spectrum_tint[channel] * (0.96 + 0.04 * level);
                    (ordinary + (highlight - ordinary) * music_strength) as u8
                });
                let bounds = Rect::from_xywh(
                    x0 + index as f32 * pitch - SPECTRUM_REVEAL_SHIFT * (1.0 - reveal),
                    compact_layout.center_y - height / 2.0,
                    width,
                    height,
                );
                bar.set_color(Color::from_argb(((235.0 + 19.0 * music_strength) * reveal) as u8, r, g, b));
                canvas.draw_round_rect(bounds, width / 2.0, width / 2.0, &bar);
            }
        }
        if mask_media {
            mask_music_notice(canvas, notice_header, notice_panel, music_notice_alpha);
            canvas.restore();
        }
        if !self.expanded
            && (self.status.microphone_active == Some(true)
                || self.status.camera_active == Some(true))
        {
            let mut p = Paint::default();
            p.set_anti_alias(true);
            let microphone = self.status.microphone_active == Some(true);
            let camera = self.status.camera_active == Some(true);
            if microphone {
                p.set_color(Color::from_rgb(255, 172, 84));
                canvas.draw_circle(
                    (W as f32 / 2.0 - if camera { 4.0 } else { 0.0 }, 38.0 + 16.0 * music_strength),
                    2.0,
                    &p,
                );
            }
            if camera {
                p.set_color(Color::from_rgb(117, 225, 157));
                canvas.draw_circle(
                    (W as f32 / 2.0 + if microphone { 4.0 } else { 0.0 }, 38.0 + 16.0 * music_strength),
                    2.0,
                    &p,
                );
            }
        }
        // The whole capsule becomes a large, animated drop target.
        let hint_opacity = drag_hint * (1.0 - progress);
        if hint_opacity > 0.001 {
            let center_x = W as f32 / 2.0;
            let center_y = height / 2.0;
            let elapsed = self.file_hover_started.map_or(0.0, |started| now.duration_since(started).as_secs_f32());
            let phase = drag_hint_phase(elapsed, self.reduce);
            let angle = phase * std::f32::consts::TAU;
            let float_y = if self.reduce { 0.0 } else { angle.sin() * 2.5 };
            let pulse = if self.reduce { 0.0 } else { 0.5 - 0.5 * angle.cos() };
            canvas.save();
            canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            let mut glow = Paint::default();
            glow.set_anti_alias(true);
            glow.set_color(Color::from_argb((hint_opacity * (20.0 + 14.0 * pulse)) as u8, 190, 195, 205));
            canvas.draw_circle((center_x, center_y), 30.0 + 3.0 * pulse, &glow);
            let mut ring = Paint::default();
            ring.set_anti_alias(true);
            ring.set_style(skia_safe::PaintStyle::Stroke);
            ring.set_stroke_width(1.7);
            ring.set_stroke_cap(skia_safe::paint::Cap::Round);
            ring.set_color(Color::from_argb((hint_opacity * (115.0 + 70.0 * pulse)) as u8, 220, 225, 235));
            let radius = 27.0 + 2.0 * pulse;
            let orbit = Rect::from_xywh(center_x - radius, center_y - radius, radius * 2.0, radius * 2.0);
            canvas.draw_arc(orbit, -70.0 + phase * 360.0, 210.0, false, &ring);
            draw_button_icon(canvas, Rect::from_xywh(center_x - 16.0, center_y - 16.0 + float_y, 32.0, 32.0),
                Icon::File, (hint_opacity * 240.0) as u8, 1.65);
            if !self.reduce {
                let mut dot = Paint::default();
                dot.set_anti_alias(true);
                dot.set_color(Color::from_argb((hint_opacity * 225.0) as u8, 235, 238, 245));
                canvas.draw_circle((center_x + radius * angle.cos(), center_y + radius * angle.sin()), 2.1, &dot);
            }
            canvas.restore();
        }
        let lyric_opacity = self.lyrics_visibility.value.clamp(0.0, 1.0)
            * self.lyric_line_visibility.value.clamp(0.0, 1.0)
            * (1.0 - progress) * (1.0 - hover_expand);
        if lyric_opacity > 0.001 && !self.lyrics_transition.current.is_empty() {
            let mut lyric_font = self.font.clone();
            lyric_font.set_size(13.0);
            let transition = self.lyrics_transition.eased();
            canvas.save();
            if !mask_lyrics {
                canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            }
            canvas.clip_rect(
                Rect::from_xywh(left, 45.0 + music_height * music_strength, width,
                    (normal_height - 45.0 - music_height * music_strength).clamp(0.0, 45.0)),
                skia_safe::ClipOp::Intersect,
                true,
            );
            canvas.translate((music_shift, music_height * music_strength));
            if !self.lyrics_transition.previous.is_empty() {
                canvas.save();
                canvas.translate((0.0, -6.0 * transition));
                draw_lyric(
                    canvas,
                    &lyric_font,
                    &self.lyrics_transition.previous,
                    340.0,
                    (235.0 * lyric_opacity * (1.0 - transition)) as u8,
                );
                canvas.restore();
            }
            canvas.save();
            canvas.translate((
                0.0,
                if self.lyrics_transition.previous.is_empty() {
                    0.0
                } else {
                    6.0 * (1.0 - transition)
                },
            ));
            draw_lyric(
                canvas,
                &lyric_font,
                &self.lyrics_transition.current,
                340.0,
                (235.0 * lyric_opacity * transition) as u8,
            );
            canvas.restore();
            canvas.restore();
        }
        if notice_alpha > 0.001 {
            if let Some((notice, _)) = &self.notification {
                canvas.save();
                canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
                canvas.clip_rect(notice_header, skia_safe::ClipOp::Intersect, true);
                let colors = FeedbackColors { music: music_strength, accent: wave_color };
                let mut background = Paint::default();
                background.set_anti_alias(true);
                background.set_color(Color::from_argb(
                    (255.0 * notice_alpha * (1.0 - music_strength)) as u8, 0, 0, 0,
                ));
                canvas.draw_rect(notice_panel, &background);
                let notice_layout = compact_notice_layout(notice_header, slide_x, music_strength);
                if mask_media {
                    rounded(canvas, notice_layout.veil, 19.0,
                        colors.tint((25.0 * music_notice_alpha) as u8, [210; 3]));
                    rounded(canvas, notice_layout.tile, 9.0,
                        colors.tint((37.0 * music_notice_alpha) as u8, [210; 3]));
                }
                let transition = self.notification_transition.eased();
                draw_button_icon(
                    canvas,
                    notice_layout.icon,
                    if notifications::is_codex_app(&notice.app_id) {
                        Icon::Codex
                    } else if notifications::is_claude_app(&notice.app_id) {
                        Icon::Claude
                    } else {
                        Icon::Notifications
                    },
                    (notice_alpha * 205.0) as u8,
                    1.0,
                );
                if let Some(previous) = &self.notification_transition.previous {
                    draw_notification_text(
                        canvas,
                        &self.font,
                        previous,
                        notice_layout,
                        notice_alpha * (1.0 - transition),
                        -42.0 * transition,
                    );
                }
                let enter = if self.notification_transition.previous.is_some() {
                    42.0 * (1.0 - transition)
                } else {
                    0.0
                };
                draw_notification_text(
                    canvas,
                    &self.font,
                    notice,
                    notice_layout,
                    notice_alpha * transition,
                    enter,
                );
                canvas.restore();
            }
        }
        self.discord_button_hit = None;
        if discord_width > 8.0 {
            let slot_left = left + update_side;
            let ordinary_x = if inline_discord {
                discord_inline_left(
                    slot_left,
                    discord_cover_left.unwrap_or(title_x),
                    discord_width,
                    if discord_cover_left.is_some() { compact_lyrics } else { 0.0 },
                )
            } else {
                slot_left
            };
            let x = discord_cover_left.filter(|_| music_strength > 0.001).map_or(ordinary_x, |cover_left| {
                let music_x = music_discord_left(slot_left, cover_left, left_file.then_some(file_chip.left), discord_width);
                ordinary_x + (music_x - ordinary_x) * music_strength
            });
            let hit = Rect::from_xywh(x, compact_layout.center_y - 12.0, discord_width, 24.0);
            canvas.save();
            canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            compact_discord_icon(canvas, hit, (discord_reveal * 235.0) as u8);
            canvas.restore();
            if !self.expanded && discord_reveal > 0.8 && discord_target > 0.0 {
                self.discord_button_hit = Some(hit);
            }
        }
        self.focus_hit = None;
        if focus_opacity > 0.001 {
            canvas.save();
            canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            let hit = focus_bounds;
            let (x, y) = (hit.center_x(), hit.center_y());
            let alpha = (focus_opacity * 235.0) as u8;
            if !self.expanded && !self.file_hover && focus_visible && focus_opacity > 0.75 {
                self.focus_hit = Some(hit);
                if self.hover_regions.hit(hit) {
                    rounded(canvas, hit, 10.0, Color::from_argb(alpha / 8, 231, 233, 241));
                }
            }
            let chip = Rect::from_xywh(x - 9.0, y - 9.0, 18.0, 18.0);
            let icon = if self.focus.active() { Icon::NotificationsOff } else { Icon::Check };
            draw_button_icon(canvas, chip, icon, alpha, 0.62);
            if self.focus.active() {
                let mut paint = Paint::default();
                paint.set_anti_alias(true);
                paint.set_style(skia_safe::PaintStyle::Stroke);
                paint.set_stroke_width(1.1);
                paint.set_stroke_cap(skia_safe::paint::Cap::Round);
                paint.set_color(Color::from_argb(alpha / 3, 230, 232, 239));
                let ring = Rect::from_xywh(x - 10.0, y - 10.0, 20.0, 20.0);
                canvas.draw_oval(ring, &paint);
                paint.set_color(Color::from_argb(alpha, 230, 232, 239));
                canvas.draw_arc(ring, -90.0, 360.0 * self.focus.fraction(now), false, &paint);
            }
            canvas.restore();
        }
        if let Some(feedback) = &self.compact_feedback {
            let colors = if music_strength > 0.0 {
                FeedbackColors { music: music_strength, accent: wave_color }
            } else {
                FeedbackColors::ORDINARY
            };
            if feedback_alpha > 0.001 {
                canvas.save();
                canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
                canvas.clip_rect(
                    Rect::from_xywh(left, normal_height, width, (height - normal_height).max(0.0)),
                    skia_safe::ClipOp::Intersect, true,
                );
                draw_compact_feedback(
                    canvas, feedback, &self.font, feedback_bounds,
                    (255.0 * feedback_alpha) as u8,
                    if self.reduce { 0.5 } else {
                        (now.saturating_duration_since(feedback.started).as_secs_f32() / 1.25).fract()
                    },
                    colors,
                );
                canvas.restore();
            }
            if feedback_visibility > 0.001 && matches!(feedback.kind,
                CompactFeedbackKind::Downloading(_) | CompactFeedbackKind::Download(_))
            {
                let scale = 1.0 + 0.12 * download_hover * dock;
                let size = download_badge.width() * scale;
                let badge = Rect::from_xywh(download_badge.center_x() - size / 2.0,
                    download_badge.center_y() - size / 2.0, size, size);
                let alpha = (255.0 * feedback_visibility) as u8;
                let finished = matches!(feedback.kind, CompactFeedbackKind::Download(_));
                let check = if !finished { 0.0 } else if self.reduce { 1.0 } else {
                    let elapsed = now.saturating_duration_since(feedback.mark_started).as_secs_f32();
                    feedback_ease((elapsed / DOWNLOAD_MARK.as_secs_f32() - 0.30) / 0.70)
                };
                canvas.save();
                canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
                let phase = if self.reduce || finished { 0.0 } else {
                    (now.saturating_duration_since(feedback.started).as_secs_f32() / 1.45).fract()
                };
                draw_download_badge(canvas, badge, alpha, dock, download_hover, phase, check, colors);
                canvas.restore();
            }
        }
        if update_compact.dock < 0.94 || update_side >= 38.0 {
            self.updates.draw_compact(
                canvas, &self.font, shape, update_footer, update_badge, update_compact,
                !self.expanded && !self.file_hover && (update_side >= 38.0 || update_compact.dock < 0.12),
                &mut self.hover_regions, &mut self.buttons,
            );
        } else {
            self.updates.hit = None;
        }
        if progress > 0.20 {
            let reveal = ((progress - 0.20) / 0.72).clamp(0.0, 1.0);
            let alpha = (255.0 * reveal * reveal * (3.0 - 2.0 * reveal)) as u8;
            let mut label = self.font.clone();
            label.set_size(12.0);
            let mut body = self.font.clone();
            body.set_size(14.0);
            canvas.save();
            canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            canvas.translate((0.0, 8.0 * (1.0 - reveal)));
            let text_secondary = Color::from_argb(alpha, 165, 173, 188);
            let update_alpha = (f32::from(alpha) * smooth_unit(
                ((LEFT - rect.left).min(rect.right - RIGHT) - 5.0) / 11.0,
            )) as u8;
            let header_button = if self.updates.open {
                updates_ui::back_button()
            } else if self.quick_view == Some(quick_access::Shortcut::Timer) {
                button_rect(336.0, 7.0)
            } else if self.quick_view == Some(quick_access::Shortcut::Notifications)
                && self.codex_reply_id.is_some()
            {
                button_rect(CODEX_RIGHT - BUTTON_SIZE, 7.0)
            } else {
                settings_button()
            };
            keycap(
                canvas,
                header_button,
                if self.settings || self.updates.open {
                    Icon::Previous
                } else if self.codex_reply_id.is_some()
                    && self.quick_view == Some(quick_access::Shortcut::Notifications)
                {
                    if self.claude_reply_active {
                        Icon::Claude
                    } else {
                        Icon::Codex
                    }
                } else {
                    Icon::Settings
                },
                if self.updates.open { update_alpha } else { alpha },
                self.hover_regions.hit(header_button),
                &mut self.buttons,
            );
            let windows_control = if self.quick_view == Some(quick_access::Shortcut::Timer) {
                button_rect(112.0, 7.0)
            } else if self.quick_view == Some(quick_access::Shortcut::Notifications)
                && self.codex_reply_id.is_some()
            {
                button_rect(CODEX_LEFT, 7.0)
            } else {
                windows_button()
            };
            if !self.settings
                && !self.devices_view
                && (self.windows_view || self.quick_view.is_some())
            {
                keycap(
                    canvas,
                    windows_control,
                    Icon::Previous,
                    alpha,
                    self.hover_regions.hit(windows_control),
                    &mut self.buttons,
                );
            }
            if self.devices_view {
                let button = devices_button();
                keycap(
                    canvas,
                    button,
                    Icon::Previous,
                    alpha,
                    self.hover_regions.hit(button),
                    &mut self.buttons,
                );
            }
            if self.updates.open {
                self.updates.draw_panel(canvas, &body, &label, update_alpha, now, self.reduce, &mut self.hover_regions, &mut self.buttons);
            } else if self.devices_view {
                let rect = microphone_button();
                let available = self.status.microphone_muted.is_some();
                let muted = self.status.microphone_muted.unwrap_or(true);
                keycap(
                    canvas,
                    rect,
                    if muted {
                        Icon::MicrophoneMuted
                    } else {
                        Icon::Microphone
                    },
                    if available { alpha } else { alpha / 3 },
                    available && self.hover_regions.hit(rect),
                    &mut self.buttons,
                );
                if self.status.microphone_active == Some(true) {
                    let mut p = Paint::default();
                    p.set_anti_alias(true);
                    p.set_color(Color::from_argb(alpha, 255, 172, 84));
                    canvas.draw_circle((rect.right - 4.0, rect.top + 4.0), 2.5, &p);
                }
                if self.status.camera_active == Some(true) {
                    let mut p = Paint::default();
                    p.set_anti_alias(true);
                    p.set_color(Color::from_argb(alpha, 117, 225, 157));
                    canvas.draw_circle((rect.right + 16.0, rect.top + 16.0), 2.5, &p);
                    draw_label(
                        canvas,
                        &label,
                        "Камера",
                        rect.right + 24.0,
                        rect.top + 20.0,
                        text_secondary,
                    );
                }
                let outputs = self.status.outputs.as_deref().unwrap_or(&[]);
                let inputs = self.status.inputs.as_deref().unwrap_or(&[]);
                for (title, devices, page, top, available) in [
                    (
                        "Вывод",
                        outputs,
                        self.output_page,
                        device_output_top(),
                        self.status.outputs.is_some(),
                    ),
                    (
                        "Ввод",
                        inputs,
                        self.input_page,
                        device_input_top(outputs.len()),
                        self.status.inputs.is_some(),
                    ),
                ] {
                    let pages = device_pages(devices.len());
                    let caption = if pages > 1 {
                        format!("{}  ·  {} / {}", title, page + 1, pages)
                    } else {
                        title.to_owned()
                    };
                    draw_label(canvas, &label, &caption, LEFT, top - 12.0, text_secondary);
                    if pages > 1 {
                        let (previous, next) = device_nav(top);
                        let can_back = page > 0;
                        let can_next = page + 1 < pages;
                        keycap(
                            canvas,
                            previous,
                            Icon::Previous,
                            if can_back { alpha } else { alpha / 3 },
                            can_back && self.hover_regions.hit(previous),
                            &mut self.buttons,
                        );
                        keycap(
                            canvas,
                            next,
                            Icon::Next,
                            if can_next { alpha } else { alpha / 3 },
                            can_next && self.hover_regions.hit(next),
                            &mut self.buttons,
                        );
                    }
                    if devices.is_empty() {
                        draw_label(
                            canvas,
                            &body,
                            if available {
                                "Нет устройств"
                            } else {
                                "Не удалось получить устройства"
                            },
                            LEFT,
                            top + 21.0,
                            text_secondary,
                        );
                    }
                    for (index, device) in devices
                        .iter()
                        .skip(page * DEVICE_PAGE_SIZE)
                        .take(DEVICE_PAGE_SIZE)
                        .enumerate()
                    {
                        let row = device_row(top, index);
                        begin_list_row(
                            canvas,
                            row,
                            alpha,
                            self.hover_regions.hit(row),
                            device.selected,
                            &mut self.buttons,
                        );
                        let name = fit_label(&body, &device.name, row.width() - 52.0);
                        draw_label(
                            canvas,
                            &body,
                            &name,
                            row.left + 12.0,
                            row.top + 21.0,
                            Color::from_argb(alpha, 235, 238, 245),
                        );
                        if device.selected {
                            let mark =
                                Rect::from_xywh(row.right - 32.0, row.top, 24.0, row.height());
                            draw_button_icon(canvas, mark, Icon::Check, alpha, 0.85);
                        }
                        canvas.restore();
                    }
                }
                if let Some(error) = &self.status.device_error {
                    let error = fit_label(&label, error, RIGHT - LEFT);
                    draw_label(
                        canvas,
                        &label,
                        &error,
                        LEFT,
                        devices_height(outputs.len(), inputs.len(), true) - PANEL_BOTTOM_PAD,
                        Color::from_argb(alpha, 255, 155, 145),
                    );
                }
            } else if self.windows_view {
                let target = target_window(self.hwnd);
                let title = fit_label(&body, &target_title(target), window_minimize_button().left - LEFT - CONTROL_GAP);
                draw_label(
                    canvas,
                    &label,
                    "Окно",
                    LEFT,
                    PANEL_TOP + 13.0,
                    text_secondary,
                );
                draw_label(
                    canvas,
                    &body,
                    &title,
                    LEFT,
                    PANEL_TOP + 36.0,
                    Color::from_argb(alpha, 235, 238, 245),
                );
                let style = if target.is_null() {
                    0
                } else {
                    unsafe { GetWindowLongPtrW(target, -16) as u32 }
                };
                let minimized = !target.is_null() && unsafe { IsIconic(target) != 0 };
                let maximized = !target.is_null() && unsafe { IsZoomed(target) != 0 };
                let can_min = !minimized && style & 0x00020000 != 0;
                let can_max = minimized || maximized || style & 0x00010000 != 0;
                for (rect, icon, enabled) in [
                    (window_minimize_button(), Icon::Minimize, can_min),
                    (
                        window_maximize_button(),
                        if minimized || maximized {
                            Icon::Restore
                        } else {
                            Icon::Maximize
                        },
                        can_max,
                    ),
                ] {
                    keycap(
                        canvas,
                        rect,
                        icon,
                        if enabled { alpha } else { alpha / 3 },
                        enabled && self.hover_regions.hit(rect),
                        &mut self.buttons,
                    );
                }
                for (index, &hwnd) in self
                    .windows
                    .iter()
                    .skip(self.window_page * WINDOW_PAGE_SIZE)
                    .take(WINDOW_PAGE_SIZE)
                    .enumerate()
                {
                    let row = window_list_row(index);
                    let selected = hwnd == target;
                    let hovered = self.hover_regions.hit(row);
                    begin_list_row(canvas, row, alpha, hovered, selected, &mut self.buttons);
                    let title = fit_label(&body, &target_title(hwnd), row.width() - 24.0);
                    draw_label(
                        canvas,
                        &body,
                        &title,
                        row.left + 12.0,
                        row.top + 21.0,
                        Color::from_argb(alpha, 235, 238, 245),
                    );
                    canvas.restore();
                }
                if self.windows.is_empty() {
                    draw_label(
                        canvas,
                        &label,
                        "Нет окон",
                        LEFT,
                        window_list_top() + 21.0,
                        text_secondary,
                    );
                }
                if self.windows.len() > WINDOW_PAGE_SIZE {
                    let footer = window_list_footer(self.windows.len());
                    let (previous, next) = page_buttons(footer);
                    let pages = self.windows.len().div_ceil(WINDOW_PAGE_SIZE);
                    let can_back = self.window_page > 0;
                    let can_next = self.window_page + 1 < pages;
                    keycap(
                        canvas,
                        previous,
                        Icon::Previous,
                        if can_back { alpha } else { alpha / 3 },
                        can_back && self.hover_regions.hit(previous),
                        &mut self.buttons,
                    );
                    keycap(
                        canvas,
                        next,
                        Icon::Next,
                        if can_next { alpha } else { alpha / 3 },
                        can_next && self.hover_regions.hit(next),
                        &mut self.buttons,
                    );
                    let text = format!("{} / {}", self.window_page + 1, pages);
                    let (w, _) = label.measure_str(&text, None);
                    draw_label(
                        canvas,
                        &label,
                        &text,
                        240.0 - w / 2.0,
                        footer + FOOTER_GAP + 20.0,
                        text_secondary,
                    );
                }
            } else if let Some(view) = self.quick_view {
                use quick_access::Shortcut;
                if view != Shortcut::Timer && !(view == Shortcut::Discord && self.discord_call.is_some() && !self.discord_admin_view) {
                    let discord_title = if view == Shortcut::Discord {
                        let channel = self.discord_call.as_ref().filter(|_| !self.discord_admin_view).map(|call| call.channel.as_str())
                            .or_else(|| self.discord_snapshot.as_ref().filter(|snapshot| snapshot.ready)
                                .map(|snapshot| snapshot.channel.as_str())).unwrap_or("Discord");
                        fit_label(&label, channel, trailing_button(RIGHT, PANEL_TOP, 1).left - LEFT - CONTROL_GAP)
                    } else {
                        String::new()
                    };
                    draw_label(
                        canvas,
                        &label,
                        if view == quick_access::Shortcut::Notifications
                            && self.codex_reply_id.is_some()
                        {
                            if self.claude_reply_active {
                                "Запрос Claude"
                            } else {
                                "Текущий вопрос Codex"
                            }
                        } else if view == Shortcut::Discord {
                            &discord_title
                        } else if view == Shortcut::Files && self.downloads_view {
                            "Загрузки"
                        } else {
                            view.label()
                        },
                        if view == Shortcut::Notifications && self.codex_reply_id.is_some() {
                            CODEX_LEFT
                        } else {
                            LEFT
                        },
                        if matches!(view, Shortcut::Files | Shortcut::ScreenMirror | Shortcut::Discord | Shortcut::Assistants)
                            || (view == Shortcut::Notifications && self.codex_reply_id.is_none())
                        {
                            PANEL_TOP + 21.0
                        } else {
                            PANEL_TOP + 12.0
                        },
                        text_secondary,
                    );
                }
                if view == Shortcut::Files {
                    let tab = downloads_tab_button();
                    let icon = if self.downloads_view { Icon::Files } else { Icon::Download };
                    keycap(canvas, tab, icon, alpha, self.hover_regions.hit(tab), &mut self.buttons);
                }
                match view {
                    Shortcut::ScreenTranslate => {
                        for (_, rect, name) in translation_buttons() {
                            begin_button(canvas, rect, alpha, self.hover_regions.hit(rect),
                                false, &mut self.buttons);
                            let width = text_fallback::width(&label, name);
                            draw_label(canvas, &label, name, rect.center_x() - width / 2.0,
                                rect.center_y() + 4.0, Color::from_argb(alpha, 235, 238, 245));
                            canvas.restore();
                        }
                    }
                    Shortcut::Discord if self.discord_call.is_some() && !self.discord_admin_view => {
                        if let Some(call) = &self.discord_call {
                            Self::draw_discord_call(canvas, call, &label, alpha, self.page,
                                self.discord_bot_available, &mut self.hover_regions, &mut self.buttons);
                        }
                    }
                    Shortcut::Discord => {
                        for (rect, icon) in [
                            (trailing_button(RIGHT, PANEL_TOP, 1), if self.discord_call.is_some() { Icon::Discord } else { Icon::ScreenMirror }),
                            (trailing_button(RIGHT, PANEL_TOP, 0), Icon::OpenExternal),
                        ] {
                            keycap(canvas, rect, icon, alpha, self.hover_regions.hit(rect), &mut self.buttons);
                        }
                        let snapshot = self.discord_snapshot.as_ref();
                        let members = snapshot.map_or([].as_slice(), |snapshot| snapshot.members.as_slice());
                        let pages = members.len().div_ceil(4).max(1);
                        let page = self.page.min(pages - 1);
                        let primary = Color::from_argb(alpha, 235, 238, 245);
                        if members.is_empty() {
                            let status = snapshot.map_or("Звонок не обнаружен", |snapshot| {
                                if snapshot.ready && snapshot.status.is_empty() { "В канале никого нет" } else { snapshot.status }
                            });
                            draw_label(canvas, &body, status, LEFT, discord_row(0).center_y() + 5.0, text_secondary);
                        }
                        for (index, member) in members.iter().skip(page * 4).take(4).enumerate() {
                            let row = discord_row(index);
                            let mute = discord_row_button(row.right, row.top, 1);
                            let disconnect = discord_row_button(row.right, row.top, 0);
                            let confirm = self.discord_disconnect.as_ref().is_some_and(|(id, at)| {
                                id == &member.id && at.elapsed() < Duration::from_secs(8)
                            });
                            let name = if confirm {
                                format!("Отключить {}?", member.name)
                            } else if member.streaming {
                                format!("{} · В эфире", member.name)
                            } else {
                                member.name.clone()
                            };
                            let name = fit_label(&body, &name, mute.left - LEFT - CONTROL_GAP);
                            draw_label(canvas, &body, &name, LEFT, row.center_y() + 5.0, primary);
                            keycap(canvas, mute, if member.muted { Icon::MicrophoneMuted } else { Icon::Microphone },
                                alpha, self.hover_regions.hit(mute), &mut self.buttons);
                            keycap(canvas, disconnect, if confirm { Icon::Check } else { Icon::Close },
                                alpha, self.hover_regions.hit(disconnect), &mut self.buttons);
                        }
                        if pages > 1 {
                            let (previous, next) = discord_page_buttons();
                            keycap(canvas, previous, Icon::Previous, if page > 0 { alpha } else { alpha / 3 },
                                self.hover_regions.hit(previous), &mut self.buttons);
                            keycap(canvas, next, Icon::Next, if page + 1 < pages { alpha } else { alpha / 3 },
                                self.hover_regions.hit(next), &mut self.buttons);
                        }
                    }
                    Shortcut::ScreenMirror => {
                        let power = airplay_power_button();
                        let icon = if self.airplay.is_some() { Icon::Close } else { Icon::Play };
                        keycap(canvas, power, icon, alpha, self.hover_regions.hit(power), &mut self.buttons);
                        if let Some(receiver) = self.airplay.as_ref().filter(|receiver| receiver.ready()) {
                            let connected = self.mirror_observer.as_ref()
                                .is_some_and(airplay_window::Observer::showing_video);
                            let primary = Color::from_argb(alpha, 235, 238, 245);
                            if connected {
                                draw_label(canvas, &body, "Экран подключён", LEFT, TOOLBAR_LIST_TOP + 21.0, primary);
                            } else {
                                draw_label(canvas, &body, receiver.discovery_name(), LEFT, TOOLBAR_LIST_TOP + 15.0, primary);
                                draw_label(canvas, &label, "iPhone или iPad → Повтор экрана",
                                    LEFT, TOOLBAR_LIST_TOP + 34.0, text_secondary);
                                let pin = Rect::from_xywh(RIGHT - 73.0, TOOLBAR_LIST_TOP + 1.0, 73.0, 36.0);
                                rounded(canvas, pin, 10.0, Color::from_argb(alpha, 25, 27, 33));
                                let digits = format!("{:04}", receiver.pin());
                                let width = self.font.measure_str(&digits, None).0;
                                draw_label(canvas, &self.font, &digits, pin.center_x() - width / 2.0,
                                    pin.top + 24.0, primary);
                            }
                        } else {
                            let status = if self.airplay.is_some() {
                                "Запуск AirPlay…"
                            } else {
                                self.airplay_error.unwrap_or("AirPlay выключен")
                            };
                            draw_label(canvas, &body, status, LEFT, TOOLBAR_LIST_TOP + 21.0, text_secondary);
                        }
                        let row = airplay_autostart_row();
                        draw_label(canvas, &label, "Запускать с островком", row.left, row.top + 21.0, text_secondary);
                        keycap(canvas, trailing_button(row.right, row.top, 0),
                            if self.airplay_autostart { Icon::Check } else { Icon::Minus }, alpha,
                            self.hover_regions.hit(row), &mut self.buttons);
                    }
                    Shortcut::Clipboard | Shortcut::Files => {
                        let labels: Vec<String> = if view == Shortcut::Clipboard {
                            self.clipboard_history.lock().map(|history| {
                                history.entries.iter().map(|value| {
                                    value.lines().next().unwrap_or("").chars().take(160).collect()
                                }).collect()
                            }).unwrap_or_default()
                        } else {
                            let paths = if self.downloads_view { &self.recent_downloads } else { &self.dropped_files };
                            paths.iter().map(|path| filename(path).into_owned()).collect()
                        };
                        if labels.is_empty() {
                            let text = if view == Shortcut::Clipboard { "Пусто" }
                                else if self.downloads_view { "Нет новых загрузок" }
                                else { "Перетащи файлы на островок" };
                            draw_label(canvas, &body, text, LEFT, TOOLBAR_LIST_TOP + 21.0, text_secondary);
                        }
                        let pages = labels.len().div_ceil(4).max(1);
                        let page = self.page.min(pages - 1);
                        for (i, text) in labels.iter().skip(page * 4).take(4).enumerate() {
                            let row = shelf_row(i);
                            let hovered = self.hover_regions.hit(row);
                            rounded(canvas, row, 9.0, Color::from_argb(if hovered { alpha / 5 } else { alpha / 12 }, 190, 190, 195));
                            let first_action = match (view, self.downloads_view) {
                                (Shortcut::Files, false) => 2,
                                (Shortcut::Files, true) => 1,
                                _ => 0,
                            };
                            let width = trailing_button(row.right, row.top, first_action).left
                                - (row.left + 10.0) - CONTROL_GAP;
                            let name = fit_label(&body, text, width);
                            draw_label(canvas, &body, &name, row.left + 10.0, row.top + 21.0, Color::from_argb(alpha, 235, 238, 245));
                            if view == Shortcut::Files && self.downloads_view {
                                let (open, reveal) = download_actions(row);
                                keycap(canvas, open, Icon::OpenExternal, alpha, self.hover_regions.hit(open), &mut self.buttons);
                                keycap(canvas, reveal, Icon::Files, alpha, self.hover_regions.hit(reveal), &mut self.buttons);
                            } else {
                                if view == Shortcut::Files {
                                    let path = trailing_button(row.right, row.top, 2);
                                    keycap(canvas, path, Icon::CopyPath, alpha, self.hover_regions.hit(path), &mut self.buttons);
                                    let copy = trailing_button(row.right, row.top, 1);
                                    keycap(canvas, copy, Icon::Clipboard, alpha, self.hover_regions.hit(copy), &mut self.buttons);
                                }
                                let remove = trailing_button(row.right, row.top, 0);
                                keycap(canvas, remove, Icon::Close, alpha, self.hover_regions.hit(remove), &mut self.buttons);
                            }
                        }
                        if pages > 1 {
                            let (previous, next) = page_buttons(shelf_footer(labels.len()));
                            keycap(canvas, previous, Icon::Previous, if page > 0 { alpha } else { alpha / 3 }, page > 0 && self.hover_regions.hit(previous), &mut self.buttons);
                            keycap(canvas, next, Icon::Next, if page + 1 < pages { alpha } else { alpha / 3 }, page + 1 < pages && self.hover_regions.hit(next), &mut self.buttons);
                        }
                    }
                    Shortcut::Notifications => {
                        if self.codex_reply_id.is_some() {
                            if let Some(question) = &self.codex_question {
                                if let Some(layout) = codex_reply_layout(&self.font, question) {
                                    for (index, line) in layout.question_lines.iter().enumerate() {
                                        draw_label(
                                            canvas,
                                            &body,
                                            line,
                                            CODEX_LEFT,
                                            PANEL_TOP + 43.0 + index as f32 * 18.0,
                                            Color::from_argb(alpha, 235, 238, 245),
                                        );
                                    }
                                    for (index, (_, lines)) in layout.options.iter().enumerate() {
                                        let rect = codex_option_rect(&layout, index);
                                        begin_button(
                                            canvas,
                                            rect,
                                            alpha,
                                            !self.codex_reply_busy && self.hover_regions.hit(rect),
                                            self.codex_choice == Some(index),
                                            &mut self.buttons,
                                        );
                                        for (line_index, line) in lines.iter().enumerate() {
                                            draw_label(
                                                canvas,
                                                &label,
                                                line,
                                                rect.left + 12.0,
                                                rect.top + 21.0 + line_index as f32 * 16.0,
                                                Color::from_argb(alpha, 235, 238, 245),
                                            );
                                        }
                                        canvas.restore();
                                    }
                                    if let Some(input) = layout.input {
                                        begin_list_row(
                                            canvas,
                                            input,
                                            alpha,
                                            !self.codex_reply_busy && self.hover_regions.hit(input),
                                            self.codex_editing,
                                            &mut self.buttons,
                                        );
                                        if self.codex_input.is_empty() {
                                            draw_label(
                                                canvas,
                                                &label,
                                                "Свой ответ",
                                                input.left + 10.0,
                                                input.top + 21.0,
                                                text_secondary,
                                            );
                                        } else if let Some(lines) = wrap_reply_input(
                                            &label,
                                            &self.codex_input,
                                            input.width() - 20.0,
                                            3,
                                        ) {
                                            for (index, line) in lines.iter().enumerate() {
                                                draw_label(
                                                    canvas,
                                                    &label,
                                                    line,
                                                    input.left + 10.0,
                                                    input.top + 17.0 + index as f32 * 16.0,
                                                    Color::from_argb(alpha, 235, 238, 245),
                                                );
                                            }
                                        }
                                        canvas.restore();
                                    }
                                    let enabled = !self.codex_reply_busy
                                        && (self.codex_choice.is_some()
                                            || !self.codex_input.trim().is_empty());
                                    keycap(
                                        canvas,
                                        layout.send,
                                        Icon::Send,
                                        if enabled { alpha } else { alpha / 3 },
                                        enabled && self.hover_regions.hit(layout.send),
                                        &mut self.buttons,
                                    );
                                }
                            } else {
                                draw_label(
                                    canvas,
                                    &body,
                                    "Поиск вопроса Codex…",
                                    CODEX_LEFT,
                                    PANEL_TOP + 54.0,
                                    text_secondary,
                                );
                            }
                        } else {
                            let focus = notification_focus_button();
                            begin_button(canvas, focus, alpha, self.hover_regions.hit(focus),
                                self.focus.active() || self.focus_options_open, &mut self.buttons);
                            draw_button_icon(canvas, focus, Icon::NotificationsOff, alpha, 1.0);
                            canvas.restore();

                            if self.focus_options_open {
                                let color = Color::from_argb(alpha, 235, 238, 245);
                                if let Some(value) = self.focus.display(now) {
                                    let rect = notification_focus_preset(0);
                                    let width = text_fallback::width(&label, &value);
                                    draw_label(canvas, &label, &value, rect.center_x() - width / 2.0, rect.top + 18.0, color);
                                    let rect = notification_focus_preset(1);
                                    begin_list_row(canvas, rect, alpha, self.hover_regions.hit(rect), false, &mut self.buttons);
                                    draw_button_icon(canvas, rect, Icon::Close, alpha, 0.85);
                                    canvas.restore();
                                } else {
                                    for (index, minutes) in ["25 мин", "50 мин"].into_iter().enumerate() {
                                        let rect = notification_focus_preset(index);
                                        begin_list_row(canvas, rect, alpha, self.hover_regions.hit(rect), false, &mut self.buttons);
                                        let width = text_fallback::width(&label, minutes);
                                        draw_label(canvas, &label, minutes, rect.center_x() - width / 2.0, rect.top + 18.0, color);
                                        canvas.restore();
                                    }
                                }
                            }

                            if self.notification_access == Some(true) && !self.notification_items.is_empty() {
                                let rect = notification_clear_button();
                                let enabled = !self.notification_clear_pending;
                                keycap(
                                    canvas, rect, Icon::Trash,
                                    if enabled { alpha } else { alpha / 3 },
                                    enabled && self.hover_regions.hit(rect),
                                    &mut self.buttons,
                                );
                            }
                            if self.notification_items.is_empty() {
                                let text = match self.notification_access {
                                    Some(false) => "Нет доступа к уведомлениям",
                                    None => "Подключение…",
                                    Some(true) if !self.notification_loaded => "Загрузка…",
                                    Some(true) => "Нет уведомлений",
                                };
                                draw_label(
                                    canvas,
                                    &body,
                                    text,
                                    LEFT,
                                    notification_row(0).top + 24.0,
                                    text_secondary,
                                );
                            }
                            for (index, item) in self
                                .notification_items
                                .iter()
                                .skip(self.page * NOTIFICATION_PAGE_SIZE)
                                .take(NOTIFICATION_PAGE_SIZE)
                                .enumerate()
                            {
                                let row = notification_row(index);
                                let remove = notification_remove_button(row);
                                let is_codex = notifications::is_codex_app(&item.app_id);
                                let is_claude = notifications::is_claude_app(&item.app_id);
                                let open_area =
                                    Rect::from_ltrb(row.left, row.top, remove.left, row.bottom);
                                begin_list_row(
                                    canvas,
                                    row,
                                    alpha,
                                    self.hover_regions.hit(open_area) && !item.app_id.is_empty(),
                                    false,
                                    &mut self.buttons,
                                );
                                let reserved = if is_codex || is_claude { 86.0 } else { 64.0 };
                                let text_x =
                                    row.left + if is_codex || is_claude { 34.0 } else { 12.0 };
                                if is_codex || is_claude {
                                    draw_button_icon(
                                        canvas,
                                        Rect::from_xywh(
                                            row.left + 10.0,
                                            row.top + 14.0,
                                            20.0,
                                            20.0,
                                        ),
                                        if is_claude { Icon::Claude } else { Icon::Codex },
                                        alpha,
                                        1.0,
                                    );
                                }
                                let first = fit_label(&body, &item.title, row.width() - reserved);
                                let second = fit_label(&label, &item.body, row.width() - reserved);
                                draw_label(
                                    canvas,
                                    &body,
                                    &first,
                                    text_x,
                                    row.top + 19.0,
                                    if is_codex {
                                        Color::from_argb(alpha, 173, 220, 207)
                                    } else {
                                        Color::from_argb(alpha, 235, 238, 245)
                                    },
                                );
                                draw_label(
                                    canvas,
                                    &label,
                                    &second,
                                    text_x,
                                    row.top + 37.0,
                                    text_secondary,
                                );
                                canvas.restore();
                                keycap(
                                    canvas,
                                    remove,
                                    Icon::Close,
                                    alpha,
                                    self.hover_regions.hit(remove),
                                    &mut self.buttons,
                                );
                            }
                            let pages = self
                                .notification_items
                                .len()
                                .div_ceil(NOTIFICATION_PAGE_SIZE)
                                .max(1);
                            if pages > 1 {
                                let footer = notification_footer(self.notification_items.len());
                                let (previous, next) = page_buttons(footer);
                                let can_back = self.page > 0;
                                let can_next = self.page + 1 < pages;
                                keycap(
                                    canvas,
                                    previous,
                                    Icon::Previous,
                                    if can_back { alpha } else { alpha / 3 },
                                    can_back && self.hover_regions.hit(previous),
                                    &mut self.buttons,
                                );
                                keycap(
                                    canvas,
                                    next,
                                    Icon::Next,
                                    if can_next { alpha } else { alpha / 3 },
                                    can_next && self.hover_regions.hit(next),
                                    &mut self.buttons,
                                );
                                let text = format!("{} / {}", self.page + 1, pages);
                                let (w, _) = label.measure_str(&text, None);
                                draw_label(
                                    canvas,
                                    &label,
                                    &text,
                                    240.0 - w / 2.0,
                                    footer + FOOTER_GAP + 20.0,
                                    text_secondary,
                                );
                            }
                        }
                    }
                    Shortcut::Volume | Shortcut::Brightness => {
                        let (name, level, muted) = if view == Shortcut::Volume {
                            ("Громкость", master_level, self.status.volume.map(|v| v.1))
                        } else {
                            ("Яркость", brightness_level, None)
                        };
                        draw_row(
                            canvas,
                            &body,
                            slider_panel_top(),
                            Row {
                                label: name,
                                level,
                                muted,
                            },
                            alpha,
                            &mut self.hover_regions,
                            &mut self.buttons,
                        );
                    }
                    Shortcut::Mixer => {
                        if panel.sessions == 0 {
                            draw_label(
                                canvas,
                                &body,
                                "Нет сессий",
                                LEFT,
                                quick_mixer_row(0) + 22.0,
                                text_secondary,
                            );
                        }
                        for (index, session) in self
                            .status
                            .sessions
                            .iter()
                            .skip(self.page * PAGE_SIZE)
                            .take(PAGE_SIZE)
                            .enumerate()
                        {
                            let level = match preview {
                                Some((Drag::Session(id), fraction)) if *id == session.id => {
                                    *fraction
                                }
                                _ => f32::from(session.volume) / 100.0,
                            };
                            draw_row(
                                canvas,
                                &body,
                                quick_mixer_row(index),
                                Row {
                                    label: &session.name,
                                    level: Some(level),
                                    muted: Some(session.muted),
                                },
                                alpha,
                                &mut self.hover_regions,
                                &mut self.buttons,
                            );
                        }
                        if panel.pages() > 1 {
                            let (previous, next) = page_buttons(quick_mixer_footer(panel.sessions));
                            let can_back = self.page > 0;
                            let can_next = self.page + 1 < panel.pages();
                            keycap(
                                canvas,
                                previous,
                                Icon::Previous,
                                if can_back { alpha } else { alpha / 3 },
                                can_back && self.hover_regions.hit(previous),
                                &mut self.buttons,
                            );
                            keycap(
                                canvas,
                                next,
                                Icon::Next,
                                if can_next { alpha } else { alpha / 3 },
                                can_next && self.hover_regions.hit(next),
                                &mut self.buttons,
                            );
                            let text = format!("{} / {}", self.page + 1, panel.pages());
                            let (w, _) = label.measure_str(&text, None);
                            draw_label(
                                canvas,
                                &label,
                                &text,
                                240.0 - w / 2.0,
                                quick_mixer_footer(panel.sessions) + FOOTER_GAP + 20.0,
                                text_secondary,
                            );
                        }
                    }
                    Shortcut::Assistants => {
                        for (index, shortcut) in self.shortcuts.assistants().enumerate() {
                            let claude = shortcut == Shortcut::Claude;
                            let row = assistant_row(index);
                            let open = assistant_open_button(row);
                            let provider = usize::from(claude);
                            let pending = assistant_panel_requests[provider];
                            let replyable = assistant_replyable[provider];
                            let over_open = replyable && self.hover_regions.hit(open);
                            begin_list_row(canvas, row, alpha, self.hover_regions.hit(row) && !over_open, false, &mut self.buttons);
                            let badge = Rect::from_xywh(row.left + 7.0, row.top + 6.0, 24.0, 24.0);
                            draw_button_icon(canvas, badge, if claude { Icon::Claude } else { Icon::ChatGpt }, alpha, 0.9);
                            let title = if claude { "Claude" } else { "ChatGPT" };
                            let state = assistant_panel_statuses[provider];
                            let caption = if pending {
                                if claude { "Ответить" } else if replyable { "Запрос Codex" } else { "Подтверждение Codex" }
                            } else {
                                state.map_or("", |state| state.label())
                            };
                            let status_width = text_fallback::width(&label, caption);
                            let status_right = if replyable { open.left - CONTROL_GAP } else { open.left };
                            let name_x = row.left + 40.0;
                            let task = state.and_then(|_| self.assistant_tasks.iter().find(|task| task.claude == claude));
                            let name = task.filter(|task| !task.workspace.is_empty())
                                .map_or_else(|| title.to_owned(), |task| format!("{title} · {}", task.workspace));
                            let name = fit_label(&body, &name, status_right - status_width - name_x - CONTROL_GAP);
                            draw_label(canvas, &body, &name, name_x, row.center_y() + 5.0, Color::from_argb(alpha, 235, 238, 245));
                            if !caption.is_empty() {
                                let [r, g, b] = state.map_or([165, 173, 188], assistant_status_rgb);
                                draw_label(canvas, &label, caption, status_right - status_width, row.center_y() + 5.0,
                                    Color::from_argb(alpha, r, g, b));
                            }
                            if replyable {
                                keycap(canvas, open, Icon::OpenExternal, alpha, over_open, &mut self.buttons);
                            } else {
                                draw_button_icon(canvas, open, Icon::OpenExternal, alpha / 2, 0.8);
                            }
                            canvas.restore();
                        }
                    }
                    Shortcut::Timer => {
                        for (index, icon) in [Icon::Hourglass, Icon::Timer].into_iter().enumerate()
                        {
                            let rect = timer_tab(index);
                            let active = index == usize::from(self.timers.mode == timers::Mode::Stopwatch);
                            begin_button(
                                canvas,
                                rect,
                                alpha,
                                self.hover_regions.hit(rect),
                                active,
                                &mut self.buttons,
                            );
                            draw_button_icon(canvas, rect, icon, alpha, 1.0);
                            canvas.restore();
                        }
                        let value_rect = timer_value_rect();
                        let editable =
                            self.timers.mode == timers::Mode::Timer && !self.timers.running();
                        let editing = self.timer_edit.is_some();
                        let mut digits = self.font.clone();
                        digits.set_size(20.0);
                        let text = if let Some(input) = &self.timer_edit {
                            if input.is_empty() {
                                "мин".to_owned()
                            } else {
                                format!("{} мин", input)
                            }
                        } else {
                            self.timers.display(now)
                        };
                        let text = fit_label(&digits, &text, value_rect.width() - 8.0);
                        let (w, _) = digits.measure_str(&text, None);
                        if editable {
                            begin_list_row(
                                canvas,
                                value_rect,
                                alpha,
                                self.hover_regions.hit(value_rect),
                                editing,
                                &mut self.buttons,
                            );
                        }
                        let valid = self.timer_edit.as_ref().map_or(true, |value| {
                            value.is_empty()
                                || value
                                    .parse::<u32>()
                                    .ok()
                                    .is_some_and(|n| (1..=180).contains(&n))
                        });
                        draw_label(
                            canvas,
                            &digits,
                            &text,
                            value_rect.left + (value_rect.width() - w) / 2.0,
                            value_rect.top + 23.0,
                            if valid {
                                Color::from_argb(alpha, 235, 238, 245)
                            } else {
                                Color::from_argb(alpha, 255, 155, 145)
                            },
                        );
                        if editable {
                            canvas.restore();
                        }
                        let buttons = timer_buttons(self.timers.mode);
                        if self.timers.mode == timers::Mode::Timer {
                            let enabled = !self.timers.running();
                            keycap(
                                canvas,
                                buttons[0],
                                Icon::Minus,
                                if enabled { alpha } else { alpha / 3 },
                                enabled && self.hover_regions.hit(buttons[0]),
                                &mut self.buttons,
                            );
                            keycap(
                                canvas,
                                buttons[1],
                                Icon::Plus,
                                if enabled { alpha } else { alpha / 3 },
                                enabled && self.hover_regions.hit(buttons[1]),
                                &mut self.buttons,
                            );
                        }
                        keycap(
                            canvas,
                            buttons[2],
                            if self.timers.running() {
                                Icon::Pause
                            } else {
                                Icon::Play
                            },
                            alpha,
                            self.hover_regions.hit(buttons[2]),
                            &mut self.buttons,
                        );
                        keycap(
                            canvas,
                            buttons[3],
                            Icon::Reset,
                            alpha,
                            self.hover_regions.hit(buttons[3]),
                            &mut self.buttons,
                        );
                    }
                    Shortcut::Music => {
                        if let Some(track) = &self.track {
                            let title = fit_label(&body, &track.title, 190.0);
                            let artist = fit_label(&label, &track.artist, 190.0);
                            draw_label(
                                canvas,
                                &body,
                                &title,
                                LEFT,
                                PANEL_TOP + 35.0,
                                Color::from_argb(alpha, 235, 238, 245),
                            );
                            draw_label(
                                canvas,
                                &label,
                                &artist,
                                LEFT,
                                PANEL_TOP + 54.0,
                                text_secondary,
                            );
                            if let spotify::State::Ready { saved, .. } = &self.spotify_state {
                                if !self.shortcuts.hidden(quick_access::Shortcut::Spotify) {
                                    let rect = button_rect(260.0, PANEL_TOP + 28.0);
                                    let active =
                                        matching_spotify_track(Some(track), &self.spotify_state);
                                    keycap(
                                        canvas,
                                        rect,
                                        if *saved == Some(true) {
                                            Icon::Check
                                        } else {
                                            Icon::Plus
                                        },
                                        if active { alpha } else { alpha / 3 },
                                        active && self.hover_regions.hit(rect),
                                        &mut self.buttons,
                                    );
                                }
                            }
                            for (x, icon) in [
                                (300.0, Icon::SkipPrevious),
                                (
                                    340.0,
                                    if track.playing {
                                        Icon::Pause
                                    } else {
                                        Icon::Play
                                    },
                                ),
                                (380.0, Icon::SkipNext),
                            ] {
                                let rect = button_rect(x, PANEL_TOP + 28.0);
                                keycap(
                                    canvas,
                                    rect,
                                    icon,
                                    alpha,
                                    self.hover_regions.hit(rect),
                                    &mut self.buttons,
                                );
                            }
                            if track.end > track.start {
                                let fraction = ((track.position - track.start) as f32
                                    / (track.end - track.start) as f32)
                                    .clamp(0.0, 1.0);
                                rounded(
                                    canvas,
                                    Rect::from_xywh(LEFT, PANEL_TOP + 78.0, RIGHT - LEFT, 4.0),
                                    2.0,
                                    Color::from_argb(alpha, 39, 43, 52),
                                );
                                if fraction > 0.0 {
                                    rounded(
                                        canvas,
                                        Rect::from_xywh(
                                            LEFT,
                                            PANEL_TOP + 78.0,
                                            (RIGHT - LEFT) * fraction,
                                            4.0,
                                        ),
                                        2.0,
                                        Color::from_argb(alpha, 190, 190, 190),
                                    );
                                }
                            }
                        } else {
                            draw_label(
                                canvas,
                                &body,
                                "Нет активного плеера",
                                LEFT,
                                PANEL_TOP + 40.0,
                                text_secondary,
                            );
                        }
                    }
                    _ => {}
                }
            } else if self.settings && self.music_styles_open {
                let primary = Color::from_argb(alpha, 235, 238, 245);
                let back = music_style_back();
                keycap(canvas, back, Icon::Previous, alpha, self.hover_regions.hit(back), &mut self.buttons);
                draw_label(canvas, &body, "Режим музыки", back.right + CONTROL_GAP, back.top + 21.0, primary);
                let off = music_style_off();
                begin_button(canvas, off, alpha, self.hover_regions.hit(off), self.music_mode.is_none(), &mut self.buttons);
                draw_label(canvas, &label, "Выкл.", off.center_x() - text_fallback::width(&label, "Выкл.") / 2.0,
                    off.top + 21.0, primary);
                canvas.restore();

                let still = GradientMotion::default();
                let mut preview = GradientMotion::default();
                preview.step(0.0, Some(0.9), 0.0, [0.0; 9]);
                preview.step(0.19, None, 0.0, [0.66, 0.52, 0.40, 0.38, 0.35, 0.34, 0.31, 0.26, 0.21]);
                for (index, style) in MusicStyle::ALL.into_iter().enumerate() {
                    let row = music_style_row(index);
                    let selected = self.music_mode == Some(style);
                    begin_list_row(canvas, row, alpha, self.hover_regions.hit(row), selected, &mut self.buttons);
                    let swatch = Rect::from_xywh(row.left + 8.0, row.top + 6.0, 60.0, 20.0);
                    canvas.save();
                    canvas.clip_rrect(RRect::new_rect_xy(swatch, 5.0, 5.0), skia_safe::ClipOp::Intersect, true);
                    let opacity = f32::from(alpha) / 255.0;
                    palette.draw(canvas, swatch, &still, 0.0, opacity, style.intensity());
                    palette.draw_effect(canvas, swatch, 5.0, &preview, 0.45, opacity, style);
                    canvas.restore();
                    draw_label(canvas, &body, style.label(), swatch.right + CONTROL_GAP, row.top + 21.0, primary);
                    if selected {
                        draw_button_icon(canvas, trailing_button(row.right, row.top, 0), Icon::Check, alpha, 0.9);
                    }
                    canvas.restore();
                }
            } else if self.settings {
                draw_settings_group(canvas, music_settings_bounds(), alpha);
                draw_settings_group(canvas, system_settings_bounds(), alpha);
                draw_settings_group(canvas, placement_settings_bounds(self.settings_placement_open, extra_rows_height), alpha);
                let primary = Color::from_argb(alpha, 235, 238, 245);
                let button = account_button();
                let spotify_left = SETTINGS_LABEL_LEFT;
                let baseline = button.top + 21.0;
                draw_label(canvas, &body, "Spotify", spotify_left, baseline, primary);
                let (status, action) = match &self.spotify_state {
                    spotify::State::Disconnected => ("", "Войти"),
                    spotify::State::Connecting { browser_error, .. } => (
                        if *browser_error { "Открой ссылку вручную" } else { "Ожидание входа" },
                        if self.spotify_link_copied { "Скопировано" } else { "Ссылка" },
                    ),
                    spotify::State::Error(error) => (error.as_str(), "Войти"),
                    spotify::State::Unavailable(error) => (error.as_str(), "Выйти"),
                    spotify::State::Ready { .. } => ("", "Выйти"),
                };
                if !status.is_empty() {
                    let status_left = spotify_left + body.measure_str("Spotify", None).0 + 12.0;
                    let status = fit_label(&label, status, button.left - status_left - 8.0);
                    draw_label(canvas, &label, &status, status_left, baseline, text_secondary);
                }
                begin_button(
                    canvas,
                    button,
                    alpha,
                    self.hover_regions.hit(button),
                    false,
                    &mut self.buttons,
                );
                let (w, _) = label.measure_str(action, None);
                draw_label(
                    canvas,
                    &label,
                    action,
                    button.left + (button.width() - w) / 2.0,
                    button.top + 21.0,
                    text_secondary,
                );
                canvas.restore();
                let (lyrics_row, mode_row) = music_setting_rows();
                let lyrics = settings_icon_button(lyrics_row);
                let mode = settings_icon_button(mode_row);
                draw_label(canvas, &body, "Текст песни", lyrics_row.left + 12.0, lyrics.top + 21.0, primary);
                draw_label(canvas, &body, "Режим музыки", mode_row.left + 12.0, mode.top + 21.0, primary);
                begin_button(canvas, lyrics, alpha, self.hover_regions.hit(lyrics_row),
                    self.lyrics_enabled, &mut self.buttons);
                draw_button_icon(canvas, lyrics, Icon::Lyrics,
                    if self.lyrics_enabled { alpha } else { (u16::from(alpha) * 2 / 3) as u8 }, 1.0);
                canvas.restore();
                draw_music_mode_button(canvas, mode, alpha, self.hover_regions.hit(mode_row),
                    self.music_mode.is_some(), &mut self.buttons);
                let notice_row = notifications_setting_row();
                let notice_button = settings_icon_button(notice_row);
                draw_label(canvas, &body, "Уведомления", SETTINGS_LABEL_LEFT, notice_button.top + 21.0, primary);
                keycap(
                    canvas,
                    notice_button,
                    if self.notifications_enabled {
                        Icon::Notifications
                    } else {
                        Icon::NotificationsOff
                    },
                    alpha,
                    self.hover_regions.hit(notice_row),
                    &mut self.buttons,
                );
                let autostart = autostart_row();
                draw_label(canvas, &body, "Автозапуск", autostart.left + 12.0, autostart.top + 21.0, primary);
                let autostart_button = settings_icon_button(autostart);
                keycap(
                    canvas, autostart_button,
                    if self.autostart_enabled { Icon::Check } else { Icon::Minus },
                    alpha, self.hover_regions.hit(autostart), &mut self.buttons,
                );
                let render_y = RENDERER_TOP + 21.0;
                draw_label(canvas, &body, "Рендер", SETTINGS_LABEL_LEFT, render_y, primary);
                let restart = (self.preferred_renderer != self.renderer)
                    .then_some((self.renderer, renderer_restart_button(), "Перезапустить"));
                for (mode, rect, text) in renderer_buttons().into_iter().chain(restart) {
                    let selected = mode == self.preferred_renderer;
                    begin_button(
                        canvas, rect, alpha, self.hover_regions.hit(rect), selected, &mut self.buttons,
                    );
                    let width = label.measure_str(text, None).0;
                    draw_label(canvas, &label, text, (rect.left + rect.right - width) / 2.0, render_y,
                        if selected { Color::from_argb(alpha, 235, 238, 245) } else { text_secondary });
                    canvas.restore();
                }
                let language_y = OCR_LANGUAGE_TOP + 21.0;
                draw_label(canvas, &body, "Язык OCR", SETTINGS_LABEL_LEFT, language_y, primary);
                for (language, rect, text) in ocr_language_buttons() {
                    let selected = language == self.ocr_language;
                    begin_button(
                        canvas, rect, alpha, self.hover_regions.hit(rect), selected, &mut self.buttons,
                    );
                    let width = label.measure_str(text, None).0;
                    draw_label(canvas, &label, text, (rect.left + rect.right - width) / 2.0, language_y,
                        if selected { Color::from_argb(alpha, 235, 238, 245) } else { text_secondary });
                    canvas.restore();
                }
                let placement = placement_button();
                draw_label(
                    canvas,
                    &body,
                    "Размещение",
                    SETTINGS_LABEL_LEFT,
                    placement.top + 21.0,
                    primary,
                );
                let chevron = settings_icon_button(placement);
                keycap(
                    canvas,
                    chevron,
                    if self.settings_placement_open {
                        Icon::ChevronUp
                    } else {
                        Icon::ChevronDown
                    },
                    alpha,
                    self.hover_regions.hit(placement),
                    &mut self.buttons,
                );
                if self.settings_placement_open {
                    let clock = &self.clock.text;
                    let mut preview_font = self.font.clone();
                    preview_font.set_size(15.0);
                    let clock_width = preview_font.measure_str(clock, None).0;
                    let header = shortcut_preview_rect(settings_button());
                    let rows = extra_rows_height / SHORTCUT_ROW_STEP;
                    let preview = Rect::from_xywh(LEFT, header.top - 3.0,
                        RIGHT - LEFT, BUTTON_SIZE + 6.0 + rows * SHORTCUT_PREVIEW_STEP);
                    rounded(canvas, preview, 12.0, Color::from_argb(alpha, 6, 6, 6));
                    draw_label(canvas, &preview_font, clock, (W as f32 - clock_width) / 2.0, header.top + 21.0, primary);
                    draw_button_icon(canvas, header, Icon::Settings, alpha, 1.0);
                    for &(shortcut, rect) in &shortcut_layout {
                        let rect = shortcut_preview_rect(rect);
                        if self.shortcuts.has(shortcut) {
                            begin_button(canvas, rect, alpha, self.hover_regions.hit(rect),
                                self.reorder_selected == Some(shortcut), &mut self.buttons);
                            draw_button_icon(canvas, rect, shortcut_icon(shortcut), alpha, 1.0);
                            canvas.restore();
                        } else {
                            draw_tray_button(canvas, rect, shortcut_icon(shortcut), alpha - alpha / 3,
                                self.hover_regions.hit(rect), &mut self.buttons);
                        }
                    }
                    for (index, shortcut) in quick_access::Shortcut::ALL.into_iter().enumerate() {
                        let tile = shortcut_setting_row(index, extra_rows_height);
                        let selected = self.shortcuts.in_quick_access(shortcut);
                        let eye = shortcut_visibility_button(tile);
                        let hidden = self.shortcuts.hidden(shortcut);
                        begin_list_row(
                            canvas, tile, alpha,
                            self.hover_regions.hit(shortcut_quick_button(tile)),
                            false, &mut self.buttons,
                        );
                        let name = match shortcut {
                            quick_access::Shortcut::AudioDevices => "Аудио",
                            quick_access::Shortcut::ScreenText => "Распознать",
                            quick_access::Shortcut::ScreenTranslate => "Перевод",
                            _ => shortcut.label(),
                        };
                        let item_alpha = if hidden { alpha / 2 } else { alpha };
                        let name = fit_label(&label, name, tile.width() - 86.0);
                        let leading = Rect::from_xywh(tile.left, tile.top, 24.0, tile.height());
                        draw_button_icon(canvas, leading, shortcut_icon(shortcut), item_alpha, 0.80);
                        draw_label(
                            canvas,
                            &label,
                            &name,
                            leading.right,
                            tile.center_y() + 5.0,
                            Color::from_argb(item_alpha, 235, 238, 245),
                        );
                        let icon_rect = shortcut_quick_button(tile);
                        let icon = if selected { Icon::Check } else { Icon::Plus };
                        let pin_alpha = if selected { alpha } else { alpha / 2 };
                        let (old, t) = self.buttons.icon_transition(icon_rect, icon);
                        if old.is_some() {
                            draw_save_morph(
                                canvas,
                                icon_rect,
                                pin_alpha,
                                if selected { t } else { 1.0 - t },
                            );
                        } else {
                            draw_button_icon(canvas, icon_rect, icon, pin_alpha, 0.85);
                        }
                        canvas.restore();
                        let icon = if self.shortcuts.hidden(shortcut) {
                            Icon::EyeOff
                        } else {
                            Icon::Eye
                        };
                        let (hover, press) = self.buttons.values(eye, self.hover_regions.hit(eye));
                        let (previous, transition) = self.buttons.icon_transition(eye, icon);
                        let opacity = (alpha as f32 * (0.72 + 0.28 * hover)) as u8;
                        let scale = 1.0 + 0.08 * hover - 0.18 * press;
                        if let Some(old) = previous {
                            draw_button_icon(
                                canvas,
                                eye,
                                old,
                                (opacity as f32 * (1.0 - transition)) as u8,
                                scale,
                            );
                        }
                        draw_button_icon(
                            canvas,
                            eye,
                            icon,
                            (opacity as f32 * transition) as u8,
                            scale,
                        );
                    }
                }
            } else {
                for &(shortcut, rect) in &shortcut_layout {
                    let icon = if shortcut == quick_access::Shortcut::ScreenTranslate
                        && screen_translation::live_active()
                    {
                        Icon::Close
                    } else {
                        shortcut_icon(shortcut)
                    };
                    keycap(canvas, rect, icon, alpha, self.hover_regions.hit(rect), &mut self.buttons);
                    let pending = match shortcut {
                        quick_access::Shortcut::Assistants => assistant_hub_pending,
                        _ => false,
                    };
                    if pending {
                        let mut dot = Paint::default();
                        dot.set_anti_alias(true);
                        dot.set_color(Color::from_argb(alpha, 190, 190, 190));
                        canvas.draw_circle((rect.right - 5.0, rect.top + 5.0), 2.0, &dot);
                    }
                }
                if let Some(track) = self.track.as_ref().filter(|_| panel.media) {
                    let title = fit_label(&body, &track.title, 190.0);
                    let artist = fit_label(&label, &track.artist, 190.0);
                    draw_label(
                        canvas,
                        &body,
                        &title,
                        LEFT,
                        panel.base() + 16.0,
                        Color::from_argb(alpha, 235, 238, 245),
                    );
                    draw_label(
                        canvas,
                        &label,
                        &artist,
                        LEFT,
                        panel.base() + 36.0,
                        text_secondary,
                    );
                    if let spotify::State::Ready { saved, .. } = &self.spotify_state {
                        if !self.shortcuts.hidden(quick_access::Shortcut::Spotify) {
                            let active = matching_spotify_track(Some(track), &self.spotify_state);
                            let rect = button_rect(260.0, panel.base() + 12.0);
                            if !active {
                                draw_label(
                                    canvas,
                                    &label,
                                    "Другой трек Spotify",
                                    LEFT,
                                    panel.base() + 78.0,
                                    text_secondary,
                                );
                            }
                            keycap(
                                canvas,
                                rect,
                                if *saved == Some(true) {
                                    Icon::Check
                                } else {
                                    Icon::Plus
                                },
                                if active { alpha } else { alpha / 3 },
                                active && self.hover_regions.hit(rect),
                                &mut self.buttons,
                            );
                        }
                    }
                    let actions = [
                        (media::Action::Previous, 300.0, Icon::SkipPrevious),
                        (
                            media::Action::Toggle,
                            340.0,
                            if track.playing {
                                Icon::Pause
                            } else {
                                Icon::Play
                            },
                        ),
                        (media::Action::Next, 380.0, Icon::SkipNext),
                    ];
                    for (_, x, icon) in actions {
                        let rect = button_rect(x, panel.base() + 12.0);
                        keycap(
                            canvas,
                            rect,
                            icon,
                            alpha,
                            self.hover_regions.hit(rect),
                            &mut self.buttons,
                        );
                    }
                    if track.end > track.start {
                        let length = (track.end - track.start) as f32;
                        let progress =
                            ((track.position - track.start) as f32 / length).clamp(0.0, 1.0);
                        let y = panel.base() + 59.0;
                        rounded(
                            canvas,
                            Rect::from_xywh(LEFT, y, RIGHT - LEFT, 4.0),
                            2.0,
                            Color::from_argb(alpha, 39, 43, 52),
                        );
                        if progress > 0.0 {
                            rounded(
                                canvas,
                                Rect::from_xywh(LEFT, y, (RIGHT - LEFT) * progress, 4.0),
                                2.0,
                                Color::from_argb(alpha, 190, 190, 190),
                            );
                        }
                        let time = |ticks: i64| {
                            let seconds = (ticks.max(0) / 10_000_000) as u64;
                            format!("{}:{:02}", seconds / 60, seconds % 60)
                        };
                        let elapsed = time(track.position - track.start);
                        let duration = time(track.end - track.start);
                        let timing =
                            fit_label(&label, &format!("{} / {}", elapsed, duration), 85.0);
                        let (tw, _) = label.measure_str(&timing, None);
                        draw_label(
                            canvas,
                            &label,
                            &timing,
                            RIGHT - tw,
                            panel.base() + 78.0,
                            text_secondary,
                        );
                    }
                }
                if panel.master {
                    draw_row(
                        canvas,
                        &body,
                        panel.top(),
                        Row {
                            label: "Громкость",
                            level: master_level,
                            muted: self.status.volume.map(|v| v.1),
                        },
                        alpha,
                        &mut self.hover_regions,
                        &mut self.buttons,
                    );
                }
                if let Some(level) = brightness_level.filter(|_| panel.brightness) {
                    draw_row(
                        canvas,
                        &body,
                        panel.brightness_top(),
                        Row {
                            label: "Яркость",
                            level: Some(level),
                            muted: None,
                        },
                        alpha,
                        &mut self.hover_regions,
                        &mut self.buttons,
                    );
                }
                if panel.mixer_visible {
                    draw_label(
                        canvas,
                        &label,
                        "Микшер",
                        LEFT,
                        panel.mixer(),
                        text_secondary,
                    );
                    if panel.sessions == 0 {
                        draw_label(
                            canvas,
                            &body,
                            "Нет сессий",
                            LEFT,
                            panel.row(0) + 22.0,
                            text_secondary,
                        );
                    }
                    for (index, session) in self
                        .status
                        .sessions
                        .iter()
                        .skip(self.page * PAGE_SIZE)
                        .take(PAGE_SIZE)
                        .enumerate()
                    {
                        let y = panel.row(index);
                        draw_row(
                            canvas,
                            &body,
                            y,
                            Row {
                                label: &session.name,
                                level: Some(match preview {
                                    Some((Drag::Session(id), fraction)) if *id == session.id => {
                                        *fraction
                                    }
                                    _ => f32::from(session.volume) / 100.0,
                                }),
                                muted: Some(session.muted),
                            },
                            alpha,
                            &mut self.hover_regions,
                            &mut self.buttons,
                        );
                    }
                    if panel.pages() > 1 {
                        let text = format!("{} / {}", self.page + 1, panel.pages());
                        let (width, _) = label.measure_str(&text, None);
                        draw_label(
                            canvas,
                            &label,
                            &text,
                            240.0 - width / 2.0,
                            panel.footer() + FOOTER_GAP + 20.0,
                            text_secondary,
                        );
                        let (previous, next) = page_buttons(panel.footer());
                        let can_back = self.page > 0;
                        let can_next = self.page + 1 < panel.pages();
                        keycap(
                            canvas,
                            previous,
                            Icon::Previous,
                            if can_back { alpha } else { alpha / 3 },
                            can_back && self.hover_regions.hit(previous),
                            &mut self.buttons,
                        );
                        keycap(
                            canvas,
                            next,
                            Icon::Next,
                            if can_next { alpha } else { alpha / 3 },
                            can_next && self.hover_regions.hit(next),
                            &mut self.buttons,
                        );
                    }
                }
                if panel.inline_windows {
                    let top = panel.content_height();
                    let target = target_window(self.hwnd);
                    draw_label(canvas, &label, "Окна", LEFT, top + 12.0, text_secondary);
                    if self.windows.is_empty() {
                        draw_label(canvas, &label, "Нет окон", LEFT, top + 42.0, text_secondary);
                    }
                    for (index, &hwnd) in self
                        .windows
                        .iter()
                        .skip(self.window_page * 2)
                        .take(2)
                        .enumerate()
                    {
                        let row = panel.inline_windows_row(index);
                        let (minimize, maximize) = inline_window_buttons(row);
                        let name_rect = Rect::from_xywh(
                            row.left,
                            row.top,
                            minimize.left - row.left - CONTROL_GAP,
                            row.height(),
                        );
                        begin_list_row(
                            canvas,
                            name_rect,
                            alpha,
                            self.hover_regions.hit(name_rect),
                            hwnd == target,
                            &mut self.buttons,
                        );
                        let title = fit_label(&body, &target_title(hwnd), name_rect.width() - 24.0);
                        draw_label(
                            canvas,
                            &body,
                            &title,
                            row.left + 12.0,
                            row.top + 21.0,
                            Color::from_argb(alpha, 235, 238, 245),
                        );
                        canvas.restore();
                        let valid = valid_target(hwnd, self.hwnd);
                        let style = if valid {
                            unsafe { GetWindowLongPtrW(hwnd, -16) as u32 }
                        } else {
                            0
                        };
                        let minimized = valid && unsafe { IsIconic(hwnd) != 0 };
                        let maximized = valid && unsafe { IsZoomed(hwnd) != 0 };
                        for (rect, icon, enabled) in [
                            (
                                minimize,
                                Icon::Minimize,
                                !minimized && style & 0x00020000 != 0,
                            ),
                            (
                                maximize,
                                if minimized || maximized {
                                    Icon::Restore
                                } else {
                                    Icon::Maximize
                                },
                                minimized || maximized || style & 0x00010000 != 0,
                            ),
                        ] {
                            keycap(
                                canvas,
                                rect,
                                icon,
                                if enabled { alpha } else { alpha / 3 },
                                enabled && self.hover_regions.hit(rect),
                                &mut self.buttons,
                            );
                        }
                    }
                    if self.windows.len() > 2 {
                        let footer = panel.inline_windows_footer();
                        let (previous, next) = page_buttons(footer);
                        let pages = self.windows.len().div_ceil(2);
                        let can_back = self.window_page > 0;
                        let can_next = self.window_page + 1 < pages;
                        keycap(
                            canvas,
                            previous,
                            Icon::Previous,
                            if can_back { alpha } else { alpha / 3 },
                            can_back && self.hover_regions.hit(previous),
                            &mut self.buttons,
                        );
                        keycap(
                            canvas,
                            next,
                            Icon::Next,
                            if can_next { alpha } else { alpha / 3 },
                            can_next && self.hover_regions.hit(next),
                            &mut self.buttons,
                        );
                        let text = format!("{} / {}", self.window_page + 1, pages);
                        let (w, _) = label.measure_str(&text, None);
                        draw_label(
                            canvas,
                            &label,
                            &text,
                            240.0 - w / 2.0,
                            footer + FOOTER_GAP + 20.0,
                            text_secondary,
                        );
                    }
                }
            }
            if !self.updates.open && !self.settings && !self.windows_view && !self.devices_view && self.quick_view.is_none() {
                let tools = secondary_shortcuts(self.shortcuts, self.notifications_enabled);
                if !tools.is_empty() {
                    let height = panel.height();
                    let more = more_tools_button(height);
                    let icon = if self.more_tools_open { Icon::ChevronUp } else { Icon::More };
                    keycap(canvas, more, icon, alpha, self.hover_regions.hit(more), &mut self.buttons);
                    if self.more_tools_open {
                        for (index, shortcut) in tools.into_iter().enumerate() {
                            let row = more_tool_row(height, index);
                            keycap(canvas, row, shortcut_icon(shortcut), alpha, self.hover_regions.hit(row), &mut self.buttons);
                        }
                    }
                }
            }
            canvas.restore();
        }
        if mask_lyrics {
            mask_lyric_capsule(canvas, shape);
        }
        self.moving |= self.buttons.moving;
        canvas.restore();
        let presented = gpu.present();
        #[cfg(test)]
        if memory_probe::enabled() {
            presented.as_ref().expect("renderer presentation");
        }
        if let Err(error) = presented {
            log_island_exit(&format!("frame presentation failed: {}", error.code()), None);
            drop(self.gpu.take());
            if self.renderer == RendererMode::Gpu {
                self.renderer = RendererMode::Light;
                self.kick();
            } else {
                self.renderer_retry = Some(now + Duration::from_secs(1));
            }
            return;
        }
        if check_window_order {
            keep_island_above_normal_windows(self.hwnd);
            self.last_visibility_check = Some(now);
        }
        // Start background services after the first frame has been presented.
        if let Some(proxy) = self.startup_proxy.take() {
            if !self.updates.is_preview() {
                self.updates.service = Some(updates::Service::start(proxy.clone()));
            }
            if !self.updates.is_preview() && !self.shortcuts.hidden(quick_access::Shortcut::Discord) {
                self.discord_local = Some(discord_local::Observer::start(proxy.clone(), self.search_tx.clone()));
            }
            let (status_rx, commands) = system_status::start(Some(proxy.clone()));
            let (media_rx, media_tx) = media::start(Some(proxy.clone()));
            let (notification_tx, notification_rx, notification_commands) =
                notifications::start(proxy.clone());
            self.notification_tx = notification_tx;
            self.notification_rx = notification_rx;
            self.notification_commands = notification_commands;
            let (lyrics_tx, lyrics_rx) = lyrics::start(proxy.clone());
            self.lyrics_tx = lyrics_tx;
            self.lyrics_rx = lyrics_rx;
            downloads::start(self.download_tx.clone(), proxy.clone());
            let (spotify_rx, spotify_tx) = spotify::start(proxy);
            self.spotify_rx = spotify_rx;
            self.spotify_tx = spotify_tx;
            self.status_rx = status_rx;
            self.commands = commands;
            self.media_rx = media_rx;
            self.media_tx = media_tx;
            self.meter = Some(audio_meter::Meter::start());
            if self.airplay_autostart && self.airplay.is_none()
                && !self.shortcuts.hidden(quick_access::Shortcut::ScreenMirror)
            {
                self.start_airplay();
            }
        }
    }
}
impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let monitor = el.primary_monitor();
        self.display = monitor.as_ref().and_then(DisplayLayout::for_monitor).unwrap_or_default();
        let attrs = WindowAttributes::default()
            .with_title("Window Island")
            .with_position(self.display.position)
            .with_inner_size(self.display.size)
            .with_decorations(false)
            .with_transparent(false)
            .with_no_redirection_bitmap(self.renderer == RendererMode::Gpu)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_skip_taskbar(true);
        #[cfg(test)]
        let attrs = if memory_probe::enabled() {
            attrs.with_visible(false)
        } else {
            attrs
        };
        let window = match el.create_window(attrs) {
            Ok(window) => window,
            Err(error) => {
                log_island_exit(&format!("window creation failed: {error}"), None);
                el.exit();
                return;
            }
        };
        let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|handle| handle.as_raw()) else {
            log_island_exit("window handle unavailable", None);
            el.exit();
            return;
        };
        self.hwnd = handle.hwnd.get() as H;
        unsafe {
            SetWindowSubclass(self.hwnd, Some(hit_test), 1, 0);
        }
        shelf::start(
            self.hwnd,
            self.search_proxy.clone(),
            self.clipboard_enabled.clone(),
            self.clipboard_history.clone(),
        );
        self.window = Some(window);
        self.sync_display();
        self.last = Instant::now();
        self.window.as_ref().unwrap().request_redraw();
    }
    fn user_event(&mut self, _: &ActiveEventLoop, _: ()) {
        let next = self.discord_local.as_ref().and_then(discord_local::Observer::call);
        if self.discord_call.is_some() != next.is_some() {
            discord_local::trace(if next.is_some() { "UI received call" } else { "UI cleared call" });
        }
        self.discord_call = next;
        if self.quick_view == Some(quick_access::Shortcut::Discord) {
            let next = self.discord.as_ref().map(discord::Service::snapshot);
            if let Some(snapshot) = next.as_ref().filter(|snapshot| snapshot.ready && !snapshot.status.is_empty()) {
                if self.discord_snapshot.as_ref().is_none_or(|old| old.status != snapshot.status) {
                    self.search_status = Some((snapshot.status.into(), Instant::now()));
                }
            }
            self.discord_snapshot = next;
        }
        if self.airplay.as_ref().is_some_and(|receiver| !receiver.ready()) {
            self.update_airplay_state();
        }
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                log_island_exit("close requested by Windows", None);
                el.exit();
            }
            WindowEvent::HoveredFile(_) => {
                if !self.shortcuts.hidden(quick_access::Shortcut::Files) {
                    let mut point = WinPoint { x: 0, y: 0 };
                    let mut bounds = WinRect { left: 0, top: 0, right: 0, bottom: 0 };
                    if unsafe { GetCursorPos(&mut point) != 0 && GetWindowRect(self.hwnd, &mut bounds) != 0 } {
                        self.file_side = if point.x < (bounds.left + bounds.right) / 2 { -1 } else { 1 };
                    }
                    if !self.file_hover { self.file_hover_started = Some(Instant::now()); }
                    self.file_hover = true;
                    self.kick();
                }
            }
            WindowEvent::HoveredFileCancelled => { self.file_hover = false; self.file_hover_started = None; self.kick(); }
            WindowEvent::DroppedFile(path) => {
                self.file_hover = false;
                self.file_hover_started = None;
                if !self.shortcuts.hidden(quick_access::Shortcut::Files) {
                    self.add_file_to_shelf(path);
                    if self.codex_reply_id.is_none() {
                        self.expanded = false;
                    }
                    self.page = 0; self.kick();
                }
            }
            WindowEvent::ScaleFactorChanged { mut inner_size_writer, .. } => {
                if let Some(layout) = self.window.as_ref()
                    .and_then(|window| window.current_monitor())
                    .as_ref()
                    .and_then(DisplayLayout::for_monitor)
                {
                    let _ = inner_size_writer.request_inner_size(layout.size);
                }
                self.display_dirty = true;
                self.kick();
            }
            WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
                self.display_dirty = true;
            }
            WindowEvent::CursorMoved { position, .. } => {
                let logical = self.display.logical_position(position);
                let previous = std::mem::replace(&mut self.cursor, logical);
                if let Some(start) = self.file_press {
                    if (logical.0 - start.0).hypot(logical.1 - start.1) >= 6.0 {
                        self.file_press = None;
                        if let Some(path) = self.dropped_files.first().cloned() {
                            unsafe { ReleaseCapture(); }
                            if shelf::drag_file(&path).is_err() {
                                self.search_status = Some(("Не удалось перетащить файл".into(), Instant::now()));
                            }
                            self.hovered = false;
                            self.kick();
                        }
                    }
                }
                if self.drag.is_some() {
                    self.set_drag_value(false);
                } else if (self.expanded || self.download_banner_hit.is_some() || self.updates.hit.is_some())
                    && self.hover_regions.changed(previous, self.cursor)
                {
                    self.hover_dirty = true;
                }
            }
            WindowEvent::MouseWheel { delta, .. }
                if !self.expanded && self.opening.value == 0.0 && self.hovered && !self.file_hover
                    && !self.shortcuts.hidden(quick_access::Shortcut::Volume) =>
            {
                let steps = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                    winit::event::MouseScrollDelta::PixelDelta(position) => (position.y / 40.0) as f32,
                };
                if steps.is_finite() && steps != 0.0 {
                    let points = (steps.abs() * 5.0).round().clamp(1.0, 25.0);
                    self.adjust_foreground_volume((points * steps.signum()) as i16);
                }
            }
            WindowEvent::MouseWheel { delta, .. }
                if self.expanded
                    && !self.updates.open
                    && !self.settings
                    && !self.windows_view
                    && !self.devices_view
                    && self.quick_view.is_none()
                    && self.opening.value >= 0.92
                    && self.drag.is_none() =>
            {
                let direction = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                    winit::event::MouseScrollDelta::PixelDelta(position) => position.y as f32,
                };
                if direction != 0.0 {
                    let panel = self.panel();
                    let target = if panel.master && row_hover(self.cursor, panel.top()) {
                        self.status.volume.map(|v| (Drag::Master, v.0))
                    } else if panel.brightness && row_hover(self.cursor, panel.brightness_top()) {
                        self.status.brightness.map(|v| (Drag::Brightness, v))
                    } else if panel.mixer_visible {
                        self.status
                            .sessions
                            .iter()
                            .skip(self.page * PAGE_SIZE)
                            .take(PAGE_SIZE)
                            .enumerate()
                            .find(|(i, _)| row_hover(self.cursor, panel.row(*i)))
                            .map(|(_, session)| (Drag::Session(session.id.clone()), session.volume))
                    } else {
                        None
                    };
                    if let Some((target, confirmed)) = target {
                        let current = self
                            .level(&target, Some(confirmed))
                            .unwrap_or(f32::from(confirmed) / 100.0);
                        let next = (current + direction.signum() * 0.05).clamp(0.0, 1.0);
                        let cursor = self.cursor;
                        self.cursor.0 = f64::from(LEFT + next * (TRACK_END - LEFT));
                        self.drag = Some(target);
                        self.sent_level = None;
                        self.set_drag_value(true);
                        self.drag = None;
                        self.sent_level = None;
                        self.cursor = cursor;
                    }
                }
            }
            WindowEvent::CursorEntered { .. } => {
                self.hovered = true;
                if !self.expanded {
                    self.kick();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.hovered = false;
                self.right_pressed_inside = false;
                let previous = std::mem::replace(&mut self.cursor, (-1000.0, -1000.0));
                if !self.expanded {
                    self.kick();
                } else if self.hover_regions.changed(previous, self.cursor) {
                    self.hover_dirty = true;
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                if !self.expanded && self.updates.hit.is_some_and(|rect| contains(rect, self.cursor)) {
                    self.open_update();
                    return;
                }
                if self.expanded && self.updates.open {
                    if self.opening.value >= 0.92 {
                        self.buttons.press(self.cursor);
                        if self.cursor.1 < HEADER_HEIGHT as f64 {
                            self.updates.close();
                        } else {
                            self.updates.click_panel(self.cursor, &self.font);
                        }
                        self.kick();
                    }
                    return;
                }
                if !self.expanded && self.discord_button_hit.is_some_and(|rect| contains(rect, self.cursor)) {
                    self.expanded = true;
                    self.activate_shortcut(quick_access::Shortcut::Discord);
                    self.kick();
                    return;
                }
                if !self.expanded && self.focus_hit.is_some_and(|rect| contains(rect, self.cursor)) {
                    self.expanded = true;
                    self.activate_shortcut(quick_access::Shortcut::Notifications);
                    self.focus_options_open = true;
                    return;
                }
                if !self.expanded && self.download_banner_hit.is_some_and(|rect| contains(rect, self.cursor)) {
                    if let Some(feedback) = &mut self.compact_feedback {
                        let now = Instant::now();
                        if now < feedback.expires {
                            match feedback.kind {
                                CompactFeedbackKind::Downloading(_) => {
                                    feedback.show_details = Some(feedback.download_dock_target(now) > 0.5);
                                    self.kick();
                                    return;
                                }
                                CompactFeedbackKind::Download(_) => {
                                    self.show_downloads();
                                    return;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                if !self.expanded && !self.file_hover && !self.dropped_files.is_empty()
                    && self.file_chip_hit.is_some_and(|hit| contains(hit, self.cursor))
                {
                    self.file_press = Some(self.cursor);
                    return;
                }
                if self.timer_edit.is_some()
                    && !contains(timer_value_rect(), self.cursor)
                    && !self.commit_timer_edit()
                {
                    self.kick();
                    return;
                }
                self.buttons.press(self.cursor);
                let y = self.cursor.1 as f32;
                let shortcut = if self.expanded && self.opening.value >= 0.92
                    && !self.settings && !self.windows_view && !self.devices_view && self.quick_view.is_none()
                {
                    self.shortcut_layout().0.into_iter().find_map(|(shortcut, rect)| {
                        contains(rect, self.cursor).then_some(shortcut)
                    })
                } else {
                    None
                };
                if let Some(shortcut) = shortcut {
                    self.activate_shortcut(shortcut);
                } else if y < 46.0
                    && self.expanded
                    && self.opening.value >= 0.92
                    && contains(devices_button(), self.cursor)
                    && self.devices_view
                {
                    self.devices_view = !self.devices_view;
                    self.output_page = 0;
                    self.input_page = 0;
                    self.finish_drag();
                    self.kick();
                } else if y < 46.0
                    && self.expanded
                    && self.opening.value >= 0.92
                    && contains(
                        if self.quick_view == Some(quick_access::Shortcut::Timer) {
                            button_rect(112.0, 7.0)
                        } else if self.quick_view == Some(quick_access::Shortcut::Notifications)
                            && self.codex_reply_id.is_some()
                        {
                            button_rect(CODEX_LEFT, 7.0)
                        } else {
                            windows_button()
                        },
                        self.cursor,
                    )
                    && !self.settings
                    && !self.devices_view
                    && (self.windows_view || self.quick_view.is_some())
                {
                    if !self.windows_view && self.quick_view.is_none() {
                        screen_search::start(
                            screen_search::Mode::Lens,
                            self.search_proxy.clone(),
                            self.search_tx.clone(),
                            self.search_busy.clone(),
                        );
                        self.kick();
                    } else if self.quick_view == Some(quick_access::Shortcut::Notifications)
                        && self.codex_reply_id.is_some()
                    {
                        self.close_codex_reply();
                        if !self.notifications_enabled {
                            self.quick_view = None;
                        }
                    } else if self.quick_view.is_some() {
                        self.close_codex_reply();
                        self.quick_view = None;
                        self.windows_view = false;
                    } else {
                        self.windows_view = !self.windows_view;
                    }
                    if self.windows_view {
                        self.windows = list_windows(self.hwnd);
                        let selected = target_window(self.hwnd);
                        let index = self
                            .windows
                            .iter()
                            .position(|&h| h == selected)
                            .unwrap_or(0);
                        if let Some(&hwnd) = self.windows.get(index) {
                            TARGET_WINDOW.store(hwnd as isize, Ordering::Relaxed);
                        }
                        self.window_page = index / WINDOW_PAGE_SIZE;
                    }
                    self.settings = false;
                    self.finish_drag();
                    self.kick();
                } else if self.expanded
                    && self.opening.value >= 0.92
                    && contains(
                        if self.quick_view == Some(quick_access::Shortcut::Timer) {
                            button_rect(336.0, 7.0)
                        } else if self.quick_view == Some(quick_access::Shortcut::Notifications)
                            && self.codex_reply_id.is_some()
                        {
                            button_rect(CODEX_RIGHT - BUTTON_SIZE, 7.0)
                        } else {
                            settings_button()
                        },
                        self.cursor,
                    )
                {
                    if self.quick_view == Some(quick_access::Shortcut::Notifications)
                        && self.codex_reply_id.is_some()
                    {
                        let claude = self.claude_reply_active;
                        self.close_codex_reply();
                        self.expanded = false;
                        self.open_assistant(claude);
                        self.kick();
                        return;
                    }
                    self.close_codex_reply();
                    self.settings = !self.settings;
                    self.music_styles_open = false;
                    self.devices_view = false;
                    self.windows_view = false;
                    self.quick_view = None;
                    if !self.settings && !self.shortcuts.has(quick_access::Shortcut::Windows) {
                        self.refresh_windows();
                    }
                    self.finish_drag();
                    self.kick();
                } else if y < HEADER_HEIGHT || !self.expanded {
                    self.expanded = !self.expanded;
                    if !self.expanded {
                        self.close_codex_reply();
                    }
                    if self.expanded && !self.shortcuts.has(quick_access::Shortcut::Windows) {
                        self.refresh_windows();
                    }
                    self.reduce = reduced_motion();
                    self.kick();
                } else if self.expanded && self.opening.value >= 0.92 {
                    let panel = self.panel();
                    if self.devices_view {
                        if contains(microphone_button(), self.cursor)
                            && self.status.microphone_muted.is_some()
                        {
                            let _ = self.commands.send(system_status::Command::ToggleMicrophone);
                        } else {
                            let outputs = self.status.outputs.as_deref().unwrap_or(&[]);
                            let inputs = self.status.inputs.as_deref().unwrap_or(&[]);
                            let out_top = device_output_top();
                            let in_top = device_input_top(outputs.len());
                            let (out_prev, out_next) = device_nav(out_top);
                            let (in_prev, in_next) = device_nav(in_top);
                            if device_pages(outputs.len()) > 1 && contains(out_prev, self.cursor) {
                                self.output_page = self.output_page.saturating_sub(1);
                            } else if device_pages(outputs.len()) > 1
                                && contains(out_next, self.cursor)
                            {
                                self.output_page =
                                    (self.output_page + 1).min(device_pages(outputs.len()) - 1);
                            } else if device_pages(inputs.len()) > 1
                                && contains(in_prev, self.cursor)
                            {
                                self.input_page = self.input_page.saturating_sub(1);
                            } else if device_pages(inputs.len()) > 1
                                && contains(in_next, self.cursor)
                            {
                                self.input_page =
                                    (self.input_page + 1).min(device_pages(inputs.len()) - 1);
                            } else {
                                for (devices, page, top) in [
                                    (outputs, self.output_page, out_top),
                                    (inputs, self.input_page, in_top),
                                ] {
                                    for (index, device) in devices
                                        .iter()
                                        .skip(page * DEVICE_PAGE_SIZE)
                                        .take(DEVICE_PAGE_SIZE)
                                        .enumerate()
                                    {
                                        if contains(device_row(top, index), self.cursor)
                                            && !device.selected
                                        {
                                            let _ = self.commands.send(
                                                system_status::Command::SelectDevice(
                                                    device.id.clone(),
                                                ),
                                            );
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    } else if self.windows_view {
                        let target = target_window(self.hwnd);
                        if contains(window_minimize_button(), self.cursor) {
                            window_action(target, false);
                        } else if contains(window_maximize_button(), self.cursor) {
                            window_action(target, true);
                        } else if self.windows.len() > WINDOW_PAGE_SIZE
                            && y >= window_list_footer(self.windows.len())
                        {
                            let (previous, next) =
                                page_buttons(window_list_footer(self.windows.len()));
                            if contains(previous, self.cursor) {
                                self.window_page = self.window_page.saturating_sub(1);
                            }
                            if contains(next, self.cursor) {
                                self.window_page = (self.window_page + 1)
                                    .min(self.windows.len().div_ceil(WINDOW_PAGE_SIZE) - 1);
                            }
                        } else {
                            for index in 0..WINDOW_PAGE_SIZE {
                                if contains(window_list_row(index), self.cursor) {
                                    if let Some(&hwnd) = self
                                        .windows
                                        .get(self.window_page * WINDOW_PAGE_SIZE + index)
                                    {
                                        if valid_target(hwnd, self.hwnd) {
                                            TARGET_WINDOW.store(hwnd as isize, Ordering::Relaxed);
                                        }
                                    }
                                    break;
                                }
                            }
                        }
                    } else if self.settings && self.music_styles_open {
                        if contains(music_style_back(), self.cursor) {
                            self.music_styles_open = false;
                        } else if contains(music_style_off(), self.cursor) {
                            self.set_music_mode(None);
                        } else if let Some(style) = MusicStyle::ALL.into_iter().enumerate()
                            .find_map(|(index, style)| contains(music_style_row(index), self.cursor).then_some(style))
                        {
                            self.set_music_mode(Some(style));
                        }
                    } else if self.settings {
                        let (settings_shortcuts, extra_rows_height) = self.shortcut_layout();
                        if contains(notifications_setting_row(), self.cursor) {
                            let enabled = !self.notifications_enabled;
                            if quick_access::set_notifications_enabled(enabled) {
                                self.notifications_enabled = enabled;
                                if self
                                    .notification_commands
                                    .send(notifications::Command::SetEnabled(enabled))
                                    .is_err()
                                {
                                    self.search_status = Some((
                                        "Не удалось обновить уведомления".into(),
                                        Instant::now(),
                                    ));
                                }
                                if !enabled {
                                    self.clear_notification_banner();
                                    self.codex_auto_id = None;
                                    if self.quick_view
                                        == Some(quick_access::Shortcut::Notifications)
                                        && self.codex_reply_id.is_none()
                                    {
                                        self.quick_view = None;
                                    }
                                }
                            } else {
                                self.search_status =
                                    Some(("Не удалось сохранить настройку".into(), Instant::now()));
                            }
                        } else if let Some((mode, _, _)) = renderer_buttons()
                            .into_iter().find(|&(_, rect, _)| contains(rect, self.cursor))
                        {
                            if mode != self.preferred_renderer {
                                if mode.save().is_ok() {
                                    self.preferred_renderer = mode;
                                } else {
                                    self.search_status = Some((
                                        "Не удалось сохранить настройку".into(), Instant::now(),
                                    ));
                                }
                            }
                        } else if self.preferred_renderer != self.renderer
                            && contains(renderer_restart_button(), self.cursor)
                        {
                            if restart_for_renderer().is_ok() {
                                log_island_exit("renderer restart", None);
                                el.exit();
                            } else {
                                self.search_status = Some((
                                    "Не удалось перезапустить островок".into(), Instant::now(),
                                ));
                            }
                        } else if let Some((language, _, _)) = ocr_language_buttons()
                            .into_iter().find(|&(_, rect, _)| contains(rect, self.cursor))
                        {
                            if language != self.ocr_language {
                                if language.save().is_ok() {
                                    self.ocr_language = language;
                                } else {
                                    self.search_status = Some((
                                        "Не удалось сохранить язык OCR".into(), Instant::now(),
                                    ));
                                }
                            }
                        } else if contains(autostart_row(), self.cursor) {
                            let enabled = !self.autostart_enabled;
                            match autostart::set_enabled(enabled) {
                                Ok(()) => self.autostart_enabled = enabled,
                                Err(_) => self.search_status =
                                    Some(("Не удалось изменить автозапуск".into(), Instant::now())),
                            }
                        } else if contains(placement_button(), self.cursor) {
                            self.settings_placement_open = !self.settings_placement_open;
                            self.reorder_selected = None;
                        } else if let Some(shortcut) = settings_shortcuts.into_iter()
                            .find_map(|(shortcut, rect)| (self.settings_placement_open
                                && contains(shortcut_preview_rect(rect), self.cursor)).then_some(shortcut))
                        {
                            if !self.shortcuts.has(shortcut) {
                                self.reorder_selected = None;
                                self.shortcuts.toggle(shortcut);
                            } else if let Some(first) = self.reorder_selected.take() {
                                if first != shortcut {
                                    let mut order = self.shortcut_order.clone();
                                    if let (Some(a), Some(b)) = (order.iter().position(|&s| s == first),
                                        order.iter().position(|&s| s == shortcut)) {
                                        order.swap(a, b);
                                        if quick_access::save_order(&order) { self.shortcut_order = order; }
                                        else { self.search_status = Some(("Не удалось сохранить порядок".into(), Instant::now())); }
                                    }
                                }
                            } else { self.reorder_selected = Some(shortcut); }
                        } else if let Some(shortcut) = quick_access::Shortcut::ALL
                            .into_iter()
                            .enumerate()
                            .find_map(|(index, shortcut)| {
                                (self.settings_placement_open
                                    && contains(shortcut_setting_row(index, extra_rows_height), self.cursor))
                                .then_some(shortcut)
                            })
                        {
                            self.reorder_selected = None;
                            let tile = shortcut_setting_row(
                                quick_access::Shortcut::ALL
                                    .iter()
                                    .position(|&item| item == shortcut)
                                    .unwrap(),
                                extra_rows_height,
                            );
                            if contains(shortcut_visibility_button(tile), self.cursor) {
                                let changed = self.shortcuts.toggle_hidden(shortcut);
                                if !changed {
                                    self.search_status = Some(("Не удалось изменить видимость функции".into(), Instant::now()));
                                }
                                if changed && shortcut == quick_access::Shortcut::Notifications
                                    && self.shortcuts.hidden(shortcut)
                                {
                                    self.clear_notification_banner();
                                }
                                if changed && shortcut == quick_access::Shortcut::ScreenTranslate
                                    && self.shortcuts.hidden(shortcut)
                                {
                                    screen_translation::stop_live();
                                }
                                if changed && shortcut == quick_access::Shortcut::Discord {
                                    if self.shortcuts.hidden(shortcut) {
                                        self.discord_local = None;
                                        self.discord_call = None;
                                        self.discord = None;
                                        self.discord_snapshot = None;
                                    } else {
                                        self.discord_local = Some(discord_local::Observer::start(
                                            self.search_proxy.clone(), self.search_tx.clone(),
                                        ));
                                    }
                                }
                                if changed && shortcut == quick_access::Shortcut::Clipboard {
                                    let enabled = !self.shortcuts.hidden(shortcut);
                                    self.clipboard_enabled.store(enabled, Ordering::Relaxed);
                                    if !enabled { if let Ok(mut history) = self.clipboard_history.lock() { history.entries.clear(); } }
                                }
                                if changed
                                    && shortcut == quick_access::Shortcut::ScreenMirror
                                    && self.shortcuts.hidden(shortcut)
                                {
                                    self.stop_airplay();
                                }
                                if changed
                                    && shortcut == quick_access::Shortcut::Assistants
                                    && self.shortcuts.hidden(shortcut)
                                {
                                    if let Some((request, _)) = self.claude_pending.take() {
                                        let _ = request.reply.send(None);
                                    }
                                }
                            } else if contains(shortcut_quick_button(tile), self.cursor) {
                                if !self.shortcuts.toggle_quick_access(shortcut) {
                                    self.search_status = Some(("Не удалось изменить быстрый доступ".into(), Instant::now()));
                                } else if shortcut == quick_access::Shortcut::Windows
                                    && !self.shortcuts.in_quick_access(shortcut)
                                {
                                    self.refresh_windows();
                                }
                            }
                        } else if contains(music_setting_rows().1, self.cursor) {
                            self.music_styles_open = true;
                        } else if contains(music_setting_rows().0, self.cursor) {
                            let next = !self.lyrics_enabled;
                            if lyrics::set_enabled(next) {
                                self.lyrics_enabled = next;
                            }
                        } else if contains(account_button(), self.cursor) {
                            match &self.spotify_state {
                                spotify::State::Disconnected | spotify::State::Error(_) => {
                                    let _ = self.spotify_tx.send(spotify::Action::Connect);
                                }
                                spotify::State::Connecting { url, .. } => {
                                    self.spotify_link_copied = copy_link(self.hwnd, url);
                                }
                                spotify::State::Ready { .. } | spotify::State::Unavailable(_) => {
                                    let _ = self.spotify_tx.send(spotify::Action::Disconnect);
                                }
                            }
                        }
                    } else if let Some(view) = self.quick_view {
                        use quick_access::Shortcut;
                        match view {
                            Shortcut::ScreenTranslate => {
                                if let Some((mode, _, _)) = translation_buttons().into_iter()
                                    .find(|&(_, rect, _)| contains(rect, self.cursor))
                                {
                                    self.expanded = false;
                                    screen_search::start(
                                        screen_search::Mode::Translate(mode),
                                        self.search_proxy.clone(),
                                        self.search_tx.clone(),
                                        self.search_busy.clone(),
                                    );
                                }
                            }
                            Shortcut::Discord => {
                                self.click_discord();
                            }
                            Shortcut::ScreenMirror => {
                                if contains(airplay_power_button(), self.cursor) {
                                    self.toggle_airplay();
                                } else if contains(airplay_autostart_row(), self.cursor) {
                                    let enabled = !self.airplay_autostart;
                                    if airplay::set_autostart(enabled).is_ok() {
                                        self.airplay_autostart = enabled;
                                        if enabled && self.airplay.is_none() {
                                            self.start_airplay();
                                        }
                                    } else {
                                        self.search_status = Some(("Не удалось сохранить настройку AirPlay".into(), Instant::now()));
                                    }
                                }
                            }
                            Shortcut::Files if contains(downloads_tab_button(), self.cursor) => {
                                self.downloads_view = !self.downloads_view;
                                if self.downloads_view {
                                    self.pending_downloads.clear();
                                }
                                self.page = 0;
                            }
                            Shortcut::Files if self.downloads_view => {
                                let len = self.recent_downloads.len();
                                let pages = len.div_ceil(4).max(1);
                                self.page = self.page.min(pages - 1);
                                let (previous, next) = page_buttons(shelf_footer(len));
                                if pages > 1 && contains(previous, self.cursor) {
                                    self.page = self.page.saturating_sub(1);
                                } else if pages > 1 && contains(next, self.cursor) {
                                    self.page = (self.page + 1).min(pages - 1);
                                } else {
                                    for (i, path) in self.recent_downloads.iter().skip(self.page * 4).take(4).enumerate() {
                                        let (open, reveal) = download_actions(shelf_row(i));
                                        let reveal_file = contains(reveal, self.cursor);
                                        if reveal_file || contains(open, self.cursor) {
                                            let path = path.clone();
                                            let tx = self.search_tx.clone();
                                            let proxy = self.search_proxy.clone();
                                            std::thread::spawn(move || {
                                                let ok = if reveal_file {
                                                    downloads::show_in_folder(&path)
                                                } else {
                                                    shelf::open_file(&path)
                                                };
                                                if !ok {
                                                    let _ = tx.send("Файл недоступен".into());
                                                    let _ = proxy.send_event(());
                                                }
                                            });
                                            break;
                                        }
                                    }
                                }
                            }
                            Shortcut::Clipboard | Shortcut::Files => {
                                let len = if view == Shortcut::Clipboard { self.clipboard_history.lock().map(|h| h.entries.len()).unwrap_or(0) } else { self.dropped_files.len() };
                                let pages = len.div_ceil(4).max(1);
                                self.page = self.page.min(pages - 1);
                                let (previous, next) = page_buttons(shelf_footer(len));
                                if pages > 1 && contains(previous, self.cursor) { self.page = self.page.saturating_sub(1); }
                                else if pages > 1 && contains(next, self.cursor) { self.page = (self.page + 1).min(pages - 1); }
                                else {
                                    for i in 0..4 {
                                        let row = shelf_row(i);
                                        let index = self.page * 4 + i;
                                        if index >= len || !contains(row, self.cursor) { continue; }
                                        let remove = trailing_button(row.right, row.top, 0);
                                        if view == Shortcut::Clipboard {
                                            if let Ok(mut history) = self.clipboard_history.lock() {
                                                if contains(remove, self.cursor) { history.entries.remove(index); }
                                                else if !copy_link(self.hwnd, &history.entries[index]) { self.search_status = Some(("Буфер занят".into(), Instant::now())); }
                                            }
                                        } else if contains(remove, self.cursor) {
                                            self.dropped_files.remove(index);
                                            if index == 0 {
                                                self.file_icon = None;
                                                self.file_icon_visibility.value = 0.0;
                                                self.file_icon_visibility.velocity = 0.0;
                                                if let Some(path) = self.dropped_files.first() { let _ = self.file_icon_tx.send(path.clone()); }
                                            }
                                        }
                                        else if contains(trailing_button(row.right, row.top, 2), self.cursor) {
                                            if copy_link(self.hwnd, &self.dropped_files[index].to_string_lossy()) { self.search_status = Some(("Путь скопирован".into(), Instant::now())); }
                                            else { self.search_status = Some(("Буфер занят".into(), Instant::now())); }
                                        } else if contains(trailing_button(row.right, row.top, 1), self.cursor) {
                                            if !shelf::put_files(&self.dropped_files[index..index+1]) { self.search_status = Some(("Буфер занят".into(), Instant::now())); }
                                        } else if !shelf::open_file(&self.dropped_files[index]) { self.search_status = Some(("Не удалось открыть".into(), Instant::now())); }
                                        break;
                                    }
                                }
                            }
                            Shortcut::Notifications => {
                                if self.codex_reply_id.is_some() {
                                    if !self.codex_reply_busy {
                                        if let Some(question) = self.codex_question.clone() {
                                            if let Some(layout) =
                                                codex_reply_layout(&self.font, &question)
                                            {
                                                if contains(layout.send, self.cursor) {
                                                    self.send_codex_reply();
                                                } else if layout
                                                    .input
                                                    .is_some_and(|rect| contains(rect, self.cursor))
                                                {
                                                    self.codex_choice = None;
                                                    self.codex_editing = true;
                                                    if let Some(window) = &self.window {
                                                        window.focus_window();
                                                    }
                                                } else {
                                                    for index in 0..question.options.len() {
                                                        if contains(
                                                            codex_option_rect(&layout, index),
                                                            self.cursor,
                                                        ) {
                                                            self.codex_choice = Some(index);
                                                            self.codex_input.clear();
                                                            self.codex_editing = false;
                                                            break;
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                } else if contains(notification_focus_button(), self.cursor) {
                                    self.focus_options_open = !self.focus_options_open;
                                } else if self.focus_options_open && (0..2).any(|i| contains(notification_focus_preset(i), self.cursor)) {
                                    let now = Instant::now();
                                    if self.focus.active() {
                                        if contains(notification_focus_preset(1), self.cursor) {
                                            self.focus.stop(now);
                                        }
                                    } else {
                                        let minutes = if contains(notification_focus_preset(0), self.cursor) { 25 } else { 50 };
                                        self.focus.start(now, minutes);
                                        self.clear_notification_banner();
                                        self.focus_options_open = false;
                                        self.expanded = false;
                                    }
                                } else if contains(notification_clear_button(), self.cursor) {
                                    if self.notification_access == Some(true)
                                        && !self.notification_items.is_empty()
                                        && !self.notification_clear_pending
                                    {
                                        if self.notification_commands.send(notifications::Command::ClearAll).is_ok() {
                                            self.notification_clear_pending = true;
                                        } else {
                                            self.search_status = Some((
                                                "Не удалось очистить уведомления".into(), Instant::now(),
                                            ));
                                        }
                                    }
                                } else {
                                    let pages = self
                                        .notification_items
                                        .len()
                                        .div_ceil(NOTIFICATION_PAGE_SIZE)
                                        .max(1);
                                    for index in 0..NOTIFICATION_PAGE_SIZE {
                                        let row = notification_row(index);
                                        if contains(row, self.cursor) {
                                            if let Some(item) = self
                                                .notification_items
                                                .get(self.page * NOTIFICATION_PAGE_SIZE + index)
                                                .cloned()
                                            {
                                                if contains(
                                                    notification_remove_button(row),
                                                    self.cursor,
                                                ) {
                                                    let _ = self.notification_commands.send(
                                                        notifications::Command::Remove(item.id),
                                                    );
                                                } else if !item.app_id.is_empty() {
                                                    let _ = self.notification_commands.send(
                                                        notifications::Command::Open {
                                                            id: item.id,
                                                            app_id: item.app_id,
                                                        },
                                                    );
                                                }
                                            }
                                            break;
                                        }
                                    }
                                    if pages > 1 {
                                        let (previous, next) = page_buttons(notification_footer(
                                            self.notification_items.len(),
                                        ));
                                        if contains(previous, self.cursor) {
                                            self.page = self.page.saturating_sub(1);
                                        } else if contains(next, self.cursor) {
                                            self.page = (self.page + 1).min(pages - 1);
                                        }
                                    }
                                }
                            }
                            Shortcut::Volume
                                if self.status.volume.is_some()
                                    && (slider_panel_top()..slider_panel_top() + ROW).contains(&y) =>
                            {
                                self.activate_row(
                                    slider_panel_top(),
                                    Drag::Master,
                                    system_status::Command::ToggleMute,
                                )
                            }
                            Shortcut::Brightness
                                if self.status.brightness.is_some()
                                    && row_hover(self.cursor, slider_panel_top()) =>
                            {
                                self.drag = Some(Drag::Brightness)
                            }
                            Shortcut::Mixer => {
                                let footer = quick_mixer_footer(panel.sessions);
                                if panel.pages() > 1 && y >= footer {
                                    let (previous, next) = page_buttons(footer);
                                    if contains(previous, self.cursor) {
                                        self.page = self.page.saturating_sub(1);
                                    }
                                    if contains(next, self.cursor) {
                                        self.page = (self.page + 1).min(panel.pages() - 1);
                                    }
                                } else {
                                    for index in 0..PAGE_SIZE {
                                        let top = quick_mixer_row(index);
                                        if (top..top + ROW).contains(&y) {
                                            if let Some(session) = self
                                                .status
                                                .sessions
                                                .get(self.page * PAGE_SIZE + index)
                                            {
                                                let id = session.id.clone();
                                                self.activate_row(
                                                    top,
                                                    Drag::Session(id.clone()),
                                                    system_status::Command::ToggleSession(id),
                                                );
                                            }
                                            break;
                                        }
                                    }
                                }
                            }
                            Shortcut::Assistants => {
                                for (index, shortcut) in self.shortcuts.assistants().enumerate() {
                                    let row = assistant_row(index);
                                    if !contains(row, self.cursor) { continue; }
                                    let claude = shortcut == Shortcut::Claude;
                                    let request_ready = !self.shortcuts.hidden(shortcut) && if claude {
                                        self.claude_pending.is_some()
                                    } else {
                                        self.codex_pending_question.is_some()
                                    };
                                    if request_ready && !contains(assistant_open_button(row), self.cursor) {
                                        self.activate_shortcut(shortcut);
                                    } else {
                                        self.open_assistant(claude);
                                    }
                                    break;
                                }
                            }
                            Shortcut::Timer => {
                                if contains(timer_tab(0), self.cursor) {
                                    self.timers.mode = timers::Mode::Timer;
                                } else if contains(timer_tab(1), self.cursor) {
                                    self.timers.mode = timers::Mode::Stopwatch;
                                } else if self.timers.mode == timers::Mode::Timer
                                    && !self.timers.running()
                                    && contains(timer_value_rect(), self.cursor)
                                {
                                    if self.timer_edit.is_none() {
                                        self.timer_edit = Some(String::new());
                                    }
                                } else {
                                    let buttons = timer_buttons(self.timers.mode);
                                    if self.timers.mode == timers::Mode::Timer
                                        && contains(buttons[0], self.cursor)
                                    {
                                        self.timers.adjust_minutes(-1);
                                    } else if self.timers.mode == timers::Mode::Timer
                                        && contains(buttons[1], self.cursor)
                                    {
                                        self.timers.adjust_minutes(1);
                                    } else if contains(buttons[2], self.cursor) {
                                        self.timers.toggle(Instant::now());
                                    } else if contains(buttons[3], self.cursor) {
                                        self.timers.reset();
                                    }
                                }
                            }
                            Shortcut::Music => {
                                if !self.shortcuts.hidden(quick_access::Shortcut::Spotify)
                                    && contains(button_rect(260.0, PANEL_TOP + 28.0), self.cursor)
                                    && matching_spotify_track(
                                        self.track.as_ref(),
                                        &self.spotify_state,
                                    )
                                {
                                    if let spotify::State::Ready {
                                        uri: Some(uri),
                                        saved: Some(saved),
                                        ..
                                    } = &self.spotify_state
                                    {
                                        let _ =
                                            self.spotify_tx.send(spotify::Action::ToggleSaved {
                                                uri: uri.clone(),
                                                saved: *saved,
                                            });
                                    }
                                } else if (PANEL_TOP + 68.0..PANEL_TOP + 94.0).contains(&y)
                                    && (LEFT..RIGHT).contains(&(self.cursor.0 as f32))
                                {
                                    if let Some(track) = &self.track {
                                        if track.seekable && track.end > track.start {
                                            let fraction = ((self.cursor.0 as f32 - LEFT)
                                                / (RIGHT - LEFT))
                                                .clamp(0.0, 1.0);
                                            let position = track.start
                                                + ((track.end - track.start) as f64
                                                    * fraction as f64)
                                                    as i64;
                                            let _ =
                                                self.media_tx.send(media::Action::Seek(position));
                                        }
                                    }
                                } else {
                                    for (action, x) in [
                                        (media::Action::Previous, 300.0),
                                        (media::Action::Toggle, 340.0),
                                        (media::Action::Next, 380.0),
                                    ] {
                                        if contains(button_rect(x, PANEL_TOP + 28.0), self.cursor) {
                                            let _ = self.media_tx.send(action);
                                            break;
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    } else if self.click_more_tools(panel.height()) {
                    } else if panel.inline_windows && y >= panel.content_height() {
                        if panel.windows_count > 2 && y >= panel.inline_windows_footer() {
                            let (previous, next) = page_buttons(panel.inline_windows_footer());
                            if contains(previous, self.cursor) {
                                self.window_page = self.window_page.saturating_sub(1);
                            }
                            if contains(next, self.cursor) {
                                self.window_page =
                                    (self.window_page + 1).min(panel.windows_count.div_ceil(2) - 1);
                            }
                        } else {
                            for index in 0..2 {
                                let row = panel.inline_windows_row(index);
                                if contains(row, self.cursor) {
                                    if let Some(&hwnd) =
                                        self.windows.get(self.window_page * 2 + index)
                                    {
                                        if valid_target(hwnd, self.hwnd) {
                                            TARGET_WINDOW.store(hwnd as isize, Ordering::Relaxed);
                                            let (minimize, maximize) = inline_window_buttons(row);
                                            if contains(minimize, self.cursor) {
                                                window_action(hwnd, false);
                                            } else if contains(maximize, self.cursor) {
                                                window_action(hwnd, true);
                                            }
                                        }
                                    }
                                    break;
                                }
                            }
                        }
                    } else if panel.media
                        && !self.shortcuts.hidden(quick_access::Shortcut::Spotify)
                        && contains(button_rect(260.0, panel.base() + 12.0), self.cursor)
                        && matching_spotify_track(self.track.as_ref(), &self.spotify_state)
                    {
                        if let spotify::State::Ready {
                            uri: Some(uri),
                            saved: Some(saved),
                            ..
                        } = &self.spotify_state
                        {
                            let _ = self.spotify_tx.send(spotify::Action::ToggleSaved {
                                uri: uri.clone(),
                                saved: *saved,
                            });
                        }
                    } else if panel.media
                        && (panel.base() + 49.0..panel.base() + 75.0).contains(&y)
                        && (LEFT..RIGHT).contains(&(self.cursor.0 as f32))
                    {
                        if let Some(track) = &self.track {
                            if track.seekable && track.end > track.start {
                                let fraction = ((self.cursor.0 as f32 - LEFT) / (RIGHT - LEFT))
                                    .clamp(0.0, 1.0);
                                let position = track.start
                                    + ((track.end - track.start) as f64 * fraction as f64) as i64;
                                let _ = self.media_tx.send(media::Action::Seek(position));
                            }
                        }
                    } else if panel.media && (panel.base() + 12.0..panel.base() + 44.0).contains(&y)
                    {
                        for (action, x) in [
                            (media::Action::Previous, 300.0),
                            (media::Action::Toggle, 340.0),
                            (media::Action::Next, 380.0),
                        ] {
                            if contains(button_rect(x, panel.base() + 12.0), self.cursor) {
                                let _ = self.media_tx.send(action);
                                break;
                            }
                        }
                    } else if panel.master
                        && self.status.volume.is_some()
                        && (panel.top()..panel.top() + ROW).contains(&y)
                    {
                        self.activate_row(
                            panel.top(),
                            Drag::Master,
                            system_status::Command::ToggleMute,
                        );
                    } else if panel.brightness && row_hover(self.cursor, panel.brightness_top()) {
                        self.drag = Some(Drag::Brightness);
                    } else if panel.mixer_visible && panel.pages() > 1 && y >= panel.footer() {
                        let (previous, next) = page_buttons(panel.footer());
                        if contains(previous, self.cursor) {
                            self.page = self.page.saturating_sub(1);
                        }
                        if contains(next, self.cursor) {
                            self.page = (self.page + 1).min(panel.pages() - 1);
                        }
                    } else if panel.mixer_visible {
                        for index in 0..PAGE_SIZE {
                            let top = panel.row(index);
                            if !(top..top + ROW).contains(&y) {
                                continue;
                            }
                            if let Some(session) =
                                self.status.sessions.get(self.page * PAGE_SIZE + index)
                            {
                                let id = session.id.clone();
                                self.activate_row(
                                    top,
                                    Drag::Session(id.clone()),
                                    system_status::Command::ToggleSession(id),
                                );
                            }
                            break;
                        }
                    }
                    if self.drag.is_some() {
                        self.set_drag_value(true);
                    }
                    self.window.as_ref().unwrap().request_redraw();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                if self.file_press.take().is_some() {
                    self.settings = false; self.windows_view = false; self.devices_view = false;
                    self.quick_view = Some(quick_access::Shortcut::Files);
                    self.downloads_view = false;
                    self.expanded = true; self.page = 0;
                }
                self.buttons.release();
                self.finish_drag();
                self.kick();
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                self.right_pressed_inside = self.hovered;
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Right,
                ..
            } => {
                if std::mem::take(&mut self.right_pressed_inside) && self.hovered {
                    log_island_exit("right click inside the island", None);
                    el.exit();
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed() && self.codex_editing && !self.codex_reply_busy =>
            {
                match &event.logical_key {
                    Key::Named(NamedKey::Escape) => self.codex_editing = false,
                    Key::Named(NamedKey::Enter) => self.send_codex_reply(),
                    Key::Named(NamedKey::Backspace) => {
                        self.codex_input.pop();
                    }
                    Key::Character(text) if text.chars().all(|ch| !ch.is_control()) => {
                        let candidate = format!("{}{}", self.codex_input, text);
                        let mut font = self.font.clone();
                        font.set_size(12.0);
                        let fits = self
                            .codex_question
                            .as_ref()
                            .and_then(|q| codex_reply_layout(&self.font, q))
                            .and_then(|l| l.input)
                            .is_some_and(|input| {
                                wrap_reply_input(&font, &candidate, input.width() - 20.0, 3)
                                    .is_some()
                            });
                        if fits && candidate.chars().count() <= 1000 {
                            self.codex_input = candidate;
                        }
                    }
                    _ => {}
                }
                self.kick();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed() && self.timer_edit.is_some() =>
            {
                match &event.logical_key {
                    Key::Named(NamedKey::Escape) => {
                        self.timer_edit = None;
                    }
                    Key::Named(NamedKey::Enter) => {
                        self.commit_timer_edit();
                    }
                    Key::Named(NamedKey::Backspace) => {
                        if let Some(value) = &mut self.timer_edit {
                            value.pop();
                        }
                    }
                    Key::Character(text) if text.chars().all(|ch| ch.is_ascii_digit()) => {
                        if let Some(value) = &mut self.timer_edit {
                            for ch in text.chars() {
                                if value.len() < 3 {
                                    value.push(ch);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                self.kick();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed()
                    && event.logical_key == Key::Named(NamedKey::Escape) =>
            {
                if self.quick_view == Some(quick_access::Shortcut::Notifications)
                    && self.codex_reply_id.is_some()
                {
                    self.close_codex_reply();
                } else if self.updates.open {
                    self.updates.close();
                } else if self.settings
                    || self.windows_view
                    || self.devices_view
                    || self.quick_view.is_some()
                {
                    self.settings = false;
                    self.windows_view = false;
                    self.devices_view = false;
                    self.quick_view = None;
                    if !self.shortcuts.has(quick_access::Shortcut::Windows) {
                        self.refresh_windows();
                    }
                } else {
                    self.expanded = false;
                }
                self.finish_drag();
                self.kick();
            }
            WindowEvent::Focused(false) => {
                self.right_pressed_inside = false;
                self.timer_edit = None;
                self.codex_editing = false;
                self.buttons.release();
                self.finish_drag();
                self.kick();
            }
            WindowEvent::RedrawRequested => self.render(),
            _ => {}
        }
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let now = Instant::now();
        let interval = Duration::from_secs(1);
        if self.window.is_some()
            && (self.display_dirty || self.last_visibility_check.is_none_or(|last| now.duration_since(last) >= interval))
        {
            self.sync_display();
            // A covered window may not receive a redraw until its z-order is restored.
            keep_island_above_normal_windows(self.hwnd);
            self.last_visibility_check = Some(now);
        }
        self.poll_airplay(now);
        if self.updates.restart_if_ready(now) {
            el.exit();
            return;
        }
        if let Some(w) = &self.window {
            if let Some(retry) = self.renderer_retry {
                if now >= retry {
                    w.request_redraw();
                }
                el.set_control_flow(ControlFlow::WaitUntil(retry.max(now + self.frame)));
                return;
            }
            let order_deadline = self.last_visibility_check.unwrap_or(now) + interval;
            let playing = !self.expanded
                && !self.reduce
                && self.track.as_ref().is_some_and(|track| track.playing);
            let download_animating = !self.expanded && !self.reduce && !self.file_hover
                && self.compact_feedback.as_ref().is_some_and(|feedback| {
                    matches!(feedback.kind, CompactFeedbackKind::Downloading(_))
                });
            let music_animating = !self.reduce && self.music_mode.is_some()
                && !self.shortcuts.hidden(quick_access::Shortcut::Music)
                && self.track.as_ref().is_some_and(|track| track.playing)
                && ((!self.expanded && self.file_hover_visibility.value < 0.999
                        && self.music_mode_visibility.value > 0.001)
                    || (self.expanded && !self.settings
                        && self.quick_view.is_none()
                        && !self.devices_view && !self.windows_view
                        && self.backdrop_visibility.value > 0.001));
            let delay = if self.moving || self.hover_dirty || music_animating {
                self.frame
            } else if playing || download_animating {
                Duration::from_millis(33)
            } else if self.notification.is_some() || self.timers.any_running() || self.focus.visible(now) {
                Duration::from_millis(200)
            } else {
                Duration::from_secs(1)
            };
            let mut deadline = self.last + delay;
            if let Some(feedback) = &self.compact_feedback {
                let fade = feedback.expires - FEEDBACK_OUT;
                let wake = if !self.reduce && self.last < fade { fade } else { feedback.expires };
                deadline = deadline.min(wake);
                if matches!(feedback.kind, CompactFeedbackKind::Downloading(_)) {
                    let dock_start = feedback.started + DOWNLOAD_START_HOLD;
                    if feedback.show_details.is_none() && self.last < dock_start {
                        deadline = deadline.min(dock_start);
                    }
                }
            }
            if now >= deadline {
                w.request_redraw();
                // A deferred paint must not keep the event loop waiting on a past deadline.
                deadline = now + delay;
            }
            let deadline = deadline.min(order_deadline);
            let deadline = self.updates.deadline().filter(|due| *due > now)
                .map_or(deadline, |due| deadline.min(due));
            el.set_control_flow(ControlFlow::WaitUntil(
                self.airplay_check_at.map_or(deadline, |due| deadline.min(due)),
            ));
        }
    }
}
fn restart_for_renderer() -> std::io::Result<()> {
    std::process::Command::new(std::env::current_exe()?)
        .arg("--renderer-restart")
        .arg(std::process::id().to_string())
        .spawn()
        .map(|_| ())
}

fn wait_for_previous_instance(pid: u32) -> bool {
    use windows::Win32::{
        Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_ACCESS_RIGHTS},
    };
    // SYNCHRONIZE is the only right needed by WaitForSingleObject.
    const SYNCHRONIZE: PROCESS_ACCESS_RIGHTS = PROCESS_ACCESS_RIGHTS(0x0010_0000);
    unsafe {
        match OpenProcess(SYNCHRONIZE, false, pid) {
            Ok(process) => {
                let result = WaitForSingleObject(process, 10_000);
                let _ = CloseHandle(process);
                result == WAIT_OBJECT_0
            }
            Err(error) => error.code() == windows::core::HRESULT::from_win32(ERROR_INVALID_PARAMETER.0),
        }
    }
}

fn log_island_exit(reason: &str, location: Option<&std::panic::Location<'_>>) {
    use std::io::Write;

    let Some(local) = std::env::var_os("LOCALAPPDATA") else { return };
    let dir = std::path::PathBuf::from(local).join("WindowIsland").join("logs");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let Ok(mut log) = std::fs::OpenOptions::new().create(true).append(true)
        .open(dir.join("island-exit.log")) else { return };
    let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_secs();
    let pid = std::process::id();
    if let Some(location) = location {
        let _ = writeln!(log, "{seconds} pid={pid} {reason} at {location}");
    } else {
        let _ = writeln!(log, "{seconds} pid={pid} {reason}");
    }
}

struct InstanceLock(windows::Win32::Foundation::HANDLE);

impl InstanceLock {
    fn acquire() -> windows::core::Result<Option<Self>> {
        use windows::{core::w, Win32::{
            Foundation::{GetLastError, ERROR_ALREADY_EXISTS},
            System::Threading::CreateMutexW,
        }};
        unsafe {
            let handle = CreateMutexW(None, false, w!("Local\\WindowIsland.Desktop.Instance"))?;
            let exists = GetLastError() == ERROR_ALREADY_EXISTS;
            let lock = Self(handle);
            Ok((!exists).then_some(lock))
        }
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

fn main() {
    if std::env::args().any(|arg| arg == "--claude-hook") {
        claude_hook::client();
        return;
    }
    let mut args = std::env::args().skip(1);
    let command = args.next();
    if command.as_deref() == Some("--apply-release") {
        if let Some((id, pid)) = args.next().zip(args.next().and_then(|value| value.parse::<u32>().ok())) {
            if let Err(error) = updates::apply_release(&id, pid) {
                log_island_exit(&error.to_string(), None);
            }
        }
        return;
    }
    if matches!(command.as_deref(), Some("--renderer-restart" | "--preview-update-notes"))
        && !args.next().and_then(|pid| pid.parse::<u32>().ok())
            .is_some_and(wait_for_previous_instance)
    {
        log_island_exit("restart timed out waiting for the previous process", None);
        return;
    }
    let _instance = match InstanceLock::acquire() {
        Ok(Some(instance)) => instance,
        Ok(None) => return,
        Err(error) => {
            log_island_exit(&format!("startup lock unavailable: {}", error.code()), None);
            return;
        }
    };
    let notice = match command.as_deref() {
        Some("--updated" | "--update-failed") => args.next().and_then(|id| {
            updates::take_notice(&id, command.as_deref() == Some("--updated"))
        }),
        _ => None,
    };
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log_island_exit("Rust panic", info.location());
        previous_hook(info);
    }));
    let el = match EventLoop::<()>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(error) => {
            log_island_exit(&format!("event loop initialization failed: {error}"), None);
            return;
        }
    };
    let mut app = App::new(el.create_proxy());
    if let Some(notice) = notice {
        app.updates.restore(notice);
        app.expanded = true;
    } else if command.as_deref() == Some("--preview-update") {
        app.updates.enable_preview();
    } else if command.as_deref() == Some("--preview-update-notes") {
        app.updates.restore(updates::ResultNotice::Installed(updates::Release::preview()));
        app.expanded = true;
    }
    if let Err(error) = el.run_app(&mut app) {
        log_island_exit(&format!("event loop failed: {error}"), None);
    }
}

#[cfg(test)]
mod memory_probe;

#[cfg(test)]
mod layout_tests {
    #[test]
    fn drag_hover_and_drop_use_distinct_animation_targets() {
        assert_eq!(file_hover_geometry(240.0, 46.0, 0.0), (240.0, 46.0));
        assert_eq!(file_hover_geometry(240.0, 46.0, 1.0), (340.0, 90.0));
        assert_eq!(file_hover_geometry(340.0, 94.0, 1.0), (440.0, 138.0));
        assert_eq!(file_animation_targets(false, false, true, false, false), (1.0, 0.0));
        assert_eq!(file_animation_targets(false, false, false, true, false), (0.0, 1.0));
        assert_eq!(file_animation_targets(false, false, true, true, false), (1.0, 0.0));
        assert_eq!(file_animation_targets(false, false, false, false, false), (0.0, 0.0));
        assert_eq!(file_animation_targets(false, true, true, true, false), (0.0, 0.0));
        assert_eq!(file_animation_targets(true, false, false, true, false), (0.0, 0.0));
        // A banner temporarily takes the file's space without removing the file.
        assert_eq!(file_animation_targets(false, false, false, true, true), (0.0, 0.0));
        assert_eq!(file_animation_targets(false, false, true, true, true), (1.0, 0.0));
    }
    #[test]
    fn combined_island_extensions_fit_the_render_surface() {
        for base in [240.0, 340.0, 380.0, 400.0, 448.0, 480.0] {
            for step in 0..=1000 {
                let t = step as f32 / 1000.0;
                for side in [-1, 1] {
                    let update = updates_ui::SIDE * t;
                    let discord = DISCORD_SIDE_WIDTH * t;
                    let reserved = update + discord;
                    let (base, left, with_file, width) = island_geometry(base, t, side, DOWNLOAD_SIDE_WIDTH * t, reserved);
                    assert!(left - reserved >= 2.0 - 0.001 && left + width <= W as f32 - 2.0 + 0.001);
                    assert!(width >= with_file && with_file >= base);
                    if t == 1.0 {
                        let update_button = update_slot_badge(left - discord, update, 27.0);
                        assert!(update_button.left - (left - reserved) >= 5.0);
                        assert!(update_button.right + 5.0 <= left - discord);
                        assert!(left - update - discord >= 2.0 - 0.001);
                        assert_eq!(update_button.center_y(), 27.0);
                    }
                }
            }
        }
    }
    #[test]
    fn discord_reuses_the_space_beside_artwork_and_clock() {
        let width = DISCORD_SIDE_WIDTH;
        assert_eq!(discord_extra_width(width, 70.0, 122.0), 0.0);
        assert_eq!(discord_extra_width(width, 120.0, 135.0), 19.0);
        assert_eq!(discord_extra_width(width, 120.0, 216.0), 0.0);
        for (base, cover_left) in [(240.0, 135.0), (340.0, 122.0)] {
            let update = updates_ui::SIDE;
            let (_, before, _, _) = island_geometry(base, 0.0, 1, 0.0, update);
            let extra = discord_extra_width(width, before, cover_left);
            let (_, content_left, _, _) = island_geometry(base, 0.0, 1, 0.0, update + extra);
            let slot_left = content_left - extra;
            let badge = update_slot_badge(slot_left, update, 23.0);
            let x = discord_inline_left(slot_left, cover_left, width, 0.0);
            assert!(badge.right < x);
            assert!(x + width <= cover_left - DISCORD_ANCHOR_GAP + 0.001);
        }
    }

    #[test]
    fn discord_centers_between_capsule_edge_and_cover_with_lyrics() {
        let cover_left = 122.0;
        let width = DISCORD_SIDE_WIDTH;
        let edge = 40.0;
        for update in [0.0, updates_ui::SIDE] {
            let slot_left = edge + update;
            let near_cover = discord_inline_left(slot_left, cover_left, width, 0.0);
            let centered = discord_inline_left(slot_left, cover_left, width, 1.0);
            let halfway = discord_inline_left(slot_left, cover_left, width, 0.5);

            assert_eq!(centered + width / 2.0, (slot_left + cover_left) / 2.0);
            assert_eq!(halfway, (near_cover + centered) / 2.0);
            assert!(centered >= slot_left);
            assert!(centered + width <= cover_left);
        }

        assert_eq!(discord_inline_left(120.0, 130.0, width, 1.0), 120.0);
    }

    #[test]
    fn music_discord_centers_without_touching_cover_update_or_file() {
        let width = DISCORD_SIDE_WIDTH;
        for style in MusicStyle::ALL {
            let intensity = style.intensity();
            let base_width = MUSIC_MODE_WIDTH + MUSIC_STYLE_EXTRA_WIDTH * intensity;
            let media = music_mode_layout(
                compact_media_layout(0.0, base_width, 55.0), 1.0, intensity, MUSIC_TEXT_MAX_WIDTH,
            );
            for update in [0.0, updates_ui::SIDE] {
                for (file, side) in [(0.0, 1), (1.0, 1), (1.0, -1)] {
                    let (base, content_left, file_width, _) = island_geometry(
                        base_width, file, side, DOWNLOAD_SIDE_WIDTH, update + width,
                    );
                    let slot_left = content_left - width;
                    let main_left = content_left + if side < 0 { file_width - base } else { 0.0 };
                    let shift = main_left + base / 2.0 - W as f32 / 2.0;
                    let cover_size = 34.0 + media.cover_extra + 8.0;
                    let cover_left = (media.cover_center_x + shift - cover_size / 2.0)
                        .max(main_left + COMPACT_MEDIA_GAP);
                    let chip = compact_file_chip(content_left, file_width, side, 1.0);
                    let file_left = (file > 0.0 && side < 0).then_some(chip.left);
                    let x = music_discord_left(slot_left, cover_left, file_left, width);
                    let right = file_left.unwrap_or(cover_left).min(cover_left);
                    assert!((x + width / 2.0 - (slot_left + right) / 2.0).abs() < 0.001);
                    assert!(x + width <= right + 0.001);
                    if update > 0.0 {
                        assert!(update_slot_badge(slot_left, update, media.center_y).right < x);
                    }
                }
            }
        }
    }

    #[test]
    fn file_shelf_recovers_after_notification_without_shifting_banner() {
        for side in [-1, 1] {
            let mut shelf = Motion { value: 1.0, velocity: 0.0 };
            for _ in 0..90 {
                let target = file_animation_targets(false, false, false, true, true).1;
                shelf.step(target, 1.0 / 60.0, 16.0, false);
            }
            assert_eq!(shelf.value, 0.0);
            let (left, width) = file_island_geometry(340.0, file_island_reveal(shelf.value, 0.0), side);
            assert_eq!((left, width), (70.0, 340.0));
            for _ in 0..90 {
                let target = file_animation_targets(false, false, false, true, false).1;
                shelf.step(target, 1.0 / 60.0, 16.0, false);
            }
            assert_eq!(shelf.value, 1.0);
            let (left, width) = file_island_geometry(240.0, file_island_reveal(shelf.value, 0.0), side);
            let chip = file_chip_rect(left, width, side);
            assert!(chip.left >= left && chip.right <= left + width);
        }
    }
    #[test]
    fn file_island_expands_only_on_selected_side() {
        assert_eq!(drag_hint_phase(3.0, true), 0.0);
        assert!((drag_hint_phase(1.25, false) - drag_hint_phase(0.0, false)).abs() < 0.001);
        for base in [240.0, 340.0] {
            let initial_left = (W as f32 - base) / 2.0;
            for side in [-1, 1] {
                for amount in [0.0, 0.5, 1.0] {
                    let (left, width) = file_island_geometry(base, amount, side);
                    assert!(left >= 0.0 && left + width <= W as f32);
                    if side < 0 { assert_eq!(left + width, initial_left + base); }
                    else { assert_eq!(left, initial_left); }
                    if amount == 1.0 {
                        assert_eq!(width - base, 32.0);
                        let chip = file_chip_rect(left, width, side);
                        assert!(chip.left >= left && chip.right <= left + width);
                        if side < 0 { assert_eq!(chip.right, initial_left + 8.0); }
                        else { assert_eq!(chip.left, initial_left + base - 8.0); }
                    }
                }
            }
        }
    }
    #[test]
    fn file_with_lyrics_moves_closer_without_covering_music() {
        assert_eq!(file_island_reveal(1.0, 0.0), 1.0);
        assert_eq!(file_island_reveal(1.0, 1.0), 0.5);
        let base = 340.0;
        let music = compact_media_layout(1.0, base, 55.0);
        let (left, width) = file_island_geometry(base, file_island_reveal(1.0, 1.0), -1);
        let file = file_chip_rect(left, width, -1);
        assert!(file.right + 8.0 <= music.cover_center_x - (34.0 + music.cover_extra) / 2.0);
        let (left, width) = file_island_geometry(base, file_island_reveal(1.0, 1.0), 1);
        let file = file_chip_rect(left, width, 1);
        let wave_end = music.bar_start + 8.0 * music.bar_gap + music.bar_width;
        assert!(wave_end + 8.0 <= file.left);
    }
    #[test]
    fn shelf_layout_scales_and_keeps_controls_apart() {
        for count in 0..=12 {
            let height = shelf_height(count);
            for i in 0..count.min(4) {
                let row = shelf_row(i);
                assert!(row.bottom < height);
                let path = trailing_button(row.right, row.top, 2);
                let copy = trailing_button(row.right, row.top, 1);
                let remove = trailing_button(row.right, row.top, 0);
                assert_eq!(copy.left - path.right, CONTROL_GAP);
                assert_eq!(remove.left - copy.right, CONTROL_GAP);
            }
            if count > 4 {
                let (prev, next) = page_buttons(shelf_footer(count));
                assert_eq!(prev.top - shelf_row(3).bottom, FOOTER_GAP);
                assert_eq!(height - next.bottom, PANEL_BOTTOM_PAD);
            }
        }
    }
    #[test]
    fn codex_source_icon_path_parses() {
        let svg = include_str!("../assets/codex-icon.svg");
        let path = svg
            .split(" d=\"")
            .nth(1)
            .and_then(|part| part.split('\"').next())
            .and_then(skia_safe::Path::from_svg);
        assert!(path.is_some_and(|path| !path.is_empty()));
    }
    use super::*;

    #[test]
    fn answered_codex_banner_requires_a_matching_question() {
        let notice = notifications::Item {
            id: 5,
            created_at: 90,
            app_id: "OpenAI.Codex_2p2nqsd0c76g0!App".into(),
            title: "Codex".into(),
            body: "Ответьте: Какой вариант выбрать?".into(),
        };
        assert!(notice_matches_codex_question(
            &notice,
            "Какой вариант выбрать?"
        ));
        assert!(codex_banner_is_already_answered(&notice, Some(100)));
        assert!(!codex_banner_is_already_answered(&notice, Some(89)));
        assert!(!codex_banner_is_already_answered(&notice, None));
        assert!(!notice_matches_codex_question(&notice, "Другой вопрос"));
        assert!(!notice_matches_codex_question(&notice, ""));
        let mut other = notice;
        other.app_id = "another.app".into();
        assert!(!codex_banner_is_already_answered(&other, Some(100)));
        assert!(!notice_matches_codex_question(
            &other,
            "Какой вариант выбрать?"
        ));
    }

    #[test]
    fn lyric_capsule_keeps_antialiased_corners_inside_the_native_region() {
        #[link(name = "gdi32")]
        extern "system" { fn PtInRegion(region: H, x: i32, y: i32) -> i32; }

        for scale in [0.72, 1.0, 1.25, 1.5, 2.0, 2.5] {
            for (width, height) in [(279.25, 66.5), (340.0, 94.0), (374.0, 122.0)] {
                let left = (W as f32 - width) / 2.0;
                let rect = Rect::from_xywh(left, 0.0, width, height);
                let radius = 29.0;
                let shape = RRect::new_rect_xy(rect, radius, radius);
                let size = ((W as f32 * scale).ceil() as i32, ((height + 4.0) * scale).ceil() as i32);
                let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
                let canvas = surface.canvas();
                canvas.clear(Color::TRANSPARENT);
                canvas.scale((scale, scale));
                let mut fill = Paint::default();
                fill.set_color(Color::BLACK);
                let mut background = rect;
                background.outset((1.0, 1.0));
                canvas.draw_rect(background, &fill);
                fill.set_color(Color::from_rgb(105, 50, 165));
                canvas.draw_rect(rect, &fill);
                mask_lyric_capsule(canvas, shape);

                let stride = size.0 as usize * 4;
                let mut pixels = vec![0u8; stride * size.1 as usize];
                let info = skia_safe::ImageInfo::new_n32_premul(size, None);
                assert!(surface.read_pixels(&info, &mut pixels, stride, (0, 0)));

                let outline = IslandShape::scaled(left, width, height, radius, scale);
                let region = make_island_region(outline.window_region(true));
                assert!(!region.is_null());
                let (center_x, center_y) = outline.sample_point();
                let mut partial = 0;
                let mut clipped = 0;
                for (y, row) in pixels.chunks_exact(stride).enumerate() {
                    for (x, pixel) in row.chunks_exact(4).enumerate() {
                        if pixel[3] > 0 && unsafe { PtInRegion(region, x as i32, y as i32) } == 0 {
                            clipped += 1;
                        }
                        if (1..255).contains(&pixel[3]) {
                            partial += 1;
                        }
                    }
                }
                unsafe { DeleteObject(region); }
                assert_eq!(clipped, 0, "native region cut the Skia coverage at {scale} scale");
                assert!(partial > 20);
                assert_eq!(pixels[(center_y as usize) * stride + (center_x as usize) * 4 + 3], 255);
                let corner_x = (left * scale).ceil() as usize;
                assert_eq!(pixels[corner_x * 4 + 3], 0);
                assert!(pixels[stride * (size.1 as usize - 1)..].iter().all(|&channel| channel == 0));
            }
        }
    }

    #[test]
    fn window_region_matches_collapsed_and_expanded_shapes() {
        #[link(name = "gdi32")]
        extern "system" {
            fn PtInRegion(region: H, x: i32, y: i32) -> i32;
        }
        for scale in [0.72, 1.0, 1.25, 1.5, 2.0, 2.5] {
            for (left, width, height, radius) in [(120.0, 240.0, 46.0, 23.0), (40.25, 399.5, 399.7, 30.0)] {
                let shape = IslandShape::scaled(left, width, height, radius, scale);
                let bounds = shape.window_region(false);
                let region = make_island_region(bounds);
                assert!(!region.is_null());
                let (x, y) = shape.sample_point();
                unsafe {
                    assert_ne!(PtInRegion(region, x, y), 0);
                    assert_eq!(PtInRegion(region, bounds.left - 1, y), 0);
                    assert_eq!(PtInRegion(region, x, bounds.bottom + 1), 0);
                    for y in (0..bounds.bottom).step_by(3) {
                        for x in (bounds.left..bounds.right).step_by(3) {
                            if shape.contains(x as f32 + 0.5, y as f32 + 0.5) {
                                assert_ne!(PtInRegion(region, x, y), 0, "missing interior at {x}, {y}, scale {scale}");
                            }
                        }
                    }
                    DeleteObject(region);
                }
            }
        }
    }

    #[test]
    fn pointer_motion_only_invalidates_changed_hover_regions() {
        let mut hover = HoverRegions::default();
        hover.begin_frame((15.0, 15.0));
        assert!(hover.hit(Rect::from_xywh(10.0, 10.0, 20.0, 20.0)));
        assert!(!hover.hit(Rect::from_xywh(20.0, 10.0, 20.0, 20.0)));

        assert!(!hover.changed((15.0, 15.0), (19.0, 19.0)));
        assert!(hover.changed((19.0, 19.0), (20.0, 19.0)));
        assert!(hover.changed((21.0, 19.0), (30.0, 19.0)));
        assert!(hover.changed((35.0, 19.0), (40.0, 19.0)));

        hover.begin_frame((15.0, 15.0));
        assert!(!hover.changed((15.0, 15.0), (45.0, 45.0)));
    }

    #[test]
    fn buttons_animate_quick_clicks_and_respect_reduced_motion() {
        let rect = button_rect(10.0, 10.0);
        let mut animations = ButtonAnimations::default();
        animations.begin_frame(0.016, false);
        let (hover, _) = animations.values(rect, true);
        assert!(hover > 0.0 && hover < 1.0);
        animations.press((20.0, 20.0));
        animations.release();
        animations.begin_frame(0.016, false);
        let (_, pressed) = animations.values(rect, true);
        assert!(pressed > 0.0);
        animations.begin_frame(0.016, true);
        let (hover, pressed) = animations.values(rect, false);
        assert_eq!((hover, pressed), (0.0, 0.0));
        assert!(!animations.moving);
    }

    #[test]
    fn icon_changes_animate_and_reduced_motion_finishes_immediately() {
        let rect = button_rect(260.0, PANEL_TOP + 12.0);
        let mut buttons = ButtonAnimations::default();
        buttons.begin_frame(0.016, false);
        assert!(buttons.icon_transition(rect, Icon::Plus).0.is_none());
        buttons.begin_frame(0.016, false);
        let (old, progress) = buttons.icon_transition(rect, Icon::Check);
        assert!(matches!(old, Some(Icon::Plus)) && progress > 0.0 && progress < 1.0);
        assert!(buttons.moving);
        buttons.begin_frame(0.016, true);
        let (old, progress) = buttons.icon_transition(rect, Icon::Check);
        assert!(old.is_none() && progress == 1.0 && !buttons.moving);
    }

    #[test]
    fn windows_input_host_is_excluded_without_hiding_normal_windows() {
        assert!(is_windows_input_host(
            r"C:\Windows\SystemApps\TextInputHost.exe",
            "Любое имя"
        ));
        assert!(is_windows_input_host("", "Окно ввода Windows"));
        assert!(is_windows_input_host("", "Windows Input Experience"));
        assert!(!is_windows_input_host(r"C:\Apps\example.exe", "Редактор"));
    }

    #[test]
    fn download_actions_fit_the_existing_file_panel() {
        let tab = downloads_tab_button();
        assert!(tab.top > settings_button().bottom);
        assert_eq!(shelf_row(0).top - tab.bottom, CONTROL_GAP);
        for index in 0..4 {
            let row = shelf_row(index);
            let (open, reveal) = download_actions(row);
            assert_eq!(open.top, row.top);
            assert_eq!(reveal.bottom, row.bottom);
            assert!(open.right < reveal.left && reveal.right == row.right);
        }
    }

    #[test]
    fn screen_mirror_has_an_independent_utility_button_and_panel() {
        use quick_access::Shortcut;
        let entries = ordered_shortcuts(&Shortcut::ALL, quick_access::Shortcuts::benchmark(0), true);
        assert!(entries.contains(&Shortcut::ScreenMirror));
        assert!(entries.contains(&Shortcut::Files));
        let power = airplay_power_button();
        let height = quick_height(Shortcut::ScreenMirror, 0);
        assert!(power.top > settings_button().bottom);
        let autostart = airplay_autostart_row();
        assert!(autostart.top > TOOLBAR_LIST_TOP + 37.0);
        assert_eq!(height, autostart.bottom + PANEL_BOTTOM_PAD);
        assert!(height < shelf_height(4));
    }

    #[test]
    fn notification_list_fits_and_pagination_stays_separate() {
        let clear = notification_clear_button();
        assert_eq!(clear.right, RIGHT);
        assert_eq!(clear.width(), BUTTON_SIZE);
        assert!(clear.top > settings_button().bottom);
        assert_eq!(notification_row(0).top - clear.bottom, CONTROL_GAP);
        for count in [0, 1, 2, 3, 4, 40, 100] {
            let height = notification_panel_height(count);
            assert!(height < HT as f32);
            for index in 0..count.min(NOTIFICATION_PAGE_SIZE) {
                let row = notification_row(index);
                assert!(row.left >= LEFT && row.right <= RIGHT);
                let remove = notification_remove_button(row);
                assert!(remove.left > row.left + 300.0 && remove.right <= row.right);
                assert!(remove.top >= row.top && remove.bottom <= row.bottom);
                assert!(row.bottom <= notification_footer(count));
                if index > 0 {
                    assert_eq!(row.top - notification_row(index - 1).bottom, CONTROL_GAP);
                }
            }
            if count > NOTIFICATION_PAGE_SIZE {
                let (previous, next) = page_buttons(notification_footer(count));
                assert_eq!(previous.top - notification_footer(count), FOOTER_GAP);
                assert!(previous.right < next.left && next.bottom < height);
            }
        }
    }
    #[test]
    fn notification_width_tracks_slide_without_early_collapse() {
        assert_eq!(notification_visuals(1.0, true), (0.0, 0.0));
        assert_eq!(notification_visuals(0.0, true), (1.0, 1.0));
        assert_eq!(notification_visuals(-0.5, true), (1.0, 1.0));
        assert_eq!(notification_visuals(-0.85, true).0, 1.0);
        assert_eq!(notification_visuals(-1.0, true), (0.0, 0.0));
        assert_eq!(notification_visuals(0.0, false), (0.0, 0.0));
    }
    #[test]
    fn notification_opening_retires_displayed_or_exiting_banner() {
        assert!(retire_notification_on_open(false, true, true, 0.0));
        assert!(retire_notification_on_open(false, true, true, -0.95));
        assert!(!retire_notification_on_open(false, true, true, 1.0));
        assert!(!retire_notification_on_open(true, true, true, 0.0));
        assert!(!retire_notification_on_open(false, true, false, 0.0));
    }

    #[test]
    fn retiring_notification_fades_without_reappearing() {
        let mut fade = Motion {
            value: 1.0,
            velocity: 0.0,
        };
        let mut last = fade.value;
        for _ in 0..120 {
            fade.step(0.0, 1.0 / 120.0, 22.0, false);
            assert!(fade.value <= last && fade.value >= 0.0);
            last = fade.value;
        }
        assert_eq!(fade.value, 0.0);
        let mut reduced = Motion {
            value: 1.0,
            velocity: 0.0,
        };
        reduced.step(0.0, 0.001, 22.0, true);
        assert_eq!(reduced.value, 0.0);
    }

    #[test]
    fn notification_slide_moves_right_to_center_then_left() {
        let mut slide = Motion {
            value: 1.0,
            velocity: 0.0,
        };
        slide.step(0.0, 0.05, 15.0, false);
        assert!(slide.value > 0.0 && slide.value < 1.0);
        slide.step(0.0, 1.0, 15.0, false);
        assert_eq!(slide.value, 0.0);
        slide.step(-1.0, 0.05, 15.0, false);
        assert!(slide.value < 0.0 && slide.value > -1.0);
        slide.step(-1.0, 0.01, 15.0, true);
        assert_eq!(slide.value, -1.0);
    }
    #[test]
    fn notification_exit_has_time_to_travel_before_collapse() {
        let mut slide = Motion {
            value: 0.0,
            velocity: 0.0,
        };
        slide.step(-1.0, 0.3, 6.5, false);
        assert!(slide.value > -0.65 && slide.value < -0.4);
        assert_eq!(notification_visuals(slide.value, true).0, 1.0);
        slide.step(-1.0, 1.5, 6.5, false);
        assert!(slide.value < -0.99);
    }
    #[test]
    fn notification_transition_handles_rapid_changes_and_reduced_motion() {
        let a = notifications::Item {
            title: "a".into(),
            body: "one".into(),
            ..Default::default()
        };
        let b = notifications::Item {
            title: "b".into(),
            body: "two".into(),
            ..Default::default()
        };
        let mut transition = NotificationTransition::default();
        transition.replace(None, false);
        assert!(!transition.step(0.016, false));
        transition.replace(Some(&a), false);
        assert!(transition.step(0.04, false));
        transition.replace(Some(&b), false);
        assert_eq!(transition.previous.as_ref().unwrap().title, "a");
        assert!(!transition.step(0.016, true));
        assert!(transition.previous.is_none());
        assert_eq!(transition.eased(), 1.0);
    }
    #[test]
    fn lyric_transition_handles_rapid_changes_and_reduced_motion() {
        let mut transition = LyricTransition::default();
        transition.set("first", false);
        assert!(!transition.step(0.016, false));
        transition.set("second", false);
        assert!(transition.step(0.04, false));
        assert_eq!(transition.previous, "first");
        transition.set("third", false);
        assert_eq!(transition.previous, "first");
        assert_eq!(transition.current, "third");
        assert!(!transition.step(0.016, true));
        assert!(transition.previous.is_empty());
        assert_eq!(transition.eased(), 1.0);
    }

    #[test]
    fn lyric_layout_collapses_when_no_line_is_visible() {
        let lines = lyrics::parse_lrc("[00:01.00]one\n[00:02.00]\n[00:03.00]two");
        let active = lyrics::current_line(&lines, 1500).is_some();
        let gap = lyrics::current_line(&lines, 2500).is_some();
        assert!(lyrics_layout_visible(false, true, true, active));
        assert!(!lyrics_layout_visible(false, true, true, gap));
        assert!(!lyrics_layout_visible(false, true, false, active));
        assert!(!lyrics_layout_visible(true, true, true, active));
        assert!(!lyrics_layout_visible(false, false, true, active));
    }
    #[test]
    fn cover_render_uses_downsampled_detail() {
        let mut source = skia_safe::surfaces::raster_n32_premul((128, 128)).unwrap();
        let mut paint = Paint::default();
        source.canvas().clear(Color::BLACK);
        paint.set_color(Color::WHITE);
        for x in (0..128).step_by(4) {
            source.canvas().draw_rect(Rect::from_xywh(x as f32, 0.0, 1.0, 128.0), &paint);
        }
        let image = image_with_mipmaps(source.image_snapshot());
        let mut result = skia_safe::surfaces::raster_n32_premul((1, 1)).unwrap();
        paint_cover(result.canvas(), &image, Rect::from_wh(1.0, 1.0), 1.0);
        let info = skia_safe::ImageInfo::new((1, 1), skia_safe::ColorType::RGBA8888,
            skia_safe::AlphaType::Unpremul, None);
        let mut pixel = [0u8; 4];
        assert!(result.image_snapshot().read_pixels(&info, &mut pixel, 4, (0, 0),
            skia_safe::image::CachingHint::Disallow));
        assert!((pixel[0] as i32 - 64).abs() <= 4, "rendered pixel: {pixel:?}");
    }

    #[test]
    fn mipmapped_downscale_preserves_fine_detail_average() {
        let mut surface = skia_safe::surfaces::raster_n32_premul((128, 128)).unwrap();
        let canvas = surface.canvas();
        canvas.clear(Color::BLACK);
        let mut paint = Paint::default();
        paint.set_color(Color::WHITE);
        for x in (0..128).step_by(4) {
            canvas.draw_rect(Rect::from_xywh(x as f32, 0.0, 1.0, 128.0), &paint);
        }
        let original = surface.image_snapshot();
        let mipmapped = image_with_mipmaps(original.clone());
        assert!(mipmapped.has_mipmaps());
        let sample = |image: &skia_safe::Image, options: skia_safe::SamplingOptions| {
            let mut result = skia_safe::surfaces::raster_n32_premul((1, 1)).unwrap();
            result.canvas().draw_image_rect_with_sampling_options(
                image, None, Rect::from_wh(1.0, 1.0), options, &Paint::default(),
            );
            let info = skia_safe::ImageInfo::new((1, 1), skia_safe::ColorType::RGBA8888,
                skia_safe::AlphaType::Unpremul, None);
            let mut pixels = [0u8; 4];
            assert!(result.image_snapshot().read_pixels(&info, &mut pixels, 4, (0, 0),
                skia_safe::image::CachingHint::Disallow));
            pixels[0] as i32
        };
        let old = sample(&original, skia_safe::SamplingOptions::new(
            skia_safe::FilterMode::Linear, skia_safe::MipmapMode::None));
        let new = sample(&mipmapped, image_sampling());
        assert!((new - 64).abs() < (old - 64).abs(), "linear={old}, mipmapped={new}");
    }

    #[test]
    fn album_background_is_blurred_once() {
        let mut surface = skia_safe::surfaces::raster_n32_premul((96, 96)).unwrap();
        let canvas = surface.canvas();
        canvas.clear(Color::BLACK);
        let mut paint = Paint::default();
        paint.set_color(Color::WHITE);
        canvas.draw_rect(Rect::from_xywh(48.0, 0.0, 48.0, 96.0), &paint);
        let original = surface.image_snapshot();
        let blurred = blurred_cover(&original).unwrap();
        let info = skia_safe::ImageInfo::new(
            (1, 1),
            skia_safe::ColorType::RGBA8888,
            skia_safe::AlphaType::Unpremul,
            None,
        );
        let mut px = [0u8; 4];
        assert!(blurred.read_pixels(
            &info,
            &mut px,
            4,
            (47, 48),
            skia_safe::image::CachingHint::Disallow
        ));
        assert!(px[0] > 10 && px[0] < 245, "edge was not blurred: {px:?}");
    }

    #[test]
    fn artwork_background_crops_without_stretching() {
        let wide = cover_fill_source(100.0, 100.0, 400.0, 200.0).unwrap();
        assert!((wide.width() / wide.height() - 2.0).abs() < 0.001);
        assert!((wide.top - 25.0).abs() < 0.001);
        let tall = cover_fill_source(100.0, 100.0, 200.0, 400.0).unwrap();
        assert!((tall.width() / tall.height() - 0.5).abs() < 0.001);
        assert!(cover_fill_source(0.0, 100.0, 200.0, 400.0).is_none());
    }

    #[test]
    fn download_badge_moves_to_the_side_then_returns() {
        let now = Instant::now();
        let mut feedback = CompactFeedback::new(
            CompactFeedbackKind::Downloading(downloads::Transfer { path: "file.zip".into(), bytes: 32 }),
            now, Duration::from_secs(8),
        );
        let after_hold = now + DOWNLOAD_START_HOLD;
        assert_eq!(feedback.download_dock_target(now + FEEDBACK_IN), 0.0);
        assert_eq!(feedback.download_dock_target(after_hold), 1.0);
        assert!(feedback.step(after_hold, 0.016, false));
        let first = feedback.download_dock();
        assert!(first > 0.0 && first < 0.2);
        feedback.step(after_hold, 0.016, false);
        assert!(feedback.download_dock() > first);
        feedback.step(after_hold, 0.016, true);
        assert_eq!(feedback.download_dock(), 1.0);

        let card = compact_feedback_bounds(380.0, 94.0, 1.0, false);
        let halfway = download_badge_bounds(card, 450.0, 0.5, 0.0, 23.0);
        assert!(halfway.center_x() > card.left + 32.0 && halfway.center_y() < card.center_y());
        for base in [240.0, 340.0] {
            for side in [-1, 1] {
                let (left, width) = file_island_geometry(base, 1.0, side);
                let left = fit_island_left(left, width + DOWNLOAD_SIDE_WIDTH);
                let outer_right = left + width + DOWNLOAD_SIDE_WIDTH;
                assert!(outer_right <= W as f32 - 2.0);
                let badge = download_badge_bounds(card, outer_right, 1.0, 0.0, 23.0);
                let file = file_chip_rect(left, width, side);
                assert!(badge.left >= file.right + 4.0);
                let hovered_right = badge.center_x() + badge.width() * 1.12 / 2.0;
                assert!(hovered_right <= outer_right - 14.0 && badge.bottom < 46.0);
            }
        }
        feedback.show_details = Some(true);
        assert_eq!(feedback.download_dock_target(after_hold), 0.0);
        feedback.step(after_hold, 0.016, false);
        assert!(feedback.download_dock() < 1.0 && feedback.download_dock() > 0.8);
        feedback.kind = CompactFeedbackKind::Download("file.zip".into());
        feedback.step(after_hold, 0.016, true);
        assert_eq!(feedback.download_dock(), 0.0);
    }

    #[test]
    fn another_download_completing_keeps_the_active_badge() {
        let now = Instant::now();
        let mut feedback = CompactFeedback::new(
            CompactFeedbackKind::Downloading(downloads::Transfer { path: "active.zip".into(), bytes: 32 }),
            now, Duration::from_secs(3),
        );
        assert!(!feedback.complete_download(std::path::Path::new("other.zip"), now));
        assert!(matches!(feedback.kind, CompactFeedbackKind::Downloading(_)));
        assert!(feedback.complete_download(std::path::Path::new("active.zip"), now));
        assert!(matches!(feedback.kind, CompactFeedbackKind::Download(_)));
    }

    #[test]
    fn compact_download_badge_animates_in_grayscale() {
        let badge = Rect::from_xywh(12.0, 12.0, 24.0, 24.0);
        let info = skia_safe::ImageInfo::new_n32_premul((48, 48), None);
        let frame = |phase| {
            let mut surface = skia_safe::surfaces::raster_n32_premul((48, 48)).unwrap();
            let canvas = surface.canvas();
            canvas.clear(Color::BLACK);
            draw_download_badge(canvas, badge, 255, 1.0, 0.0, phase, 0.0, FeedbackColors::ORDINARY);
            let mut pixels = vec![0; 48 * 48 * 4];
            assert!(surface.read_pixels(&info, &mut pixels, 48 * 4, (0, 0)));
            pixels
        };
        let resting = frame(0.0);
        assert_ne!(resting, frame(0.25));
        assert!(resting.chunks_exact(4).all(|pixel| pixel[0] == pixel[1] && pixel[1] == pixel[2]));

        let mut surface = skia_safe::surfaces::raster_n32_premul((48, 48)).unwrap();
        surface.canvas().clear(Color::TRANSPARENT);
        compact_discord_icon(surface.canvas(), Rect::from_xywh(10.0, 12.0, 13.0, 24.0), 255);
        let mut pixels = vec![0; 48 * 48 * 4];
        assert!(surface.read_pixels(&info, &mut pixels, 48 * 4, (0, 0)));
        let visible = |x: usize, y: usize| pixels[(y * 48 + x) * 4 + 3] > 28;
        assert!((14..20).any(|x| (12..36).any(|y| visible(x, y))));
        assert!(!(0..48).filter(|x| !(13..21).contains(x)).any(|x| (0..48).any(|y| visible(x, y))));

        if let Some(path) = std::env::var_os("WINDOW_ISLAND_BADGE_PREVIEW") {
            let mut surface = skia_safe::surfaces::raster_n32_premul((480, 400)).unwrap();
            let canvas = surface.canvas();
            canvas.clear(Color::from_rgb(34, 35, 40));
            let font = Font::new(
                skia_safe::FontMgr::default().match_family_style("Segoe UI", FontStyle::normal()).unwrap(),
                15.0,
            );
            for (row, base, height, phase) in [(10.0, 240.0, 46.0, 0.1), (66.0, 340.0, 94.0, 0.5)] {
                canvas.save();
                canvas.translate((0.0, row));
                let (left, width) = file_island_geometry(base, 1.0, 1);
                let left = fit_island_left(left, width + DOWNLOAD_SIDE_WIDTH);
                let outer_right = left + width + DOWNLOAD_SIDE_WIDTH;
                let slot_width = 27.0;
                let dock_y = if height > 46.0 { 27.0 } else { 23.0 };
                rounded(canvas, Rect::from_xywh(left - slot_width, 0.0, width + DOWNLOAD_SIDE_WIDTH + slot_width, height), 23.0, Color::BLACK);
                compact_discord_icon(canvas, Rect::from_xywh(left - slot_width, dock_y - 12.0, slot_width, 24.0), 255);
                let file = file_chip_rect(left, width, 1);
                rounded(canvas, file, 10.0, Color::from_rgb(36, 37, 43));
                draw_button_icon(canvas, file, Icon::File, 255, 1.0);
                let card = compact_feedback_bounds(base, height, 1.0, false);
                let badge = download_badge_bounds(card, outer_right, 1.0, 0.0, dock_y);
                let hover = if height > 46.0 { 1.0 } else { 0.0 };
                draw_download_badge(canvas, badge, 255, 1.0, hover, phase, 0.0, FeedbackColors::ORDINARY);
                draw_label(canvas, &font, "17:28", 220.0, 29.0, Color::WHITE);
                if height > 46.0 {
                    draw_label(canvas, &font, "Текст песни", 196.0, 68.0, Color::WHITE);
                }
                canvas.restore();
            }
            let now = Instant::now();
            let path_label = std::path::PathBuf::from("Название файла с длинным именем — выпуск 2026.zip");
            for (row, kind, check) in [
                (170.0, CompactFeedbackKind::Downloading(downloads::Transfer { path: path_label.clone(), bytes: 1_600_000 }), 0.0),
                (248.0, CompactFeedbackKind::Download(path_label), 1.0),
            ] {
                let feedback = CompactFeedback::new(kind, now, Duration::from_secs(4));
                let bounds = Rect::from_xywh(50.0, row, 380.0, 62.0);
                draw_compact_feedback(canvas, &feedback, &font, bounds, 255, 0.55, FeedbackColors::ORDINARY);
                let badge = download_badge_bounds(bounds, bounds.right, 0.0, 0.0, 23.0);
                draw_download_badge(canvas, badge, 255, 0.0, 0.0, 0.1, check, FeedbackColors::ORDINARY);
            }
            let left_side = updates_ui::SIDE + DISCORD_SIDE_WIDTH;
            let (_, content_left, _, width) = island_geometry(320.0, 0.0, 1, 0.0, left_side);
            let left = content_left - left_side;
            let capsule = Rect::from_xywh(left, 338.0, width + left_side, 52.0);
            let shape = RRect::new_rect_xy(capsule, 26.0, 26.0);
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_color(Color::from_rgb(27, 35, 54));
            canvas.draw_rrect(shape, &paint);
            let center_y = capsule.center_y();
            let discord = Rect::from_xywh(left + updates_ui::SIDE, center_y - 12.0, DISCORD_SIDE_WIDTH, 24.0);
            compact_discord_icon(canvas, discord, 255);
            let mut updates = updates_ui::UpdateUi::default();
            updates.draw_compact(
                canvas, &font, shape, capsule, update_slot_badge(content_left - DISCORD_SIDE_WIDTH, updates_ui::SIDE, center_y),
                updates_ui::Compact { dock: 1.0, visibility: 1.0, moving: false }, true,
                &mut HoverRegions::default(), &mut ButtonAnimations::default(),
            );
            draw_label(canvas, &font, "17:28", 220.0, center_y + 5.0, Color::WHITE);
            let png = surface.image_snapshot().encode(None, skia_safe::EncodedImageFormat::PNG, None).unwrap();
            std::fs::write(path, png.as_bytes()).unwrap();
        }
    }

    #[test]
    fn music_notice_aligns_icon_and_text_within_the_available_header() {
        for (left, width) in [(68.0, 344.0), (76.0, 336.0), (58.0, 336.0)] {
            let header = Rect::from_xywh(left, 0.0, width, 62.0);
            let resting = compact_notice_layout(header, 0.0, 1.0);
            assert_eq!(resting.icon.center_y(), header.center_y());
            assert_eq!(resting.tile.center_y(), header.center_y());
            assert_eq!(resting.tile.left - resting.veil.left, 13.0);
            assert_eq!(resting.veil.right - resting.text_right, 13.0);
            assert_eq!(resting.text_left - resting.tile.right, 10.0);
            for shift in [-100.0, 100.0] {
                let moving = compact_notice_layout(header, shift, 1.0);
                assert_eq!(moving.icon.left - resting.icon.left, shift);
                assert_eq!(moving.text_left - resting.text_left, shift);
                assert_eq!(moving.text_right - moving.text_left, resting.text_right - resting.text_left);
            }
        }
        let ordinary = compact_notice_layout(Rect::from_xywh(70.0, 0.0, 340.0, 46.0), 0.0, 0.0);
        assert_eq!(ordinary.icon.left, 78.0);
        assert_eq!(ordinary.text_left, 106.0);
        assert_eq!(ordinary.text_right - ordinary.text_left, 278.0);
    }

    #[test]
    fn music_notification_replaces_media_only_under_the_moving_panel() {
        let mut surface = skia_safe::surfaces::raster_n32_premul((120, 82)).unwrap();
        let canvas = surface.canvas();
        let cover_color = Color::from_rgb(83, 33, 110);
        canvas.clear(cover_color);
        let header = Rect::from_xywh(10.0, 0.0, 100.0, 62.0);
        canvas.save_layer_alpha_f(header, 1.0);
        let mut media = Paint::default();
        media.set_color(Color::WHITE);
        canvas.draw_rect(Rect::from_xywh(20.0, 20.0, 80.0, 24.0), &media);
        mask_music_notice(canvas, header, Rect::from_xywh(60.0, 0.0, 100.0, 62.0), 1.0);
        canvas.restore();
        canvas.draw_rect(Rect::from_xywh(30.0, 68.0, 60.0, 4.0), &media);

        let info = skia_safe::ImageInfo::new(
            (1, 1), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Premul, None,
        );
        for (point, expected) in [
            ((40, 25), [255, 255, 255, 255]),
            ((80, 25), [83, 33, 110, 255]),
            ((80, 69), [255, 255, 255, 255]),
        ] {
            let mut pixel = [0; 4];
            assert!(surface.read_pixels(&info, &mut pixel, 4, point));
            assert_eq!(pixel, expected);
        }
    }

    #[test]
    fn music_feedback_preserves_the_color_behind_volume_and_download() {
        let font = Font::new(
            skia_safe::FontMgr::default()
                .match_family_style("Segoe UI", FontStyle::normal()).unwrap(),
            15.0,
        );
        let now = Instant::now();
        let volume = CompactFeedbackKind::Volume(Ok(system_status::AppVolume {
            name: "Music".into(),
            path: None,
            level: 68,
            previous_level: 68,
            muted: false,
        }));
        let downloading = CompactFeedbackKind::Downloading(downloads::Transfer {
            path: "example.zip".into(),
            bytes: 2_400_000,
        });
        let downloaded = CompactFeedbackKind::Download("example.zip".into());
        for kind in [volume, downloading, downloaded] {
            let feedback = CompactFeedback::new(kind, now, Duration::from_secs(4));
            for color in [Color::from_rgb(108, 19, 29), Color::from_rgb(29, 19, 108)] {
                let mut surface = skia_safe::surfaces::raster_n32_premul((344, 66)).unwrap();
                let canvas = surface.canvas();
                canvas.clear(color);
                let bounds = Rect::from_xywh(6.0, 2.0, 332.0, 62.0);
                let colors = FeedbackColors {
                    music: 1.0,
                    accent: [f32::from(color.r()), f32::from(color.g()), f32::from(color.b())],
                };
                draw_compact_feedback(canvas, &feedback, &font, bounds, 255, 0.55, colors);

                let info = skia_safe::ImageInfo::new(
                    (1, 1), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Opaque, None,
                );
                let mut pixel = [0_u8; 4];
                assert!(surface.read_pixels(&info, &mut pixel, 4, (270, 10)));
                assert_eq!(pixel[0] > pixel[2], color.r() > color.b());
                assert!(pixel[0].abs_diff(pixel[2]) > 60);
            }
        }
    }

    #[test]
    fn music_header_keeps_file_and_download_slots_clear_of_media() {
        for lyrics in [0.0, 1.0] {
            let header = 46.0 + MUSIC_MODE_EXTRA_HEIGHT;
            let card = compact_feedback_bounds(MUSIC_MODE_WIDTH, header + 48.0 * lyrics, 1.0, false);
            let media = music_mode_layout(compact_media_layout(lyrics, MUSIC_MODE_WIDTH, 55.0), 1.0, 0.0, MUSIC_TEXT_MAX_WIDTH);
            for side in [-1, 1] {
                let (base, left, with_file, total) =
                    island_geometry(MUSIC_MODE_WIDTH, 1.0, side, DOWNLOAD_SIDE_WIDTH, 0.0);
                let file = compact_file_chip(left, with_file, side, 1.0);
                let main_left = left + if side < 0 { with_file - base } else { 0.0 };
                let shift = main_left + base / 2.0 - W as f32 / 2.0;
                let badge = download_badge_bounds(card, left + total, 1.0, 1.0, media.center_y);
                assert_eq!(file.center_y(), media.center_y);
                assert_eq!(badge.center_y(), media.center_y);
                assert!(badge.left > file.right && badge.right < left + total);
                assert!(file.bottom < header && badge.bottom < header);
                if side < 0 {
                    let cover_left = media.cover_center_x + shift - (34.0 + media.cover_extra + 5.0) / 2.0;
                    assert!(file.right < cover_left);
                } else {
                    let spectrum_right = media.bar_start + shift + 8.0 * media.bar_gap + media.bar_width;
                    assert!(spectrum_right < file.left);
                }
                assert_eq!(base, MUSIC_MODE_WIDTH);
                assert!(card.top >= header + 48.0 * lyrics);
                let in_transit = download_badge_bounds(card, left + total, 0.5, 1.0, media.center_y);
                assert!(in_transit.top > header + 48.0 * lyrics);
            }
        }
    }

    #[test]
    fn compact_feedback_extends_below_music_and_shrinks_on_exit() {
        for base in [46.0, 62.0, 94.0, 110.0] {
            let shown = compact_feedback_bounds(380.0, base, 1.0, false);
            let entering = compact_feedback_bounds(290.0, base, 0.45, false);
            let exiting = compact_feedback_bounds(290.0, base, 0.45, true);
            assert!(shown.top > base);
            assert!(shown.bottom < base + FEEDBACK_ROW);
            assert!(shown.width() > entering.width());
            assert!(entering.top > shown.top && exiting.top < shown.top);
        }
        let born = Instant::now();
        let feedback = CompactFeedback::new(
            CompactFeedbackKind::Download("long-filename.zip".into()), born, Duration::from_secs(4),
        );
        assert_eq!(feedback.phase_visible(born, true), 1.0);
        assert_eq!(feedback.phase(born), 0.0);
        assert_eq!(feedback.phase(born + FEEDBACK_IN), 1.0);
        assert!(feedback.phase(feedback.expires - FEEDBACK_OUT / 2) < 1.0);
        assert_eq!(feedback.phase(feedback.expires), 0.0);
    }

    #[test]
    fn music_styles_migrate_and_fit_the_capsule() {
        assert_eq!(decode_music_mode(None, true), Some(MusicStyle::Classic));
        assert_eq!(decode_music_mode(None, false), None);
        assert_eq!(decode_music_mode(Some(0), true), None);
        assert_eq!(decode_music_mode(Some(5), false), Some(MusicStyle::Spectrum));
        let mut previous_width = 0.0;
        for (index, style) in MusicStyle::ALL.into_iter().enumerate() {
            let intensity = style.intensity();
            let width = MUSIC_MODE_WIDTH + MUSIC_STYLE_EXTRA_WIDTH * intensity;
            let height = 46.0 + MUSIC_MODE_EXTRA_HEIGHT + MUSIC_STYLE_EXTRA_HEIGHT * intensity;
            let layout = music_mode_layout(compact_media_layout(1.0, width, 130.0), 1.0, intensity, MUSIC_TEXT_MAX_WIDTH);
            assert!(width > previous_width);
            assert!(layout.center_y + (34.0 + layout.cover_extra) / 2.0 < height);
            assert!(layout.bar_start + 8.0 * layout.bar_gap + layout.bar_width < (W as f32 + width) / 2.0 - 8.0);
            let menu_row = music_style_row(index);
            assert!(menu_row.bottom < music_style_menu_height());
            assert!(menu_row.top > music_style_off().bottom);
            if index > 0 { assert!(music_style_row(index - 1).bottom < menu_row.top); }
            previous_width = width;
        }
    }

    #[test]
    fn music_mode_keeps_artwork_text_wave_and_controls_separate() {
        let layout = music_mode_layout(compact_media_layout(1.0, MUSIC_MODE_WIDTH, 130.0), 1.0, 0.0, MUSIC_TEXT_MAX_WIDTH);
        let cover_radius = 27.5;
        let left = (W as f32 - MUSIC_MODE_WIDTH) / 2.0;
        assert!(layout.cover_center_x - cover_radius >= left + 8.0);
        assert!(layout.cover_center_x + cover_radius < 143.0);
        assert!(MUSIC_TEXT_LEFT + MUSIC_TEXT_MAX_WIDTH + COMPACT_MEDIA_GAP <= layout.bar_start - SPECTRUM_REVEAL_SHIFT);
        assert!(layout.bar_start + 8.0 * layout.bar_gap + layout.bar_width < left + MUSIC_MODE_WIDTH - 12.0);
        assert!(layout.center_y + cover_radius < 46.0 + MUSIC_MODE_EXTRA_HEIGHT);
        let short = music_mode_layout(compact_media_layout(1.0, MUSIC_MODE_WIDTH, 130.0), 1.0, 0.0, 84.0);
        assert!((short.bar_gap - layout.bar_gap) * 8.0 > 20.0);
        assert_eq!(short.bar_start + 8.0 * short.bar_gap + short.bar_width,
            layout.bar_start + 8.0 * layout.bar_gap + layout.bar_width);
        assert_eq!(spectrum_bar_count(8.0 * short.bar_gap + short.bar_width), audio_meter::VISUAL_BANDS);
        assert_eq!(spectrum_bar_count(45.0), 9);
    }

    #[test]
    fn compact_music_layout_expands_with_lyrics() {
        let small = compact_media_layout(0.0, 240.0, 120.0);
        let large = compact_media_layout(1.0, 340.0, 120.0);
        assert!(large.cover_center_x < small.cover_center_x);
        assert!(large.cover_extra > small.cover_extra);
        assert_eq!(large.center_y - small.center_y, 4.0);
        assert!(large.bar_gap > small.bar_gap && large.bar_amplitude > small.bar_amplitude);
        let right_edge = large.bar_start + 8.0 * large.bar_gap + large.bar_width;
        assert!(right_edge < W as f32 / 2.0 + 170.0);
        let wave_center = (large.bar_start + right_edge) / 2.0;
        assert!((large.cover_center_x + wave_center - W as f32).abs() < 0.01);
        assert!((large.cover_center_x - (W as f32 / 2.0 - (340.0 + 120.0) / 4.0)).abs() < 0.01);
        assert!(large.cover_center_x - (34.0 + large.cover_extra) / 2.0 > W as f32 / 2.0 - 170.0);
    }

    #[test]
    fn reply_input_wrap_preserves_every_character() {
        let face = skia_safe::FontMgr::default()
            .match_family_style("Segoe UI", FontStyle::normal())
            .unwrap();
        let font = Font::from_typeface(face, 13.0);
        let text = "текст  с  пробелами";
        let lines = wrap_reply_input(&font, text, 65.0, 3).unwrap();
        assert_eq!(lines.concat(), text);
        assert!(lines
            .iter()
            .all(|line| text_fallback::width(&font, line) <= 65.0));
    }

    #[test]
    fn lyrics_wrap_in_two_readable_lines() {
        let typeface = skia_safe::FontMgr::default()
            .match_family_style("Segoe UI", FontStyle::normal())
            .unwrap();
        let font = Font::from_typeface(typeface, 13.0);
        let text = "Пусть эта строка песни уместится в две строчки";
        let lines = lyric_lines(&font, text, 150.0);
        assert_eq!(lines.len(), 2);
        assert!(lines
            .iter()
            .all(|line| text_fallback::width(&font, line) <= 150.0));
        assert!(!lines[0].ends_with(' '));
        assert!(lyric_lines(&font, "", 150.0).is_empty());
    }

    #[test]
    fn audio_device_layout_has_separate_rows_and_navigation() {
        for outputs in 0..=8 {
            for inputs in 0..=8 {
                let out_top = device_output_top();
                let in_top = device_input_top(outputs);
                let out_bottom = device_row(out_top, outputs.clamp(1, DEVICE_PAGE_SIZE) - 1).bottom;
                assert_eq!(device_nav(in_top).0.top - out_bottom, SECTION_GAP);
                assert_eq!(device_nav(out_top).0.top - microphone_button().bottom, SECTION_GAP);
                let input_end = device_row(in_top, inputs.clamp(1, DEVICE_PAGE_SIZE) - 1).bottom;
                assert_eq!(devices_height(outputs, inputs, false) - input_end, PANEL_BOTTOM_PAD);
                assert!(devices_height(outputs, inputs, true) - input_end >= PANEL_BOTTOM_PAD + SECTION_GAP);
                assert!(devices_height(outputs, inputs, false) < HT as f32);
                assert!(devices_button().right < W as f32 / 2.0 - 40.0);
            }
        }
    }

    #[test]
    fn window_controls_fit_and_null_target_is_safe() {
        assert!(!valid_target(null_mut(), null_mut()));
        assert_eq!(target_title(null_mut()), "Нет активного окна");
        window_action(null_mut(), false);
        window_action(null_mut(), true);
        let minimize = window_minimize_button();
        let maximize = window_maximize_button();
        assert!(minimize.right <= maximize.left && maximize.right <= RIGHT);
        assert!(window_list_top() - maximize.bottom >= CONTROL_GAP);
        assert!(windows_button().right < settings_button().left);
        for count in [0, 1, 4, 5, 13] {
            assert!(window_view_height(count) < HT as f32);
            let rows = count.min(WINDOW_PAGE_SIZE);
            for index in 0..rows {
                assert!(window_list_row(index).bottom <= window_list_footer(count));
            }
            if count > WINDOW_PAGE_SIZE {
                let (previous, next) = page_buttons(window_list_footer(count));
                assert!(previous.right < next.left && next.bottom < window_view_height(count));
            }
        }
    }

    #[test]
    fn embedded_windows_follow_content_and_shortcuts_stay_at_top() {
        for media in [false, true] {
            for master in [false, true] {
                for brightness in [false, true] {
                    for mixer_visible in [false, true] {
                        for windows_count in [0, 1, 2, 3, 12] {
                            let panel = Panel {
                                media,
                                master,
                                brightness,
                                mixer_visible,
                                sessions: if mixer_visible { 8 } else { 0 },
                                inline_windows: true,
                                windows_count,
                                shortcut_offset: 44.0,
                            };
                            assert!(panel.height() < HT as f32);
                            assert!(panel.base() >= PANEL_TOP + BUTTON_SIZE);
                            assert!(panel.inline_windows_row(0).top > panel.content_height());
                            let (minimize, maximize) =
                                inline_window_buttons(panel.inline_windows_row(0));
                            assert!(minimize.right < maximize.left && maximize.right <= RIGHT);
                            assert!(
                                panel
                                    .inline_windows_row(windows_count.min(2).max(1) - 1)
                                    .bottom
                                    <= panel.inline_windows_footer()
                            );
                            if windows_count > 2 {
                                assert!(
                                    page_buttons(panel.inline_windows_footer()).1.bottom
                                        < panel.height()
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn spotify_match_requires_title_and_artist() {
        let track = media::Track {
            source: "Spotify.exe".into(),
            title: "Song".into(),
            artist: "Artist feat. Guest".into(),
            album: String::new(),
            playing: true,
            cover: None,
            position: 0,
            start: 0,
            end: 10,
            seekable: false,
        };
        assert!(spotify_track_matches(&track, "song", &["Artist".into()]));
        assert!(!spotify_track_matches(
            &track,
            "song",
            &["Different".into()]
        ));
        assert!(!spotify_track_matches(&track, "Other", &["Artist".into()]));
        assert!(!spotify_track_matches(&track, "song", &[]));
    }
    #[test]
    fn lyrics_use_spotify_and_dotify_sessions_without_api_state() {
        let mut track = media::Track {
            source: "Spotify.exe".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            album: String::new(),
            playing: true,
            cover: None,
            position: 0,
            start: 0,
            end: 180_000_0000,
            seekable: false,
        };
        assert_eq!(media_lyrics_query(&track).unwrap().duration, 180);
        assert!(spotify_lyrics_id(&track, &spotify::State::Disconnected).is_none());
        let id = "1VoTe7qVyqyMNLgZpQeugO";
        let state = spotify::State::Ready {
            title: track.title.clone(),
            artists: vec![track.artist.clone()],
            uri: Some(format!("spotify:track:{id}")),
            saved: None,
        };
        assert_eq!(spotify_lyrics_id(&track, &state), Some(id));
        assert!(lyrics::spotify_track_id("spotify:track:../invalid").is_none());
        track.source = "Dotify.exe".into();
        assert_eq!(media_lyrics_query(&track).unwrap().duration, 180);
        assert!(spotify_lyrics_id(&track, &state).is_none());
        assert!(!spotify_track_matches(&track, "Song", &["Artist".into()]));
        track.end = track.start;
        assert!(media_lyrics_query(&track).is_none());
        track.end = 180_000_0000;
        track.source = "Spotify.exe".into();
        track.title = "Another song".into();
        assert!(spotify_lyrics_id(&track, &state).is_none());
        track.source = "other-player".into();
        assert!(media_lyrics_query(&track).is_none());
    }
    #[test]
    fn compact_battery_stays_clear_of_cover_and_spectrum() {
        let typeface = skia_safe::FontMgr::default()
            .match_family_style("Segoe UI", FontStyle::normal())
            .unwrap();
        let font = Font::from_typeface(typeface, 18.0);
        let center = W as f32 / 2.0;
        for charge in [1, 98, 100] {
            let text_width = font.measure_str(format!("16:27  ·  {charge}%"), None).0;
            for lyrics in [0.0, 0.5, 1.0] {
                for focus in [0.0, 0.5, 1.0] {
                    let width = 240.0 + 100.0 * lyrics;
                    let right = center + (width + 16.0 * focus * (1.0 - lyrics)) / 2.0;
                    let mut media = compact_media_layout(lyrics, width, text_width);
                    fit_compact_media(&mut media, text_width, right, focus);
                    let cover_end = media.cover_center_x + (34.0 + media.cover_extra) / 2.0;
                    assert!(cover_end <= center - text_width / 2.0 - COMPACT_MEDIA_GAP + 0.001);
                    assert!(media.bar_start - SPECTRUM_REVEAL_SHIFT
                        >= center + text_width / 2.0 + COMPACT_MEDIA_GAP - 0.001);
                    let end = media.bar_start + 8.0 * media.bar_gap + media.bar_width;
                    assert!(end <= right - COMPACT_MEDIA_GAP - focus * (FOCUS_HIT_WIDTH + FOCUS_GAP) + 0.001);
                    assert!(end - media.bar_start >= 20.0);
                }
            }
        }
    }

    #[test]
    fn focus_indicator_stays_in_header_and_clear_of_side_items() {
        for clock_width in [48.0, 58.0, 86.0] {
            for (lyrics, width, file_inset) in [(0.0, 240.0, 0.0), (0.0, 256.0, 8.0), (1.0, 340.0, 8.0)] {
                let center = W as f32 / 2.0;
                let right = center + width / 2.0;
                let mut media = compact_media_layout(lyrics, width, clock_width);
                let idle = compact_focus_bounds(right, 0.0, clock_width, &media, 0.0);
                assert_eq!(idle.left - (center + clock_width / 2.0), 9.0);
                fit_compact_media(&mut media, clock_width, right - file_inset, 1.0);
                let focus = compact_focus_bounds(right, 0.0, clock_width, &media, 1.0);
                let wave_end = media.bar_start + 8.0 * media.bar_gap + media.bar_width;
                assert!(media.bar_start > center + clock_width / 2.0);
                assert!((focus.left - wave_end - FOCUS_GAP).abs() < 0.001);
                assert_eq!(focus.center_y(), media.center_y);
                assert!(focus.bottom <= 46.0 && focus.right <= right - file_inset);
            }
        }
        for side in [-1, 1] {
            let (_, left, file_width, width) = island_geometry(
                MUSIC_MODE_WIDTH, 1.0, side, DOWNLOAD_SIDE_WIDTH + FOCUS_SIDE_WIDTH, 0.0,
            );
            let right = left + width;
            let media = music_mode_layout(compact_media_layout(1.0, MUSIC_MODE_WIDTH, 58.0), 1.0, 0.0, MUSIC_TEXT_MAX_WIDTH);
            let focus = compact_focus_bounds(right, 1.0, 58.0, &media, 1.0);
            let file = compact_file_chip(left, file_width, side, 1.0);
            let card = compact_feedback_bounds(380.0, 110.0, 1.0, false);
            let download = download_badge_bounds(card, right - FOCUS_SIDE_WIDTH, 1.0, 1.0, media.center_y);
            assert_eq!(focus.center_y(), 31.0);
            assert!(focus.bottom <= 46.0 + MUSIC_MODE_EXTRA_HEIGHT);
            assert!(file.right < download.left && download.right < focus.left);
            assert!(focus.right < right && right <= W as f32 - 2.0);
        }
    }

    #[test]
    fn focus_controls_fit_in_the_notification_toolbar() {
        let first = notification_focus_preset(0);
        let second = notification_focus_preset(1);
        let focus = notification_focus_button();
        let clear = notification_clear_button();
        assert!(first.left >= LEFT + 100.0);
        assert!(first.right < second.left && second.right < focus.left);
        assert!(focus.right < clear.left && focus.top == clear.top);
        assert_eq!(notification_row(0).top - clear.bottom, CONTROL_GAP);
    }

    #[test]
    fn timer_controls_fit_and_stay_separate() {
        for mode in [timers::Mode::Timer, timers::Mode::Stopwatch] {
            let buttons = timer_buttons(mode);
            assert!(timer_tab(0).right < timer_tab(1).left);
            assert_eq!(buttons[2].top - timer_tab(0).bottom, SECTION_GAP);
            assert!(buttons[2].right < buttons[3].left);
            assert!(buttons[3].bottom < quick_height(quick_access::Shortcut::Timer, 0));
            if mode == timers::Mode::Timer {
                let value = timer_value_rect();
                assert!(buttons[0].right < value.left && value.right < buttons[1].left);
                assert!(buttons[1].right < buttons[2].left);
            }
        }
    }

    #[test]
    fn claude_request_routing_keeps_pending_requests_safe() {
        use AssistantRequestRoute::{Queue, Return, Show};
        assert_eq!(claude_request_route(false, true, false, false), Show);
        assert_eq!(claude_request_route(false, true, true, false), Queue);
        assert_eq!(claude_request_route(false, true, true, true), Return);
        assert_eq!(claude_request_route(false, true, false, true), Return);
        assert_eq!(claude_request_route(true, true, false, false), Return);
        assert_eq!(claude_request_route(false, false, false, false), Return);
    }

    #[test]
    fn discord_title_controls_and_members_fit_in_the_compact_panel() {
        for has_bot in [false, true] {
            let title = discord_call_title(has_bot);
            let button_count = if has_bot { 5 } else { 4 };
            assert!(title.width() >= 120.0);
            assert_eq!(title.right + CONTROL_GAP, trailing_button(RIGHT, PANEL_TOP, button_count - 1).left);
            assert_eq!(title.bottom + CONTROL_GAP, discord_row(0).top);
            for index in 1..button_count {
                let left = trailing_button(RIGHT, PANEL_TOP, index);
                let right = trailing_button(RIGHT, PANEL_TOP, index - 1);
                assert_eq!(right.left - left.right, CONTROL_GAP);
            }
        }
        for count in 1..=PAGE_SIZE {
            assert_eq!(discord_height(count), discord_row(count - 1).bottom + PANEL_BOTTOM_PAD);
        }
        let (previous, next) = discord_page_buttons();
        assert_eq!(previous.top - discord_row(PAGE_SIZE - 1).bottom, DISCORD_ROW_GAP);
        assert_eq!(discord_height(PAGE_SIZE + 1), next.bottom + PANEL_BOTTOM_PAD);
        assert_eq!(discord_elapsed("2 часа, 32 минуты, 4 секунды").as_deref(), Some("2:32:04"));
        assert_eq!(discord_elapsed("5 minutes, 7 seconds").as_deref(), Some("05:07"));
        let svg = include_str!("../assets/discord-icon.svg");
        let (_, tail) = svg.split_once(" d=\"").unwrap();
        let data = tail.split_once('"').unwrap().0;
        assert!(skia_safe::Path::from_svg(data).is_some());
        assert_eq!(svg.matches("<path ").count(), 1);
        assert!(svg.contains("fill=\"white\"") && !svg.contains("<rect"));
    }

    #[test]
    fn more_tools_keep_quick_settings_separate_and_fit_the_panel() {
        let hidden = quick_access::Shortcut::ScreenMirror;
        let mut shortcuts = quick_access::Shortcuts::benchmark(hidden.mask());
        shortcuts.benchmark_hide_quick(hidden);
        assert!(shortcuts.has(hidden));
        assert!(!shortcuts.hidden(hidden));
        assert!(!ordered_shortcuts(&quick_access::Shortcut::ALL, shortcuts, true).contains(&hidden));
        assert!(secondary_shortcuts(shortcuts, true).contains(&hidden));
        shortcuts.benchmark_hide_feature(hidden);
        assert!(!secondary_shortcuts(shortcuts, true).contains(&hidden));

        let count = quick_access::Shortcut::DEFAULT_QUICK.len();
        let panel = Panel {
            brightness: true, sessions: 12, media: true, master: true, mixer_visible: true,
            inline_windows: true, windows_count: 12, shortcut_offset: SHORTCUT_ROW_STEP,
        };
        let base = panel.height();
        assert!(more_tools_height(base, count, true) < HT as f32);
        for index in 0..count {
            let item = more_tool_row(base, index);
            assert!(item.left >= LEFT && item.right <= RIGHT);
        }
        assert!(more_tools_button(base).bottom < more_tool_row(base, 0).top);
        assert_eq!(more_tools_height(base, 0, true), base);
        let tile = shortcut_setting_row(0, 0.0);
        assert_eq!(shortcut_quick_button(tile).right, shortcut_visibility_button(tile).left);
    }

    #[test]
    fn settings_controls_have_consistent_spacing() {
        let group = music_settings_bounds();
        let system_group = system_settings_bounds();
        let placement_group = placement_settings_bounds(false, 0.0);
        let (lyrics, mode) = music_setting_rows();
        assert_eq!(lyrics.right, mode.left);
        assert_eq!(lyrics.top, mode.top);
        assert!(account_button().bottom < lyrics.top);
        assert!(mode.bottom < group.bottom);
        assert_eq!(system_group.top - group.bottom, SETTINGS_GROUP_GAP);
        assert_eq!(placement_group.top - system_group.bottom, SETTINGS_GROUP_GAP);
        for row in 0..4 {
            let left = shortcut_setting_row(row * 2, 0.0);
            let right = shortcut_setting_row(row * 2 + 1, 0.0);
            assert_eq!(left.top, right.top);
            assert_eq!(right.left - left.right, 8.0);
            assert_eq!(shortcut_setting_row((row + 1) * 2, 0.0).top - left.bottom, PLACEMENT_ROW_GAP);
        }
        let [(_, light, _), (_, gpu, _)] = renderer_buttons();
        let restart = renderer_restart_button();
        let notification = notifications_setting_row();
        assert!(notification.bottom < light.top);
        assert!(restart.left >= SETTINGS_LABEL_LEFT + 56.0);
        assert_eq!(light.left - restart.right, RENDERER_BUTTON_GAP);
        assert_eq!(gpu.left - light.right, RENDERER_BUTTON_GAP);
        assert_eq!(autostart_row().top, notification.top);
        assert_eq!(autostart_row().left, notification.right);
        let [(_, auto, _), (_, russian, _), (_, english, _)] = ocr_language_buttons();
        assert!(restart.bottom < auto.top);
        assert!(auto.left >= SETTINGS_LABEL_LEFT + 72.0);
        assert_eq!(russian.left - auto.right, 8.0);
        assert_eq!(english.left - russian.right, 8.0);
        for right in [account_button().right, settings_icon_button(mode).right,
            settings_icon_button(autostart_row()).right, gpu.right, english.right,
            settings_icon_button(placement_button()).right] {
            assert_eq!(right, SETTINGS_RIGHT);
        }
        assert_eq!(settings_height(false, 0.0), placement_button().bottom + SETTINGS_GROUP_PAD + PANEL_BOTTOM_PAD);
        for count in 0..=quick_access::Shortcut::ALL.len() {
            for clock_width in [56.0, 155.0, 220.0] {
                let (buttons, _, offset) = shortcut_positions(count, clock_width);
                let grid = shortcut_setting_row(0, offset);
                let settings = settings_button();
                for rect in buttons.into_iter().chain([settings]).map(shortcut_preview_rect) {
                    assert!(rect.left >= LEFT && rect.right <= RIGHT);
                    assert!(rect.bottom + CONTROL_GAP <= grid.top);
                }
                assert!(settings_height(true, offset) < HT as f32);
            }
        }
    }

    #[test]
    fn quick_access_controls_fit_all_combinations() {
        for clock_width in [48.0, 100.0, 160.0, 220.0] {
            for count in 0..=quick_access::Shortcut::ALL.len() {
                let (rects, header, offset) = shortcut_positions(count, clock_width);
                assert_eq!(rects.len(), count);
                let clock_left = W as f32 / 2.0 - clock_width / 2.0;
                let clock_right = W as f32 / 2.0 + clock_width / 2.0;
                for (i, rect) in rects.iter().enumerate() {
                    for previous in &rects[..i] {
                        if rect.top == previous.top {
                            let gap = if rect.left >= previous.right {
                                rect.left - previous.right
                            } else if previous.left >= rect.right {
                                previous.left - rect.right
                            } else {
                                -1.0
                            };
                            let minimum = 8.0;
                            assert!(gap >= minimum, "shortcut gap must be at least {minimum}px");
                        }
                    }
                    if i < header {
                        assert!(rect.left >= 52.0 && rect.right <= 388.0);
                        assert!(rect.right <= clock_left - 8.0 || rect.left >= clock_right + 8.0);
                    } else {
                        assert!(rect.top >= HEADER_HEIGHT && rect.bottom < PANEL_TOP + offset);
                        assert!(rect.right <= 204.0 || rect.left >= 276.0);
                    }
                    for previous in &rects[..i] {
                        assert!(
                            rect.right <= previous.left
                                || rect.left >= previous.right
                                || rect.top >= previous.bottom
                                || rect.bottom <= previous.top
                        );
                    }
                }
            }
        }
        let face = skia_safe::FontMgr::default().match_family_style("Segoe UI", FontStyle::normal()).unwrap();
        let clock_font = Font::from_typeface(face, 18.0);
        for hour in 0..24 {
            for minute in 0..60 {
                let width = clock_font.measure_str(format!("{hour:02}:{minute:02}"), None).0;
                assert_eq!(shortcut_positions(8, width).1, 7, "clock width: {width}");
            }
        }
        for count in 0..=8 {
            let (rects, header, _) = shortcut_positions(count, 56.0);
            let left = rects[..header].iter().filter(|r| r.right <= W as f32 / 2.0).count();
            let right = rects[..header].iter().filter(|r| r.left >= W as f32 / 2.0).count();
            assert!(left.abs_diff(right) <= 1, "unbalanced at {count} buttons: {left}/{right}");
        }
        let (header_rects, header, offset) = shortcut_positions(9, 56.0);
        assert_eq!(header, 7);
        assert_eq!(header_rects[..header].iter().filter(|r| r.right <= W as f32 / 2.0).count(), 4);
        assert_eq!(header_rects[..header].iter().filter(|r| r.left >= W as f32 / 2.0).count(), 3);
        assert_eq!(offset, SHORTCUT_ROW_STEP);
        assert!(header_rects[7].top > header_rects[0].bottom);
        assert_eq!(header_rects[7].left, header_rects[0].left);
        assert_eq!(header_rects[8].right, settings_button().right);
        let settings = settings_button();
        assert_eq!(settings.top, header_rects[0].top);
        for rect in &header_rects {
            assert!(settings.right <= rect.left || settings.left >= rect.right
                || settings.bottom <= rect.top || settings.top >= rect.bottom);
        }
        let (outer, _, _) = shortcut_positions(2, 56.0);
        assert_eq!(outer[0].left, 52.0);
        assert_eq!(outer[1].left, 356.0);
        let (rects, _, _) = shortcut_positions(9, 100.0);
        let layout: Vec<_> = quick_access::Shortcut::ALL.into_iter().zip(rects).collect();
        let message_width = header_message_width(&layout);
        let center = W as f32 / 2.0;
        for (_, rect) in layout.iter().filter(|(_, rect)| rect.top < HEADER_HEIGHT) {
            assert!(
                rect.right <= center - message_width / 2.0
                    || rect.left >= center + message_width / 2.0
            );
        }
        for count in 0..=quick_access::Shortcut::ALL.len() {
            let (rects, header, _) = shortcut_positions(count, 56.0);
            let settings = settings_button();
            let (beside_clock, below_clock) = rects.split_at(header);
            assert_eq!(header, count.min(7));
            assert!(beside_clock.iter().all(|rect| rect.top == settings.top));
            for row in below_clock.chunk_by(|a, b| a.top == b.top) {
                assert_eq!(row[0].left, 52.0);
                assert!(row.len() <= 8 && row[0].top >= settings.bottom + SECTION_GAP);
                for pair in row.chunks_exact(2) {
                    assert_eq!(pair[0].left + pair[1].right, W as f32);
                }
                for group in [row.iter().step_by(2), row[1..].iter().step_by(2)] {
                    for (before, after) in group.clone().zip(group.skip(1)) {
                        assert_eq!((after.left - before.left).abs(), LIST_STEP);
                    }
                }
            }
        }
        let (with_overflow, header, offset) = shortcut_positions(8, 56.0);
        let (without_overflow, _, _) = shortcut_positions(7, 56.0);
        assert_eq!(header, 7);
        assert_eq!(offset, SHORTCUT_ROW_STEP);
        assert_eq!(with_overflow[header].top, settings_button().top + SHORTCUT_ROW_STEP);
        assert_eq!(&with_overflow[..header], without_overflow.as_slice());
        let mask = quick_access::Shortcut::ScreenMirror.mask();
        let ordered = ordered_shortcuts(
            &quick_access::Shortcut::ALL, quick_access::Shortcuts::benchmark(mask), true,
        );
        assert_eq!(ordered[0], quick_access::Shortcut::ScreenMirror);
        assert_eq!(ordered.iter().filter(|&&shortcut| shortcut == ordered[0]).count(), 1);
        for n in [0, 1, 4, 5, 20] {
            assert!(quick_height(quick_access::Shortcut::Mixer, n) < HT as f32);
        }
    }

    #[test]
    fn player_and_settings_buttons_do_not_overlap() {
        let save = button_rect(260.0, PANEL_TOP + 12.0);
        let previous = button_rect(300.0, PANEL_TOP + 12.0);
        assert!(save.right <= previous.left);
        assert!(settings_button().top >= 0.0 && settings_button().bottom < 46.0);
        assert!(music_setting_rows().0.top - account_button().bottom >= 6.0);
    }

    #[test]
    fn mixer_buttons_fit_and_stay_clear_of_sliders() {
        for brightness in [false, true] {
            for sessions in [0, 1, PAGE_SIZE, PAGE_SIZE + 1] {
                let panel = Panel {
                    brightness,
                    sessions,
                    media: true,
                    master: true,
                    mixer_visible: true,
                    inline_windows: false,
                    windows_count: 0,
                    shortcut_offset: 0.0,
                };
                for index in 0..sessions.min(PAGE_SIZE) {
                    let top = panel.row(index);
                    let button = mute_button(top);
                    assert!(button.top >= top && button.bottom <= top + ROW);
                    assert!(button.left > TRACK_END + 5.0);
                    assert!(!row_hover(
                        (f64::from(button.left + 1.0), f64::from(button.top + 1.0)),
                        top
                    ));
                }
                if panel.pages() > 1 {
                    let (previous, next) = page_buttons(panel.footer());
                    assert!(previous.top > panel.footer() && previous.right < next.left);
                    assert_eq!(previous.left + next.right, W as f32);
                    assert!(next.bottom + 8.0 <= panel.height());
                }
                assert!(panel.height() < HT as f32);
            }
        }
    }
}
