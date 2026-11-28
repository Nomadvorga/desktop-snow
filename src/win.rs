//! The Windows side: one see-through, click-through, always-on-top window over
//! the whole desktop, plus a tray icon to quit.

use std::cell::RefCell;
use std::ffi::c_void;
use std::fmt::Write;
use std::os::windows::ffi::OsStrExt;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use windows::core::{w, BOOL, PCWSTR, Result};
use windows::Win32::Foundation::{
    GetLastError, COLORREF, ERROR_ALREADY_EXISTS, FALSE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE,
    TRUE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, GetMonitorInfoW, MonitorFromWindow, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HDC, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD, REG_SZ,
    RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, EnumWindows, GetClassNameW, GetCursorPos, GetMessageW, GetSystemMetrics,
    GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextW, IsIconic, IsWindowVisible,
    KillTimer, LoadIconW, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetTimer,
    ShowWindow, TrackPopupMenu, UpdateLayeredWindow, GWL_EXSTYLE, GWL_STYLE, GW_OWNER,
    IDI_APPLICATION, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_HIDE, SW_SHOWNOACTIVATE,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, ULW_ALPHA, WM_APP,
    WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::sim::{Snow, WindowBox};

const WM_TRAY: u32 = WM_APP + 1;
const TIMER_ID: usize = 1;
const TRAY_ID: u32 = 1;
const CMD_QUIT: usize = 1;
const CMD_PAUSE: usize = 2;
const CMD_SHAKE: usize = 3;
const CMD_AUTOSTART: usize = 4;
const CMD_AMOUNT: usize = 10;
const CMD_WIND: usize = 20;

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
const DEFAULT_AMOUNT: usize = 1;
const DEFAULT_WIND: usize = 1;

const SETTINGS_KEY: PCWSTR = w!("Software\\DesktopSnow");
const AMOUNT_VALUE: PCWSTR = w!("Amount");
const WIND_VALUE: PCWSTR = w!("Wind");
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("DesktopSnow");
const RUNNING_NAME: PCWSTR = w!("Local\\DesktopSnowRunning");
/// Windows rounds timers up to its 15.6 ms clock, so 30 gives about 32 frames a second.
const FRAME_MS: u32 = 30;
/// Frames between looks at where the windows are (about ten looks a second).
const SCAN_EVERY: u32 = 3;
const MAX_WINDOWS: usize = 256;
/// A window top this close to its monitor's top edge has no room for snow.
const MIN_GAP_ABOVE: i32 = 8;

struct App {
    hwnd: HWND,
    dc: HDC,
    pixels: *mut u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    snow: Snow,
    last: Instant,
    frame: u32,
    windows: Vec<WindowBox>,
    /// Indexes into `AMOUNTS` and `WINDS`.
    amount: usize,
    wind: usize,
    paused: bool,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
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

        let instance = GetModuleHandleW(None)?;
        let class_name = w!("SnowOverlay");
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&class);

        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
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

        let dc = CreateCompatibleDC(None);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative height: top row first.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        SelectObject(dc, bitmap.into());

        let scale = GetDpiForSystem() as f32 / 96.0;
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |time| time.subsec_nanos() ^ time.as_secs() as u32);
        let amount = saved_choice(AMOUNT_VALUE, AMOUNTS.len(), DEFAULT_AMOUNT);
        let wind = saved_choice(WIND_VALUE, WINDS.len(), DEFAULT_WIND);
        let mut snow = Snow::with_density(width, height, scale, seed, AMOUNTS[amount].1);
        snow.set_wind(WINDS[wind].1);
        // Follow the program if it was moved since autostart was switched on.
        if autostart_enabled() {
            set_autostart(true);
        }
        APP.set(Some(App {
            hwnd,
            dc,
            pixels: bits.cast(),
            x,
            y,
            width,
            height,
            snow,
            last: Instant::now(),
            frame: 0,
            windows: Vec::with_capacity(MAX_WINDOWS),
            amount,
            wind,
            paused: false,
        }));

        // A layered window stays invisible until its first update.
        tick();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        add_tray_icon(hwnd);
        SetTimer(Some(hwnd), TIMER_ID, FRAME_MS, None);

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

