//! The Windows side. The main thread owns the tray icon and its menu and
//! keeps an eye on where the windows are. A second thread owns the
//! see-through, click-through, always-on-top window over the whole desktop
//! and draws the snow into it once per screen refresh.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::fmt::Write;
use std::os::windows::ffi::OsStrExt;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::{w, BOOL, PCWSTR, Result};
use windows::Win32::Foundation::{
    GetLastError, COLORREF, ERROR_ALREADY_EXISTS, FALSE, FILETIME, HWND, LPARAM, LRESULT, POINT,
    RECT, TRUE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmFlush, DwmGetCompositionTimingInfo, DwmGetWindowAttribute, DWMWA_CLOAKED,
    DWMWA_EXTENDED_FRAME_BOUNDS, DWM_TIMING_INFO,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD, REG_SZ,
    RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, GetProcessTimes};
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, EnumWindows, GetClassNameW, GetCursorPos, GetMessageW, GetSystemMetrics,
    GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextW, IsIconic, IsWindowVisible,
    KillTimer, LoadIconW, PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowPos, ShowWindow,
    TrackPopupMenu, GWL_EXSTYLE, GWL_STYLE, GW_OWNER, IDI_APPLICATION, LWA_ALPHA, MF_CHECKED,
    MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, PM_REMOVE, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE,
    SW_SHOWNOACTIVATE, SW_SHOWNORMAL, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_CAPTION,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::gpu::{Gpu, Show};
use crate::measure::{Measure, Step, TRIALS};
use crate::sim::{Picture, Snow, Sprites, WindowBox};

const WM_TRAY: u32 = WM_APP + 1;
const TIMER_ID: usize = 1;
const TRAY_ID: u32 = 1;
const CMD_QUIT: usize = 1;
const CMD_PAUSE: usize = 2;
const CMD_SHAKE: usize = 3;
const CMD_AUTOSTART: usize = 4;
const CMD_MEASURE: usize = 5;
const CMD_AMOUNT: usize = 10;
const CMD_WIND: usize = 20;
const CMD_RATE: usize = 30;

/// Menu text and flake density, 1 being the normal amount.
const AMOUNTS: [(PCWSTR, f32); 4] = [
    (w!("Light snow"), 0.4),
    (w!("Normal snow"), 1.0),
    (w!("Heavy snow"), 2.5),
    (w!("Blizzard"), 6.0),
];
/// Menu text and wind strength, 1 being a breeze.
const WINDS: [(PCWSTR, f32); 3] =
    [(w!("No wind"), 0.0), (w!("Breeze"), 1.0), (w!("Gale"), 8.0)];
/// Menu text and frames drawn each second; 0 draws one for every refresh of
/// the screen. Every frame costs the same, so this sets how much of the
/// processor and the graphics card the snow takes.
const RATES: [(PCWSTR, f32); 4] = [
    (w!("30 frames a second"), 30.0),
    (w!("60 frames a second"), 60.0),
    (w!("120 frames a second"), 120.0),
    (w!("As fast as the screen"), 0.0),
];
const DEFAULT_AMOUNT: usize = 1;
const DEFAULT_WIND: usize = 1;
const DEFAULT_RATE: usize = 1;

const SETTINGS_KEY: PCWSTR = w!("Software\\DesktopSnow");
const AMOUNT_VALUE: PCWSTR = w!("Amount");
const WIND_VALUE: PCWSTR = w!("Wind");
const RATE_VALUE: PCWSTR = w!("FrameRate");
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("DesktopSnow");
const RUNNING_NAME: PCWSTR = w!("Local\\DesktopSnowRunning");
/// Milliseconds between looks at where the windows are.
const SCAN_MS: u32 = 100;
const MAX_WINDOWS: usize = 256;
/// A window top this close to its monitor's top edge has no room for snow.
const MIN_GAP_ABOVE: i32 = 8;
/// No screen refreshes faster than this, so a frame that comes sooner means
/// the wait for the screen failed; sleeping keeps that from becoming a loop
/// that eats a processor core and the graphics card.
const SHORTEST_FRAME: Duration = Duration::from_micros(1500);
const PAUSED_NAP: Duration = Duration::from_millis(50);
const RETRY_GRAPHICS_AFTER: Duration = Duration::from_secs(1);
const COUNT_FRAMES_FOR: Duration = Duration::from_secs(1);
/// Window scans between two updates of the tray icon's tooltip.
const SCANS_PER_TOOLTIP: u32 = 20;

