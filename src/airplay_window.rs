use std::{
    cell::{Cell, RefCell},
    mem::size_of,
    time::{Duration, Instant},
};

use skia_safe::{BlendMode, Canvas, ClipOp, Color, Paint, PathBuilder, Rect};
use windows::core::{w, BOOL};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::{
        Dwm::{
            DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
        },
        Gdi::{
            ClientToScreen, CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject,
            GetMonitorInfoW, MonitorFromWindow, SetWindowRgn, HRGN, MONITORINFO,
            MONITOR_DEFAULTTONEAREST, RGN_OR,
        },
    },
    UI::{
        Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK},
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, VK_ESCAPE},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, EnumWindows, GetAncestor, GetClassNameW, GetClientRect,
            GetCursorPos, GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextW,
            GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, LoadCursorW,
            PostMessageW, SetCursor, SetWindowLongW, SetWindowPos, ShowWindow,
            EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_OBJECT_SHOW, GA_ROOT, GWL_EXSTYLE, GWL_STYLE, GW_OWNER, HTCLIENT, HWND_NOTOPMOST,
            HWND_TOPMOST, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENWSE, MA_ACTIVATE, SWP_FRAMECHANGED,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
            SWP_SHOWWINDOW, SW_HIDE, WINEVENT_OUTOFCONTEXT, WM_CANCELMODE, WM_CAPTURECHANGED,
            WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
            WM_NCDESTROY, WM_NCHITTEST, WM_SETCURSOR, WS_CAPTION, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_THICKFRAME,
        },
    },
};
use winit::event_loop::EventLoopProxy;

use crate::{island_geometry::DisplayLayout, raster_renderer::Raster};

const DURATION: Duration = Duration::from_millis(680);
const GAP: f32 = 36.0;
const RELEASE: f32 = 0.58;
const RETRACTED: f32 = 0.75;
const MATTE_START: f32 = 0.76;
const MATTE_PAD: f32 = 8.0;
const SCREEN_START: f32 = 0.80;
const VIDEO_RADIUS: f32 = 14.0;

#[derive(Clone, Copy)]
pub(super) struct VideoWindow {
    hwnd: HWND,
    pid: u32,
}

impl VideoWindow {
    #[cfg(test)]
    pub(super) fn benchmark(hwnd: HWND) -> Self {
        Self { hwnd, pid: std::process::id() }
    }

    fn exists(self) -> bool {
        let mut process = 0;
        unsafe {
            IsWindow(Some(self.hwnd)).as_bool()
                && GetWindowThreadProcessId(self.hwnd, Some(&mut process)) != 0
                && process == self.pid
        }
    }

    fn visible(self) -> bool {
        self.exists() && unsafe { IsWindowVisible(self.hwnd).as_bool() && !IsIconic(self.hwnd).as_bool() }
    }

    fn session_active(self) -> bool {
        WATCH.with(|slot| {
            slot.borrow().as_ref().is_none_or(|watch| {
                watch.pid != self.pid || watch.seen == Some(self.hwnd)
            })
        })
    }

    fn reset_region(self) {
        if self.exists() {
            unsafe { SetWindowRgn(self.hwnd, None, true) };
        }
    }
}

struct WatchState {
    pid: u32,
    seen: Option<HWND>,
    candidate: Option<HWND>,
    pending: Option<VideoWindow>,
    backplate: Option<Backplate>,
    proxy: EventLoopProxy<()>,
}

thread_local! {
    static WATCH: RefCell<Option<WatchState>> = const { RefCell::new(None) };
}

pub(super) struct Observer(HWINEVENTHOOK);

impl Observer {
    pub(super) fn start(pid: u32, proxy: EventLoopProxy<()>) -> Self {
        let hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_DESTROY,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(window_event),
                pid,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        WATCH.with(|slot| {
            *slot.borrow_mut() = Some(WatchState {
                pid,
                seen: None,
                candidate: None,
                pending: None,
                backplate: None,
                proxy,
            });
        });
        Self(hook)
    }

    pub(super) fn showing_video(&self) -> bool {
        WATCH.with(|slot| {
            slot.borrow().as_ref().is_some_and(|watch| {
                watch.seen.is_some_and(|hwnd| VideoWindow { hwnd, pid: watch.pid }.visible())
            })
        })
    }

    pub(super) fn recover_window(&self) {
        let pid = WATCH.with(|slot| {
            let mut slot = slot.borrow_mut();
            let watch = slot.as_mut()?;
            if let Some(hwnd) = watch.seen {
                let current = VideoWindow { hwnd, pid: watch.pid };
                if current.exists() {
                    return Some((watch.pid, current.visible().then_some(hwnd)));
                }
            }
            watch.seen = None;
            watch.pending = None;
            watch.backplate = None;
            let candidate = watch.candidate.filter(|&hwnd| VideoWindow { hwnd, pid: watch.pid }.visible());
            Some((watch.pid, candidate))
        });
        let Some((pid, candidate)) = pid else { return };
        if let Some(hwnd) = candidate.or_else(|| find_video_window(pid).map(|window| window.hwnd)) {
            queue_video_window(hwnd);
        }
        if self.0.is_invalid() {
            WATCH.with(|slot| {
                if let Some(plate) = slot.borrow_mut().as_mut().and_then(|watch| watch.backplate.as_mut()) {
                    plate.refresh();
                }
            });
        }
    }

    pub(super) fn take_window(&self) -> Option<VideoWindow> {
        WATCH.with(|slot| slot.borrow_mut().as_mut()?.pending.take())
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe { let _ = UnhookWinEvent(self.0); }
        }
        if let Some(window) = WATCH.with(|slot| slot.borrow_mut().take()?.pending) {
            window.reset_region();
        }
    }
}

