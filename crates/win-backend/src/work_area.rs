/// Physical desktop coordinates. Other monitors can have negative origins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkArea {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

impl WorkArea {
    /// Keep the OS placement when possible. Only shift overflowing edges.
    pub fn fit(self, x: i32, y: i32, width: u32, height: u32) -> Self {
        let width = width.min(self.width);
        let height = height.min(self.height);
        Self {
            left: x.clamp(
                self.left,
                self.left.saturating_add_unsigned(self.width - width),
            ),
            top: y.clamp(
                self.top,
                self.top.saturating_add_unsigned(self.height - height),
            ),
            width,
            height,
        }
    }
}

#[cfg(windows)]
pub fn at(x: i32, y: i32) -> Option<WorkArea> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };

    // SAFETY: MONITORINFO is plain numeric data. The monitor is borrowed, and
    // the initialized buffer lives through the synchronous query.
    let rect = unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        info.rcWork
    };
    (rect.right > rect.left && rect.bottom > rect.top).then(|| WorkArea {
        left: rect.left,
        top: rect.top,
        width: rect.right.abs_diff(rect.left),
        height: rect.bottom.abs_diff(rect.top),
    })
}

#[cfg(not(windows))]
pub fn at(_: i32, _: i32) -> Option<WorkArea> {
    None
}

/// Sample only during an existing middle-scroll gesture outside the client area.
/// Return the unclamped physical Y relative to this UI thread's foreground window.
#[cfg(windows)]
pub fn middle_scroll_pointer() -> Option<(i32, bool)> {
    use windows_sys::Win32::{
        Foundation::POINT,
        Graphics::Gdi::ScreenToClient,
        UI::{
            Input::KeyboardAndMouse::{GetActiveWindow, GetAsyncKeyState, VK_MBUTTON},
            WindowsAndMessaging::{GetCursorPos, GetForegroundWindow},
        },
    };
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: HWNDs are borrowed, the POINT is live throughout both synchronous
    // calls. Inspect only the current middle button state, never past input.
    unsafe {
        let window = GetActiveWindow();
        if window.is_null()
            || window != GetForegroundWindow()
            || GetCursorPos(&mut pt) == 0
            || ScreenToClient(window, &mut pt) == 0
        {
            return None;
        }
        Some((pt.y, GetAsyncKeyState(i32::from(VK_MBUTTON)) < 0))
    }
}

#[cfg(not(windows))]
pub fn middle_scroll_pointer() -> Option<(i32, bool)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_scaled_windows_above_the_taskbar() {
        let area = WorkArea {
            left: 0,
            top: 0,
            width: 2032,
            height: 1063,
        };
        for (w, h, expected) in [
            (1180, 760, (78, 78, 1180, 760)),
            (1475, 950, (78, 78, 1475, 950)),
            (1770, 1140, (78, 0, 1770, 1063)),
            (2360, 1520, (0, 0, 2032, 1063)),
        ] {
            let fit = area.fit(78, 78, w, h);
            assert_eq!((fit.left, fit.top, fit.width, fit.height), expected);
            assert_eq!(area.fit(fit.left, fit.top, fit.width, fit.height), fit);
        }
    }

    #[test]
    fn secondary_monitor_and_reserved_top_edge() {
        let area = WorkArea {
            left: -1920,
            top: 48,
            width: 1920,
            height: 1032,
        };
        let fit = area.fit(-900, -10, 1200, 800);
        assert_eq!((fit.left, fit.top), (-1200, 48));
        assert_eq!(area.fit(-2100, 100, 2200, 1400), area);
    }
}