/// What the main thread tells the drawing thread.
struct Shared {
    /// Front-most first, in overlay pixels; `windows_new` after each scan.
    windows: Vec<WindowBox>,
    windows_new: bool,
    /// Indexes into `AMOUNTS`, `WINDS` and `RATES`.
    amount: usize,
    wind: usize,
    rate: usize,
    shake: bool,
    paused: bool,
    quit: bool,
    /// Index into `TRIALS` of the way of drawing the load test is trying.
    trial: Option<usize>,
    /// What the drawing thread reports back, about once a second.
    drawing: Drawing,
}

/// How the drawing went lately, for the tray icon's tooltip.
#[derive(Clone, Copy)]
struct Drawing {
    frames_a_second: f32,
    screen_refreshes_a_second: f32,
    width: i32,
    height: i32,
    flakes: usize,
    /// Changed areas in the latest frame.
    areas: usize,
    /// Only the areas around the flakes were handed to Windows, not the
    /// whole screen.
    in_parts: bool,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    windows: Vec::new(),
    windows_new: false,
    amount: DEFAULT_AMOUNT,
    wind: DEFAULT_WIND,
    rate: DEFAULT_RATE,
    shake: false,
    paused: false,
    quit: false,
    trial: None,
    drawing: Drawing {
        frames_a_second: 0.0,
        screen_refreshes_a_second: 0.0,
        width: 0,
        height: 0,
        flakes: 0,
        areas: 0,
        in_parts: false,
    },
});

fn shared() -> std::sync::MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

thread_local! {
    /// The main thread's list for the next window scan, reused.
    static SCANNED: Cell<Vec<WindowBox>> = const { Cell::new(Vec::new()) };
    /// Set on the drawing thread when the screens changed size or place.
    static SCREENS_CHANGED: Cell<bool> = const { Cell::new(false) };
    /// Main thread: window scans since the tooltip was last updated, and
    /// when that was and how much processor time the program had used.
    static SCANS: Cell<u32> = const { Cell::new(0) };
    static USED: Cell<Option<(Instant, u64)>> = const { Cell::new(None) };
    /// Main thread: the load test, while one runs.
    static MEASURE: RefCell<Option<Measure>> = const { RefCell::new(None) };
    /// Main thread: started with `--load-test`, which runs the load test
    /// once the snow is falling and then quits.
    static TEST_AND_QUIT: Cell<bool> = const { Cell::new(false) };
}

pub fn run() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if std::env::args().any(|argument| argument == "--windows") {
            report_windows();
            return Ok(());
        }
        // One snowfall per desktop: a second copy would only double the load.
        // The handle is kept until the process ends, which releases the name.
        let _running = CreateMutexW(None, false, RUNNING_NAME);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }

        // A small hidden window for the tray icon. The menu needs a window
        // that takes the keyboard for a moment, and that must not be the
        // one that covers the screen.
        let instance = GetModuleHandleW(None)?;
        let class_name = w!("SnowTray");
        let class = WNDCLASSW {
            lpfnWndProc: Some(tray_proc),
            hInstance: instance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&class);
        let tray = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name,
            w!("Snow"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )?;

        {
            let mut shared = shared();
            shared.amount = saved_choice(AMOUNT_VALUE, AMOUNTS.len(), DEFAULT_AMOUNT);
            shared.wind = saved_choice(WIND_VALUE, WINDS.len(), DEFAULT_WIND);
            shared.rate = saved_choice(RATE_VALUE, RATES.len(), DEFAULT_RATE);
        }
        // Follow the program if it was moved since autostart was switched on.
        if autostart_enabled() {
            set_autostart(true);
        }
        TEST_AND_QUIT.set(std::env::args().any(|argument| argument == "--load-test"));
        scan_windows();
        let tray_number = tray.0 as isize;
        let drawing = thread::spawn(move || {
            if let Err(error) = draw_snow() {
                report_error(&error);
                let tray = HWND(tray_number as *mut c_void);
                let _ = PostMessageW(Some(tray), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        });
        add_tray_icon(tray);
        SetTimer(Some(tray), TIMER_ID, SCAN_MS, None);

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
        }
        shared().quit = true;
        let _ = drawing.join();
    }
    Ok(())
}

