//! Thin Win32 wrapper. The only place with `unsafe`.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::mem::size_of;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_NO_MORE_FILES, FILETIME, HANDLE,
    HINSTANCE, HWND, LPARAM, LRESULT, LUID, RECT, WPARAM,
};
use windows::Win32::Globalization::GetUserDefaultLocaleName;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, HBRUSH, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
    SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::System::Shutdown::{
    ExitWindowsEx, EWX_FORCEIFHUNG, EWX_POWEROFF, SHUTDOWN_REASON,
};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetTickCount};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, GetSystemTimes, OpenProcessToken,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::Input::XboxController::{XInputGetState, XINPUT_GAMEPAD, XINPUT_STATE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClassNameW, GetForegroundWindow,
    GetMessageW, GetWindowLongPtrW, GetWindowRect, MessageBoxW, PostQuitMessage, RegisterClassW,
    TranslateMessage, CW_USEDEFAULT, GWL_STYLE, HCURSOR, HICON, IDYES, MB_DEFBUTTON2,
    MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_YESNO, MSG, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_ENDSESSION, WM_QUERYENDSESSION, WNDCLASSW, WNDCLASS_STYLES, WS_CAPTION,
    WS_THICKFRAME,
};

use crate::config::GuardsConfig;
use crate::core::{Action, Block, Clock, Guard, IdleSample, IdleSource, Shutdowner};
use crate::logs;

/// COM is needed by the audio guard; call once on the thread that polls guards.
pub fn init_com() -> Result<()> {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() }.context("CoInitializeEx")
}

/// The user's Windows locale name such as `ru-RU`; empty if it cannot be read.
pub fn user_locale() -> String {
    let mut buf = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH
    let len = unsafe { GetUserDefaultLocaleName(&mut buf) };
    if len <= 1 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize - 1])
}

// ---------- session end ----------

/// Hidden top-level window that logs the end of a Windows session.
///
/// tao has no session-end event (tauri-apps/tao#1115) and answers
/// `WM_ENDSESSION` with `std::process::exit(0)`, which skips destructors, so
/// the buffered `tracing` writer never flushes. Windows delivers
/// `WM_QUERYENDSESSION` to every window before any window receives
/// `WM_ENDSESSION`, so the "requested" line is written during the query phase,
/// strictly before tao can exit the process. Writes are synchronous appends.
pub fn spawn_session_end_logger(log_dir: PathBuf) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("session-end".into())
        .spawn(move || session_end_pump(log_dir))
        .expect("spawn session-end thread")
}

thread_local! {
    static SESSION_END_LOG_DIR: RefCell<PathBuf> = const { RefCell::new(PathBuf::new()) };
}

