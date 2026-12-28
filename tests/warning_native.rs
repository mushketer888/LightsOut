#![cfg(windows)]
//! Opens the real warning window, so it is ignored by default:
//! `cargo test --test warning_native -- --ignored`

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use lights_out::i18n::Translator;
use lights_out::warning::{WarningWindow, SNOOZE_BUTTON};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::platform::windows::{EventLoopBuilderExtWindows, WindowExtWindows};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{GetDlgItem, SendMessageW, BM_CLICK};

#[test]
#[ignore = "opens a real window"]
fn snooze_button_calls_back_and_closes_the_window() {
    let mut event_loop = EventLoopBuilder::<()>::with_user_event()
        .with_any_thread(true)
        .build();
    let tr = Translator::new("ru");
    let snoozed = Rc::new(Cell::new(false));
    let flag = snoozed.clone();
    let mut window =
        WarningWindow::open(&event_loop, &tr, move || flag.set(true)).expect("warning window");
    window.countdown(
        &tr,
        "Выключение через 42 с\r\n\r\nДля отмены шевельните мышью.",
    );
    window.chime();
    let host = HWND(window.window.hwnd() as *mut _);
    // Set to keep the window up long enough to look at it.
    let hold = std::env::var("WARNING_HOLD_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let started = Instant::now();
    let mut clicked = false;
    let mut closed = false;
    event_loop.run_return(|event, _, flow| {
        *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(100));
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            closed = true;
        }
        if !clicked && started.elapsed() >= Duration::from_secs(hold) {
            clicked = true;
            unsafe {
                let button = GetDlgItem(Some(host), SNOOZE_BUTTON as i32).expect("button");
                SendMessageW(button, BM_CLICK, None, None);
            }
        }
        if closed || started.elapsed() > Duration::from_secs(hold + 5) {
            *flow = ControlFlow::Exit;
        }
    });
    assert!(snoozed.get(), "snooze callback");
    assert!(closed, "close request");
}
