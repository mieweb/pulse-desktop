//! Copy just the selected primary-display rectangle into a reusable bottom-up
//! RGB32 DIB. The Media Foundation RGB converter consumes this layout directly.
use crate::CaptureRegion;
use ::windows::{
    core::{Error, Result},
    Win32::{
        Foundation::{E_FAIL, HGLOBAL},
        Graphics::{Gdi::*, Imaging::*},
        System::Com::{StructuredStorage::CreateStreamOnHGlobal, *},
        UI::WindowsAndMessaging::*,
    },
};
use std::{mem::size_of, ptr};

pub(super) fn primary() -> CaptureRegion {
    unsafe {
        CaptureRegion {
            x: 0,
            y: 0,
            width: GetSystemMetrics(SM_CXSCREEN).max(0) as u32,
            height: GetSystemMetrics(SM_CYSCREEN).max(0) as u32,
        }
    }
}

fn fits(region: CaptureRegion, bounds: CaptureRegion) -> bool {
    region.width >= 16
        && region.height >= 16
        && region
            .x
            .checked_add(region.width)
            .is_some_and(|right| right <= bounds.width)
        && region
            .y
            .checked_add(region.height)
            .is_some_and(|bottom| bottom <= bounds.height)
}

pub(super) fn validate(display: u32, region: CaptureRegion) -> std::result::Result<(), String> {
    if display != 0 || !fits(region, primary()) {
        return Err("Choose a recording area inside the primary display.".into());
    }
    Ok(())
}

pub(super) fn output_size(region: CaptureRegion) -> std::result::Result<(u32, u32), String> {
    // Bound the software H.264 encoder workload to UHD. Preserve the complete
    // selected crop, even when the source has an odd number of pixels.
    let scale = 1.0_f64
        .min(3840.0 / region.width as f64)
        .min(2160.0 / region.height as f64);
    let even = |n| ((n as f64 * scale).round() as u32) & !1;
    let (width, height) = (even(region.width), even(region.height));
    // Clamping just one dimension would stretch a thin selection on large displays.
    if width < 16 || height < 16 {
        return Err("Choose a larger recording area. The scaled frame is too narrow.".into());
    }
    Ok((width, height))
}

pub(super) struct Bitmap {
    screen: HDC,
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    data: *mut std::ffi::c_void,
    captured: bool,
    width: i32,
    height: i32,
}

impl Bitmap {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        unsafe {
            let mut surface = Self {
                screen: GetDC(None),
                dc: HDC::default(),
                bitmap: HBITMAP::default(),
                old: HGDIOBJ::default(),
                data: ptr::null_mut(),
                captured: false,
                width: width as i32,
                height: height as i32,
            };
            if surface.screen.is_invalid() {
                return Err(Error::new(E_FAIL, "No interactive desktop is available."));
            }
            surface.dc = CreateCompatibleDC(Some(surface.screen));
            if surface.dc.is_invalid() {
                return Err(Error::from_win32());
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: surface.width,
                    biHeight: surface.height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            surface.bitmap = CreateDIBSection(
                Some(surface.screen),
                &info,
                DIB_RGB_COLORS,
                &mut surface.data,
                None,
                0,
            )?;
            surface.old = SelectObject(surface.dc, surface.bitmap.into());
            if surface.old.is_invalid() || surface.data.is_null() {
                return Err(Error::from_win32());
            }
            SetStretchBltMode(surface.dc, HALFTONE);
            let _ = SetBrushOrgEx(surface.dc, 0, 0, None);
            Ok(surface)
        }
    }

    pub fn capture(
        &mut self,
        rect: CaptureRegion,
        cursor: bool,
    ) -> std::result::Result<&[u8], String> {
        validate(0, rect)?;
        unsafe {
            if !StretchBlt(
                self.dc,
                0,
                0,
                self.width,
                self.height,
                Some(self.screen),
                rect.x as i32,
                rect.y as i32,
                rect.width as i32,
                rect.height as i32,
                SRCCOPY | CAPTUREBLT,
            )
            .as_bool()
            {
                return Err(
                    "The Windows desktop could not be captured. Check the display and session."
                        .into(),
                );
            }
            if cursor {
                self.cursor(rect);
            }
            // GDI may batch operations. Flush before exposing the DIB bytes to
            // Rust. The mutable borrow prevents another capture or a free.
            if !GdiFlush().as_bool() {
                return Err("Windows did not finish copying the frame.".into());
            }
            self.captured = true;
            Ok(self.pixels())
        }
    }

    pub fn pixels(&self) -> &[u8] {
        assert!(self.captured, "Capture the surface before reading it");
        // A successful capture flushed the entire DIB. This borrow prevents
        // the bitmap from being overwritten or freed during the encoder copy.
        unsafe {
            std::slice::from_raw_parts(self.data.cast(), (self.width * self.height * 4) as usize)
        }
    }

