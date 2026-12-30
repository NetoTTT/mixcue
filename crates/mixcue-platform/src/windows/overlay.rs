use crate::MonitorInfo;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetMonitorInfoW, MonitorFromWindow, ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HDC, HMONITOR,
    MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowRect, GetWindowThreadProcessId, IsWindow, LoadCursorW, RegisterClassW,
    SetWindowLongPtrW, ShowWindow, UpdateLayeredWindow, EVENT_SYSTEM_FOREGROUND, GWL_EXSTYLE,
    HTCAPTION, IDC_SIZEALL, MA_NOACTIVATE, SPI_SETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WM_SETTINGCHANGE, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const CLASS: PCWSTR = w!("MixCueOverlay");
const MONITORINFOF_PRIMARY: u32 = 1;

static NOTIFY: Mutex<Option<fn()>> = Mutex::new(None);
static LAST_FOREIGN: AtomicIsize = AtomicIsize::new(0);

fn notify() {
    if let Some(f) = NOTIFY.lock().ok().and_then(|n| *n) {
        f();
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTCAPTION as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            notify();
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_SETTINGCHANGE if wp.0 == SPI_SETWORKAREA.0 as usize => {
            notify();
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

unsafe extern "system" fn on_foreground(
    _: HWINEVENTHOOK,
    _: u32,
    hwnd: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if !hwnd.is_invalid() {
        LAST_FOREIGN.store(hwnd.0 as isize, Ordering::Relaxed);
        notify();
    }
}

fn own_window(hwnd: HWND) -> bool {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid == unsafe { GetCurrentProcessId() }
}

fn monitor_id(m: HMONITOR) -> Option<String> {
    Some(info(m)?.0)
}

fn info(m: HMONITOR) -> Option<(String, MONITORINFOEXW)> {
    let mut info = MONITORINFOEXW {
        monitorInfo: MONITORINFO {
            cbSize: size_of::<MONITORINFOEXW>() as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(m, &mut info as *mut _ as *mut MONITORINFO) }.as_bool() {
        return None;
    }
    let len = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    Some((String::from_utf16_lossy(&info.szDevice[..len]), info))
}

pub struct Overlay {
    hwnd: HWND,
    hook: Option<HWINEVENTHOOK>,
}

pub fn available() -> bool {
    true
}

impl Overlay {
    pub fn new(on_screens: fn()) -> Option<Overlay> {
        if let Ok(mut n) = NOTIFY.lock() {
            *n = Some(on_screens);
        }
        unsafe {
            let inst = GetModuleHandleW(None).ok()?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: inst.into(),
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_SIZEALL).unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE,
                CLASS,
                w!("MixCue overlay"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(inst.into()),
                None,
            )
            .ok()?;
            Some(Overlay { hwnd, hook: None })
        }
    }

    pub fn update(&mut self, size: u32, bgra: &[u8], pos: (i32, i32), alpha: u8) {
        let side = size as i32;
        if bgra.len() != (size * size * 4) as usize {
            return;
        }
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: side,
                    biHeight: -side,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            if let Ok(bmp) =
                CreateDIBSection(Some(screen), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            {
                if !bits.is_null() {
                    std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
                }
                let old = SelectObject(mem, bmp.into());
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: alpha,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(
                    self.hwnd,
                    Some(screen),
                    Some(&POINT { x: pos.0, y: pos.1 }),
                    Some(&SIZE { cx: side, cy: side }),
                    Some(mem),
                    Some(&POINT { x: 0, y: 0 }),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                SelectObject(mem, old);
                let _ = DeleteObject(bmp.into());
            }
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
    }

    pub fn hide(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn set_interactive(&mut self, on: bool) {
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let t = WS_EX_TRANSPARENT.0 as isize;
            let next = if on { style & !t } else { style | t };
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next);
        }
    }

    pub fn position(&self) -> Option<(i32, i32)> {
        let mut r = RECT::default();
        unsafe { GetWindowRect(self.hwnd, &mut r).ok()? };
        Some((r.left, r.top))
    }

    pub fn monitors(&self) -> Vec<MonitorInfo> {
        unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
            let out = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
            if let Some((id, info)) = info(m) {
                let r = info.monitorInfo.rcWork;
                let (mut dx, mut dy) = (0u32, 0u32);
                let scale = unsafe { GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }
                    .ok()
                    .filter(|_| dx > 0)
                    .map(|_| dx as f32 / 96.0);
                out.push(MonitorInfo {
                    id,
                    area: (r.left, r.top, r.right - r.left, r.bottom - r.top),
                    scale: Some(scale.unwrap_or(1.0)),
                    primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                });
            }
            true.into()
        }
        let mut out: Vec<MonitorInfo> = Vec::new();
        unsafe {
            let _ =
                EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut _ as isize));
        }
        out
    }

    pub fn active_monitor(&self) -> Option<String> {
        unsafe {
            let mut fg = GetForegroundWindow();
            if fg.is_invalid() || own_window(fg) {
                let last = HWND(LAST_FOREIGN.load(Ordering::Relaxed) as *mut _);
                if !last.is_invalid() && IsWindow(Some(last)).as_bool() {
                    fg = last;
                }
            }
            if fg.is_invalid() {
                return None;
            }
            monitor_id(MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST))
        }
    }

    pub fn watch_foreground(&mut self, on: bool) {
        match (on, self.hook) {
            (true, None) => unsafe {
                let h = SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(on_foreground),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                );
                if !h.is_invalid() {
                    self.hook = Some(h);
                }
            },
            (false, Some(h)) => unsafe {
                let _ = UnhookWinEvent(h);
                self.hook = None;
            },
            _ => {}
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.watch_foreground(false);
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}