unsafe extern "system" fn session_end_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_QUERYENDSESSION => {
            SESSION_END_LOG_DIR.with(|dir| {
                let _ = logs::append_session_end_line(&dir.borrow(), false, SystemTime::now());
            });
            LRESULT(1) // never block the shutdown
        }
        WM_ENDSESSION if wparam.0 == 0 => {
            // The session end was cancelled after all.
            SESSION_END_LOG_DIR.with(|dir| {
                let _ = logs::append_session_end_line(&dir.borrow(), true, SystemTime::now());
            });
            LRESULT(0)
        }
        WM_ENDSESSION => {
            PostQuitMessage(0); // already logged during the query phase
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn session_end_pump(log_dir: PathBuf) {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let hinstance: HINSTANCE = module.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(session_end_wndproc),
            hInstance: hinstance,
            lpszClassName: w!("LightsOut.SessionEnd"),
            style: WNDCLASS_STYLES(0),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hIcon: HICON::default(),
            hCursor: HCURSOR::default(),
            hbrBackground: HBRUSH::default(),
            lpszMenuName: PCWSTR::null(),
        };
        if RegisterClassW(&wc) == 0 {
            return;
        }
        SESSION_END_LOG_DIR.with(|dir| *dir.borrow_mut() = log_dir);
        // A hidden top-level window, not HWND_MESSAGE: message-only windows
        // do not receive the shutdown broadcasts.
        let Ok(_hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("LightsOut.SessionEnd"),
            w!("LightsOut session end watcher"),
            WINDOW_STYLE(0),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            Some(hinstance),
            None,
        ) else {
            return;
        };
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

// ---------- idle ----------

/// Keyboard and mouse, plus XInput gamepads, which Windows does not count as input.
#[derive(Default)]
pub struct WinIdle {
    packets: Cell<[u32; 4]>,
    pad_tick: Cell<Option<u32>>,
    pad_events: Cell<u32>,
}

/// Something is pressed or a stick is out of its dead zone (drift does not count).
fn gamepad_engaged(pad: &XINPUT_GAMEPAD) -> bool {
    let out = |x: i16, y: i16, zone: u16| x.unsigned_abs() > zone || y.unsigned_abs() > zone;
    pad.wButtons.0 != 0
        || pad.bLeftTrigger > 30
        || pad.bRightTrigger > 30
        || out(pad.sThumbLX, pad.sThumbLY, 7849)
        || out(pad.sThumbRX, pad.sThumbRY, 8689)
}

impl WinIdle {
    /// ponytail: sampled once per poll, so a tap between polls is missed; a
    /// dedicated faster poll thread would catch it if that ever matters.
    fn gamepad_used(&self) -> bool {
        let mut packets = self.packets.get();
        let mut used = false;
        for (index, last) in packets.iter_mut().enumerate() {
            let mut state = XINPUT_STATE::default();
            if unsafe { XInputGetState(index as u32, &mut state) } == 0 {
                // A new packet as well: a jammed button must not count forever.
                used |= state.dwPacketNumber != *last && gamepad_engaged(&state.Gamepad);
                *last = state.dwPacketNumber;
            }
        }
        self.packets.set(packets);
        used
    }
}

impl IdleSource for WinIdle {
    fn sample(&self) -> IdleSample {
        let mut info = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // Could not ask: assume the user is at the computer.
        if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
            return IdleSample {
                idle_for: Duration::ZERO,
                last_input_id: None,
            };
        }
        let tick = unsafe { GetTickCount() };
        if self.gamepad_used() {
            self.pad_tick.set(Some(tick));
            self.pad_events.set(self.pad_events.get().wrapping_add(1));
        }
        let mut idle = tick.wrapping_sub(info.dwTime);
        if let Some(pad) = self.pad_tick.get() {
            idle = idle.min(tick.wrapping_sub(pad));
        }
        IdleSample {
            idle_for: Duration::from_millis(u64::from(idle)),
            // Equality handles rollover without mixing uptime and Instant clocks.
            // Inputs at exactly the same modulo-2^32 millisecond alias conservatively.
            last_input_id: Some(
                info.dwTime
                    .wrapping_add(self.pad_events.get().wrapping_mul(0x9E37_79B9)),
            ),
        }
    }
}

// ---------- clock ----------

pub struct SystemClock(Instant);

impl SystemClock {
    pub fn new() -> Self {
        Self(Instant::now())
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
}

// ---------- shutdown ----------

pub struct WinShutdowner;

fn enable_shutdown_privilege() -> Result<()> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
        .context("OpenProcessToken")?;

