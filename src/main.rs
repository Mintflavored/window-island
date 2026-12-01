#![windows_subsystem = "windows"]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use skia_safe::{font_style::FontStyle, surfaces, Color, Font, Paint, RRect, Rect};
use std::{
    ffi::c_void,
    ptr::null_mut,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::{ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    platform::windows::WindowAttributesExtWindows,
    window::{Window, WindowAttributes, WindowId, WindowLevel},
};
type H = *mut c_void;
#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}
#[repr(C)]
struct Size {
    x: i32,
    y: i32,
}
#[repr(C)]
struct Blend {
    op: u8,
    flags: u8,
    alpha: u8,
    format: u8,
}
#[repr(C)]
struct Header {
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
struct Info {
    header: Header,
    color: u32,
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
#[link(name = "user32")]
extern "system" {
    fn GetWindowLongPtrW(h: H, index: i32) -> isize;
    fn SetWindowLongPtrW(h: H, index: i32, value: isize) -> isize;
    fn GetDC(h: H) -> H;
    fn ReleaseDC(h: H, dc: H) -> i32;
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
}
#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(dc: H) -> H;
    fn DeleteDC(dc: H) -> i32;
    fn CreateDIBSection(
        dc: H,
        info: *const Info,
        usage: u32,
        bits: *mut *mut c_void,
        section: H,
        offset: u32,
    ) -> H;
    fn SelectObject(dc: H, obj: H) -> H;
    fn DeleteObject(o: H) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(t: *mut SysTime);
    fn GetSystemPowerStatus(p: *mut Power) -> i32;
}
const W: i32 = 400;
const HT: i32 = 140;
struct App {
    window: Option<Window>,
    hwnd: H,
    expanded: bool,
    hovered: bool,
    progress: f32,
    hover: f32,
    last: Instant,
    frame: Duration,
    font: Font,
}
impl App {
    fn new() -> Self {
        let typeface = skia_safe::FontMgr::default()
            .match_family_style("Segoe UI", FontStyle::normal())
            .unwrap();
        Self {
            window: None,
            hwnd: null_mut(),
            expanded: false,
            hovered: false,
            progress: 0.0,
            hover: 0.0,
            last: Instant::now(),
            frame: Duration::from_millis(16),
            font: Font::from_typeface(typeface, 18.0),
        }
    }
    fn render(&mut self) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.05);
        self.last = now;
        let target = if self.expanded { 1.0 } else { 0.0 };
        let ht = if self.hovered { 1.0 } else { 0.0 };
        let k = 1.0 - (-13.0 * dt).exp();
        self.progress += (target - self.progress) * k;
        self.hover += (ht - self.hover) * k;
        if (self.progress - target).abs() < 0.002 {
            self.progress = target
        };
        if (self.hover - ht).abs() < 0.002 {
            self.hover = ht
        };
        let mut surface = surfaces::raster_n32_premul((W, HT)).expect("Skia surface");
        let canvas = surface.canvas();
        canvas.clear(Color::TRANSPARENT);
        let width = 240.0 + 120.0 * self.progress + 8.0 * self.hover;
        let height = 46.0 + 74.0 * self.progress + 2.0 * self.hover;
        let left = (W as f32 - width) * 0.5;
        let rect = Rect::from_xywh(left, 0.0, width, height);
        let shape =
            RRect::new_rect_xy(rect, 23.0 + 7.0 * self.progress, 23.0 + 7.0 * self.progress);
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(Color::BLACK);
        canvas.draw_rrect(shape, &paint);
        paint.set_style(skia_safe::PaintStyle::Stroke);
        paint.set_stroke_width(1.0);
        let v = (20.0 + 24.0 * self.hover) as u8;
        paint.set_color(Color::from_argb(255, v, v, v));
        canvas.draw_rrect(shape, &paint);
        let mut time: SysTime = unsafe { std::mem::zeroed() };
        let mut power: Power = unsafe { std::mem::zeroed() };
        unsafe { GetLocalTime(&mut time) };
        let battery = if unsafe { GetSystemPowerStatus(&mut power) } != 0 && power.percent != 255 {
            format!("{}%", power.percent)
        } else {
            "Сеть".to_owned()
        };
        paint.set_style(skia_safe::PaintStyle::Fill);
        paint.set_color(Color::WHITE);
        let title = format!("{:02}:{:02}     ·     {}", time.hour, time.minute, battery);
        let (tw, _) = self.font.measure_str(&title, Some(&paint));
        canvas.draw_str(title, ((W as f32 - tw) / 2.0, 29.0), &self.font, &paint);
        if self.progress > 0.15 {
            let fade = ((self.progress - 0.15) / 0.85 * 170.0).min(170.0) as u8;
            paint.set_color(Color::from_rgb(fade, fade, fade));
            let mut small = self.font.clone();
            small.set_size(14.0);
            let text = format!(
                "{:02}.{:02}.{}  ·  {:02}:{:02}:{:02}",
                time.day, time.month, time.year, time.hour, time.minute, time.second
            );
            let (tw, _) = small.measure_str(&text, Some(&paint));
            canvas.draw_str(text, ((W as f32 - tw) / 2.0, 70.0), &small, &paint);
            let hint = "Нажмите, чтобы свернуть   ·   ПКМ — выход";
            let (tw, _) = small.measure_str(hint, Some(&paint));
            canvas.draw_str(hint, ((W as f32 - tw) / 2.0, 100.0), &small, &paint);
        }
        let image = surface.image_snapshot();
        let info = skia_safe::ImageInfo::new(
            (W, HT),
            skia_safe::ColorType::BGRA8888,
            skia_safe::AlphaType::Premul,
            None,
        );
        let mut bytes = vec![0u8; (W * HT * 4) as usize];
        if !image.read_pixels(
            &info,
            &mut bytes,
            (W * 4) as usize,
            (0, 0),
            skia_safe::image::CachingHint::Disallow,
        ) {
            return;
        }
        unsafe {
            let dc = GetDC(null_mut());
            let mem = CreateCompatibleDC(dc);
            let info = Info {
                header: Header {
                    size: 40,
                    width: W,
                    height: -HT,
                    planes: 1,
                    bits: 32,
                    compression: 0,
                    image_size: 0,
                    x: 0,
                    y: 0,
                    used: 0,
                    important: 0,
                },
                color: 0,
            };
            let mut bits = null_mut();
            let bmp = CreateDIBSection(dc, &info, 0, &mut bits, null_mut(), 0);
            if !bmp.is_null() && !bits.is_null() {
                let old = SelectObject(mem, bmp);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), bits as *mut u8, bytes.len());
                let pos = self
                    .window
                    .as_ref()
                    .unwrap()
                    .outer_position()
                    .unwrap_or(PhysicalPosition::new(0, 12));
                UpdateLayeredWindow(
                    self.hwnd,
                    dc,
                    &Point { x: pos.x, y: pos.y },
                    &Size { x: W, y: HT },
                    mem,
                    &Point { x: 0, y: 0 },
                    0,
                    &Blend {
                        op: 0,
                        flags: 0,
                        alpha: 255,
                        format: 1,
                    },
                    2,
                );
                SelectObject(mem, old);
                DeleteObject(bmp);
            }
            DeleteDC(mem);
            ReleaseDC(null_mut(), dc);
        }
    }
}
impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title("Window Island")
            .with_inner_size(PhysicalSize::new(W as u32, HT as u32))
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_skip_taskbar(true);
        let window = el.create_window(attrs).unwrap();
        if let Some(m) = window.current_monitor() {
            let size = m.size();
            let pos = m.position();
            window.set_outer_position(PhysicalPosition::new(
                pos.x + (size.width as i32 - W) / 2,
                pos.y + 12,
            ));
            if let Some(mhz) = m.refresh_rate_millihertz() {
                self.frame = Duration::from_secs_f64(1000.0 / mhz as f64);
            }
        }
        self.hwnd = match window.window_handle().unwrap().as_raw() {
            RawWindowHandle::Win32(h) => h.hwnd.get() as H,
            _ => unreachable!(),
        };
        // winit transparency does not create a per-pixel layered HWND on Windows.
        // UpdateLayeredWindow requires WS_EX_LAYERED on the actual native window.
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, -20);
            SetWindowLongPtrW(self.hwnd, -20, style | 0x0008_0000);
        }
        self.window = Some(window);
        self.last = Instant::now();
        self.window.as_ref().unwrap().request_redraw();
    }
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::CursorEntered { .. } => {
                self.hovered = true;
                self.last = Instant::now();
                self.window.as_ref().unwrap().request_redraw()
            }
            WindowEvent::CursorLeft { .. } => {
                self.hovered = false;
                self.last = Instant::now();
                self.window.as_ref().unwrap().request_redraw()
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                self.expanded = !self.expanded;
                self.last = Instant::now();
                self.window.as_ref().unwrap().request_redraw()
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Right,
                ..
            } => el.exit(),
            WindowEvent::RedrawRequested => self.render(),
            _ => {}
        }
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let active = (self.progress - if self.expanded { 1.0 } else { 0.0 }).abs() > 0.002
            || (self.hover - if self.hovered { 1.0 } else { 0.0 }).abs() > 0.002;
        if let Some(w) = &self.window {
            let delay = if active {
                self.frame
            } else {
                Duration::from_secs(1)
            };
            let deadline = self.last + delay;
            if Instant::now() >= deadline {
                w.request_redraw();
            }
            el.set_control_flow(ControlFlow::WaitUntil(deadline));
        }
    }
}
fn main() {
    let el = EventLoop::new().unwrap();
    el.run_app(&mut App::new()).unwrap();
}