fn tick() {
    APP.with_borrow_mut(|app| {
        let Some(app) = app.as_mut() else { return };
        let now = Instant::now();
        let dt = now.duration_since(app.last).as_secs_f32();
        app.last = now;

        if app.frame % SCAN_EVERY == 0 {
            app.windows.clear();
            let mut scan = Scan {
                own: app.hwnd,
                origin: POINT { x: app.x, y: app.y },
                windows: &mut app.windows,
                report: None,
            };
            unsafe {
                // Fails only when the scan stops early at MAX_WINDOWS.
                let _ = EnumWindows(Some(scan_window), LPARAM(&raw mut scan as isize));
            }
            app.snow.set_windows(&app.windows);
        }
        app.frame = app.frame.wrapping_add(1);

        let mut cursor = POINT::default();
        if unsafe { GetCursorPos(&mut cursor) }.is_ok() {
            app.snow.set_cursor((cursor.x - app.x) as f32, (cursor.y - app.y) as f32);
        }

        let length = app.width as usize * app.height as usize;
        // SAFETY: the DIB section holds width * height 32-bit pixels and lives
        // as long as the process.
        let pixels = unsafe { std::slice::from_raw_parts_mut(app.pixels, length) };
        app.snow.frame(pixels, dt);

        let position = POINT { x: app.x, y: app.y };
        let size = SIZE { cx: app.width, cy: app.height };
        let source = POINT::default();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(
                app.hwnd,
                None,
                Some(&position),
                Some(&size),
                Some(app.dc),
                Some(&source),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    });
}

struct Scan<'a> {
    own: HWND,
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
    if hwnd == scan.own || !IsWindowVisible(hwnd).as_bool() {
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
        own: HWND::default(),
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
    for (slot, unit) in data.szTip.iter_mut().zip("Snow".encode_utf16()) {
        *slot = unit;
    }
    let _ = Shell_NotifyIconW(NIM_ADD, &data);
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

/// Hides the snow and stops the clock, or brings both back.
unsafe fn set_paused(hwnd: HWND, paused: bool) {
    APP.with_borrow_mut(|app| {
        if let Some(app) = app.as_mut() {
            app.paused = paused;
            app.last = Instant::now();
        }
    });
    if paused {
        let _ = KillTimer(Some(hwnd), TIMER_ID);
        let _ = ShowWindow(hwnd, SW_HIDE);
    } else {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), TIMER_ID, FRAME_MS, None);
    }
}

/// Must not run while `APP` is borrowed: the menu pumps messages, so timer
/// ticks arrive while it is open.
unsafe fn show_tray_menu(hwnd: HWND) {
    let Some((amount, wind, paused)) =
        APP.with_borrow(|app| app.as_ref().map(|app| (app.amount, app.wind, app.paused)))
    else {
        return;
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
    let pause_label = if paused { w!("Resume") } else { w!("Pause") };
    let _ = AppendMenuW(menu, MF_STRING, CMD_PAUSE, pause_label);
    let _ = AppendMenuW(menu, MF_STRING, CMD_SHAKE, w!("Shake snow off"));
    let _ = AppendMenuW(menu, checked(autostart), CMD_AUTOSTART, w!("Start with Windows"));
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
        CMD_SHAKE => APP.with_borrow_mut(|app| {
            if let Some(app) = app.as_mut() {
                app.snow.shake();
            }
        }),
        _ if (CMD_AMOUNT..CMD_AMOUNT + AMOUNTS.len()).contains(&command) => {
            let choice = command - CMD_AMOUNT;
            save_choice(AMOUNT_VALUE, choice);
            APP.with_borrow_mut(|app| {
                if let Some(app) = app.as_mut() {
                    app.amount = choice;
                    app.snow.set_density(AMOUNTS[choice].1);
                }
            });
        }
        _ if (CMD_WIND..CMD_WIND + WINDS.len()).contains(&command) => {
            let choice = command - CMD_WIND;
            save_choice(WIND_VALUE, choice);
            APP.with_borrow_mut(|app| {
                if let Some(app) = app.as_mut() {
                    app.wind = choice;
                    app.snow.set_wind(WINDS[choice].1);
                }
            });
        }
        _ => {}
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_TIMER => {
            tick();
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