        let mut luid = LUID::default();
        let res = LookupPrivilegeValueW(PCWSTR::null(), SE_SHUTDOWN_NAME, &mut luid)
            .context("LookupPrivilegeValueW")
            .and_then(|()| {
                let tp = TOKEN_PRIVILEGES {
                    PrivilegeCount: 1,
                    Privileges: [LUID_AND_ATTRIBUTES {
                        Luid: luid,
                        Attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None)
                    .context("AdjustTokenPrivileges")
            });
        let _ = CloseHandle(token);
        res
    }
}

impl Shutdowner for WinShutdowner {
    fn shutdown(&self, action: Action) -> Result<()> {
        if action == Action::Log {
            return Ok(());
        }
        enable_shutdown_privilege()?;
        match action {
            Action::Shutdown => {
                // A hung program must not block the shutdown; responsive ones are not forced.
                unsafe { ExitWindowsEx(EWX_POWEROFF | EWX_FORCEIFHUNG, SHUTDOWN_REASON(0)) }
                    .context("ExitWindowsEx")
            }
            // `Machine` never passes `Log` here; staying a no-op keeps this safe anyway.
            Action::Log => Ok(()),
            Action::Hibernate | Action::Sleep => {
                let hibernate = action == Action::Hibernate;
                if unsafe { SetSuspendState(hibernate, false, false) } {
                    Ok(())
                } else {
                    anyhow::bail!("SetSuspendState не сработал")
                }
            }
        }
    }
}

/// Shuts nothing down, only logs. For `--dry-run` and debugging.
pub struct DryRunShutdowner;

impl Shutdowner for DryRunShutdowner {
    fn shutdown(&self, action: Action) -> Result<()> {
        tracing::warn!(?action, "DRY-RUN: здесь был бы вызов выключения");
        Ok(())
    }
}

// ---------- single instance ----------

/// `Some(handle)`: we are first (keep the handle until exit); `None`: already running.
pub fn acquire_single_instance() -> Result<Option<HANDLE>> {
    unsafe {
        let handle = CreateMutexW(None, true, w!("Local\\LightsOut.SingleInstance"))
            .context("CreateMutexW")?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            return Ok(None);
        }
        Ok(Some(handle))
    }
}

// ---------- guards ----------

fn filetime_u64(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

/// CPU load in percent between two `(idle, kernel+user)` samples.
fn cpu_load(prev: (u64, u64), cur: (u64, u64)) -> Option<f32> {
    let dt = cur.1.checked_sub(prev.1)?;
    let di = cur.0.checked_sub(prev.0)?;
    (dt > 0).then(|| (1.0 - di as f32 / dt as f32).clamp(0.0, 1.0) * 100.0)
}

/// First running process whose exe name is in the wanted list (case-insensitive).
fn find_blocking_process(running: &[String], wanted: &[String]) -> Option<String> {
    let wanted: Vec<String> = wanted.iter().map(|p| p.to_lowercase()).collect();
    running
        .iter()
        .find(|p| wanted.contains(&p.to_lowercase()))
        .cloned()
}

/// The CPU guard judges the average over this long, not a momentary spike.
const CPU_WINDOW: Duration = Duration::from_secs(120);

/// Average CPU load in percent over the last `CPU_WINDOW` of calls.
#[derive(Default)]
struct CpuSampler {
    history: VecDeque<(Instant, (u64, u64))>, // (idle, kernel+user)
}

impl CpuSampler {
    fn sample(&mut self) -> Option<f32> {
        let (mut idle, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
        let idle = filetime_u64(idle);
        let total = filetime_u64(kernel) + filetime_u64(user); // kernel already includes idle
        self.push(Instant::now(), (idle, total))
    }

    fn push(&mut self, now: Instant, cur: (u64, u64)) -> Option<f32> {
        // Keep one sample at or beyond the window edge as the baseline.
        while self.history.len() > 1 && now.duration_since(self.history[1].0) >= CPU_WINDOW {
            self.history.pop_front();
        }
        let usage = self
            .history
            .front()
            .and_then(|&(_, base)| cpu_load(base, cur));
        self.history.push_back((now, cur));
        usage
    }
}

fn audio_is_playing() -> Result<bool> {
    let peak = || -> windows::core::Result<f32> {
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let meter: IAudioMeterInformation = device.Activate(CLSCTX_ALL, None)?;
            meter.GetPeakValue()
        }
    };
    Ok(peak()? > 0.001)
}

/// A real fullscreen window is borderless — no caption, no resize border —
/// and covers the whole monitor. A maximized window covers the whole monitor
/// too when the taskbar auto-hides, but it keeps those styles, so the styles
/// tell the two apart. Exposed for `tests/fullscreen_native.rs`, which drives
/// real Win32 windows.
pub fn fullscreen_by_style_and_rect(rect: &RECT, monitor: &RECT, style: isize) -> bool {
    if style & ((WS_CAPTION.0 | WS_THICKFRAME.0) as isize) != 0 {
        return false;
    }
    rect.left <= monitor.left
        && rect.top <= monitor.top
        && rect.right >= monitor.right
        && rect.bottom >= monitor.bottom
}

fn foreground_is_fullscreen() -> Result<bool> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return Ok(false);
        }
        // The desktop and shell "fullscreen" windows do not count.
        let mut class = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..n]);
        if matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd") {
            return Ok(false);
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        if style == 0 {
            return Err(windows::core::Error::from_thread().into());
        }
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect)?;
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut mi).as_bool() {
            return Err(windows::core::Error::from_thread().into());
        }
        Ok(fullscreen_by_style_and_rect(&rect, &mi.rcMonitor, style))
    }
}