unsafe extern "system" fn window_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if hwnd.is_invalid() || object != 0 || child != 0 {
        return;
    }
    if event == EVENT_OBJECT_DESTROY {
        WATCH.with(|slot| {
            if let Some(watch) = slot.borrow_mut().as_mut() {
                if watch.candidate == Some(hwnd) {
                    watch.candidate = None;
                }
                if watch.seen == Some(hwnd) {
                    watch.seen = None;
                    watch.pending = None;
                    watch.backplate = None;
                    let _ = watch.proxy.send_event(());
                }
            }
        });
        return;
    }
    if matches!(
        event,
        EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE | EVENT_OBJECT_LOCATIONCHANGE
    ) {
        let already_seen = WATCH.with(|slot| {
            let mut slot = slot.borrow_mut();
            let Some(watch) = slot.as_mut().filter(|watch| watch.seen == Some(hwnd)) else {
                return false;
            };
            if let Some(backplate) = &mut watch.backplate {
                backplate.refresh();
            }
            if event != EVENT_OBJECT_LOCATIONCHANGE {
                let _ = watch.proxy.send_event(());
            }
            true
        });
        if already_seen {
            if event == EVENT_OBJECT_SHOW {
                queue_video_window(hwnd);
            }
            return;
        }
    }
    if event != EVENT_OBJECT_SHOW
        || GetAncestor(hwnd, GA_ROOT) != hwnd
        || IsIconic(hwnd).as_bool()
        || !is_video_window(hwnd)
    {
        return;
    }
    queue_video_window(hwnd);
}

fn find_video_window(pid: u32) -> Option<VideoWindow> {
    unsafe extern "system" fn inspect(hwnd: HWND, context: LPARAM) -> BOOL {
        // EnumWindows calls back synchronously for the lifetime of this context.
        let candidate = unsafe { &mut *(context.0 as *mut VideoWindow) };
        let window = VideoWindow { hwnd, pid: candidate.pid };
        if window.visible() && is_video_window(hwnd) {
            *candidate = window;
            return false.into();
        }
        true.into()
    }

    let mut result = VideoWindow { hwnd: HWND::default(), pid };
    let _ = unsafe { EnumWindows(Some(inspect), LPARAM(&mut result as *mut VideoWindow as isize)) };
    (!result.hwnd.is_invalid()).then_some(result)
}

fn queue_video_window(hwnd: HWND) {
    let Some((pid, active)) = WATCH.with(|slot| {
        let slot = slot.borrow();
        slot.as_ref().map(|watch| (watch.pid, watch.seen == Some(hwnd)))
    }) else { return };
    let window = VideoWindow { hwnd, pid };
    if !window.visible() {
        return;
    }
    // A renderer window can exist during startup, audio playback or reconnect.
    let connected = crate::airplay::mirror_client_connected(pid).unwrap_or(active);
    let change = WATCH.with(|slot| {
        let mut slot = slot.borrow_mut();
        let watch = slot.as_mut().filter(|watch| watch.pid == pid)?;
        let new_candidate = watch.candidate != Some(hwnd);
        watch.candidate = Some(hwnd);
        if connected == active && !new_candidate {
            return None;
        }
        if connected {
            watch.backplate = None;
            watch.seen = Some(hwnd);
            watch.pending = Some(window);
        } else if active {
            watch.seen = None;
            watch.pending = None;
            watch.backplate = None;
        }
        Some(watch.proxy.clone())
    });
    if let Some(proxy) = change {
        set_clip(hwnd, unsafe { CreateRectRgn(0, 0, 0, 0) }, true);
        if connected {
            make_borderless(hwnd);
        }
        let _ = proxy.send_event(());
    }
}

struct Backplate {
    hwnd: HWND,
    video: VideoWindow,
    image: Option<PlateImage>,
    resize_buffer: Option<(SIZE, Raster)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PlateImage {
    // UpdateLayeredWindow copies these pixels. Keep only the dimensions between events.
    width: i32,
    height: i32,
    pad: i32,
    dpi: u32,
}

impl Backplate {
    fn new(video: VideoWindow) -> Option<Self> {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                Some(video.hwnd),
                None,
                None,
                None,
            )
        }
        .ok()?;
        Some(Self {
            hwnd,
            video,
            image: None,
            resize_buffer: None,
        })
    }

    fn enable_dragging(&self) {
        unsafe {
            if SetWindowSubclass(self.hwnd, Some(backplate_message), 1, 0).as_bool() {
                let style = GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32;
                SetWindowLongW(
                    self.hwnd,
                    GWL_EXSTYLE,
                    (style & !WS_EX_TRANSPARENT.0) as i32,
                );
            }
        }
    }

    fn refresh(&mut self) {
        let mut bounds = RECT::default();
        let visible = self.video.exists()
            && unsafe {
                IsWindowVisible(self.video.hwnd).as_bool()
                    && !IsIconic(self.video.hwnd).as_bool()
                    && GetWindowRect(self.video.hwnd, &mut bounds).is_ok()
            };
        if !visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return;
        }

        let drag = PlateDrag::for_plate(self.hwnd);
        if drag.is_some_and(|drag| drag.resize.is_none()) {
            return;
        }
        let Some(image) = PlateImage::new(
            self.video,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
        ) else {
            return;
        };
        let position = POINT {
            x: bounds.left - image.pad,
            y: bounds.top - image.pad,
        };
        if self.image != Some(image) {
            let result = self.render_image(image, &position, drag.is_some());
            if result.is_err() {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                return;
            }
            self.image = Some(image);
        }
        self.show_at(position);
    }

    fn render_image(
        &mut self,
        image: PlateImage,
        position: &POINT,
        resizing: bool,
    ) -> windows::core::Result<()> {
        let size = SIZE {
            cx: image.width,
            cy: image.height,
        };
        if resizing {
            if self
                .resize_buffer
                .as_ref()
                .is_none_or(|(capacity, _)| capacity.cx < size.cx || capacity.cy < size.cy)
            {
                // Round up the allocation so nearby cursor events can reuse the same DIB.
                let capacity = SIZE {
                    cx: (size.cx + 127) & !127,
                    cy: (size.cy + 127) & !127,
                };
                self.resize_buffer =
                    Some((capacity, Raster::new(self.hwnd, capacity.cx, capacity.cy)?));
            }
            let (_, raster) = self.resize_buffer.as_mut().unwrap();
            draw_matte(
                raster.canvas(),
                image.body(),
                image.radius(),
                image.pad as f32,
                1.0,
                1.0,
            );
            return raster.present_area(Some(position), size);
        }
        let mut raster = Raster::new(self.hwnd, size.cx, size.cy)?;
        draw_matte(
            raster.canvas(),
            image.body(),
            image.radius(),
            image.pad as f32,
            1.0,
            1.0,
        );
        raster.present_at(Some(position))
    }

    fn settle_window_order(&self) {
        // An owned layered window can retain the topmost style it inherited during the reveal.
        if !is_topmost(self.video.hwnd)
            && is_topmost(self.hwnd)
            && restack(self.hwnd, HWND_NOTOPMOST).is_ok()
        {
            let _ = restack(self.video.hwnd, self.hwnd);
        }
    }

    fn show_at(&self, position: POINT) {
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                position.x,
                position.y,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }
    }
}

