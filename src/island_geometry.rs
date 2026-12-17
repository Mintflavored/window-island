use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    monitor::MonitorHandle,
    platform::windows::MonitorHandleExtWindows,
};

use super::{HT, W};

const TOP_MARGIN: f64 = 12.0;
const OTHER_EDGE_MARGIN: f64 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DisplayLayout {
    pub scale: f32,
    pub size: PhysicalSize<u32>,
    pub position: PhysicalPosition<i32>,
}

impl Default for DisplayLayout {
    fn default() -> Self {
        Self {
            scale: 1.0,
            size: PhysicalSize::new(W as u32, HT as u32),
            position: PhysicalPosition::new(0, 0),
        }
    }
}

impl DisplayLayout {
    pub fn tucked_position(self, progress: f32) -> PhysicalPosition<i32> {
        let margin = (TOP_MARGIN * f64::from(self.scale)).round();
        let offset = (margin * f64::from(progress.clamp(0.0, 1.0))).round() as i32;
        PhysicalPosition::new(self.position.x, self.position.y.saturating_sub(offset))
    }

    pub fn for_monitor(monitor: &MonitorHandle) -> Option<Self> {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if unsafe { GetMonitorInfoW(HMONITOR(monitor.hmonitor() as *mut std::ffi::c_void), &mut info).as_bool() } {
            info.rcWork
        } else {
            let position = monitor.position();
            let size = monitor.size();
            windows::Win32::Foundation::RECT {
                left: position.x,
                top: position.y,
                right: position.x.saturating_add_unsigned(size.width),
                bottom: position.y.saturating_add_unsigned(size.height),
            }
        };
        let preferred = Self::preferred_scale(monitor.size(), monitor.scale_factor());
        Self::fit(work.left, work.top, work.right, work.bottom, preferred)
    }

    fn preferred_scale(screen: PhysicalSize<u32>, dpi: f64) -> f64 {
        // Use the full short edge so moving the taskbar doesn't change the preferred size.
        // Work in logical pixels to avoid counting high-DPI scaling twice.
        let short = f64::from(screen.width.min(screen.height));
        let factor = (short / (1080.0 * dpi)).sqrt().clamp(1.0, 1.35);
        // Both canvas dimensions are multiples of 40. Keep native DPI as the floor.
        ((dpi * factor * 40.0).round() / 40.0).max(dpi)
    }

    fn fit(left: i32, top: i32, right: i32, bottom: i32, preferred: f64) -> Option<Self> {
        let width = i64::from(right) - i64::from(left);
        let height = i64::from(bottom) - i64::from(top);
        if width <= 0 || height <= 0 || !preferred.is_finite() || preferred <= 0.0 {
            return None;
        }
        let scale = preferred
            .min(width as f64 / (f64::from(W) + 2.0 * OTHER_EDGE_MARGIN))
            .min(height as f64 / (f64::from(HT) + TOP_MARGIN + OTHER_EDGE_MARGIN)) as f32;
        let physical_width = (W as f32 * scale).ceil() as u32;
        let physical_height = (HT as f32 * scale).ceil() as u32;
        let top_margin = (TOP_MARGIN * f64::from(scale)).round() as i64;
        Some(Self {
            scale,
            size: PhysicalSize::new(physical_width, physical_height),
            position: PhysicalPosition::new(
                (i64::from(left) + (width - i64::from(physical_width)) / 2) as i32,
                (i64::from(top) + top_margin) as i32,
            ),
        })
    }