fn running_processes() -> Result<Vec<String>> {
    let mut names = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut next = Process32FirstW(snap, &mut entry);
        while next.is_ok() {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            names.push(String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase());
            next = Process32NextW(snap, &mut entry);
        }
        let _ = CloseHandle(snap);
        if let Err(error) = next {
            if error.code() != windows::core::HRESULT::from_win32(ERROR_NO_MORE_FILES.0) {
                return Err(error.into());
            }
        }
    }
    Ok(names)
}

#[derive(Debug, Clone, PartialEq)]
pub enum GuardReading {
    Disabled,
    Clear,
    Busy(Block),
    Unavailable,
}

impl GuardReading {
    fn from_result(result: Result<Option<Block>>) -> Self {
        match result {
            Ok(Some(block)) => Self::Busy(block),
            Ok(None) => Self::Clear,
            Err(_) => Self::Unavailable,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GuardSnapshot {
    pub cpu_percent: Option<f32>,
    pub cpu: GuardReading,
    pub audio: GuardReading,
    pub fullscreen: GuardReading,
    pub processes: GuardReading,
}

impl GuardSnapshot {
    fn blocker(&self) -> Option<Block> {
        [&self.processes, &self.fullscreen, &self.audio, &self.cpu]
            .into_iter()
            .find_map(|reading| match reading {
                GuardReading::Busy(block) => Some(block.clone()),
                _ => None,
            })
    }
}

/// Trip above the threshold, release only this many points below it, so a
/// load hovering at the threshold does not toggle the guard every second.
const CPU_HYSTERESIS: f32 = 5.0;

pub struct WinGuards {
    cfg: GuardsConfig,
    cpu: CpuSampler,
    cpu_busy: bool,
    snapshot: Option<GuardSnapshot>,
}

impl WinGuards {
    pub fn new(cfg: GuardsConfig) -> Self {
        Self {
            cfg,
            cpu: CpuSampler::default(),
            cpu_busy: false,
            snapshot: None,
        }
    }

    pub fn update(&mut self, cfg: GuardsConfig) {
        self.cfg = cfg;
        self.snapshot = None;
    }

    pub fn snapshot(&self) -> Option<&GuardSnapshot> {
        self.snapshot.as_ref()
    }
}

impl Guard for WinGuards {
    fn blocker(&mut self) -> Option<Block> {
        // Always sample CPU so the delta spans the last tick, not the whole uptime.
        let cpu = self.cpu.sample();

        if self.cfg.cpu_above_percent <= 0.0 {
            self.cpu_busy = false;
        } else if let Some(load) = cpu {
            if load > self.cfg.cpu_above_percent {
                self.cpu_busy = true;
            } else if load <= self.cfg.cpu_above_percent - CPU_HYSTERESIS {
                self.cpu_busy = false;
            }
        }

        let snapshot = GuardSnapshot {
            cpu_percent: cpu,
            cpu: if self.cfg.cpu_above_percent <= 0.0 {
                GuardReading::Disabled
            } else {
                match cpu {
                    Some(load) if self.cpu_busy => {
                        GuardReading::Busy(Block::Cpu(load.round() as u8))
                    }
                    Some(_) => GuardReading::Clear,
                    None => GuardReading::Unavailable,
                }
            },
            processes: if self.cfg.processes.is_empty() {
                GuardReading::Disabled
            } else {
                GuardReading::from_result(running_processes().map(|names| {
                    find_blocking_process(&names, &self.cfg.processes).map(Block::Process)
                }))
            },
            fullscreen: if self.cfg.fullscreen {
                GuardReading::from_result(
                    foreground_is_fullscreen().map(|busy| busy.then_some(Block::Fullscreen)),
                )
            } else {
                GuardReading::Disabled
            },
            audio: if self.cfg.audio_playing {
                GuardReading::from_result(
                    audio_is_playing().map(|busy| busy.then_some(Block::Audio)),
                )
            } else {
                GuardReading::Disabled
            },
        };
        // Preserve the action policy and blocker priority; diagnostics also retain
        // lower-priority readings instead of hiding them behind the first blocker.
        let blocker = snapshot.blocker();
        self.snapshot = Some(snapshot);
        blocker
    }
}

// ---------- UI helpers ----------

/// Running program names for the Settings picker, sorted and unique.
pub fn process_names() -> Vec<String> {
    let mut names = running_processes().unwrap_or_else(|error| {
        tracing::warn!(%error, "process list unavailable");
        Vec::new()
    });
    names.retain(|n| n.ends_with(".exe"));
    names.sort();
    names.dedup();
    names
}

/// "Until morning" means the next 08:00 local time.
const MORNING: u32 = 8 * 3600;

fn until_morning(seconds_of_day: u32) -> Duration {
    let day = 24 * 3600;
    let left = (MORNING + day - seconds_of_day % day) % day;
    Duration::from_secs(u64::from(if left == 0 { day } else { left }))
}

pub fn time_until_morning() -> Duration {
    let now = unsafe { GetLocalTime() };
    until_morning(
        u32::from(now.wHour) * 3600 + u32::from(now.wMinute) * 60 + u32::from(now.wSecond),
    )
}

pub fn message_box(title: &str, text: &str) {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// Yes/No confirmation dialog for destructive menu actions.
/// Defaults to "No" (DEFBUTTON2) so a stray Enter can't trigger a shutdown.
pub fn confirm_dialog(title: &str, text: &str) -> bool {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND,
        ) == IDYES
    }
}

/// Writes to the parent console (cmd/PowerShell) if launched from one.
/// A GUI app has no stdout of its own, so open CONOUT$ by hand.
pub fn print_to_parent_console(line: &str) {
    use std::io::Write;
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
    if let Ok(mut out) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
        let _ = writeln!(out, "{line}");
    }
}

// ---------- autostart ----------

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "LightsOut";

pub fn set_autostart(enabled: bool) -> Result<()> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu
        .create_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)
        .context("открыть ключ Run")?;
    if enabled {
        let exe = std::env::current_exe()?;
        key.set_value(RUN_VALUE, &format!("\"{}\"", exe.display()))?;
    } else if let Err(e) = key.delete_value(RUN_VALUE) {
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(e.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    //! Nothing here ever shuts the machine down: `WinShutdowner` is never constructed.

    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{WS_MAXIMIZE, WS_POPUP, WS_VISIBLE};

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn cpu_load_is_busy_share_between_samples() {
        // 100 ticks passed, 25 of them idle -> 75% busy.
        assert_eq!(cpu_load((0, 0), (25, 100)), Some(75.0));
        assert_eq!(cpu_load((10, 50), (60, 150)), Some(50.0));
    }

    #[test]
    fn cpu_load_edge_cases() {
        assert_eq!(cpu_load((0, 0), (100, 100)), Some(0.0));
        assert_eq!(cpu_load((0, 0), (0, 100)), Some(100.0));
        // No time passed, or the counters went backwards: no verdict.
        assert_eq!(cpu_load((5, 5), (5, 5)), None);
        assert_eq!(cpu_load((50, 100), (10, 90)), None);
        // Idle growing faster than total (clock skew) is clamped, not negative.
        assert_eq!(cpu_load((0, 0), (200, 100)), Some(0.0));
    }

    #[test]
    fn cpu_sampler_averages_over_the_window() {
        let mut cpu = CpuSampler::default();
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        assert_eq!(cpu.push(at(0), (0, 0)), None);
        // 60 s idle, then 60 s fully busy: the average is half.
        assert_eq!(cpu.push(at(60), (100, 100)), Some(0.0));
        assert_eq!(cpu.push(at(120), (100, 200)), Some(50.0));
        // The idle minute has left the window.
        assert_eq!(cpu.push(at(180), (100, 300)), Some(100.0));
    }

    #[test]
    fn morning_is_the_next_eight_oclock() {
        assert_eq!(until_morning(23 * 3600), Duration::from_secs(9 * 3600));
        assert_eq!(until_morning(7 * 3600), Duration::from_secs(3600));
        assert_eq!(until_morning(8 * 3600), Duration::from_secs(24 * 3600));
    }

    #[test]
    fn gamepad_drift_is_not_input() {
        let mut pad = XINPUT_GAMEPAD::default();
        assert!(!gamepad_engaged(&pad));
        pad.sThumbLX = 4000;
        assert!(!gamepad_engaged(&pad));
        pad.sThumbLX = i16::MIN;
        assert!(gamepad_engaged(&pad));
    }

    #[test]
    fn process_match_is_case_insensitive() {
        let running = names(&["explorer.exe", "steam.exe", "code.exe"]);
        assert_eq!(
            find_blocking_process(&running, &names(&["Steam.EXE"])),
            Some("steam.exe".to_string())
        );
    }

    #[test]
    fn process_match_requires_exact_name() {
        let running = names(&["steam-helper.exe", "notsteam.exe"]);
        assert_eq!(
            find_blocking_process(&running, &names(&["steam.exe"])),
            None
        );
    }

    #[test]
    fn empty_process_list_matches_nothing() {
        let running = names(&["explorer.exe"]);
        assert_eq!(find_blocking_process(&running, &[]), None);
    }

    #[test]
    fn filetime_combines_high_and_low_words() {
        let ft = FILETIME {
            dwLowDateTime: 0x0000_0002,
            dwHighDateTime: 0x0000_0001,
        };
        assert_eq!(filetime_u64(ft), 0x0000_0001_0000_0002);
    }

    #[test]
    fn maximized_window_covering_monitor_is_not_fullscreen() {
        let monitor = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        // WS_VISIBLE | WS_CAPTION | WS_THICKFRAME | WS_MAXIMIZE: a maximized
        // window keeps caption and resize borders even over the whole screen.
        let style = (WS_VISIBLE.0 | WS_CAPTION.0 | WS_THICKFRAME.0 | WS_MAXIMIZE.0) as isize;
        assert!(!fullscreen_by_style_and_rect(&monitor, &monitor, style));
    }

    #[test]
    fn borderless_popup_covering_monitor_is_fullscreen() {
        let monitor = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let style = (WS_VISIBLE.0 | WS_POPUP.0) as isize;
        assert!(fullscreen_by_style_and_rect(&monitor, &monitor, style));
    }

    #[test]
    fn small_borderless_window_is_not_fullscreen() {
        let monitor = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let rect = RECT {
            left: 10,
            top: 10,
            right: 800,
            bottom: 600,
        };
        assert!(!fullscreen_by_style_and_rect(
            &rect,
            &monitor,
            WS_POPUP.0 as isize
        ));
    }

    #[test]
    fn guards_with_everything_off_never_block() {
        let mut guards = WinGuards::new(GuardsConfig {
            cpu_above_percent: 0.0,
            audio_playing: false,
            fullscreen: false,
            processes: Vec::new(),
        });
        assert_eq!(guards.blocker(), None);
        assert_eq!(guards.blocker(), None);
    }

    #[test]
    fn guard_update_swaps_config() {
        let off = GuardsConfig {
            cpu_above_percent: 0.0,
            audio_playing: false,
            fullscreen: false,
            processes: Vec::new(),
        };
        let mut guards = WinGuards::new(off.clone());
        // `System` is always running on Windows, so this must block...
        guards.update(GuardsConfig {
            processes: names(&["System"]),
            ..off.clone()
        });
        assert_eq!(guards.blocker(), Some(Block::Process("system".to_string())));
        // ...and clearing the list unblocks again.
        guards.update(off);
        assert_eq!(guards.blocker(), None);
    }

    #[test]
    fn diagnostic_readings_preserve_blocker_priority_and_fail_open_policy() {
        let mut snapshot = GuardSnapshot {
            cpu_percent: Some(80.0),
            cpu: GuardReading::Busy(Block::Cpu(80)),
            audio: GuardReading::Busy(Block::Audio),
            fullscreen: GuardReading::Busy(Block::Fullscreen),
            processes: GuardReading::Busy(Block::Process("blender.exe".into())),
        };
        assert_eq!(
            snapshot.blocker(),
            Some(Block::Process("blender.exe".into()))
        );
        snapshot.processes = GuardReading::Unavailable;
        assert_eq!(snapshot.blocker(), Some(Block::Fullscreen));
        snapshot.fullscreen = GuardReading::Disabled;
        assert_eq!(snapshot.blocker(), Some(Block::Audio));
        snapshot.audio = GuardReading::Clear;
        assert_eq!(snapshot.blocker(), Some(Block::Cpu(80)));
        snapshot.cpu = GuardReading::Unavailable;
        assert_eq!(snapshot.blocker(), None);
        assert_eq!(
            GuardReading::from_result(Err(anyhow::anyhow!("fake query failure"))),
            GuardReading::Unavailable
        );
    }

    #[test]
    fn guard_snapshot_is_cached_and_invalidated_on_config_update() {
        let off = GuardsConfig {
            cpu_above_percent: 0.0,
            audio_playing: false,
            fullscreen: false,
            processes: Vec::new(),
        };
        let mut guards = WinGuards::new(off.clone());
        assert!(guards.snapshot().is_none());
        assert_eq!(guards.blocker(), None);
        let snapshot = guards.snapshot().unwrap();
        assert_eq!(snapshot.cpu, GuardReading::Disabled);
        assert_eq!(snapshot.audio, GuardReading::Disabled);
        assert_eq!(snapshot.fullscreen, GuardReading::Disabled);
        assert_eq!(snapshot.processes, GuardReading::Disabled);
        guards.update(off);
        assert!(guards.snapshot().is_none());
    }

    #[test]
    fn dry_run_shutdowner_does_nothing_for_every_action() {
        for action in [
            Action::Shutdown,
            Action::Hibernate,
            Action::Sleep,
            Action::Log,
        ] {
            assert!(DryRunShutdowner.shutdown(action).is_ok());
        }
    }

    #[test]
    fn system_clock_is_monotonic() {
        let clock = SystemClock::new();
        let a = clock.now();
        let b = clock.now();
        assert!(b >= a);
    }

    #[test]
    fn idle_source_reads_without_panicking() {
        // The value depends on the machine; only check it is sane (< 1 year).
        assert!(WinIdle::default().sample().idle_for < Duration::from_secs(365 * 24 * 3600));
    }

    #[test]
    fn user_locale_is_a_locale_name_or_empty() {
        let l = user_locale();
        assert!(l.is_empty() || l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    }
}
