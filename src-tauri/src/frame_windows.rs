//! One non-activating, topmost window on the primary monitor. A window region
//! removes the interior from both paint and hit testing, even over other apps.
use ::windows::{
    core::{w, Error, Result},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};
use std::cell::Cell;

type Moved = extern "C" fn(u64, u32, u32, bool);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Crop {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Crop {
    fn fits(self, (w, h): (i32, i32)) -> bool {
        self.width >= 16
            && self.height >= 16
            && self.x >= 0
            && self.y >= 0
            && self.width <= w
            && self.height <= h
            && self.x <= w - self.width
            && self.y <= h - self.height
    }

    fn shift(self, (dx, dy): (i32, i32), (w, h): (i32, i32)) -> Self {
        Self {
            x: self.x.saturating_add(dx).clamp(0, (w - self.width).max(0)),
            y: self.y.saturating_add(dy).clamp(0, (h - self.height).max(0)),
            ..self
        }
    }

    fn grip(self, (w, h): (i32, i32)) -> Option<RECT> {
        const WIDTH: i32 = 136;
        const HEIGHT: i32 = 32;
        if w < WIDTH || h < HEIGHT {
            return None;
        }
        let x = (self.x + (self.width - WIDTH) / 2).clamp(0, w - WIDTH);
        let y = (self.y + (self.height - HEIGHT) / 2).clamp(0, h - HEIGHT);
        [
            (x, self.y - HEIGHT),
            (x, self.y + self.height),
            (self.x + self.width, y),
            (self.x - WIDTH, y),
        ]
        .into_iter()
        .find_map(|(left, top)| {
            let right = left + WIDTH;
            let bottom = top + HEIGHT;
            (left >= 0 && top >= 0 && right <= w && bottom <= h).then_some(RECT {
                left,
                top,
                right,
                bottom,
            })
        })
    }
}

#[derive(Clone, Copy)]
struct Border {
    hwnd: HWND,
    token: u64,
    crop: Crop,
    recording: bool,
    moved: Moved,
    drag: Option<(POINT, Crop)>,
}

// All window operations and callbacks run on the Tauri UI thread. Copy the
// state before calling Win32, since some calls deliver messages synchronously.
thread_local! {
    static ACTIVE: Cell<Option<Border>> = const { Cell::new(None) };
}

fn bounds() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

pub(super) fn exclude_from_capture(hwnd: HWND) -> Result<()> {
    unsafe {
        // Tauri's content_protected setter does not surface errors from Win32.
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)?;
        // Readback can be unsupported on a non-layered WebView. When Windows
        // does return a value, do not accept WDA_MONITOR's black rectangle.
        let mut affinity = 0;
        if GetWindowDisplayAffinity(hwnd, &mut affinity).is_ok()
            && affinity != WDA_EXCLUDEFROMCAPTURE.0
        {
            return Err(Error::new(
                E_FAIL,
                "Capture exclusion requires Windows 10 version 2004 or later.",
            ));
        }
        Ok(())
    }
}

unsafe fn create() -> Result<HWND> {
    let instance: HINSTANCE = GetModuleHandleW(None)?.into();
    let class = w!("PulseCaptureBorder");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: instance,
        lpszClassName: class,
        hCursor: LoadCursorW(None, IDC_SIZEALL)?,
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
        return Err(Error::from_win32());
    }
    let hwnd = CreateWindowExW(
        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class,
        w!("Pulse capture frame. Drag to pan."),
        WS_POPUP,
        0,
        0,
        0,
        0,
        None,
        None,
        Some(instance),
        None,
    )?;
    if let Err(err) = exclude_from_capture(hwnd) {
        let _ = DestroyWindow(hwnd);
        return Err(err);
    }
    Ok(hwnd)
}

unsafe fn layout(border: Border) -> bool {
    let c = border.crop;
    let screen = bounds();
    if !c.fits(screen) {
        return false;
    }
    let (w, h) = screen;
    let ring = CreateRectRgn(
        (c.x - 4).max(0),
        (c.y - 4).max(0),
        (c.x + c.width + 4).min(w),
        (c.y + c.height + 4).min(h),
    );
    if ring.is_invalid() {
        return false;
    }

    // Keep a visible line even at an edge where no outside pixels remain.
    let hole = RECT {
        left: c.x.max(3),
        top: c.y.max(3),
        right: (c.x + c.width).min(w - 3),
        bottom: (c.y + c.height).min(h - 3),
    };
    let combine = |rect: RECT, mode| {
        let part = CreateRectRgnIndirect(&rect);
        if part.is_invalid() {
            return false;
        }
        let result = CombineRgn(Some(ring), Some(ring), Some(part), mode);
        let _ = DeleteObject(part.into());
        result != RGN_ERROR
    };
    if !combine(hole, RGN_DIFF)
        || c.grip(screen).is_some_and(|grip| !combine(grip, RGN_OR))
        || SetWindowRgn(border.hwnd, Some(ring), true) == 0
    {
        let _ = DeleteObject(ring.into());
        return false;
    }
    // The window now owns the region. HWND is never activated by moving it.
    ACTIVE.set(Some(border));
    let _ = InvalidateRect(Some(border.hwnd), None, false);
    SetWindowPos(
        border.hwnd,
        Some(HWND_TOPMOST),
        0,
        0,
        w,
        h,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    )
    .is_ok()
}