/// Leaves the reason snow could not start in `snow-error.txt` next to the
/// program, which has no console to print to.
fn report_error(error: &windows::core::Error) {
    if let Ok(program) = std::env::current_exe() {
        let _ = std::fs::write(program.with_file_name("snow-error.txt"), format!("{error}\r\n"));
    }
}

/// Position and size of all screens together, and the display scale.
unsafe fn screens() -> (i32, i32, i32, i32, f32) {
    (
        GetSystemMetrics(SM_XVIRTUALSCREEN),
        GetSystemMetrics(SM_YVIRTUALSCREEN),
        GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
        GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        GetDpiForSystem() as f32 / 96.0,
    )
}

/// How many times a second the screen is refreshed, as the window manager
/// counts it, or 0 if it does not say.
unsafe fn refresh_rate() -> f32 {
    let mut timing =
        DWM_TIMING_INFO { cbSize: size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
    if DwmGetCompositionTimingInfo(HWND::default(), &mut timing).is_ok() {
        let rate = timing.rateRefresh;
        if rate.uiNumerator > 0 && rate.uiDenominator > 0 {
            return rate.uiNumerator as f32 / rate.uiDenominator as f32;
        }
    }
    0.0
}

/// The drawing thread: makes the overlay window and draws the snow into it
/// until the main thread says to quit. Returns an error only if the snow
/// could not be shown at all.
unsafe fn draw_snow() -> Result<()> {
    let instance = GetModuleHandleW(None)?;
    let class_name = w!("SnowOverlay");
    let class = WNDCLASSW {
        lpfnWndProc: Some(overlay_proc),
        hInstance: instance.into(),
        lpszClassName: class_name,
        ..Default::default()
    };
    RegisterClassW(&class);

    let (mut x, mut y, mut width, mut height, mut scale) = screens();
    let hwnd = CreateWindowExW(
        // No bitmap of its own: the picture comes from the graphics card.
        WS_EX_NOREDIRECTIONBITMAP
            | WS_EX_LAYERED
            | WS_EX_TRANSPARENT
            | WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE,
        class_name,
        w!("Snow"),
        WS_POPUP,
        x,
        y,
        width,
        height,
        None,
        None,
        Some(instance.into()),
        None,
    )?;
    // A layered window is not on screen until it has been given an opacity.
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);

    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |time| time.subsec_nanos() ^ time.as_secs() as u32);
    let (mut amount, mut wind) = {
        let shared = shared();
        (shared.amount, shared.wind)
    };
    let mut snow = Snow::with_density(width, height, scale, seed, AMOUNTS[amount].1);
    snow.set_wind(WINDS[wind].1);
    let mut picture = Picture::default();
    let mut gpu = Some(Gpu::new(hwnd, width, height, &Sprites::new(scale))?);
    let mut retry_graphics = Instant::now();
    let mut windows: Vec<WindowBox> = Vec::with_capacity(MAX_WINDOWS);
    let mut hidden = true;
    let mut last = Instant::now();
    let mut frames = 0u32;
    let mut counted_from = last;

    loop {
        let mut message = MSG::default();
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&message);
        }

        let (paused, shake, windows_new, rate, show, one_in) = {
            let mut shared = shared();
            if shared.quit {
                break;
            }
            if shared.amount != amount {
                amount = shared.amount;
                snow.set_density(AMOUNTS[amount].1);
            }
            if shared.wind != wind {
                wind = shared.wind;
                snow.set_wind(WINDS[wind].1);
            }
            let windows_new = std::mem::take(&mut shared.windows_new);
            if windows_new {
                std::mem::swap(&mut windows, &mut shared.windows);
            }
            let shake = std::mem::take(&mut shared.shake);
            match shared.trial.map(|trial| &TRIALS[trial]) {
                Some(trial) => {
                    (trial.hidden, shake, windows_new, trial.rate, trial.show, trial.one_in)
                }
                None => (shared.paused, shake, windows_new, RATES[shared.rate].1, Show::Parts, 1),
            }
        };
        picture.one_in = one_in;

        if SCREENS_CHANGED.take() && screens() != (x, y, width, height, scale) {
            (x, y, width, height, scale) = screens();
            let _ = SetWindowPos(hwnd, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
            snow = Snow::with_density(width, height, scale, seed, AMOUNTS[amount].1);
            snow.set_wind(WINDS[wind].1);
            picture = Picture::default();
            // The window list is in the old screens' pixels; wait for the
            // next scan.
            windows.clear();
            gpu = None;
            retry_graphics = Instant::now();
        } else if windows_new {
            snow.set_windows(&windows);
        }
        if shake {
            snow.shake();
        }

        if paused != hidden {
            hidden = paused;
            let _ = ShowWindow(hwnd, if hidden { SW_HIDE } else { SW_SHOWNOACTIVATE });
        }
        if paused {
            thread::sleep(PAUSED_NAP);
            last = Instant::now();
            continue;
        }

        let started = Instant::now();
        let dt = started.duration_since(last).as_secs_f32();
        last = started;
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor).is_ok() {
            snow.set_cursor((cursor.x - x) as f32, (cursor.y - y) as f32);
        }
        snow.step(dt);

        if gpu.is_none() && started >= retry_graphics {
            gpu = Gpu::new(hwnd, width, height, &Sprites::new(scale)).ok();
            snow.repaint_strips();
            retry_graphics = started + RETRY_GRAPHICS_AFTER;
        }
        let drawn = match gpu.as_mut() {
            Some(gpu) => gpu.draw(&mut snow, &mut picture, show).is_ok(),
            None => true,
        };
        if !drawn {
            // The graphics card went away (driver update, sleep).
            gpu = None;
            retry_graphics = started + RETRY_GRAPHICS_AFTER;
        }

        if gpu.is_none() {
            thread::sleep(PAUSED_NAP);
            continue;
        }
        frames += 1;
        let counted = started.duration_since(counted_from);
        if counted >= COUNT_FRAMES_FOR {
            shared().drawing = Drawing {
                frames_a_second: frames as f32 / counted.as_secs_f32(),
                screen_refreshes_a_second: refresh_rate(),
                width,
                height,
                flakes: picture.dots.len(),
                areas: picture.changed.len(),
                in_parts: gpu.as_ref().is_some_and(|gpu| gpu.in_parts),
            };
            frames = 0;
            counted_from = started;
        }

        // Wait for the screen: one frame for each refresh, or for every
        // few of them when fewer frames are asked for. The clock decides
        // how many, not what Windows says the refresh rate is.
        let frame = if rate > 0.0 { Duration::from_secs_f32(1.0 / rate) } else { Duration::ZERO };
        let mut since = started;
        loop {
            if DwmFlush().is_err() {
                thread::sleep(PAUSED_NAP);
            }
            let mut refresh = since.elapsed();
            if refresh < SHORTEST_FRAME {
                thread::sleep(SHORTEST_FRAME - refresh);
                refresh = SHORTEST_FRAME;
            }
            since = Instant::now();
            // Stop at the refresh nearest to the frame's time.
            if since.duration_since(started) + refresh / 2 >= frame {
                break;
            }
        }
    }
    drop(gpu);
    let _ = DestroyWindow(hwnd);
    Ok(())
}

