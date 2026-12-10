#![cfg(windows)]

//! Real-window check of the fullscreen discriminator: creates actual Win32
//! windows and runs the same GetWindowLongPtrW / GetWindowRect / monitor
//! chain the guard uses. Ignored by default: it needs an interactive desktop
//! (windows appear briefly, never stealing focus).
//!
//! Run: cargo test --test fullscreen_native -- --ignored

use lights_out::platform::windows::fullscreen_by_style_and_rect;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, GetWindowRect,
    RegisterClassW, ShowWindow, GWL_STYLE, SW_MAXIMIZE, WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSW,
    WNDCLASS_STYLES, WS_CAPTION, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_THICKFRAME, WS_VISIBLE,
};

unsafe extern "system" fn probe_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn monitor_rect(hwnd: HWND) -> RECT {
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
    }
    mi.rcMonitor
}

unsafe fn make_window(style: WINDOW_STYLE) -> HWND {
    let hinstance = GetModuleHandleW(None).expect("GetModuleHandleW");
    let class = WNDCLASSW {
        lpfnWndProc: Some(probe_wndproc),
        hInstance: hinstance.into(),
        lpszClassName: w!("LightsOut.FullscreenProbe"),
        style: WNDCLASS_STYLES(0),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hIcon: Default::default(),
        hCursor: Default::default(),
        hbrBackground: Default::default(),
        lpszMenuName: Default::default(),
    };
    RegisterClassW(&class);
    let monitor = monitor_rect(HWND::default());
    CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("LightsOut.FullscreenProbe"),
        w!("LightsOut fullscreen probe"),
        style,
        monitor.left,
        monitor.top,
        monitor.right - monitor.left,
        monitor.bottom - monitor.top,
        None,
        None,
        Some(hinstance.into()),
        None,
    )
    .expect("probe window")
}

unsafe fn read_state(hwnd: HWND) -> (RECT, RECT, isize) {
    let mut rect = RECT::default();
    GetWindowRect(hwnd, &mut rect).expect("GetWindowRect");
    (rect, monitor_rect(hwnd), GetWindowLongPtrW(hwnd, GWL_STYLE))
}

#[test]
#[ignore = "requires an interactive Windows desktop; creates real windows"]
fn maximized_window_is_not_fullscreen_borderless_popup_is() {
    unsafe {
        // 1. A regular captioned window, maximized like a browser would be.
        let framed = make_window(WS_OVERLAPPEDWINDOW | WS_VISIBLE);
        let _ = ShowWindow(framed, SW_MAXIMIZE);
        let (rect, monitor, style) = read_state(framed);

        // The assumption the fix rests on: maximizing does not strip the
        // caption/resize-border styles.
        assert_ne!(
            style & ((WS_CAPTION.0 | WS_THICKFRAME.0) as isize),
            0,
            "maximized window unexpectedly lost WS_CAPTION/WS_THICKFRAME"
        );
        assert!(!fullscreen_by_style_and_rect(&rect, &monitor, style));

        // 2. The false-positive case: taskbar auto-hidden, so the maximized
        // window covers the whole monitor. Styles must still save us.
        let full = RECT {
            left: monitor.left,
            top: monitor.top,
            right: monitor.right,
            bottom: monitor.bottom,
        };
        assert!(!fullscreen_by_style_and_rect(&full, &monitor, style));
        let _ = DestroyWindow(framed);

        // 3. A borderless popup covering the monitor: real fullscreen.
        let popup = make_window(WS_POPUP | WS_VISIBLE);
        let (prect, pmonitor, pstyle) = read_state(popup);
        assert!(fullscreen_by_style_and_rect(&prect, &pmonitor, pstyle));
        let _ = DestroyWindow(popup);
    }
}