#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn pulse_frame_show(
    token: u64,
    display: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    recording: bool,
    moved: Moved,
) -> bool {
    let crop = Crop {
        x: x as i32,
        y: y as i32,
        width: width as i32,
        height: height as i32,
    };
    if display != 0 || !crop.fits(bounds()) {
        return false;
    }
    if ACTIVE.get().is_some_and(|old| old.token != token) {
        pulse_frame_hide();
    }
    let (hwnd, drag) = match ACTIVE.get() {
        Some(old) => (old.hwnd, old.drag),
        None => match create() {
            Ok(hwnd) => (hwnd, None),
            Err(_) => return false,
        },
    };
    let border = Border {
        hwnd,
        token,
        crop,
        recording,
        moved,
        drag,
    };
    ACTIVE.set(Some(border));
    layout(border)
}

pub(super) unsafe fn pulse_frame_hide() {
    if let Some(border) = ACTIVE.take() {
        if GetCapture() == border.hwnd {
            let _ = ReleaseCapture();
        }
        let _ = DestroyWindow(border.hwnd);
    }
}

pub(super) fn pan(step: (i32, i32)) {
    if let Some(border) = ACTIVE.get().filter(|b| b.drag.is_none()) {
        let crop = border.crop.shift(step, bounds());
        if crop != border.crop {
            unsafe {
                publish(border, crop, true);
            }
        }
    }
}

unsafe fn publish(mut border: Border, crop: Crop, finished: bool) {
    if crop == border.crop && !finished {
        return;
    }
    border.crop = crop;
    if layout(border) {
        (border.moved)(border.token, crop.x as u32, crop.y as u32, finished);
    } else {
        pulse_frame_hide();
    }
}

unsafe fn drag(mut border: Border, finished: bool) {
    let Some((down, initial)) = border.drag else {
        return;
    };
    let mut point = POINT::default();
    let crop = if GetCursorPos(&mut point).is_ok() {
        initial.shift((point.x - down.x, point.y - down.y), bounds())
    } else {
        border.crop
    };
    if finished {
        border.drag = None;
        ACTIVE.set(Some(border));
        let _ = KillTimer(Some(border.hwnd), 1);
        if GetCapture() == border.hwnd {
            let _ = ReleaseCapture();
        }
    }
    publish(border, crop, finished);
}

unsafe fn paint(border: Border) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(border.hwnd, &mut ps);
    let accent = CreateSolidBrush(COLORREF(if border.recording {
        0x002929da
    } else {
        0x00c76902
    }));
    FillRect(dc, &ps.rcPaint, accent);
    let _ = DeleteObject(accent.into());
    if let Some(mut grip) = border.crop.grip(bounds()) {
        let background = CreateSolidBrush(COLORREF(0x00222222));
        grip.left += 2;
        grip.right -= 2;
        grip.top += 2;
        grip.bottom -= 2;
        FillRect(dc, &grip, background);
        let _ = DeleteObject(background.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0x00ffffff));
        let mut label: Vec<_> = "Drag to pan".encode_utf16().collect();
        DrawTextW(
            dc,
            &mut label,
            &mut grip,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }
    let _ = EndPaint(border.hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(mut border) = ACTIVE.get().filter(|b| b.hwnd == hwnd) else {
        return DefWindowProcW(hwnd, message, w, l);
    };
    match message {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            let mut point = POINT::default();
            if GetCursorPos(&mut point).is_ok() {
                border.drag = Some((point, border.crop));
                ACTIVE.set(Some(border));
                SetCapture(hwnd);
                // Non-activating windows cannot rely on mouse capture away
                // from their hit region. Poll exactly while dragging as well.
                SetTimer(Some(hwnd), 1, 16, None);
            }
        }
        WM_MOUSEMOVE => drag(border, false),
        WM_TIMER => drag(border, GetAsyncKeyState(VK_LBUTTON.0 as i32) >= 0),
        WM_LBUTTONUP | WM_CANCELMODE | WM_CAPTURECHANGED => drag(border, true),
        WM_PAINT => paint(border),
        WM_DISPLAYCHANGE => {
            if !layout(border) {
                pulse_frame_hide();
            }
        }
        WM_CLOSE => pulse_frame_hide(),
        _ => return DefWindowProcW(hwnd, message, w, l),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    const SCREEN: (i32, i32) = (1920, 1080);
    const CROP: Crop = Crop {
        x: 100,
        y: 100,
        width: 360,
        height: 640,
    };

    #[test]
    fn pans_are_clamped_and_do_not_resize() {
        assert!(!Crop {
            width: i32::MAX,
            ..CROP
        }
        .fits(SCREEN));
        assert_eq!(
            CROP.shift((-1000, -1000), SCREEN),
            Crop { x: 0, y: 0, ..CROP }
        );
        assert_eq!(
            CROP.shift((3000, 3000), SCREEN),
            Crop {
                x: 1560,
                y: 440,
                ..CROP
            }
        );
    }

    #[test]
    fn handle_stays_outside_the_capture_and_inside_the_primary_display() {
        for crop in [
            CROP,
            CROP.shift((-100, -100), SCREEN),
            Crop {
                y: 0,
                height: 1080,
                ..CROP
            },
        ] {
            let g = crop.grip(SCREEN).unwrap();
            assert!(g.left >= 0 && g.top >= 0 && g.right <= SCREEN.0 && g.bottom <= SCREEN.1);
            assert!(
                g.right <= crop.x
                    || g.bottom <= crop.y
                    || g.left >= crop.x + crop.width
                    || g.top >= crop.y + crop.height
            );
        }
    }
}
