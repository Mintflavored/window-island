#![windows_subsystem = "windows"]
use std::{ffi::c_void, mem::zeroed, ptr::null_mut};
type H = *mut c_void;
type W = usize;
type L = isize;
#[repr(C)]
struct Size {
    cx: i32,
    cy: i32,
}
#[repr(C)]
struct Blend {
    op: u8,
    flags: u8,
    alpha: u8,
    format: u8,
}
#[repr(C)]
struct BitmapHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bits: u16,
    compression: u32,
    image_size: u32,
    x: i32,
    y: i32,
    used: u32,
    important: u32,
}
#[repr(C)]
struct BitmapInfo {
    header: BitmapHeader,
    colors: [u32; 1],
}
#[repr(C)]
struct DevMode {
    device: [u16; 32],
    spec: u16,
    driver: u16,
    size: u16,
    extra: u16,
    fields: u32,
    position_x: i32,
    position_y: i32,
    orientation: u32,
    fixed_output: u32,
    color: i16,
    duplex: i16,
    y_resolution: i16,
    tt_option: i16,
    collate: i16,
    form: [u16; 32],
    log_pixels: u16,
    bits_per_pixel: u32,
    width: u32,
    height: u32,
    display_flags: u32,
    frequency: u32,
    icm_method: u32,
    icm_intent: u32,
    media_type: u32,
    dither_type: u32,
    reserved1: u32,
    reserved2: u32,
    panning_width: u32,
    panning_height: u32,
}
#[repr(C)]
struct TrackMouse {
    size: u32,
    flags: u32,
    hwnd: H,
    hover_time: u32,
}
#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}
#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[repr(C)]
struct Msg {
    hwnd: H,
    message: u32,
    w: W,
    l: L,
    time: u32,
    pt: Point,
    private: u32,
}
#[repr(C)]
struct Paint {
    dc: H,
    erase: i32,
    rect: Rect,
    restore: i32,
    inc: i32,
    reserved: [u8; 32],
}
#[repr(C)]
struct WndClass {
    style: u32,
    proc: Option<unsafe extern "system" fn(H, u32, W, L) -> L>,
    cls_extra: i32,
    wnd_extra: i32,
    instance: H,
    icon: H,
    cursor: H,
    background: H,
    menu: *const u16,
    class: *const u16,
}
#[repr(C)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}
#[repr(C)]
struct Power {
    ac: u8,
    flags: u8,
    percent: u8,
    system_status: u8,
    lifetime: u32,
    full_lifetime: u32,
}
#[link(name = "user32")]
extern "system" {
    fn EnumDisplaySettingsW(device: *const u16, mode: u32, devmode: *mut DevMode) -> i32;
    fn RegisterClassW(c: *const WndClass) -> u16;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: H,
        menu: H,
        instance: H,
        param: H,
    ) -> H;
    fn DefWindowProcW(h: H, m: u32, w: W, l: L) -> L;
    fn ShowWindow(h: H, n: i32) -> i32;
    fn UpdateWindow(h: H) -> i32;
    fn GetMessageW(m: *mut Msg, h: H, min: u32, max: u32) -> i32;
    fn TranslateMessage(m: *const Msg) -> i32;
    fn DispatchMessageW(m: *const Msg) -> L;
    fn PostQuitMessage(code: i32);
    fn SetTimer(h: H, id: usize, ms: u32, callback: H) -> usize;
    fn KillTimer(h: H, id: usize) -> i32;
    fn InvalidateRect(h: H, r: *const Rect, erase: i32) -> i32;
    fn BeginPaint(h: H, p: *mut Paint) -> H;
    fn EndPaint(h: H, p: *const Paint) -> i32;
    fn GetSystemMetrics(n: i32) -> i32;
    fn SetWindowPos(h: H, after: H, x: i32, y: i32, w: i32, ht: i32, flags: u32) -> i32;
    fn LoadCursorW(instance: H, name: *const u16) -> H;
    fn UpdateLayeredWindow(
        h: H,
        dst: H,
        pos: *const Point,
        size: *const Size,
        src: H,
        origin: *const Point,
        key: u32,
        blend: *const Blend,
        flags: u32,
    ) -> i32;
    fn TrackMouseEvent(t: *mut TrackMouse) -> i32;
    fn FillRect(dc: H, r: *const Rect, brush: H) -> i32;
    fn DrawTextW(dc: H, text: *const u16, len: i32, r: *mut Rect, format: u32) -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    fn GdiFlush() -> i32;
    fn CreateDIBSection(
        dc: H,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: H,
        offset: u32,
    ) -> H;
    fn CreateCompatibleDC(dc: H) -> H;
    fn DeleteDC(dc: H) -> i32;
    fn CreateSolidBrush(color: u32) -> H;
    fn DeleteObject(o: H) -> i32;
    fn SetTextColor(dc: H, c: u32) -> u32;
    fn SetBkMode(dc: H, mode: i32) -> i32;
    fn CreateFontW(
        h: i32,
        w: i32,
        e: i32,
        o: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        out: u32,
        clip: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> H;
    fn SelectObject(dc: H, obj: H) -> H;
}
#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(period: u32) -> u32;
    fn timeEndPeriod(period: u32) -> u32;
}
#[link(name = "kernel32")]
extern "system" {
    fn GetTickCount64() -> u64;
    fn GetModuleHandleW(name: *const u16) -> H;
    fn GetLocalTime(t: *mut SystemTime);
    fn GetSystemPowerStatus(p: *mut Power) -> i32;
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
static mut EXPANDED: bool = false;
static mut HOVERED: bool = false;
static mut PROGRESS: f64 = 0.0;
static mut HOVER: f64 = 0.0;
static mut LAST_TICK: u64 = 0;
static mut ANIMATING: bool = false;
static mut FRAME_INTERVAL: u32 = 16;
unsafe fn refresh_interval() -> u32 {
    let mut mode: DevMode = zeroed();
    mode.size = std::mem::size_of::<DevMode>() as u16;
    if EnumDisplaySettingsW(std::ptr::null(), 0xffff_ffff, &mut mode) != 0 && mode.frequency >= 30 {
        ((1000.0 / mode.frequency.min(240) as f64).round() as u32).max(1)
    } else {
        16
    }
}
unsafe fn dimensions() -> (i32, i32) {
    (
        (240.0 + 120.0 * PROGRESS + 8.0 * HOVER) as i32,
        (46.0 + 74.0 * PROGRESS + 2.0 * HOVER) as i32,
    )
}
const CANVAS_W: i32 = 380;
const CANVAS_H: i32 = 124;
unsafe fn position(h: H) {
    SetWindowPos(
        h,
        (-1isize) as H,
        (GetSystemMetrics(0) - CANVAS_W) / 2,
        12,
        CANVAS_W,
        CANVAS_H,
        0x0010 | 0x0040,
    );
}
unsafe fn layout(h: H) {
    InvalidateRect(h, std::ptr::null(), 0);
}
unsafe fn animate(h: H) {
    LAST_TICK = GetTickCount64();
    if !ANIMATING {
        timeBeginPeriod(1);
        ANIMATING = true;
    }
    SetTimer(h, 1, FRAME_INTERVAL, null_mut());
}
unsafe extern "system" fn window_proc(h: H, m: u32, w: W, l: L) -> L {
    match m {
        0x0001 => {
            LAST_TICK = GetTickCount64();
            FRAME_INTERVAL = refresh_interval();
            SetTimer(h, 2, 1000, null_mut());
            0
        }
        0x0113 if w == 2 => {
            InvalidateRect(h, std::ptr::null(), 0);
            0
        }
        0x0113 if w == 1 => {
            let now = GetTickCount64();
            let dt = ((now - LAST_TICK).min(100) as f64) / 1000.0;
            LAST_TICK = now;
            let target = if EXPANDED { 1.0 } else { 0.0 };
            let hover_target = if HOVERED { 1.0 } else { 0.0 };
            let old = PROGRESS;
            let old_hover = HOVER;
            let factor = 1.0 - (-12.0 * dt).exp();
            PROGRESS += (target - PROGRESS) * factor;
            HOVER += (hover_target - HOVER) * factor;
            if (PROGRESS - target).abs() < 0.001 {
                PROGRESS = target;
            }
            if (HOVER - hover_target).abs() < 0.001 {
                HOVER = hover_target;
            }
            if old != PROGRESS || old_hover != HOVER {
                layout(h);
            }
            if PROGRESS == target && HOVER == hover_target {
                KillTimer(h, 1);
                if ANIMATING {
                    timeEndPeriod(1);
                    ANIMATING = false;
                }
            }
            0
        }
        0x0200 => {
            if !HOVERED {
                HOVERED = true;
                animate(h);
                let mut track = TrackMouse {
                    size: std::mem::size_of::<TrackMouse>() as u32,
                    flags: 2,
                    hwnd: h,
                    hover_time: 0,
                };
                TrackMouseEvent(&mut track);
            }
            0
        }
        0x02a3 => {
            HOVERED = false;
            animate(h);
            0
        }
        0x0014 => 1,
        0x0202 => {
            EXPANDED = !EXPANDED;
            animate(h);
            0
        }
        0x0205 => {
            if ANIMATING {
                timeEndPeriod(1);
                ANIMATING = false;
            }
            PostQuitMessage(0);
            0
        }
        0x007e => {
            FRAME_INTERVAL = refresh_interval();
            if ANIMATING {
                SetTimer(h, 1, FRAME_INTERVAL, null_mut());
            }
            position(h);
            layout(h);
            0
        }
        0x000f => {
            let mut p: Paint = zeroed();
            let screen = BeginPaint(h, &mut p);
            let (width, height) = (CANVAS_W, CANVAS_H);
            let dc = CreateCompatibleDC(screen);
            let info = BitmapInfo {
                header: BitmapHeader {
                    size: 40,
                    width,
                    height: -height,
                    planes: 1,
                    bits: 32,
                    compression: 0,
                    image_size: 0,
                    x: 0,
                    y: 0,
                    used: 0,
                    important: 0,
                },
                colors: [0],
            };
            let mut pixels: *mut c_void = null_mut();
            let bitmap = CreateDIBSection(screen, &info, 0, &mut pixels, null_mut(), 0);
            if bitmap.is_null() || pixels.is_null() {
                DeleteDC(dc);
                EndPaint(h, &p);
                return 0;
            }
            let old_bitmap = SelectObject(dc, bitmap);
            let bg = CreateSolidBrush(0x00000000);
            FillRect(
                dc,
                &Rect {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
                bg,
            );
            DeleteObject(bg);
            SetBkMode(dc, 1);
            SetTextColor(dc, 0x00f5f5f5);
            let mut t: SystemTime = zeroed();
            GetLocalTime(&mut t);
            let mut power: Power = zeroed();
            let battery = if GetSystemPowerStatus(&mut power) != 0 && power.percent != 255 {
                format!(
                    "{}%{}",
                    power.percent,
                    if power.ac == 1 { "  ⚡" } else { "" }
                )
            } else {
                "Сеть".to_string()
            };
            let title = format!("{:02}:{:02}     ·     {}", t.hour, t.minute, battery);
            let face = wide("Segoe UI");
            let font = CreateFontW(-18, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
            let old = SelectObject(dc, font);
            let mut r = Rect {
                left: 14,
                top: 0,
                right: width - 14,
                bottom: 46,
            };
            let text = wide(&title);
            DrawTextW(dc, text.as_ptr(), -1, &mut r, 0x1 | 0x4 | 0x20);
            SelectObject(dc, old);
            DeleteObject(font);
            if PROGRESS > 0.15 {
                let shade = (170.0 * ((PROGRESS - 0.15) / 0.85).min(1.0)) as u32;
                SetTextColor(dc, shade | (shade << 8) | (shade << 16));
                let font = CreateFontW(-14, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
                let old = SelectObject(dc, font);
                let line = format!(
                    "{:02}.{:02}.{}  ·  {:02}:{:02}:{:02}",
                    t.day, t.month, t.year, t.hour, t.minute, t.second
                );
                let text = wide(&line);
                let mut r = Rect {
                    left: 12,
                    top: 49,
                    right: width - 12,
                    bottom: 76,
                };
                DrawTextW(dc, text.as_ptr(), -1, &mut r, 0x1 | 0x4 | 0x20);
                let hint = wide("Нажмите, чтобы свернуть   •   ПКМ — выход");
                let mut r = Rect {
                    left: 10,
                    top: 82,
                    right: width - 10,
                    bottom: 108,
                };
                DrawTextW(dc, hint.as_ptr(), -1, &mut r, 0x1 | 0x4 | 0x20);
                SelectObject(dc, old);
                DeleteObject(font);
            }
            GdiFlush();
            // Smooth the rounded edge at sub-pixel precision and supply premultiplied alpha.
            let (shape_w, shape_h) = dimensions();
            let left = (width - shape_w) as f64 / 2.0;
            let radius = (23.0 + 7.0 * PROGRESS).min(shape_h as f64 / 2.0);
            let data =
                std::slice::from_raw_parts_mut(pixels as *mut u8, (width * height * 4) as usize);
            // Most pixels are either fully opaque or fully transparent. Only calculate
            // the distance at the one-pixel edge, avoiding a square root per pixel.
            let half_w = shape_w as f64 / 2.0;
            let half_h = shape_h as f64 / 2.0;
            let center_x = left + half_w;
            let center_y = half_h;
            let corner_x = half_w - radius;
            let corner_y = half_h - radius;
            for y in 0..height {
                let dy = ((y as f64 + 0.5) - center_y).abs() - corner_y;
                for x in 0..width {
                    let dx = ((x as f64 + 0.5) - center_x).abs() - corner_x;
                    let distance = if dx > 0.0 && dy > 0.0 {
                        let squared = dx * dx + dy * dy;
                        if squared < (radius - 1.5) * (radius - 1.5) {
                            -2.0
                        } else if squared > (radius + 0.5) * (radius + 0.5) {
                            1.0
                        } else {
                            squared.sqrt() - radius
                        }
                    } else {
                        dx.max(dy) - radius
                    };
                    let alpha = (0.5 - distance).clamp(0.0, 1.0);
                    let i = ((y * width + x) * 4) as usize;
                    if alpha == 0.0 {
                        data[i] = 0;
                        data[i + 1] = 0;
                        data[i + 2] = 0;
                        data[i + 3] = 0;
                        continue;
                    }
                    let rim = ((distance + 1.5).clamp(0.0, 1.0) * (18.0 + 24.0 * HOVER)) as u8;
                    data[i] = (data[i].max(rim) as f64 * alpha) as u8;
                    data[i + 1] = (data[i + 1].max(rim) as f64 * alpha) as u8;
                    data[i + 2] = (data[i + 2].max(rim) as f64 * alpha) as u8;
                    data[i + 3] = (255.0 * alpha) as u8;
                }
            }
            let pos = Point {
                x: (GetSystemMetrics(0) - width) / 2,
                y: 12,
            };
            let size = Size {
                cx: width,
                cy: height,
            };
            let origin = Point { x: 0, y: 0 };
            let blend = Blend {
                op: 0,
                flags: 0,
                alpha: 255,
                format: 1,
            };
            UpdateLayeredWindow(h, screen, &pos, &size, dc, &origin, 0, &blend, 2);
            SelectObject(dc, old_bitmap);
            DeleteObject(bitmap);
            DeleteDC(dc);
            EndPaint(h, &p);
            0
        }
        0x0002 => {
            if ANIMATING {
                timeEndPeriod(1);
                ANIMATING = false;
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}
fn main() {
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide("WindowIslandClass");
        let wc = WndClass {
            style: 0,
            proc: Some(window_proc),
            cls_extra: 0,
            wnd_extra: 0,
            instance,
            icon: null_mut(),
            cursor: LoadCursorW(null_mut(), 32512usize as *const u16),
            background: null_mut(),
            menu: std::ptr::null(),
            class: class.as_ptr(),
        };
        if RegisterClassW(&wc) == 0 {
            return;
        }
        let h = CreateWindowExW(
            0x80 | 0x8 | 0x80000,
            class.as_ptr(),
            wide("Window Island").as_ptr(),
            0x80000000,
            0,
            12,
            CANVAS_W,
            CANVAS_H,
            null_mut(),
            null_mut(),
            instance,
            null_mut(),
        );
        if h.is_null() {
            return;
        }
        position(h);
        layout(h);
        ShowWindow(h, 5);
        UpdateWindow(h);
        let mut msg: Msg = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