impl PlateImage {
    fn new(video: VideoWindow, width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let dpi = unsafe { GetDpiForWindow(video.hwnd) }.max(96);
        let pad = (MATTE_PAD * dpi as f32 / 96.0).round() as i32;
        Some(Self {
            width: width + 2 * pad,
            height: height + 2 * pad,
            pad,
            dpi,
        })
    }

    fn radius(self) -> f32 {
        VIDEO_RADIUS * self.dpi as f32 / 96.0
    }

    fn body(self) -> Rect {
        Rect::from_xywh(
            self.pad as f32,
            self.pad as f32,
            (self.width - 2 * self.pad) as f32,
            (self.height - 2 * self.pad) as f32,
        )
    }
}

fn draw_matte(canvas: &Canvas, body: Rect, radius: f32, pad: f32, amount: f32, screen: f32) {
    canvas.clear(Color::TRANSPARENT);
    let edge = pad * amount;
    let outer = body.with_outset((edge, edge));
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(Color::BLACK);
    canvas.draw_round_rect(outer, radius + edge, radius + edge, &paint);

    if screen > 0.0 {
        // Reveal the live video through the matte. Keep the outer contour solid black.
        let overlap = 0.65 * amount;
        let inner = body.with_inset((overlap, overlap));
        paint.set_blend_mode(BlendMode::DstOut);
        paint.set_alpha((screen * 255.0).round() as u8);
        canvas.draw_round_rect(inner, radius - overlap, radius - overlap, &paint);
    }
}

struct MatteReveal {
    plate: Backplate,
    image: PlateImage,
    raster: Raster,
    shown: bool,
}

impl MatteReveal {
    fn new(video: VideoWindow, place: &Placement) -> Option<Self> {
        let image = PlateImage::new(video, place.width, place.height)?;
        let plate = Backplate::new(video)?;
        let raster = Raster::new(plate.hwnd, image.width, image.height).ok()?;
        Some(Self {
            plate,
            image,
            raster,
            shown: false,
        })
    }

    fn present(
        &mut self,
        frame: NativeFrame,
        morph: f32,
        screen: f32,
        island: HWND,
    ) -> windows::core::Result<()> {
        let clip = if morph >= 1.0 {
            RECT {
                right: self.image.width - 2 * self.image.pad,
                bottom: self.image.height - 2 * self.image.pad,
                ..RECT::default()
            }
        } else {
            frame.clip
        };
        let position = POINT {
            x: frame.x + clip.left - self.image.pad,
            y: frame.y + clip.top - self.image.pad,
        };
        let radius = if morph >= 1.0 {
            self.image.radius()
        } else {
            frame.diameter as f32 * 0.5
        };
        let pad = self.image.pad;
        let width = clip.right - clip.left;
        let height = clip.bottom - clip.top;
        let body = Rect::from_xywh(pad as f32, pad as f32, width as f32, height as f32);
        let size = SIZE {
            cx: width + 2 * pad,
            cy: height + 2 * pad,
        };
        let canvas = self.raster.canvas();
        canvas.save();
        canvas.clip_rect(
            Rect::from_xywh(0.0, 0.0, size.cx as f32, size.cy as f32),
            ClipOp::Intersect,
            false,
        );
        draw_matte(
            canvas,
            body,
            radius,
            pad as f32,
            ease(MATTE_START, 1.0, morph),
            screen,
        );
        canvas.restore();
        self.raster.present_area(Some(&position), size)?;
        if !self.shown {
            self.plate.show_at(position);
            if morph < RELEASE {
                let _ = restack(island, HWND_TOPMOST);
            }
            self.shown = true;
        }
        Ok(())
    }

    fn finish(self) -> Backplate {
        let mut plate = self.plate;
        plate.image = Some(self.image);
        plate.enable_dragging();
        plate
    }
}

impl Drop for Backplate {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Corner {
    left: bool,
    top: bool,
}

fn resize_corner(frame: RECT, point: POINT, dpi: u32) -> Option<Corner> {
    let length = (28.0 * dpi as f32 / 96.0).round() as i32;
    let edge_x = length.min((frame.right - frame.left) / 3);
    let edge_y = length.min((frame.bottom - frame.top) / 3);
    let left = point.x - frame.left < edge_x;
    let right = frame.right - point.x <= edge_x;
    let top = point.y - frame.top < edge_y;
    let bottom = frame.bottom - point.y <= edge_y;
    ((left || right) && (top || bottom)).then_some(Corner { left, top })
}

#[derive(Clone, Copy)]
struct ResizeDrag {
    corner: Corner,
    start: RECT,
    min_scale: f64,
    max_scale: f64,
}

impl ResizeDrag {
    fn new(corner: Corner, start: RECT, work: Option<RECT>, dpi: u32) -> Self {
        let width = f64::from((start.right - start.left).max(1));
        let height = f64::from((start.bottom - start.top).max(1));
        let dpi_scale = f64::from(dpi) / 96.0;
        let margin = (f64::from(MATTE_PAD) * dpi_scale).round() as i32;
        let max_scale = work.map_or(3.0, |work| {
            let space_x = if corner.left {
                start.right - work.left
            } else {
                work.right - start.left
            };
            let space_y = if corner.top {
                start.bottom - work.top
            } else {
                work.bottom - start.top
            };
            (f64::from(space_x - margin) / width).min(f64::from(space_y - margin) / height)
        });
        Self {
            corner,
            start,
            min_scale: (128.0 * dpi_scale / width.min(height)).min(1.0),
            max_scale: max_scale.max(1.0),
        }
    }