unsafe extern "system" fn overlay_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_DISPLAYCHANGE {
        SCREENS_CHANGED.set(true);
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

/// Looks where the windows are and hands the list to the drawing thread.
unsafe fn scan_windows() {
    let mut windows = SCANNED.take();
    windows.clear();
    windows.reserve(MAX_WINDOWS);
    let (x, y, ..) = screens();
    let mut scan = Scan { origin: POINT { x, y }, windows: &mut windows, report: None };
    // Fails only when the scan stops early at MAX_WINDOWS.
    let _ = EnumWindows(Some(scan_window), LPARAM(&raw mut scan as isize));
    {
        let mut shared = shared();
        std::mem::swap(&mut shared.windows, &mut windows);
        shared.windows_new = true;
    }
    SCANNED.set(windows);
}

struct Scan<'a> {
    /// Screen position of the overlay's top-left pixel.
    origin: POINT,
    windows: &'a mut Vec<WindowBox>,
    /// Filled with one line per visible window when asked for with `--windows`.
    report: Option<&'a mut String>,
}

/// Records one top-level window; `EnumWindows` calls it front-most first.
unsafe extern "system" fn scan_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let scan = &mut *(lparam.0 as *mut Scan);
    if scan.windows.len() >= MAX_WINDOWS {
        return FALSE;
    }
    if !IsWindowVisible(hwnd).as_bool() {
        return TRUE;
    }
    let mut rect = RECT::default();
    let note = match inspect(hwnd, &mut rect) {
        Ok(ledge) => {
            scan.windows.push(WindowBox {
                id: hwnd.0 as usize,
                left: rect.left - scan.origin.x,
                top: rect.top - scan.origin.y,
                right: rect.right - scan.origin.x,
                bottom: rect.bottom - scan.origin.y,
                ledge,
            });
            if ledge { "holds snow" } else { "hides snow" }
        }
        Err(reason) => reason,
    };
    if let Some(report) = scan.report.as_mut() {
        let mut class = [0u16; 64];
        let class_length = GetClassNameW(hwnd, &mut class).max(0) as usize;
        let mut title = [0u16; 96];
        let title_length = GetWindowTextW(hwnd, &mut title).max(0) as usize;
        let _ = writeln!(
            report,
            "{note:<14} {},{} to {},{}  [{}] {}",
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            String::from_utf16_lossy(&class[..class_length]),
            String::from_utf16_lossy(&title[..title_length]),
        );
    }
    TRUE
}