    unsafe fn cursor(&self, rect: CaptureRegion) {
        let mut cursor = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut cursor).is_err() || cursor.flags != CURSOR_SHOWING {
            return;
        }
        let mut icon = ICONINFO::default();
        let handle = HICON(cursor.hCursor.0);
        if GetIconInfo(handle, &mut icon).is_err() {
            return;
        }
        let sx = self.width as f64 / rect.width as f64;
        let sy = self.height as f64 / rect.height as f64;
        let x = cursor.ptScreenPos.x - rect.x as i32 - icon.xHotspot as i32;
        let y = cursor.ptScreenPos.y - rect.y as i32 - icon.yHotspot as i32;
        let _ = DrawIconEx(
            self.dc,
            (x as f64 * sx) as i32,
            (y as f64 * sy) as i32,
            handle,
            (GetSystemMetrics(SM_CXCURSOR) as f64 * sx) as i32,
            (GetSystemMetrics(SM_CYCURSOR) as f64 * sy) as i32,
            0,
            None,
            DI_NORMAL,
        );
        for obj in [icon.hbmMask, icon.hbmColor] {
            if !obj.is_invalid() {
                let _ = DeleteObject(obj.into());
            }
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            if !self.old.is_invalid() {
                SelectObject(self.dc, self.old);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap.into());
            }
            if !self.dc.is_invalid() {
                let _ = DeleteDC(self.dc);
            }
            if !self.screen.is_invalid() {
                ReleaseDC(None, self.screen);
            }
        }
    }
}

pub(super) fn jpeg(pixels: &[u8]) -> Result<Vec<u8>> {
    // WIC's JPEG encoder consumes top-down BGR24, with no unused alpha bytes.
    let mut bgr = Vec::with_capacity(270 * 480 * 3);
    for row in pixels.chunks_exact(270 * 4).rev() {
        for p in row.chunks_exact(4) {
            bgr.extend_from_slice(&p[..3]);
        }
    }
    unsafe {
        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatJpeg, ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, ptr::null_mut())?;
        let frame = frame.ok_or_else(|| Error::from(E_FAIL))?;
        frame.Initialize(None)?;
        frame.SetSize(270, 480)?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut format)?;
        if format != GUID_WICPixelFormat24bppBGR {
            return Err(Error::from(E_FAIL));
        }
        frame.WritePixels(480, 270 * 3, &bgr)?;
        frame.Commit()?;
        encoder.Commit()?;
        let mut stat = STATSTG::default();
        stream.Stat(&mut stat, STATFLAG_NONAME)?;
        if !(1..=256 * 1024).contains(&stat.cbSize) {
            return Err(Error::from(E_FAIL));
        }
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut bytes = vec![0; stat.cbSize as usize];
        let mut read = 0;
        stream
            .Read(
                bytes.as_mut_ptr().cast(),
                bytes.len() as u32,
                Some(&mut read),
            )
            .ok()?;
        if read as usize != bytes.len() {
            return Err(Error::from(E_FAIL));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_bounds_and_encoder_size() {
        let bounds = CaptureRegion {
            x: 0,
            y: 0,
            width: 3840,
            height: 2160,
        };
        assert!(fits(bounds, bounds));
        assert!(!fits(CaptureRegion { x: 1, ..bounds }, bounds));
        assert!(!fits(
            CaptureRegion {
                y: u32::MAX,
                ..bounds
            },
            bounds
        ));
        assert!(!fits(
            CaptureRegion {
                height: 0,
                ..bounds
            },
            bounds
        ));
        assert_eq!(
            output_size(CaptureRegion {
                width: 721,
                height: 1281,
                ..bounds
            }),
            Ok((720, 1280))
        );
        assert_eq!(
            output_size(CaptureRegion {
                width: 7680,
                height: 4320,
                ..bounds
            }),
            Ok((3840, 2160))
        );
    }

    #[test]
    fn narrow_crops_are_never_stretched_to_the_encoder_minimum() {
        let size = |width, height| {
            output_size(CaptureRegion {
                x: 0,
                y: 0,
                width,
                height,
            })
        };
        assert_eq!(size(32, 4320), Ok((16, 2160)));
        assert_eq!(size(7680, 32), Ok((3840, 16)));
        assert!(size(22, 4320).is_err());
        assert!(size(7680, 22).is_err());
    }

    #[test]
    fn synthetic_preview_is_a_bounded_jpeg() {
        let _com = super::super::Apartment::open().unwrap();
        let data = jpeg(&vec![0x88; 270 * 480 * 4]).unwrap();
        assert!(data.starts_with(&[255, 216]) && data.ends_with(&[255, 217]));
        assert!(data.len() <= 256 * 1024);
    }
}