    fn bounds(self, dx: i32, dy: i32) -> RECT {
        let width = f64::from(self.start.right - self.start.left);
        let height = f64::from(self.start.bottom - self.start.top);
        let sx = if self.corner.left { -1.0 } else { 1.0 };
        let sy = if self.corner.top { -1.0 } else { 1.0 };
        let change = (sx * f64::from(dx) * width + sy * f64::from(dy) * height)
            / (width * width + height * height);
        let scale = (1.0 + change).clamp(self.min_scale, self.max_scale);
        let width = (width * scale).round() as i32;
        let height = (height * scale).round() as i32;
        let left = if self.corner.left {
            self.start.right - width
        } else {
            self.start.left
        };
        let top = if self.corner.top {
            self.start.bottom - height
        } else {
            self.start.top
        };
        RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }
}

fn with_backplate(hwnd: HWND, update: impl FnOnce(&mut Backplate)) {
    WATCH.with(|slot| {
        let Ok(mut slot) = slot.try_borrow_mut() else {
            return;
        };
        if let Some(plate) = slot
            .as_mut()
            .and_then(|watch| watch.backplate.as_mut())
            .filter(|plate| plate.hwnd == hwnd)
        {
            update(plate);
        }
    });
}

#[derive(Clone, Copy)]
struct PlateDrag {
    plate: HWND,
    video: HWND,
    cursor_start: POINT,
    plate_start: POINT,
    video_start: POINT,
    resize: Option<ResizeDrag>,
}

thread_local! {
    static PLATE_DRAG: Cell<Option<PlateDrag>> = const { Cell::new(None) };
}

impl PlateDrag {
    fn start(plate: HWND) -> Option<Self> {
        let video = unsafe { GetWindow(plate, GW_OWNER) }.ok()?;
        let mut cursor = POINT::default();
        let mut frame = RECT::default();
        let mut image = RECT::default();
        unsafe {
            GetCursorPos(&mut cursor).ok()?;
            GetWindowRect(plate, &mut frame).ok()?;
            GetWindowRect(video, &mut image).ok()?;
        }
        let dpi = unsafe { GetDpiForWindow(video) }.max(96);
        let resize = resize_corner(frame, cursor, dpi).map(|corner| {
            let monitor = unsafe { MonitorFromWindow(video, MONITOR_DEFAULTTONEAREST) };
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let work =
                unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() }.then_some(info.rcWork);
            ResizeDrag::new(corner, image, work, dpi)
        });
        Some(Self {
            plate,
            video,
            cursor_start: cursor,
            resize,
            plate_start: POINT {
                x: frame.left,
                y: frame.top,
            },
            video_start: POINT {
                x: image.left,
                y: image.top,
            },
        })
    }

    fn for_plate(hwnd: HWND) -> Option<Self> {
        PLATE_DRAG.with(Cell::get).filter(|drag| drag.plate == hwnd)
    }

    fn follow_cursor(self) {
        let mut cursor = POINT::default();
        if unsafe { GetCursorPos(&mut cursor) }.is_ok() {
            self.move_by(
                cursor.x - self.cursor_start.x,
                cursor.y - self.cursor_start.y,
            );
        }
    }

    fn move_by(self, dx: i32, dy: i32) {
        // Stop if the phone disconnects and the video window goes away during a drag.
        if unsafe { GetWindow(self.plate, GW_OWNER) }.ok() != Some(self.video) {
            return;
        }
        if let Some(resize) = self.resize {
            let next = resize.bounds(dx, dy);
            let mut current = RECT::default();
            if unsafe { GetWindowRect(self.video, &mut current) }.is_ok()
                && current != next
                && unsafe {
                    SetWindowPos(
                        self.video,
                        None,
                        next.left,
                        next.top,
                        next.right - next.left,
                        next.bottom - next.top,
                        SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
                    )
                    .is_ok()
                }
            {
                with_backplate(self.plate, Backplate::refresh);
            }
            return;
        }
        let move_window = |hwnd, origin: POINT| unsafe {
            SetWindowPos(
                hwnd,
                None,
                origin.x + dx,
                origin.y + dy,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER,
            )
        };
        if move_window(self.video, self.video_start).is_ok() {
            let _ = move_window(self.plate, self.plate_start);
        }
    }