/// Finds a visible window's frame. Ok(true) if snow can lie on it, Ok(false)
/// if it only hides snow behind it, Err with the reason if it is not really
/// on screen.
unsafe fn inspect(hwnd: HWND, rect: &mut RECT) -> std::result::Result<bool, &'static str> {
    if IsIconic(hwnd).as_bool() {
        return Err("minimized");
    }
    // Click-through windows are overlays like this one, not things on screen.
    let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if ex_style & WS_EX_TRANSPARENT.0 != 0 {
        return Err("click-through");
    }
    // Cloaked: on another virtual desktop, or a suspended store app.
    let mut cloaked = 0u32;
    let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
    if cloaked != 0 {
        return Err("cloaked");
    }
    // The frame as drawn, without the invisible resize border.
    let size = size_of::<RECT>() as u32;
    if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut *rect).cast(), size)
        .is_err()
        && GetWindowRect(hwnd, rect).is_err()
    {
        return Err("no frame");
    }
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return Err("empty");
    }
    Ok(holds_snow(hwnd, ex_style, rect))
}

/// `snow.exe --windows`: writes what the window scan sees to
/// `snow-windows.txt` next to the program, for finding out why snow does or
/// does not settle somewhere.
unsafe fn report_windows() {
    let mut windows = Vec::with_capacity(MAX_WINDOWS);
    let mut report = String::from("Windows as snow sees them, front-most first:\r\n");
    let mut scan = Scan {
        origin: POINT::default(),
        windows: &mut windows,
        report: Some(&mut report),
    };
    let _ = EnumWindows(Some(scan_window), LPARAM(&raw mut scan as isize));
    if let Ok(program) = std::env::current_exe() {
        let _ = std::fs::write(program.with_file_name("snow-windows.txt"), report);
    }
}

