#![windows_subsystem = "windows"]
mod airplay;
mod app_frame;
mod app_input;
mod app_media;
mod app_notifications;
mod app_panel_render;
mod app_runtime;
mod app_services;
mod discord;
mod discord_local;
mod music_light_show;
mod visualizer;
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
mod cover_strip;
mod downloads;
mod gpu_renderer;
mod focus;
mod island_geometry;
mod lyrics;
mod media;
mod notifications;
mod player_controls;
mod quick_access;
mod raster_renderer;
mod screen_ocr;
mod screen_search;
mod screen_translation;
mod shelf;
mod spotify;
mod system_status;
mod performance;
mod fps_service;
mod dxgi_fps;
mod text_fallback;
mod timers;

use cover_gradient::{GradientMotion, MusicBackdrop, Palette};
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

fn pointer_over_capsule(hwnd: H) -> bool {
    use windows::Win32::{Foundation::POINT, UI::WindowsAndMessaging::WindowFromPoint};
    let mut point = WinPoint { x: 0, y: 0 };
    let mut rect = WinRect { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe {
        if GetCursorPos(&mut point) == 0 || GetWindowRect(hwnd, &mut rect) == 0
            || WindowFromPoint(POINT { x: point.x, y: point.y }).0 != hwnd
        {
            return false;
        }
    }
    HIT_SHAPE.with(|shape| shape.get().contains(
        (point.x - rect.left) as f32 + 0.5,
        (point.y - rect.top) as f32 + 0.5,
    ))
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
        if self.value == target && self.velocity == 0.0 { return; }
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
    More,
    Hourglass,
    Timer,
    Minus,
    Reset,
    MusicNote,
    MusicMode,
    Brightness,
    Mixer,
    Performance,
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
const PLACEMENT_PAGE_SIZE: usize = 5;

fn placement_header() -> (Rect, Rect, Rect) {
    let reset = Rect::from_xywh(SETTINGS_RIGHT - 58.0, PANEL_TOP, 58.0, BUTTON_SIZE);
    let next = button_rect(reset.left - CONTROL_GAP - BUTTON_SIZE, PANEL_TOP);
    let previous = button_rect(next.left - BUTTON_SIZE - 34.0, PANEL_TOP);
    (previous, next, reset)
}

fn shortcut_setting_row(index: usize, overflow: f32) -> Rect {
    let rows = overflow / SHORTCUT_ROW_STEP;
    let y = shortcut_preview_rect(settings_button()).bottom + rows * SHORTCUT_PREVIEW_STEP + 10.0
        + index as f32 * (PLACEMENT_ROW_HEIGHT + PLACEMENT_ROW_GAP);
    Rect::from_xywh(LEFT + SETTINGS_INSET, y, RIGHT - LEFT - 2.0 * SETTINGS_INSET, PLACEMENT_ROW_HEIGHT)
}

fn placement_choices(tile: Rect, shortcut: quick_access::Shortcut) -> impl Iterator<Item = (quick_access::Placement, Rect)> {
    use quick_access::Placement;
    let choices: &[Placement] = if shortcut.supports_inline() {
        &[Placement::Inline, Placement::Bar, Placement::More, Placement::Hidden]
    } else {
        &[Placement::Bar, Placement::More, Placement::Hidden]
    };
    let width = 46.0;
    let start = placement_function_toggle(tile).left - CONTROL_GAP - width * choices.len() as f32;
    choices.iter().copied().enumerate().map(move |(index, place)| {
        (place, Rect::from_xywh(start + width * index as f32, tile.top, width - 2.0, tile.height()))
    })
}
fn placement_function_toggle(tile: Rect) -> Rect {
    Rect::from_xywh(tile.right - 40.0, tile.top, 40.0, tile.height())
}
fn placement_selector(tile: Rect) -> Rect {
    Rect::from_xywh(placement_function_toggle(tile).left - CONTROL_GAP - 94.0,
        tile.top, 94.0, tile.height())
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
fn placement_settings_bounds() -> Rect {
    let header = placement_button();
    settings_group(header.top, header.bottom)
}
const SWIPE_HINT_HEIGHT: f32 = 22.0;
fn settings_height(open: bool, overflow: f32) -> f32 {
    if open {
        shortcut_setting_row(PLACEMENT_PAGE_SIZE - 1, overflow).bottom + PANEL_BOTTOM_PAD
    } else {
        placement_settings_bounds().bottom + SWIPE_HINT_HEIGHT + PANEL_BOTTOM_PAD
    }
}
fn shortcut_preview_rect(rect: Rect) -> Rect {
    let center = W as f32 / 2.0;
    let x = center + (rect.center_x() - center) * 0.90 - rect.width() / 2.0;
    let row = (rect.top - 7.0) / SHORTCUT_ROW_STEP;
    let y = row * SHORTCUT_PREVIEW_STEP;
    Rect::from_xywh(x, placement_header().0.bottom + CONTROL_GAP + 3.0 + y,
        rect.width(), rect.height())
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
    use quick_access::{Placement, Shortcut};
    Shortcut::ALL.into_iter().filter(|&shortcut| {
        !shortcuts.hidden(shortcut) && shortcuts.placement(shortcut) == Placement::More
            && (shortcut != Shortcut::Notifications || notifications)
    }).collect()
}
fn ordered_shortcuts(
    order: &[quick_access::Shortcut], shortcuts: quick_access::Shortcuts, notifications_enabled: bool,
) -> Vec<quick_access::Shortcut> {
    use quick_access::{Placement, Shortcut};
    let visible = |shortcut| !shortcuts.hidden(shortcut) && shortcuts.placement(shortcut) == Placement::Bar
        && (shortcut != Shortcut::Notifications || notifications_enabled);
    order.iter().copied().filter(|&shortcut| visible(shortcut)).collect()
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
        quick_access::Shortcut::Performance => Icon::Performance,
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
        quick_access::Shortcut::Performance => performance::panel_height(),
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
        let previous = line.len();
        if previous != 0 { line.push(' '); }
        line.push_str(word);
        if text_fallback::width(font, &line) <= width {
            continue;
        }
        line.truncate(previous);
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
    if question_lines.is_empty() || question.options.len() > 4 {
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
    source.as_bytes().windows(7).any(|part| part.eq_ignore_ascii_case(b"spotify"))
}
fn spotify_track_matches(track: &media::Track, title: &str, artists: &[String]) -> bool {
    is_spotify_source(&track.source)
        && spotify::track_matches_identity((&track.title, &track.artist), title, artists)
}
fn spotify_lyrics_id<'a>(track: &media::Track, state: &'a spotify::State) -> Option<&'a str> {
    match state {
        spotify::State::Ready { title, artists, uri: Some(uri), .. }
            if spotify_track_matches(track, title, artists) => lyrics::spotify_track_id(uri),
        _ => None,
    }
}
fn media_lyrics_duration(track: &media::Track) -> u64 {
    (track.end.saturating_sub(track.start).max(0) as u64 + 5_000_000) / 10_000_000
}

fn media_lyrics_source(source: &str) -> bool {
    [b"spotify".as_slice(), b"dotify".as_slice()].into_iter().any(|name| {
        source.as_bytes().windows(name.len()).any(|part| part.eq_ignore_ascii_case(name))
    })
}

fn media_lyrics_query(track: &media::Track) -> Option<lyrics::Query> {
    if !media_lyrics_source(&track.source)
        || track.title.trim().is_empty()
        || track.artist.trim().is_empty()
    {
        return None;
    }
    Some(lyrics::Query {
        title: track.title.trim().to_owned(),
        artist: track.artist.trim().to_owned(),
        album: track.album.trim().to_owned(),
        duration: media_lyrics_duration(track),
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
    if scale != 1.0 {
        canvas.translate((cx, cy));
        canvas.scale((scale, scale));
        canvas.translate((-cx, -cy));
    }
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
    if scale != 1.0 {
        canvas.translate((cx, cy));
        canvas.scale((scale, scale));
        canvas.translate((-cx, -cy));
    }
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
    if alpha == 0 { return; }
    let center = (
        (rect.left + rect.right) * 0.5,
        (rect.top + rect.bottom) * 0.5,
    );
    canvas.save();
    if scale != 1.0 {
        canvas.translate(center);
        canvas.scale((scale, scale));
        canvas.translate((-center.0, -center.1));
    }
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
        Icon::Performance => {
            stroke(&[(-7.0, 0.0), (-4.2, 0.0), (-2.0, -4.5), (1.1, 4.7), (3.4, -0.5), (7.0, -0.5)]);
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
    let end = fitting_prefix(value, |prefix| text_fallback::width(font, prefix) <= width);
    let last_space = value[..end].rfind(char::is_whitespace);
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
const MUSIC_CIRCULAR_TEXT_MAX_WIDTH: f32 = 132.0;


struct MusicLabels {
    title: String,
    artist: String,
    title_font: Font,
    artist_font: Font,
    song: String,
    performer: String,
    width: f32,
    max_width: f32,
}

impl MusicLabels {
    fn new(font: &Font, track: &media::Track, max_width: f32) -> Self {
        let mut title_font = font.clone();
        title_font.set_size(15.0);
        let mut artist_font = font.clone();
        artist_font.set_size(12.0);
        let song = fit_label(&title_font, &track.title, max_width);
        let performer = fit_label(&artist_font, &track.artist, max_width);
        let width = text_fallback::width(&title_font, &song)
            .max(text_fallback::width(&artist_font, &performer));
        Self { title: track.title.clone(), artist: track.artist.clone(), title_font, artist_font, song, performer, width, max_width }
    }

    fn matches(&self, track: &media::Track, max_width: f32) -> bool {
        self.max_width == max_width && self.title == track.title && self.artist == track.artist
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
    Wave = 4,
    Spectrum,
    Trajectories,
    RedNoise,
    Crt,
}
impl MusicStyle {
    const ALL: [Self; 6] = [
        Self::Classic, Self::Wave, Self::Spectrum,
        Self::Trajectories, Self::RedNoise, Self::Crt,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Classic => "Классика",
            Self::Wave => "Волна",
            Self::Spectrum => "Спектр",
            Self::Trajectories => "Траектории",
            Self::RedNoise => "Красный шум",
            Self::Crt => "ЭЛТ",
        }
    }

    fn has_scene(self) -> bool {
        matches!(self, Self::Trajectories | Self::RedNoise | Self::Crt)
    }

    fn intensity(self) -> f32 {
        match self {
            Self::Trajectories => 0.74,
            Self::RedNoise => 0.90,
            Self::Crt => 0.60,
            _ => (self as u32 - 1) as f32 * 0.25,
        }
    }
}

fn save_music_mode(style: Option<MusicStyle>) -> std::io::Result<()> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(r"Software\WindowIsland")?;
    key.set_value("MusicModeV2", &style.map_or(0, |style| style as u32))
}

fn decode_music_mode(value: Option<u32>, legacy: bool) -> Option<MusicStyle> {
    match value {
        Some(2 | 3) => Some(MusicStyle::Classic),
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

fn load_music_cover_color() -> bool {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\WindowIsland")
        .and_then(|key| key.get_value::<u32, _>("MusicSceneCoverColor"))
        .is_ok_and(|value| value != 0)
}

fn save_music_cover_color(enabled: bool) -> std::io::Result<()> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(r"Software\WindowIsland")?;
    key.set_value("MusicSceneCoverColor", &u32::from(enabled))
}

const MUSIC_STYLE_EXTRA_WIDTH: f32 = 30.0;
const MUSIC_STYLE_EXTRA_HEIGHT: f32 = 12.0;
const CIRCULAR_VISUALIZER_WIDTH: f32 = 56.0;
const CIRCULAR_VISUALIZER_HEIGHT: f32 = 24.0;

fn music_style_back() -> Rect {
    button_rect(LEFT, PANEL_TOP)
}
fn music_style_off() -> Rect {
    Rect::from_xywh(RIGHT - 68.0, PANEL_TOP, 68.0, BUTTON_SIZE)
}
fn music_style_color() -> Rect {
    let width = 126.0;
    Rect::from_xywh(music_style_off().left - CONTROL_GAP - width, PANEL_TOP, width, BUTTON_SIZE)
}
fn music_style_row(index: usize) -> Rect {
    let width = (RIGHT - LEFT - CONTROL_GAP) / 2.0;
    let x = LEFT + (index % 2) as f32 * (width + CONTROL_GAP);
    let y = TOOLBAR_LIST_TOP + (index / 2) as f32 * (BUTTON_SIZE + CONTROL_GAP);
    Rect::from_xywh(x, y, width, BUTTON_SIZE)
}
fn visualizer_style_button(index: usize) -> Rect {
    let width = 31.0;
    let x = RIGHT - width - (visualizer::Style::ALL.len() - 1 - index) as f32 * (width + 6.0);
    let y = music_style_row(MusicStyle::ALL.len() - 1).bottom + CONTROL_GAP;
    Rect::from_xywh(x, y, width, BUTTON_SIZE)
}
fn music_style_menu_height() -> f32 {
    visualizer_style_button(0).bottom + PANEL_BOTTOM_PAD
}

#[derive(Clone, Copy)]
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
    let bar_start = (MUSIC_TEXT_LEFT + text_width + COMPACT_MEDIA_GAP + visualizer::REVEAL_SHIFT).max(288.0);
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

fn grow_circular_visualizer(layout: &mut CompactMediaLayout, amount: f32, music: f32, header_bottom: f32) {
    if amount <= 0.001 {
        return;
    }
    let extra = amount * CIRCULAR_VISUALIZER_HEIGHT;
    // Keep the larger shader viewport while fitting the media row to the compact header.
    let previous_center = layout.center_y + extra / 2.0;
    let previous_bottom = header_bottom + extra * music;
    let room = previous_center.min(previous_bottom - previous_center);
    layout.bar_amplitude = (layout.bar_amplitude + extra * 0.94).min((2.0 * room - 6.5).max(0.0));
    layout.center_y += extra * (1.0 - music) / 2.0;
    layout.bar_gap += amount * (1.0 - music) * CIRCULAR_VISUALIZER_WIDTH / 8.0;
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

const COMPACT_MEDIA_GAP: f32 = 8.0;

fn fit_compact_media(
    media: &mut CompactMediaLayout, title_width: f32, right: f32, focus_inline: f32,
) {
    let center = W as f32 / 2.0;
    let half_cover = (34.0 + media.cover_extra) / 2.0;
    media.cover_center_x = media.cover_center_x.min(
        center - title_width / 2.0 - COMPACT_MEDIA_GAP - half_cover,
    );

    let start = center + title_width / 2.0 + COMPACT_MEDIA_GAP + visualizer::REVEAL_SHIFT;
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

#[derive(Default)]
struct SubtitleLayout {
    text: String,
    lines: Vec<(skia_safe::TextBlob, f32)>,
}

impl SubtitleLayout {
    fn draw(&mut self, canvas: &skia_safe::Canvas, font: &Font, text: &str, alpha: u8) {
        const AVAILABLE: f32 = 340.0 - 48.0;
        if alpha == 0 { return; }
        if self.text != text {
            self.text.clear();
            self.text.push_str(text);
            self.lines = lyric_lines(font, text, AVAILABLE).iter()
                .filter_map(|line| text_fallback::prepare(font, line)).collect();
        }
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(Color::from_argb(alpha, 235, 238, 245));
        canvas.save();
        canvas.clip_rect(Rect::from_xywh((W as f32 - AVAILABLE) / 2.0, 45.0, AVAILABLE, 44.0), None, true);
        for (index, (blob, width)) in self.lines.iter().enumerate() {
            let baseline = if self.lines.len() == 1 { 70.0 } else { 62.0 + 17.0 * index as f32 };
            canvas.draw_text_blob(blob, ((W as f32 - width) / 2.0, baseline), &paint);
        }
        canvas.restore();
    }
}
// Find a UTF-8 boundary without allocating a table for the entire input.
fn fitting_prefix(value: &str, fits: impl Fn(&str) -> bool) -> usize {
    let mut low = 0;
    let mut high = value.len();
    while low < high {
        let mid = value.ceil_char_boundary(low + (high - low).div_ceil(2));
        if fits(&value[..mid]) {
            low = mid;
        } else {
            high = value.floor_char_boundary(mid - 1);
        }
    }
    low
}

#[test]
fn prefix_search_never_splits_utf8() {
    for text in ["", "abc", "あいう", "aЯ🌗漢字"] {
        for limit in 0..=text.len() {
            assert_eq!(fitting_prefix(text, |s| s.len() <= limit), text.floor_char_boundary(limit));
        }
    }
}

fn fit_label(font: &Font, value: &str, max: f32) -> String {
    if text_fallback::width(font, value) <= max {
        return value.to_owned();
    }
    let ellipsis_width = text_fallback::width(font, "…");
    if ellipsis_width > max {
        return String::new();
    }
    let end = fitting_prefix(value, |prefix| text_fallback::width(font, prefix) + ellipsis_width <= max);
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
const COVER_LOAD_GRACE: Duration = Duration::from_millis(280);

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
    PhoneFile(std::path::PathBuf),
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
            CompactFeedbackKind::Download(_) | CompactFeedbackKind::Downloading(_)
                | CompactFeedbackKind::PhoneFile(_) => 380.0,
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
        CompactFeedbackKind::Download(path) | CompactFeedbackKind::PhoneFile(path) => {
            let mut caption_font = font.clone();
            caption_font.set_size(12.0);
            let caption = if matches!(feedback.kind, CompactFeedbackKind::PhoneFile(_)) {
                "С iPhone"
            } else {
                "Загрузка завершена"
            };
            draw_label(canvas, &caption_font, caption, text_left, bounds.top + 23.0, secondary);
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
    music_backdrop: MusicBackdrop,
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
    placement_picker: Option<quick_access::Shortcut>,
    placement_page: usize,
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
    performance: performance::Overlay,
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
    swipe_start: Option<(f64, f64)>,
    tucked: bool,
    grip_presented: bool,
    tuck: Motion,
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
    lyrics_track_hold_until: Option<Instant>,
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
    lyrics_retry: [Option<(Instant, lyrics::Request)>; 2],
    lyrics_attempts: [u8; 2],
    lyrics_transition: LyricTransition,
    lyric_masks: [visualizer::LyricMask; 2],
    lyric_subtitles: [SubtitleLayout; 2],
    next_lyric_at: Option<Instant>,
    lyric_motion: visualizer::LyricMotion,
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
    playback: app_media::Playback,
    gradient_motion: GradientMotion,
    meter: Option<audio_meter::Meter>,
    startup_proxy: Option<winit::event_loop::EventLoopProxy<()>>,
    download_tx: std::sync::mpsc::Sender<downloads::Event>,
    download_rx: std::sync::mpsc::Receiver<downloads::Event>,
    active_downloads: Vec<downloads::Transfer>,
    recent_downloads: Vec<std::path::PathBuf>,
    pending_downloads: std::collections::VecDeque<std::path::PathBuf>,
    pending_phone_file: Option<std::path::PathBuf>,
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
    visualizer_motion: visualizer::Motion,
    circular_visualizer_size: Motion,
    music_mode: Option<MusicStyle>,
    music_styles_open: bool,
    music_cover_color: bool,
    visualizer_style: visualizer::Style,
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
        let (commands, _) = std::sync::mpsc::channel();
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
            music_backdrop: Default::default(),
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
            placement_picker: None,
            placement_page: 0,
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
            performance: performance::Overlay::default(),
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
            swipe_start: None,
            tucked: false,
            grip_presented: false,
            tuck: Motion::default(),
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
            lyrics_track_hold_until: None,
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
            lyrics_retry: [None, None],
            lyrics_attempts: [0; 2],
            lyrics_transition: LyricTransition::default(),
            lyric_masks: Default::default(),
            lyric_subtitles: Default::default(),
            next_lyric_at: None,
            lyric_motion: Default::default(),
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
            playback: app_media::Playback::default(),
            gradient_motion: GradientMotion::default(),
            meter: None,
            startup_proxy: Some(proxy),
            download_tx,
            download_rx,
            active_downloads: Vec::new(),
            recent_downloads: Vec::new(),
            pending_downloads: std::collections::VecDeque::new(),
            pending_phone_file: None,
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
            visualizer_motion: Default::default(),
            circular_visualizer_size: Motion::default(),
            music_mode,
            music_styles_open: false,
            music_cover_color: load_music_cover_color(),
            visualizer_style: visualizer::Style::load(),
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
    fn append_codex_text(&mut self, text: &str) {
        if text.is_empty() || text.chars().any(char::is_control) {
            return;
        }
        let Some(input) = self.codex_question.as_ref()
            .and_then(|question| codex_reply_layout(&self.font, question))
            .and_then(|layout| layout.input) else { return };
        let candidate = format!("{}{text}", self.codex_input);
        let mut font = self.font.clone();
        font.set_size(12.0);
        if candidate.encode_utf16().count() <= 1000
            && wrap_reply_input(&font, &candidate, input.width() - 22.0, 3).is_some()
        {
            self.codex_input = candidate;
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
        self.airplay = None;
        self.mirror_reveal = None;
        self.mirror_observer = None;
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
        self.app_volume_request += 1;
        if self.commands.send(system_status::Command::AdjustWheelVolume {
            pid: (pid != 0).then_some(pid), delta, request: self.app_volume_request,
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
                CompactFeedbackKind::PhoneFile(path) if now < previous.expires && self.pending_phone_file.is_none() => {
                    self.pending_phone_file = Some(path);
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
            Shortcut::Performance => {
                self.performance.service_setup_available = fps_service::setup_available();
                self.performance.windows = list_windows(self.hwnd);
                self.page = self.performance.window.and_then(|selected| {
                    self.performance.windows.iter().position(|&window| window == selected)
                }).unwrap_or(0) / performance::WINDOWS_PER_PAGE;
                self.quick_view = Some(shortcut);
            }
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
                self.settings_placement_open = false;
                self.placement_picker = None;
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
                && (self.shortcuts.inline(Shortcut::Brightness)
                    || self.quick_view == Some(Shortcut::Brightness)),
            sessions: if !self.shortcuts.hidden(Shortcut::Mixer)
                && (self.shortcuts.inline(Shortcut::Mixer)
                    || self.quick_view == Some(Shortcut::Mixer))
            {
                self.status.sessions.len()
            } else {
                0
            },
            media: !self.shortcuts.hidden(Shortcut::Music)
                && self.playback.track.is_some()
                && (self.shortcuts.inline(Shortcut::Music)
                    || self.quick_view == Some(Shortcut::Music)),
            master: !self.shortcuts.hidden(Shortcut::Volume)
                && (self.shortcuts.inline(Shortcut::Volume)
                    || self.quick_view == Some(Shortcut::Volume)),
            mixer_visible: !self.shortcuts.hidden(Shortcut::Mixer)
                && (self.shortcuts.inline(Shortcut::Mixer)
                    || self.quick_view == Some(Shortcut::Mixer)),
            inline_windows: self.shortcuts.inline(Shortcut::Windows)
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
        if let Some(window) = &self.window {
            window.request_redraw();
        }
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
                self.grip_presented = false;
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
        self.reduce = reduced_motion();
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
        let position = layout.tucked_position(self.tuck.value);
        if window.outer_position().ok() != Some(position) {
            window.set_outer_position(position);
        }
        if changed {
            let resize = self.display.size != layout.size;
            self.display = layout;
            self.grip_presented = false;
            self.window_region = None;
            self.cursor = (-1000.0, -1000.0);
            if resize {
                self.music_backdrop.clear();
                drop(self.gpu.take());
                self.renderer_retry = None;
            }
            self.kick();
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
    if command.as_deref() == Some("--setup-fps-service") {
        if let Err(error) = fps_service::install() {
            log_island_exit(&error.to_string(), None);
            std::process::exit(1);
        }
        return;
    }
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
mod layout_tests;
