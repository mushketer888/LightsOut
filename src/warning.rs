//! Own topmost countdown window: unlike a toast, "Do not disturb" cannot hide it.
//! It never takes focus. Any input cancels the countdown, so after a cancel it
//! stays for a few seconds to keep the Snooze button reachable.

use anyhow::{ensure, Context, Result};
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event_loop::EventLoopWindowTarget;
use tao::platform::windows::WindowExtWindows;
use tao::window::{Window, WindowBuilder};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::i18n::Translator;

pub const SNOOZE_BUTTON: usize = 201;
pub const CANCEL_BUTTON: usize = 202;
const SUBCLASS: usize = 0x5741_524e;
const TIMER: usize = 0x5741_524e;
/// How long the "cancelled" state stays on screen.
const LINGER_MS: u32 = 10_000;

type OnSnooze = Box<dyn Fn()>;

pub struct WarningWindow {
    host: HWND,
    label: HWND,
    cancel: HWND,
    font: HFONT,
    text: String,
    // Stable address for the subclass; removed in Drop before this is freed.
    _on_snooze: Box<OnSnooze>,
    pub window: Window,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn set_text(hwnd: HWND, text: &str) {
    if let Err(error) = unsafe { SetWindowTextW(hwnd, PCWSTR(wide(text).as_ptr())) } {
        tracing::warn!(%error, "warning window text");
    }
}

unsafe extern "system" fn warning_proc(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    let close = || unsafe {
        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
    };
    match message {
        WM_COMMAND if wp.0 >> 16 == BN_CLICKED as usize => match wp.0 & 0xffff {
            SNOOZE_BUTTON => {
                (*(data as *const OnSnooze))();
                close();
                return LRESULT(0);
            }
            CANCEL_BUTTON => {
                close();
                return LRESULT(0);
            }
            _ => {}
        },
        WM_TIMER if wp.0 == TIMER => {
            let _ = KillTimer(Some(hwnd), TIMER);
            close();
            return LRESULT(0);
        }
        WM_CTLCOLORSTATIC => {
            SetBkColor(
                HDC(wp.0 as *mut _),
                windows::Win32::Foundation::COLORREF(GetSysColor(COLOR_WINDOW)),
            );
            return LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize);
        }
        WM_ERASEBKGND => {
            let mut rect = Default::default();
            let _ = GetClientRect(hwnd, &mut rect);
            FillRect(HDC(wp.0 as *mut _), &rect, GetSysColorBrush(COLOR_WINDOW));
            return LRESULT(1);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, message, wp, lp)
}

impl WarningWindow {
    pub fn open<T: 'static>(
        target: &EventLoopWindowTarget<T>,
        tr: &Translator,
        on_snooze: impl Fn() + 'static,
    ) -> Result<Self> {
        let window = WindowBuilder::new()
            .with_title(tr.t("warning.title"))
            .with_inner_size(LogicalSize::new(440.0, 170.0))
            .with_resizable(false)
            .with_minimizable(false)
            .with_maximizable(false)
            .with_always_on_top(true)
            .with_focused(false)
            .with_visible(false)
            .build(target)
            .context("warning window")?;
        // Bottom right of the work area (above the taskbar), like a notification.
        let mut area = RECT::default();
        let found = unsafe {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut area as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
            )
        };
        match found {
            Ok(()) => {
                let size = window.outer_size();
                window.set_outer_position(PhysicalPosition::new(
                    area.right - size.width as i32 - 12,
                    area.bottom - size.height as i32 - 12,
                ));
            }
            Err(error) => tracing::warn!(%error, "work area unknown"),
        }
        let scale = window.scale_factor();
        let px = |n: i32| (f64::from(n) * scale).round() as i32;
        let host = HWND(window.hwnd() as *mut _);
        let on_snooze: Box<OnSnooze> = Box::new(Box::new(on_snooze));
        unsafe {
            let font = CreateFontW(
                -px(17),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI"),
            );
            ensure!(!font.0.is_null(), "warning font");
            let add = |class: PCWSTR, text: &str, rect: [i32; 4], id: usize| -> Result<HWND> {
                let child = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    PCWSTR(wide(text).as_ptr()),
                    WS_CHILD | WS_VISIBLE,
                    px(rect[0]),
                    px(rect[1]),
                    px(rect[2]),
                    px(rect[3]),
                    Some(host),
                    Some(HMENU(id as *mut _)),
                    None,
                    None,
                )
                .context("warning control")?;
                SendMessageW(
                    child,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(0)),
                );
                Ok(child)
            };
            let label = add(w!("STATIC"), "", [20, 16, 400, 90], 0)?;
            add(
                w!("BUTTON"),
                &tr.t("warning.snooze"),
                [20, 118, 195, 34],
                SNOOZE_BUTTON,
            )?;
            let cancel = add(
                w!("BUTTON"),
                &tr.t("warning.cancel"),
                [225, 118, 195, 34],
                CANCEL_BUTTON,
            )?;
            ensure!(
                SetWindowSubclass(
                    host,
                    Some(warning_proc),
                    SUBCLASS,
                    &*on_snooze as *const OnSnooze as usize
                )
                .as_bool(),
                "subclass warning window"
            );
            let _ = ShowWindow(host, SW_SHOWNOACTIVATE);
            Ok(Self {
                host,
                label,
                cancel,
                font,
                text: String::new(),
                _on_snooze: on_snooze,
                window,
            })
        }
    }

    fn set_label(&mut self, text: &str) {
        if self.text != text {
            set_text(self.label, text);
            self.text = text.to_owned();
        }
    }

    /// The standard Windows notification sound; "Do not disturb" does not mute it.
    pub fn chime(&self) {
        let played = unsafe { PlaySoundW(w!("Notification.Default"), None, SND_ALIAS | SND_ASYNC) };
        if !played.as_bool() {
            tracing::warn!("warning sound not played");
        }
    }

    /// A running (or held) countdown.
    pub fn countdown(&mut self, tr: &Translator, text: &str) {
        unsafe {
            let _ = KillTimer(Some(self.host), TIMER);
        }
        set_text(self.cancel, &tr.t("warning.cancel"));
        self.set_label(text);
    }

    /// The countdown was cancelled: stay for a moment, then close.
    pub fn cancelled(&mut self, tr: &Translator) {
        set_text(self.cancel, &tr.t("settings.close"));
        self.set_label(&tr.t("warning.cancelled"));
        unsafe {
            if SetTimer(Some(self.host), TIMER, LINGER_MS, None) == 0 {
                tracing::warn!("warning window will not close by itself");
            }
        }
    }
}

impl Drop for WarningWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.host), TIMER);
            let _ = RemoveWindowSubclass(self.host, Some(warning_proc), SUBCLASS);
            // The window (and its children) goes right after this.
            let _ = DeleteObject(self.font.into());
        }
    }
}