/// Whether snow should lie on this window: the taskbar and real app windows
/// and dialogs, but not menus, tooltips and other helper windows, and nothing
/// maximized or fullscreen.
unsafe fn holds_snow(hwnd: HWND, ex_style: u32, rect: &RECT) -> bool {
    let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !GetMonitorInfoW(monitor, &mut info).as_bool()
        || rect.top < info.rcMonitor.top + MIN_GAP_ABOVE
    {
        return false;
    }

    let mut class = [0u16; 40];
    let length = GetClassNameW(hwnd, &mut class).max(0) as usize;
    let class = &class[..length];
    let is = |name: &str| class.iter().copied().eq(name.encode_utf16());
    if is("Shell_TrayWnd") || is("Shell_SecondaryTrayWnd") {
        return true;
    }

    if ex_style & WS_EX_TOOLWINDOW.0 != 0 {
        return false;
    }
    let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid());
    let captioned = GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0;
    !owned || captioned
}

fn tray_icon(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        ..Default::default()
    }
}

unsafe fn add_tray_icon(hwnd: HWND) {
    let mut data = tray_icon(hwnd);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
    set_tip(&mut data, "Snow");
    let _ = Shell_NotifyIconW(NIM_ADD, &data);
}

/// Puts `text` in the tooltip, cut to what fits with its closing zero.
fn set_tip(data: &mut NOTIFYICONDATAW, text: &str) {
    data.szTip.fill(0);
    let room = data.szTip.len() - 1;
    for (slot, unit) in data.szTip[..room].iter_mut().zip(text.encode_utf16()) {
        *slot = unit;
    }
}

/// Share of the whole processor, all cores together, that this program
/// used since the last call, in percent. None on the first call.
unsafe fn processor_share() -> Option<f32> {
    let used = processor_time()?;
    let now = Instant::now();
    let (before, used_before) = USED.replace(Some((now, used)))?;
    let passed = now.duration_since(before).as_secs_f32() * 1e7 * cores();
    (passed > 0.0).then(|| (used - used_before) as f32 / passed * 100.0)
}

/// Processor time this program has used so far, on all cores together, in
/// units of 100 nanoseconds.
unsafe fn processor_time() -> Option<u64> {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    GetProcessTimes(GetCurrentProcess(), created, exited, kernel, user).ok()?;
    let ticks = |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    Some(ticks(times[2]) + ticks(times[3]))
}

fn cores() -> f32 {
    thread::available_parallelism().map_or(1, |cores| cores.get()) as f32
}

unsafe fn set_tooltip(hwnd: HWND, text: &str) {
    let mut data = tray_icon(hwnd);
    data.uFlags = NIF_TIP;
    set_tip(&mut data, text);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
}

/// Starts the load test: each way of drawing in `TRIALS` for a few seconds.
unsafe fn begin_measure(hwnd: HWND) {
    let (drawing, amount, rate) = {
        let shared = shared();
        (shared.drawing, AMOUNTS[shared.amount].1, RATES[shared.rate].1)
    };
    let about = format!(
        "Screen {} x {} at {:.0} Hz, {} flakes (amount {amount}), usual frame rate {rate} \
         (0 is the screen's), {} processor cores",
        drawing.width,
        drawing.height,
        drawing.screen_refreshes_a_second,
        drawing.flakes,
        cores()
    );
    MEASURE.set(Some(Measure::begin(&about)));
    shared().trial = Some(0);
    set_tooltip(hwnd, &format!("Snow: testing the load, step 1 of {}", TRIALS.len()));
}

fn end_measure() {
    MEASURE.set(None);
    shared().trial = None;
}

