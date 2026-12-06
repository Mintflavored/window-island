use std::time::{Duration, Instant};

use skia_safe::{Color, Rect};
use windows::{
    core::w,
    Win32::{
        Foundation::{HWND, POINT},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            SWP_SHOWWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
            WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
};

use crate::{
    cover_gradient::{music_light_bounds, GradientMotion, Palette},
    island_geometry::DisplayLayout,
    raster_renderer::Raster,
};

const FRAME: Duration = Duration::from_millis(32);


struct LightFrame {
    offset: (i32, i32),
    size: (i32, i32),
}

impl LightFrame {
    fn new(display: DisplayLayout, capsule: Rect) -> Self {
        let bounds = music_light_bounds(capsule);
        let scale = display.scale;
        // Round the surface size in logical units to reuse it as the capsule animates.
        let width = ((bounds.width() / 32.0).ceil() * 32.0 * scale).ceil() as i32 + 2;
        let height = (bounds.height() * scale).ceil() as i32 + 2;
        let left = (bounds.center_x() * scale - width as f32 / 2.0).floor() as i32;
        let top = (bounds.top * scale).floor() as i32;
        Self { offset: (left, top), size: (width, height) }
    }
}

pub(super) struct LightShow {
    hwnd: HWND,
    raster: Raster,
    size: (i32, i32),
    last_frame: Option<Instant>,
}

impl LightShow {
    pub fn render(
        active: &mut Option<Self>,
        island: HWND,
        display: DisplayLayout,
        capsule: Rect,
        radius: f32,
        palette: Palette,
        motion: &GradientMotion,
        pulse: f32,
        opacity: f32,
        now: Instant,
    ) {
        if opacity <= 0.015 {
            *active = None;
            return;
        }
        let frame = LightFrame::new(display, capsule);
        let size = frame.size;
        if active.as_ref().is_some_and(|layer| layer.size != size) {
            *active = None;
        }
        if active.is_none() {
            *active = Self::new(size);
        }
        let Some(layer) = active else { return };
        if layer
            .last_frame
            .is_some_and(|last| now.duration_since(last) < FRAME)
        {
            return;
        }
        let canvas = layer.raster.canvas();
        canvas.clear(Color::TRANSPARENT);
        canvas.save();
        canvas.translate((-frame.offset.0 as f32, -frame.offset.1 as f32));
        canvas.scale((display.scale, display.scale));
        palette.draw_spotlights(canvas, capsule, radius, motion, pulse, opacity);
        canvas.restore();
        let point = POINT {
            x: display.position.x + frame.offset.0,
            y: display.position.y + frame.offset.1,
        };
        if layer.raster.present_at(Some(&point)).is_err() {
            *active = None;
            return;
        }
        if layer.last_frame.is_none() {
            unsafe {
                let _ = SetWindowPos(
                    layer.hwnd,
                    Some(island),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
        layer.last_frame = Some(now);
    }

    fn new(size: (i32, i32)) -> Option<Self> {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
        }
        .ok()?;
        match Raster::new(hwnd, size.0, size.1) {
            Ok(raster) => Some(Self {
                hwnd,
                raster,
                size,
                last_frame: None,
            }),
            Err(_) => {
                let _ = unsafe { DestroyWindow(hwnd) };
                None
            }
        }
    }
}

impl Drop for LightShow {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, IsWindowVisible, GWL_EXSTYLE,
    };


    #[test]
    fn padded_light_frame_covers_both_sides_and_the_lower_reach_at_any_dpi() {
        for scale in [0.8, 1.0, 1.25, 1.75, 2.5] {
            let display = DisplayLayout { scale, ..DisplayLayout::default() };
            for capsule in [
                Rect::from_xywh(52.0, 0.0, 376.0, 64.0),
                Rect::from_xywh(14.5, 0.0, 446.0, 174.0),
            ] {
                let frame = LightFrame::new(display, capsule);
                let bounds = music_light_bounds(capsule);
                let (x, y) = (frame.offset.0 as f32, frame.offset.1 as f32);
                assert!(x <= bounds.left * scale && y <= bounds.top * scale);
                assert!(x + frame.size.0 as f32 >= bounds.right * scale);
                assert!(y + frame.size.1 as f32 >= bounds.bottom * scale);
                assert!(x < 0.0 && x + frame.size.0 as f32 > display.size.width as f32 * scale);
            }
        }
    }

    #[test]
    fn light_window_is_layered_click_through_and_starts_hidden() {
        let window = LightShow::new((160, 120)).expect("create light window");
        let style = unsafe { GetWindowLongPtrW(window.hwnd, GWL_EXSTYLE) } as u32;
        for flag in [
            WS_EX_LAYERED,
            WS_EX_TRANSPARENT,
            WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW,
        ] {
            assert_ne!(style & flag.0, 0);
        }
        assert!(!unsafe { IsWindowVisible(window.hwnd) }.as_bool());
    }
}
