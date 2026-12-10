//! Diagnostic: where do the settings-dialog open milliseconds go?
//! Times window creation, WebView2 environment+controller creation
//! (WebViewBuilder::build blocks on both) and document readiness.
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    window::WindowBuilder,
};
use wry::{WebContext, WebViewBuilder};

fn main() {
    let t0 = Instant::now();
    let event_loop = EventLoop::new();
    let t1 = Instant::now();
    let window = WindowBuilder::new()
        .with_visible(false)
        .with_inner_size(tao::dpi::LogicalSize::new(480.0, 640.0))
        .build(&event_loop)
        .expect("window");
    let t2 = Instant::now();

    // The exact profile folder the app passes (Paths::discover).
    let profile = std::path::PathBuf::from(std::env::var("LOCALAPPDATA").unwrap())
        .join("LightsOut")
        .join("data")
        .join("webview");
    let mut context = WebContext::new(Some(profile));
    let webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_html(include_str!("../ui/settings.html"))
        .build(&window)
        .expect("webview");
    let t3 = Instant::now();

    println!("event_loop:        {:?}", t1 - t0);
    println!("window:            {:?}", t2 - t1);
    println!("webview build:     {:?}", t3 - t2);
    println!("click->built:      {:?}", t3 - t0);

    let built = t3;
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let next_poll = Rc::new(Cell::new(Instant::now()));
    let done_c = done.clone();
    let next_c = next_poll.clone();
    let webview_c = Rc::new(webview);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Poll;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *control_flow = ControlFlow::Exit,
            Event::MainEventsCleared => {
                if !done.load(std::sync::atomic::Ordering::SeqCst) {
                    let now = Instant::now();
                    if now >= next_c.get() {
                        next_c.set(now + Duration::from_millis(50));
                        let done_c = done_c.clone();
                        let built = built;
                        let _ = (*webview_c).evaluate_script_with_callback(
                            "document.readyState",
                            move |state| {
                                if state.contains("complete")
                                    && !done_c.swap(true, std::sync::atomic::Ordering::SeqCst)
                                {
                                    println!(
                                        "readyState=complete: {:?} after build return",
                                        Instant::now() - built
                                    );
                                    // HOLD_MS > 0: keep the webview alive so a
                                    // parallel tasklist can size the resident cost.
                                    if let Ok(ms) = std::env::var("HOLD_MS") {
                                        std::thread::sleep(Duration::from_millis(
                                            ms.parse().unwrap_or(0),
                                        ));
                                    }
                                    std::process::exit(0);
                                }
                            },
                        );
                    }
                }
            }
            _ => {}
        }
    });
}