    pub fn logical_position(self, point: PhysicalPosition<f64>) -> (f64, f64) {
        let scale = f64::from(self.scale);
        (point.x / scale, point.y / scale)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct IslandShape {
    pub left: f32,
    pub right: f32,
    pub height: f32,
    pub radius: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct WindowRegion {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub diameter: i32,
}

impl IslandShape {
    pub const DEFAULT: Self = Self { left: 120.0, right: 360.0, height: 46.0, radius: 23.0 };

    pub fn scaled(left: f32, width: f32, height: f32, radius: f32, scale: f32) -> Self {
        Self {
            left: left * scale,
            right: (left + width) * scale,
            height: height * scale,
            radius: radius.min(width / 2.0).min(height / 2.0) * scale,
        }
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        if x < self.left || x >= self.right || y < 0.0 || y >= self.height {
            return false;
        }
        let r = self.radius;
        let dx = (self.left + r - x).max(x - (self.right - r)).max(0.0);
        let dy = (r - y).max(y - (self.height - r)).max(0.0);
        dx * dx + dy * dy <= r * r
    }

    pub fn window_region(self, has_lyric_mask: bool) -> WindowRegion {
        // The rasterized Windows region leaves a little room for Skia's
        // antialiasing. Hit testing uses the exact floating-point contour.
        let pad = if has_lyric_mask { 4 } else { 2 };
        WindowRegion {
            left: self.left.floor() as i32 - pad,
            top: -pad,
            right: self.right.ceil() as i32 + pad,
            bottom: self.height.ceil() as i32 + pad,
            diameter: (self.radius * 2.0).ceil() as i32 + 2 * pad,
        }
    }

    pub fn sample_point(self) -> (i32, i32) {
        (((self.left + self.right) / 2.0).round() as i32, (self.height / 2.0).min(23.0).round() as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_scale_accounts_for_dpi_orientation_and_ultrawide() {
        let scale = |w, h, dpi| DisplayLayout::preferred_scale(PhysicalSize::new(w, h), dpi);
        assert_eq!(scale(1920, 1080, 1.0), 1.0);
        assert_eq!(scale(2560, 1440, 1.0), 1.15);
        assert_eq!(scale(3440, 1440, 1.0), 1.15);
        assert_eq!(scale(1440, 2560, 1.0), 1.15);
        assert_eq!(scale(3840, 2160, 2.0), 2.0);
        assert_eq!(scale(7680, 4320, 1.0), 1.35);
        let layout = DisplayLayout::fit(0, 0, 2560, 1392, scale(2560, 1440, 1.0)).unwrap();
        assert_eq!(layout.size, PhysicalSize::new(552, 966));
        assert_eq!(layout.position, PhysicalPosition::new(1004, 14));
    }

    #[test]
    fn adaptive_layout_fits_taskbars_and_round_trips_pointer_coordinates() {
        for (w, h) in [(800,600), (1366,768), (1920,1080), (2560,1440), (5120,1440),
                       (3840,2160), (1080,1920), (7680,4320)] {
            for dpi in [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0] {
                let preferred = DisplayLayout::preferred_scale(PhysicalSize::new(w, h), dpi);
                for (x, y, right, bottom) in [(0,48,0,0), (80,0,0,0), (0,0,80,0), (0,0,0,48)] {
                    let left = x - w as i32;
                    let layout = DisplayLayout::fit(left, y, -right, h as i32 - bottom, preferred).unwrap();
                    let p = layout.position;
                    assert!((2 * p.x + layout.size.width as i32 - left + right).abs() <= 1);
                    assert!(p.x >= left && p.x + layout.size.width as i32 <= -right);
                    assert!(p.y >= y && p.y + layout.size.height as i32 <= h as i32 - bottom);
                    let s = f64::from(layout.scale);
                    let pt = layout.logical_position(PhysicalPosition::new(400.0*s, 810.0*s));
                    assert!((pt.0-400.0).abs() < 1e-6 && (pt.1-810.0).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn monitor_layout_respects_work_area_and_preserves_aspect_ratio() {
        for (left, top, width, height, dpi) in [
            (0, 0, 1920, 1040, 1.00),
            (62, 42, 1858, 1038, 1.25),
            (-1920, -120, 1920, 1080, 1.50),
            (-640, -840, 900, 1560, 2.00),
            (1920, 55, 1366, 713, 1.75),
            (0, 0, 3840, 2120, 2.50),
            (0, 0, 800, 600, 3.00),
        ] {
            let layout = DisplayLayout::fit(left, top, left + width, top + height, dpi).unwrap();
            let px = layout.size.width as i32;
            let py = layout.size.height as i32;
            assert!(layout.scale as f64 <= dpi + f64::from(f32::EPSILON));
            assert!(layout.position.x >= left && layout.position.x + px <= left + width);
            assert!(layout.position.y >= top && layout.position.y + py <= top + height);
            assert!((2 * (layout.position.x - left) + px - width).abs() <= 1);
            assert!((px as f32 - W as f32 * layout.scale).abs() <= 1.0);
            assert!((py as f32 - HT as f32 * layout.scale).abs() <= 1.0);

            let x = 220.0 * f64::from(layout.scale);
            let y = 180.0 * f64::from(layout.scale);
            let (logical_x, logical_y) = layout.logical_position(PhysicalPosition::new(x, y));
            assert!((logical_x - 220.0).abs() < 1e-8);
            assert!((logical_y - 180.0).abs() < 1e-8);
        }
        assert!(DisplayLayout::fit(0, 0, 0, 100, 1.0).is_none());
    }

    #[test]
    fn fractional_edges_do_not_accept_clicks_in_transparent_corners() {
        for scale in [0.72, 1.0, 1.25, 1.50, 2.0, 2.5] {
            let capsule = IslandShape::scaled(101.3, 243.7, 47.1, 27.0, scale);
            let (x, y) = capsule.sample_point();
            assert!(capsule.contains(x as f32, y as f32));
            assert!(!capsule.contains(capsule.left, 0.0));
            assert!(!capsule.contains(capsule.right, capsule.height / 2.0));
            assert!(capsule.contains(capsule.right - 0.01, capsule.height / 2.0));
            assert!(!capsule.contains(x as f32, capsule.height));
        }
    }
}