    fn finish(self) {
        PLATE_DRAG.with(|drag| drag.set(None));
        if self.resize.is_some() {
            with_backplate(self.plate, |plate| {
                plate.resize_buffer = None;
            });
        }
        if unsafe { GetCapture() } == self.plate {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
    }
}

unsafe extern "system" fn backplate_message(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass: usize,
    _: usize,
) -> LRESULT {
    match message {
        // Only the painted pixels receive input; the transparent center passes clicks through.
        WM_NCHITTEST => return LRESULT(HTCLIENT as isize),
        WM_MOUSEACTIVATE => return LRESULT(MA_ACTIVATE as isize),
        WM_SETCURSOR => {
            let corner = if let Some(drag) = PlateDrag::for_plate(hwnd) {
                drag.resize.map(|resize| resize.corner)
            } else {
                let mut frame = RECT::default();
                let mut point = POINT::default();
                if GetWindowRect(hwnd, &mut frame).is_ok() && GetCursorPos(&mut point).is_ok() {
                    resize_corner(frame, point, GetDpiForWindow(hwnd).max(96))
                } else {
                    None
                }
            };
            let icon = match corner {
                Some(corner) if corner.left == corner.top => IDC_SIZENWSE,
                Some(_) => IDC_SIZENESW,
                None => IDC_SIZEALL,
            };
            if let Ok(cursor) = LoadCursorW(None, icon) {
                SetCursor(Some(cursor));
                return LRESULT(1);
            }
        }
        WM_LBUTTONDOWN => {
            if let Some(drag) = PlateDrag::start(hwnd) {
                SetCapture(hwnd);
                if GetCapture() == hwnd {
                    PLATE_DRAG.with(|state| state.set(Some(drag)));
                }
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if let Some(drag) = PlateDrag::for_plate(hwnd) {
                drag.follow_cursor();
                return LRESULT(0);
            }
        }
        WM_LBUTTONUP => {
            if let Some(drag) = PlateDrag::for_plate(hwnd) {
                drag.follow_cursor();
                drag.finish();
            }
            return LRESULT(0);
        }
        WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
            if let Some(drag) = PlateDrag::for_plate(hwnd) {
                drag.move_by(0, 0);
                drag.finish();
                return LRESULT(0);
            }
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            if let Some(drag) = PlateDrag::for_plate(hwnd) {
                drag.finish();
            }
        }
        WM_CLOSE => {
            if let Ok(video) = GetWindow(hwnd, GW_OWNER) {
                let _ = PostMessageW(Some(video), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            if let Some(drag) = PlateDrag::for_plate(hwnd) {
                drag.finish();
            }
            let _ = RemoveWindowSubclass(hwnd, Some(backplate_message), subclass);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, message, wparam, lparam)
}

fn is_video_window(hwnd: HWND) -> bool {
    let mut class = [0u16; 128];
    let mut title = [0u16; 128];
    let class_len = unsafe { GetClassNameW(hwnd, &mut class) }.max(0) as usize;
    let title_len = unsafe { GetWindowTextW(hwnd, &mut title) }.max(0) as usize;
    let class = String::from_utf16_lossy(&class[..class_len]).to_ascii_lowercase();
    let title = String::from_utf16_lossy(&title[..title_len]).to_ascii_lowercase();
    (class.starts_with("gst") && class.contains("d3d11")) || title == "direct3d11 renderer"
}

fn set_clip(hwnd: HWND, region: HRGN, redraw: bool) -> bool {
    if region.is_invalid() {
        return false;
    }
    if unsafe { SetWindowRgn(hwnd, Some(region), redraw) } == 0 {
        unsafe {
            let _ = DeleteObject(region.into());
        }
        return false;
    }
    true
}

fn is_topmost(window: HWND) -> bool {
    (unsafe { GetWindowLongW(window, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0) != 0
}

fn restack(window: HWND, after: HWND) -> windows::core::Result<()> {
    unsafe {
        SetWindowPos(
            window,
            Some(after),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
        )
    }
}

#[derive(Clone, Copy)]
pub(super) struct Neck {
    x: f32,
    top: f32,
    bottom: f32,
    shoulder: f32,
    tip: f32,
    middle: f32,
}

impl Neck {
    pub(super) fn geometry(island_bottom: f32, body: Rect, scale: f32, phase: f32) -> Option<Self> {
        if phase >= RETRACTED || body.bottom <= island_bottom {
            return None;
        }
        let pinch = ease(0.24, RELEASE, phase);
        let recoil = ease(RELEASE, RETRACTED, phase);
        let contact = body.top + 0.65 / scale;
        let pinch_point = island_bottom + (contact - island_bottom).max(0.0) * 0.62;
        let attached_end = contact + (pinch_point - contact) * ease(0.51, RELEASE, phase);
        let bottom = attached_end + (island_bottom - attached_end) * recoil;
        if bottom <= island_bottom {
            return None;
        }
        let neck = 1.0 - pinch;
        Some(Self {
            x: body.center_x(),
            top: island_bottom - 4.0,
            bottom,
            shoulder: (10.0 + 12.0 * neck) * (1.0 - recoil),
            tip: (body.width() * (0.65 / scale)).sqrt().min(7.0) * neck,
            middle: 7.0 * neck,
        })
    }

    pub(super) fn draw(self, canvas: &Canvas) {
        let Self {
            x,
            top,
            bottom,
            shoulder,
            tip,
            middle,
        } = self;
        let span = bottom - top;
        let waist = top + span * 0.61;
        let mut path = PathBuilder::new();
        path.move_to((x - shoulder, top));
        path.cubic_to(
            (x - shoulder * 0.48, top + span * 0.13),
            (x - middle, waist - span * 0.20),
            (x - middle, waist),
        );
        path.cubic_to(
            (x - middle, waist + span * 0.19),
            (x - tip * 0.54, bottom - span * 0.08),
            (x - tip, bottom),
        );
        path.line_to((x + tip, bottom));
        path.cubic_to(
            (x + tip * 0.54, bottom - span * 0.08),
            (x + middle, waist + span * 0.19),
            (x + middle, waist),
        );
        path.cubic_to(
            (x + middle, waist - span * 0.20),
            (x + shoulder * 0.48, top + span * 0.13),
            (x + shoulder, top),
        );
        path.close();
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(Color::BLACK);
        canvas.draw_path(&path.detach(None), &paint);
    }

    fn bounds(self) -> Rect {
        let reach = self.shoulder.max(self.tip).max(self.middle);
        Rect::new(self.x - reach, self.top, self.x + reach, self.bottom)
    }
    pub(super) fn extend_region(self, region: HRGN, scale: f32) -> bool {
        let bounds = self.bounds();
        let overlay = unsafe {
            CreateRectRgn(
                (bounds.left * scale).floor() as i32,
                (bounds.top * scale).floor() as i32,
                (bounds.right * scale).ceil() as i32 + 1,
                (bounds.bottom * scale).ceil() as i32 + 1,
            )
        };
        if overlay.is_invalid() {
            return false;
        }
        let combined = unsafe { CombineRgn(Some(region), Some(region), Some(overlay), RGN_OR) };
        unsafe {
            let _ = DeleteObject(overlay.into());
        }
        combined.0 != 0
    }
}

fn ease(start: f32, end: f32, value: f32) -> f32 {
    let fraction = ((value - start) / (end - start)).clamp(0.0, 1.0);
    fraction * fraction * (3.0 - 2.0 * fraction)
}

fn reveal_progress(phase: f32) -> (f32, f32) {
    (
        (phase / SCREEN_START).min(1.0),
        ease(SCREEN_START, 1.0, phase),
    )
}

#[derive(Clone, Copy)]
struct Motion {
    travel: f32,
    drop_growth: f32,
    unfurl: f32,
}

impl Motion {
    fn at(phase: f32) -> Self {
        Self {
            travel: ease(0.0, 0.86, phase) * 0.88 + ease(0.38, 1.0, phase) * 0.12,
            drop_growth: ease(0.025, RELEASE, phase),
            unfurl: ease(0.56, 1.0, phase),
        }
    }
}

struct Placement {
    layout: DisplayLayout,
    work: RECT,
    width: i32,
    height: i32,
    nonclient: RECT,
    radius: f32,
    padding: i32,
}

#[derive(Clone, Copy)]
struct NativeFrame {
    x: i32,
    y: i32,
    clip: RECT,
    diameter: i32,
}

impl NativeFrame {
    fn geometry(place: &Placement, capsule: Rect, phase: f32) -> Self {
        let layout = place.layout;
        let scale = layout.scale;
        let width = place.width as f32;
        let x = (layout.position.x + (capsule.center_x() * scale - width * 0.5).round() as i32)
            .clamp(
                place.work.left + place.padding,
                place.work.right - place.padding - place.width,
            );
        let anchor = layout.position.y as f32 + capsule.bottom * scale;
        let final_y = (anchor + GAP * scale).clamp(
            (place.work.top + place.padding) as f32,
            (place.work.bottom - place.padding - place.height) as f32,
        );
        let motion = Motion::at(phase);
        let top = place.nonclient.top;
        let left = place.nonclient.left;
        let right = place.width - place.nonclient.right;
        let bottom = place.height - place.nonclient.bottom;
        let remaining_width = (right - left) as f32;
        let remaining_height = (bottom - top) as f32;

        let seed_width = (16.0 * scale).min(remaining_width);
        let seed_height = (16.0 * scale).min(remaining_height);
        let drop_width = (width * 0.30)
            .clamp(44.0 * scale, 76.0 * scale)
            .min(remaining_width);
        let drop_height = (drop_width * 1.25).min(remaining_height);
        let starting_width = seed_width + (drop_width - seed_width) * motion.drop_growth;
        let starting_height = seed_height + (drop_height - seed_height) * motion.drop_growth;
        let visible_width = starting_width + (remaining_width - starting_width) * motion.unfurl;
        let visible_height = starting_height + (remaining_height - starting_height) * motion.unfurl;
        let pixels_wide = visible_width.round().max(1.0) as i32;
        let clip_left = left + (right - left - pixels_wide) / 2;
        let body_start = anchor - 18.0 * scale;
        let body_top = body_start + (final_y - body_start) * motion.travel;
        let corner_mix = ease(RELEASE, 0.92, phase);
        let rounded_diameter = visible_width.min(visible_height);
        let diameter = rounded_diameter + (2.0 * place.radius - rounded_diameter) * corner_mix;
        Self {
            x,
            y: body_top.round() as i32 - top,
            clip: RECT {
                left: clip_left,
                top,
                right: clip_left + pixels_wide,
                bottom: top + visible_height.round() as i32,
            },
            diameter: diameter.min(rounded_diameter).round() as i32,
        }
    }

    fn visible_rect(self, layout: DisplayLayout) -> Rect {
        let position = layout.position;
        let scale = layout.scale;
        Rect::new(
            (self.x - position.x + self.clip.left) as f32 / scale,
            (self.y - position.y + self.clip.top) as f32 / scale,
            (self.x - position.x + self.clip.right) as f32 / scale,
            (self.y - position.y + self.clip.bottom) as f32 / scale,
        )
    }
}

pub(super) struct Reveal {
    window: VideoWindow,
    started: Instant,
    placement: Option<Placement>,
    last_frame: Option<NativeFrame>,
    release_anchor: Option<Rect>,
    matte: Option<MatteReveal>,
    attempted_matte: bool,
    video_shown: bool,
    demote_on_restore: bool,
    restored: bool,
}

impl Reveal {
    pub(super) fn new(window: VideoWindow, now: Instant) -> Self {
        Self {
            window,
            started: now,
            placement: None,
            last_frame: None,
            release_anchor: None,
            matte: None,
            attempted_matte: false,
            video_shown: false,
            demote_on_restore: false,
            restored: false,
        }
    }

    pub(super) fn frame(
        &mut self,
        now: Instant,
        island: HWND,
        layout: DisplayLayout,
        capsule: Rect,
        reduced: bool,
    ) -> Option<(bool, Option<Neck>)> {
        if !self.window.visible() || !self.window.session_active() {
            return None;
        }
        if self
            .placement
            .as_ref()
            .is_none_or(|place| place.layout != layout)
        {
            self.placement = self.place(island, layout, capsule.bottom);
            self.last_frame = None;
            self.release_anchor = None;
            self.matte = None;
            self.attempted_matte = false;
            self.video_shown = false;
            set_clip(self.window.hwnd, unsafe { CreateRectRgn(0, 0, 0, 0) }, true);
        }
        let place = self.placement.as_ref()?;
        let phase = if reduced {
            1.0
        } else {
            (now.saturating_duration_since(self.started).as_secs_f32() / DURATION.as_secs_f32())
                .min(1.0)
        };
        if self.last_frame.is_none() {
            let was_topmost = is_topmost(self.window.hwnd);
            if restack(self.window.hwnd, HWND_TOPMOST).is_ok() {
                self.demote_on_restore |= !was_topmost;
                // Keep the island and its bridge in front of the video where they overlap.
                let _ = restack(island, HWND_TOPMOST);
                let _ = restack(self.window.hwnd, island);
            }
        }
        let (morph, screen) = reveal_progress(phase);
        let anchor = if morph >= RELEASE {
            *self.release_anchor.get_or_insert(capsule)
        } else {
            capsule
        };
        let frame = NativeFrame::geometry(place, anchor, morph);
        if self
            .last_frame
            .is_none_or(|last| last.x != frame.x || last.y != frame.y)
        {
            let mut flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER;
            if self.last_frame.is_some() {
                flags |= SWP_NOSIZE;
            }
            let moved = unsafe {
                SetWindowPos(
                    self.window.hwnd,
                    None,
                    frame.x,
                    frame.y,
                    place.width,
                    place.height,
                    flags,
                )
            };
            if moved.is_err() {
                return None;
            }
        }
        if screen > 0.0 && !self.video_shown && phase < 1.0 {
            let clip = unsafe {
                CreateRoundRectRgn(
                    frame.clip.left,
                    frame.clip.top,
                    frame.clip.right,
                    frame.clip.bottom,
                    frame.diameter,
                    frame.diameter,
                )
            };
            if !set_clip(self.window.hwnd, clip, true) {
                return None;
            }
            self.video_shown = true;
        }
        self.last_frame = Some(frame);
        if !self.attempted_matte {
            self.attempted_matte = true;
            self.matte = MatteReveal::new(self.window, place);
        }
        if self
            .matte
            .as_mut()
            .is_some_and(|matte| matte.present(frame, morph, screen, island).is_err())
        {
            self.matte = None;
        }
        if phase >= 1.0 {
            let plate = self.matte.take().map(MatteReveal::finish).or_else(|| {
                let mut plate = Backplate::new(self.window)?;
                plate.refresh();
                plate.enable_dragging();
                Some(plate)
            });
            self.restore();
            if let Some(plate) = &plate {
                plate.settle_window_order();
            }
            WATCH.with(|slot| {
                if let Some(watch) = slot
                    .borrow_mut()
                    .as_mut()
                    .filter(|watch| watch.seen == Some(self.window.hwnd))
                {
                    watch.backplate = plate;
                }
            });
            return Some((false, None));
        }
        let body = frame.visible_rect(layout);
        let neck = Neck::geometry(capsule.bottom, body, layout.scale, morph)
            .filter(|neck| (neck.x - capsule.center_x()).abs() < capsule.width() * 0.25);
        Some((true, neck))
    }

    fn place(&self, island: HWND, layout: DisplayLayout, anchor: f32) -> Option<Placement> {
        let monitor = unsafe { MonitorFromWindow(island, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() } {
            return None;
        }
        let mut bounds = RECT::default();
        unsafe { GetWindowRect(self.window.hwnd, &mut bounds) }.ok()?;
        let original_width = (bounds.right - bounds.left).max(1);
        let original_height = (bounds.bottom - bounds.top).max(1);
        let work = info.rcWork;
        let padding = (10.0 * layout.scale).round() as i32;
        let available_width = work.right - work.left - 2 * padding;
        let available_height = work.bottom - work.top - 2 * padding;
        if available_width < 40 || available_height < 40 {
            return None;
        }
        let below = work.bottom as f32
            - (layout.position.y as f32 + (anchor + GAP) * layout.scale)
            - padding as f32;
        let height_limit = below
            .max((available_height as f32 * 0.65).min(168.0 * layout.scale))
            .min(available_height as f32)
            .min(760.0 * layout.scale);
        let scale = (height_limit / original_height as f32)
            .min(available_width as f32 / original_width as f32)
            .min(900.0 * layout.scale / original_width as f32)
            .min(1.0);
        let width = (original_width as f32 * scale).floor().max(1.0) as i32;
        let height = (original_height as f32 * scale).floor().max(1.0) as i32;
        let mut client_origin = POINT::default();
        let mut client = RECT::default();
        let nonclient = if unsafe {
            GetClientRect(self.window.hwnd, &mut client).is_ok()
                && ClientToScreen(self.window.hwnd, &mut client_origin).as_bool()
        } {
            RECT {
                left: (client_origin.x - bounds.left).clamp(0, width / 4),
                top: (client_origin.y - bounds.top).clamp(0, height / 4),
                right: (bounds.right - client_origin.x - client.right).clamp(0, width / 4),
                bottom: (bounds.bottom - client_origin.y - client.bottom).clamp(0, height / 4),
            }
        } else {
            RECT::default()
        };
        Some(Placement {
            layout,
            work,
            width,
            height,
            nonclient,
            radius: VIDEO_RADIUS * unsafe { GetDpiForWindow(self.window.hwnd) }.max(96) as f32
                / 96.0,
            padding,
        })
    }

    fn restore(&mut self) {
        if !self.restored {
            self.matte = None;
            if self.window.session_active() {
                self.window.reset_region();
            }
            if self.demote_on_restore && self.window.exists() {
                let _ = restack(self.window.hwnd, HWND_NOTOPMOST);
            }
            self.restored = true;
        }
    }
}

impl Drop for Reveal {
    fn drop(&mut self) {
        self.restore();
    }
}

fn make_borderless(hwnd: HWND) {
    const DWM_COLOR_NONE: u32 = 0xFFFFFFFE;
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        // A thick frame still reserves a non-client strip even with DWM's border color disabled.
        let chrome = WS_CAPTION.0 | WS_THICKFRAME.0;
        if style & chrome != 0 {
            SetWindowLongW(hwnd, GWL_STYLE, (style & !chrome) as i32);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
            );
        }
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&DWM_COLOR_NONE as *const u32).cast(),
            size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&DWMWCP_ROUND as *const _ as *const std::ffi::c_void).cast(),
            size_of::<i32>() as u32,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corner_resizes_keep_the_other_corner_fixed_and_preserve_aspect() {
        let start = RECT {
            left: -620,
            top: 180,
            right: -320,
            bottom: 680,
        };
        let work = RECT {
            left: -1000,
            top: 0,
            right: 0,
            bottom: 900,
        };
        for left in [false, true] {
            for top in [false, true] {
                let corner = Corner { left, top };
                let resize = ResizeDrag::new(corner, start, Some(work), 96);
                let dx = if left { -90 } else { 90 };
                let dy = if top { -150 } else { 150 };
                let enlarged = resize.bounds(dx, dy);
                let width = enlarged.right - enlarged.left;
                let height = enlarged.bottom - enlarged.top;
                assert_eq!(width * 5, height * 3);
                assert!(width > 300);
                assert_eq!(
                    if left { enlarged.right } else { enlarged.left },
                    if left { start.right } else { start.left }
                );
                assert_eq!(
                    if top { enlarged.bottom } else { enlarged.top },
                    if top { start.bottom } else { start.top }
                );
                let maximum = resize.bounds(dx * 50, dy * 50);
                assert!(maximum.left >= work.left && maximum.right <= work.right);
                assert!(maximum.top >= work.top && maximum.bottom <= work.bottom);
                let minimum = resize.bounds(-dx * 20, -dy * 20);
                assert_eq!(
                    (minimum.right - minimum.left).min(minimum.bottom - minimum.top),
                    128
                );
                assert_eq!(resize.bounds(0, 0), start);
            }
        }
    }

    #[test]
    fn the_middle_of_each_edge_remains_a_move_grip() {
        let frame = RECT {
            left: 0,
            top: 0,
            right: 300,
            bottom: 500,
        };
        for point in [
            POINT { x: 150, y: 5 },
            POINT { x: 5, y: 250 },
            POINT { x: 150, y: 495 },
            POINT { x: 295, y: 250 },
        ] {
            assert_eq!(resize_corner(frame, point, 96), None);
        }
        assert_eq!(
            resize_corner(frame, POINT { x: 10, y: 10 }, 96),
            Some(Corner {
                left: true,
                top: true
            })
        );
        assert_eq!(
            resize_corner(frame, POINT { x: 290, y: 490 }, 96),
            Some(Corner {
                left: false,
                top: false
            })
        );
    }

    #[test]
    fn neck_pinches_into_a_point_and_retracts() {
        let body = Rect::from_xywh(207.0, 171.0, 66.0, 82.0);
        let scale = 1.0;
        let attached = Neck::geometry(150.0, body, scale, 0.3).unwrap();
        assert!(attached.top < 150.0 && (body.top..body.top + 1.0).contains(&attached.bottom));
        let released = Neck::geometry(150.0, body, scale, RELEASE).unwrap();
        assert!(released.bottom < body.top);
        assert_eq!(released.tip, 0.0);
        let retracting = Neck::geometry(150.0, body, scale, 0.70).unwrap();
        assert!(retracting.bottom < released.bottom && retracting.shoulder < released.shoulder);
        assert!(Neck::geometry(150.0, body, scale, RETRACTED).is_none());
    }

    #[test]
    fn reveal_clip_covers_only_the_video_through_the_final_frame() {
        let layout = DisplayLayout::default();
        let place = Placement {
            layout,
            work: RECT {
                left: -480,
                top: 0,
                right: 960,
                bottom: 1080,
            },
            width: 260,
            height: 516,
            nonclient: RECT {
                left: 8,
                top: 8,
                right: 8,
                bottom: 8,
            },
            radius: VIDEO_RADIUS,
            padding: 10,
        };
        let capsule = Rect::from_xywh(120.0, 0.0, 240.0, 46.0);
        for step in 0..=100 {
            let frame = NativeFrame::geometry(&place, capsule, step as f32 / 100.0);
            assert_eq!(frame.clip.top, 8);
            assert!(frame.clip.left >= 8 && frame.clip.right <= 252 && frame.clip.bottom <= 508);
        }
        let end = NativeFrame::geometry(&place, capsule, 1.0);
        assert_eq!(
            end.clip,
            RECT {
                left: 8,
                top: 8,
                right: 252,
                bottom: 508
            }
        );
        assert_eq!(end.visible_rect(layout).top, capsule.bottom + GAP);
    }

    #[test]
    fn video_is_hidden_until_the_matte_has_its_final_shape() {
        let (shape, screen) = reveal_progress(SCREEN_START - 0.001);
        assert!(shape < 1.0);
        assert_eq!(screen, 0.0);
        assert_eq!(reveal_progress(SCREEN_START), (1.0, 0.0));
        let (shape, screen) = reveal_progress(0.9);
        assert_eq!(shape, 1.0);
        assert!((0.0..1.0).contains(&screen));
        assert_eq!(reveal_progress(1.0), (1.0, 1.0));
    }

    #[test]
    fn drop_keeps_growing_after_detaching() {
        let released = Motion::at(RELEASE);
        assert!(released.travel > 0.5 && released.travel < 1.0);
        assert_eq!(released.drop_growth, 1.0);
        assert!(released.unfurl < 0.05);
        let mut last = Motion::at(0.0);
        for step in 1..=100 {
            let frame = Motion::at(step as f32 / 100.0);
            assert!(frame.travel >= last.travel && frame.drop_growth >= last.drop_growth);
            assert!(frame.unfurl >= last.unfurl);
            last = frame;
        }
        assert_eq!(last.travel, 1.0);
        assert_eq!(last.drop_growth, 1.0);
        assert_eq!(last.unfurl, 1.0);
    }
}
