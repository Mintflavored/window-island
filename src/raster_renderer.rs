use std::ptr::null_mut;

use skia_safe::{canvas::OwnedCanvas, AlphaType, Canvas, ColorType, ImageInfo};

use windows::Win32::{
    Foundation::{COLORREF, HWND, POINT, SIZE},
    Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
        BITMAPINFOHEADER, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
    },
    UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, UpdateLayeredWindow, GWL_EXSTYLE, ULW_ALPHA,
        WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP,
    },
};

pub(super) struct Raster {
    // Fields drop in declaration order. Skia releases its canvas before the DIB is destroyed.
    canvas: OwnedCanvas<'static>,
    bitmap: Dib,
    hwnd: HWND,
    size: SIZE,
}

struct Dib {
    dc: HDC,
    handle: HBITMAP,
    original_bitmap: HGDIOBJ,
}

impl Raster {
    pub(super) fn new(hwnd: HWND, width: i32, height: i32) -> windows::core::Result<Self> {
        let info = ImageInfo::new((width, height), ColorType::BGRA8888, AlphaType::Premul, None);
        let pitch = info.min_row_bytes();
        let bitmap_info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(windows::core::Error::from_thread());
            }
            let mut pixels = null_mut();
            let dib = match CreateDIBSection(
                Some(dc),
                &bitmap_info,
                DIB_RGB_COLORS,
                &mut pixels,
                None,
                0,
            ) {
                Ok(dib) => dib,
                Err(error) => {
                    let _ = DeleteDC(dc);
                    return Err(error);
                }
            };
            let original_bitmap = SelectObject(dc, HGDIOBJ(dib.0));
            if original_bitmap.is_invalid() || pixels.is_null() {
                let error = windows::core::Error::from_thread();
                let _ = DeleteDC(dc);
                let _ = DeleteObject(HGDIOBJ(dib.0));
                return Err(error);
            }

            let bitmap = Dib { dc, handle: dib, original_bitmap };
            // CreateDIBSection supplies a live, exclusive 32-bit bitmap with this stride.
            // Windows reads it during present on this same thread. Neither the slice nor
            // the canvas can escape Raster, whose field order keeps the allocation alive.
            let pixels = std::slice::from_raw_parts_mut(
                pixels.cast::<u8>(),
                pitch * height as usize,
            );
            let canvas = Canvas::from_raster_direct(&info, pixels, pitch, None)
                .ok_or_else(windows::core::Error::empty)?;
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (style & !(WS_EX_NOREDIRECTIONBITMAP.0 as isize)) | WS_EX_LAYERED.0 as isize);
            Ok(Self {
                canvas,
                bitmap,
                hwnd,
                size: SIZE { cx: width, cy: height },
            })
        }
    }

    pub(super) fn canvas(&mut self) -> &skia_safe::Canvas {
        &self.canvas
    }

    pub(super) fn present(&mut self) -> windows::core::Result<()> {
        self.present_at(None)
    }

    pub(super) fn present_at(&mut self, position: Option<&POINT>) -> windows::core::Result<()> {
        self.present_area(position, self.size)
    }

    pub(super) fn present_area(
        &mut self, position: Option<&POINT>, size: SIZE,
    ) -> windows::core::Result<()> {
        debug_assert!(size.cx <= self.size.cx && size.cy <= self.size.cy);
        let origin = POINT::default();
        let blend = BLENDFUNCTION {
            SourceConstantAlpha: 255,
            AlphaFormat: 1,
            ..Default::default()
        };
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                None,
                position.map(std::ptr::from_ref),
                Some(&size),
                Some(self.bitmap.dc),
                Some(&origin),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.original_bitmap);
            let _ = DeleteObject(HGDIOBJ(self.handle.0));
            let _ = DeleteDC(self.dc);
        }
    }
}