/// Moves a running load test along; called with every window scan.
unsafe fn tick_measure(hwnd: HWND) {
    let drawing = shared().drawing;
    let (frames, areas) = (drawing.frames_a_second, drawing.areas);
    let step = MEASURE.with_borrow_mut(|measure| match measure {
        Some(measure) => measure.tick(processor_time().unwrap_or(0), cores(), frames, areas),
        None => Step::Wait,
    });
    match step {
        Step::Wait => {}
        Step::Try(trial) => {
            shared().trial = Some(trial);
            let text = format!("Snow: testing the load, step {} of {}", trial + 1, TRIALS.len());
            set_tooltip(hwnd, &text);
        }
        Step::Done(report) => {
            end_measure();
            set_tooltip(hwnd, "Snow");
            // Next to the program if that folder can be written, else with
            // the temporary files.
            let beside = std::env::current_exe().ok().map(|exe| exe.with_file_name("snow-load.txt"));
            let places = beside.into_iter().chain([std::env::temp_dir().join("snow-load.txt")]);
            for place in places {
                if std::fs::write(&place, &report).is_ok() {
                    if !TEST_AND_QUIT.get() {
                        let path: Vec<u16> = place.as_os_str().encode_wide().chain([0]).collect();
                        let path = PCWSTR(path.as_ptr());
                        ShellExecuteW(None, w!("open"), path, None, None, SW_SHOWNORMAL);
                    }
                    break;
                }
            }
            if TEST_AND_QUIT.get() {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

/// Shows in the tray icon's tooltip what the snow costs: how many frames a
/// second it draws and how much of the processor it takes.
unsafe fn update_tooltip(hwnd: HWND) {
    if MEASURE.with_borrow(|measure| measure.is_some()) {
        return;
    }
    let drawing = shared().drawing;
    let Some(share) = processor_share() else { return };
    let mut text = format!("Snow: {:.0} frames a second", drawing.frames_a_second);
    if drawing.screen_refreshes_a_second > 0.0 {
        let _ = write!(text, " on a {:.0} Hz screen", drawing.screen_refreshes_a_second);
    }
    let _ = write!(text, ", {share:.1}% of the processor, {} flakes", drawing.flakes);
    text.push_str(if drawing.in_parts { ", drawn in parts" } else { ", drawn whole" });
    set_tooltip(hwnd, &text);
}

/// A menu choice saved in the registry, or `fallback` if none or not valid.
unsafe fn saved_choice(value: PCWSTR, choices: usize, fallback: usize) -> usize {
    let mut number = 0u32;
    let mut size = size_of::<u32>() as u32;
    let found = RegGetValueW(
        HKEY_CURRENT_USER,
        SETTINGS_KEY,
        value,
        RRF_RT_REG_DWORD,
        None,
        Some((&raw mut number).cast()),
        Some(&mut size),
    );
    if found.is_ok() && (number as usize) < choices {
        number as usize
    } else {
        fallback
    }
}

unsafe fn save_choice(value: PCWSTR, choice: usize) {
    let number = choice as u32;
    let _ = RegSetKeyValueW(
        HKEY_CURRENT_USER,
        SETTINGS_KEY,
        value,
        REG_DWORD.0,
        Some((&raw const number).cast()),
        size_of::<u32>() as u32,
    );
}

unsafe fn autostart_enabled() -> bool {
    RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, None, None, None).is_ok()
}

/// Adds this program to, or removes it from, the programs Windows starts
/// when the user signs in.
unsafe fn set_autostart(enabled: bool) {
    if !enabled {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE);
        return;
    }
    let Ok(program) = std::env::current_exe() else { return };
    // Quoted, so a path with spaces stays one argument, and NUL-terminated.
    let command: Vec<u16> = std::iter::once(u16::from(b'"'))
        .chain(program.as_os_str().encode_wide())
        .chain([u16::from(b'"'), 0])
        .collect();
    let _ = RegSetKeyValueW(
        HKEY_CURRENT_USER,
        RUN_KEY,
        RUN_VALUE,
        REG_SZ.0,
        Some(command.as_ptr().cast()),
        (command.len() * size_of::<u16>()) as u32,
    );
}

/// Hides the snow and stops looking at the windows, or brings both back.
unsafe fn set_paused(hwnd: HWND, paused: bool) {
    shared().paused = paused;
    if paused {
        let _ = KillTimer(Some(hwnd), TIMER_ID);
        end_measure();
        set_tooltip(hwnd, "Snow: paused");
        USED.set(None);
    } else {
        scan_windows();
        SetTimer(Some(hwnd), TIMER_ID, SCAN_MS, None);
    }
}

/// Must not hold the lock on the shared state while the menu is open: the
/// drawing thread takes it every frame.
unsafe fn show_tray_menu(hwnd: HWND) {
    let (amount, wind, rate, paused) = {
        let shared = shared();
        (shared.amount, shared.wind, shared.rate, shared.paused)
    };
    let autostart = autostart_enabled();
    let checked = |on: bool| if on { MF_STRING | MF_CHECKED } else { MF_STRING };

    let Ok(menu) = CreatePopupMenu() else { return };
    for (index, (label, _)) in AMOUNTS.iter().enumerate() {
        let _ = AppendMenuW(menu, checked(index == amount), CMD_AMOUNT + index, *label);
    }
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    for (index, (label, _)) in WINDS.iter().enumerate() {
        let _ = AppendMenuW(menu, checked(index == wind), CMD_WIND + index, *label);
    }
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    for (index, (label, _)) in RATES.iter().enumerate() {
        let _ = AppendMenuW(menu, checked(index == rate), CMD_RATE + index, *label);
    }
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let pause_label = if paused { w!("Resume") } else { w!("Pause") };
    let _ = AppendMenuW(menu, MF_STRING, CMD_PAUSE, pause_label);
    let _ = AppendMenuW(menu, MF_STRING, CMD_SHAKE, w!("Shake snow off"));
    let _ = AppendMenuW(menu, checked(autostart), CMD_AUTOSTART, w!("Start with Windows"));
    let measuring = MEASURE.with_borrow(|measure| measure.as_ref().map(Measure::trial));
    let (measure_flags, measure_label) = match measuring {
        Some(_) => (MF_STRING | MF_GRAYED, w!("Testing the load...")),
        None if paused => (MF_STRING | MF_GRAYED, w!("Test the load (takes a minute)")),
        None => (MF_STRING, w!("Test the load (takes a minute)")),
    };
    let _ = AppendMenuW(menu, measure_flags, CMD_MEASURE, measure_label);
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, w!("Quit snow"));

    let mut cursor = POINT::default();
    let _ = GetCursorPos(&mut cursor);
    // Without this the menu does not close when the user clicks elsewhere.
    let _ = SetForegroundWindow(hwnd);
    let command = TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
        cursor.x,
        cursor.y,
        None,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);

    let command = command.0 as usize;
    match command {
        CMD_QUIT => {
            let _ = DestroyWindow(hwnd);
        }
        CMD_PAUSE => set_paused(hwnd, !paused),
        CMD_AUTOSTART => set_autostart(!autostart),
        CMD_MEASURE => begin_measure(hwnd),
        CMD_SHAKE => shared().shake = true,
        _ if (CMD_AMOUNT..CMD_AMOUNT + AMOUNTS.len()).contains(&command) => {
            let choice = command - CMD_AMOUNT;
            save_choice(AMOUNT_VALUE, choice);
            shared().amount = choice;
        }
        _ if (CMD_WIND..CMD_WIND + WINDS.len()).contains(&command) => {
            let choice = command - CMD_WIND;
            save_choice(WIND_VALUE, choice);
            shared().wind = choice;
        }
        _ if (CMD_RATE..CMD_RATE + RATES.len()).contains(&command) => {
            let choice = command - CMD_RATE;
            save_choice(RATE_VALUE, choice);
            shared().rate = choice;
        }
        _ => {}
    }
}

unsafe extern "system" fn tray_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_TIMER => {
            scan_windows();
            tick_measure(hwnd);
            let scans = SCANS.get() + 1;
            SCANS.set(scans % SCANS_PER_TOOLTIP);
            if scans == SCANS_PER_TOOLTIP {
                update_tooltip(hwnd);
                let untested = MEASURE.with_borrow(|measure| measure.is_none());
                if TEST_AND_QUIT.get() && untested {
                    begin_measure(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_TRAY => {
            let event = lparam.0 as u32;
            if event == WM_RBUTTONUP || event == WM_LBUTTONUP {
                show_tray_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = Shell_NotifyIconW(NIM_DELETE, &tray_icon(hwnd));
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}
