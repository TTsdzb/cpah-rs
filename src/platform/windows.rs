use std::collections::HashMap;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use image::RgbImage;
use windows_sys::Win32::Foundation::{GetLastError, HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, ClientToScreen, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, GetMonitorInfoW,
    HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ReleaseDC,
    SRCCOPY, SelectObject,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    FORMAT_MESSAGE_FROM_SYSTEM, FORMAT_MESSAGE_IGNORE_INSERTS, FormatMessageW,
};
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAPVK_VK_TO_VSC, MOD_ALT,
    MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, MapVirtualKeyW, RegisterHotKey, SendInput,
    UnregisterHotKey, VIRTUAL_KEY, VK_0, VK_A, VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_F1, VK_HOME, VK_INSERT, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB,
    VK_UP, VkKeyScanW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, FindWindowW, GetClientRect, GetForegroundWindow, GetMessageW, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    SW_RESTORE, SetCursorPos, SetForegroundWindow, ShowWindow, WM_APP, WM_HOTKEY, WM_QUIT,
};

use super::{HotkeyAction, ParsedHotkey, parse_hotkey_spec, sleep_interruptible};
use crate::config::Config;
use crate::error::CpahError;

const WM_RELOAD: u32 = WM_APP + 1;
const MIN_KEYPRESS_DELAY_MS: u64 = 40;
const INITIAL_GRID_RESET_DELAY_MS: u64 = 50;
const CURSOR_PARK_INSET_PX: i32 = 32;

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_win32_error() -> String {
    let code = unsafe { GetLastError() };
    if code == 0 {
        return "Win32 error 0".to_string();
    }
    let mut buf = [0u16; 512];
    let len = unsafe {
        FormatMessageW(
            FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            null(),
            code,
            0,
            buf.as_mut_ptr(),
            buf.len() as u32,
            null(),
        )
    };
    if len == 0 {
        format!("Win32 error {code}")
    } else {
        let msg = String::from_utf16_lossy(&buf[..len as usize]);
        format!("{} (Win32 error {code})", msg.trim())
    }
}

struct ThreadInputGuard {
    current_tid: u32,
    target_tid: u32,
}

impl Drop for ThreadInputGuard {
    fn drop(&mut self) {
        unsafe {
            AttachThreadInput(self.current_tid, self.target_tid, 0);
        }
    }
}

fn focus_game_window_hwnd(config: &Config) -> Result<HWND, CpahError> {
    if config.window_title.trim().is_empty() {
        return Err(CpahError::GameNotFound(config.window_title.clone()));
    }

    let title_w = to_wide_null(&config.window_title);
    let hwnd = unsafe { FindWindowW(null(), title_w.as_ptr()) };
    if hwnd.is_null() {
        return Err(CpahError::GameNotFound(config.window_title.clone()));
    }

    let was_minimized = unsafe { IsIconic(hwnd) } != 0;
    if was_minimized {
        unsafe {
            ShowWindow(hwnd, SW_RESTORE);
        }
    }

    if !was_minimized && unsafe { GetForegroundWindow() } == hwnd {
        log::debug!("Game window already in foreground");
        return Ok(hwnd);
    }

    log::debug!("Focusing game window '{}'", config.window_title);
    unsafe {
        SetForegroundWindow(hwnd);
    }

    if unsafe { GetForegroundWindow() } != hwnd {
        let fg_hwnd = unsafe { GetForegroundWindow() };
        let current_tid = unsafe { GetCurrentThreadId() };
        let fg_tid = if !fg_hwnd.is_null() {
            unsafe { GetWindowThreadProcessId(fg_hwnd, null_mut()) }
        } else {
            0
        };

        let _attach_guard = if fg_tid != 0 && fg_tid != current_tid {
            if unsafe { AttachThreadInput(current_tid, fg_tid, 1) } != 0 {
                Some(ThreadInputGuard {
                    current_tid,
                    target_tid: fg_tid,
                })
            } else {
                None
            }
        } else {
            None
        };

        unsafe {
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
        }
    }

    thread::sleep(Duration::from_millis(u64::from(config.game_focus_delay)));
    Ok(hwnd)
}

pub fn focus_game_window(config: &Config) -> Result<(), CpahError> {
    focus_game_window_hwnd(config).map(|_| ())
}

struct ScreenDc(HDC);

impl ScreenDc {
    fn acquire() -> Result<Self, CpahError> {
        let hdc = unsafe { GetDC(null_mut()) };
        if hdc.is_null() {
            Err(CpahError::CaptureFailed(format!(
                "GetDC failed: {}",
                last_win32_error()
            )))
        } else {
            Ok(Self(hdc))
        }
    }
}

impl Drop for ScreenDc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                ReleaseDC(null_mut(), self.0);
            }
        }
    }
}

struct MemDc(HDC);

impl MemDc {
    fn create(reference: HDC) -> Result<Self, CpahError> {
        let hdc = unsafe { CreateCompatibleDC(reference) };
        if hdc.is_null() {
            Err(CpahError::CaptureFailed(format!(
                "CreateCompatibleDC failed: {}",
                last_win32_error()
            )))
        } else {
            Ok(Self(hdc))
        }
    }
}

impl Drop for MemDc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                DeleteDC(self.0);
            }
        }
    }
}

struct GdiBitmap(HBITMAP);

impl GdiBitmap {
    fn create(hdc: HDC, width: i32, height: i32) -> Result<Self, CpahError> {
        let hbm = unsafe { CreateCompatibleBitmap(hdc, width, height) };
        if hbm.is_null() {
            Err(CpahError::CaptureFailed(format!(
                "CreateCompatibleBitmap failed: {}",
                last_win32_error()
            )))
        } else {
            Ok(Self(hbm))
        }
    }
}

impl Drop for GdiBitmap {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                DeleteObject(self.0);
            }
        }
    }
}

struct SelectedObject {
    hdc: HDC,
    prev: HGDIOBJ,
}

impl SelectedObject {
    fn select(hdc: HDC, obj: HGDIOBJ) -> Result<Self, CpahError> {
        let prev = unsafe { SelectObject(hdc, obj) };
        if prev.is_null() || prev == (-1isize as HGDIOBJ) {
            Err(CpahError::CaptureFailed(format!(
                "SelectObject failed: {}",
                last_win32_error()
            )))
        } else {
            Ok(Self { hdc, prev })
        }
    }
}

impl Drop for SelectedObject {
    fn drop(&mut self) {
        if !self.hdc.is_null() && !self.prev.is_null() {
            unsafe {
                SelectObject(self.hdc, self.prev);
            }
        }
    }
}

pub fn capture_game_screenshot(config: &Config) -> Result<(RgbImage, Option<String>), CpahError> {
    let hwnd = focus_game_window_hwnd(config)?;

    let mut win_rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut win_rect) } == 0 {
        return Err(CpahError::CaptureFailed(format!(
            "GetWindowRect failed: {}",
            last_win32_error()
        )));
    }

    let hmonitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let is_fullscreen =
        !hmonitor.is_null() && unsafe { GetMonitorInfoW(hmonitor, &mut mi) } != 0 && {
            win_rect.left == mi.rcMonitor.left
                && win_rect.top == mi.rcMonitor.top
                && win_rect.right == mi.rcMonitor.right
                && win_rect.bottom == mi.rcMonitor.bottom
        };

    let (x, y, width, height) = if is_fullscreen {
        log::debug!("Detected fullscreen game window");
        (
            win_rect.left,
            win_rect.top,
            win_rect.right - win_rect.left,
            win_rect.bottom - win_rect.top,
        )
    } else {
        log::debug!("Detected windowed game window; using client rect");
        let mut client_rect = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut client_rect) } == 0 {
            return Err(CpahError::CaptureFailed(format!(
                "GetClientRect failed: {}",
                last_win32_error()
            )));
        }
        let mut origin = POINT {
            x: client_rect.left,
            y: client_rect.top,
        };
        if unsafe { ClientToScreen(hwnd, &mut origin) } == 0 {
            return Err(CpahError::CaptureFailed(format!(
                "ClientToScreen failed: {}",
                last_win32_error()
            )));
        }
        (
            origin.x,
            origin.y,
            client_rect.right - client_rect.left,
            client_rect.bottom - client_rect.top,
        )
    };

    if width <= 0 || height <= 0 {
        return Err(CpahError::CaptureFailed(format!(
            "Invalid capture dimensions: {width}x{height}"
        )));
    }

    let x_end = x + width;
    let y_end = y + height;
    let park_x = (x_end - CURSOR_PARK_INSET_PX).max(x);
    let park_y = (y_end - CURSOR_PARK_INSET_PX).max(y);
    unsafe {
        SetCursorPos(park_x, park_y);
    }

    let screen_dc = ScreenDc::acquire()?;
    let mem_dc = MemDc::create(screen_dc.0)?;
    let bitmap = GdiBitmap::create(screen_dc.0, width, height)?;

    {
        let _selected = SelectedObject::select(mem_dc.0, bitmap.0)?;
        if unsafe { BitBlt(mem_dc.0, 0, 0, width, height, screen_dc.0, x, y, SRCCOPY) } == 0 {
            return Err(CpahError::CaptureFailed(format!(
                "BitBlt failed: {}",
                last_win32_error()
            )));
        }
    }

    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| CpahError::CaptureFailed("Capture pixel count overflow".to_string()))?;
    let buf_len = pixel_count
        .checked_mul(4)
        .ok_or_else(|| CpahError::CaptureFailed("Capture buffer size overflow".to_string()))?;
    let mut bgra = vec![0u8; buf_len];

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };

    let scanlines = unsafe {
        GetDIBits(
            mem_dc.0,
            bitmap.0,
            0,
            height as u32,
            bgra.as_mut_ptr().cast(),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if scanlines == 0 {
        return Err(CpahError::CaptureFailed(format!(
            "GetDIBits failed: {}",
            last_win32_error()
        )));
    }

    let mut rgb = Vec::with_capacity(pixel_count * 3);
    for px in bgra.as_chunks::<4>().0 {
        rgb.push(px[2]);
        rgb.push(px[1]);
        rgb.push(px[0]);
    }

    let image = RgbImage::from_raw(width as u32, height as u32, rgb).ok_or_else(|| {
        CpahError::CaptureFailed("Failed to build RgbImage from captured buffer".to_string())
    })?;

    Ok((image, None))
}

fn key_name_to_vk(name: &str) -> Option<VIRTUAL_KEY> {
    if name == " " {
        return Some(VK_SPACE);
    }

    let normalized = name.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }

    let vk = match normalized.as_str() {
        "up" | "uparrow" | "arrowup" => VK_UP,
        "down" | "downarrow" | "arrowdown" => VK_DOWN,
        "left" | "leftarrow" | "arrowleft" => VK_LEFT,
        "right" | "rightarrow" | "arrowright" => VK_RIGHT,
        "enter" | "return" => VK_RETURN,
        "space" => VK_SPACE,
        "tab" => VK_TAB,
        "escape" | "esc" => VK_ESCAPE,
        "backspace" => VK_BACK,
        "delete" => VK_DELETE,
        "insert" => VK_INSERT,
        "home" => VK_HOME,
        "end" => VK_END,
        "pageup" => VK_PRIOR,
        "pagedown" => VK_NEXT,
        other => {
            if let Some(rest) = other.strip_prefix('f')
                && let Ok(num) = rest.parse::<u16>()
                && (1..=20).contains(&num)
            {
                return Some(VK_F1 + (num - 1));
            }

            let mut chars = other.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                if ch.is_ascii_lowercase() {
                    return Some(VK_A + u16::from(ch as u8 - b'a'));
                }
                if ch.is_ascii_digit() {
                    return Some(VK_0 + u16::from(ch as u8 - b'0'));
                }
                if ch.is_ascii() && !ch.is_ascii_control() {
                    let scan = unsafe { VkKeyScanW(ch as u16) };
                    if scan != -1 {
                        return Some((scan as u16) & 0xFF);
                    }
                }
            }
            return None;
        }
    };

    Some(vk)
}

fn is_extended_vk(vk: VIRTUAL_KEY) -> bool {
    matches!(
        vk,
        VK_UP
            | VK_DOWN
            | VK_LEFT
            | VK_RIGHT
            | VK_INSERT
            | VK_DELETE
            | VK_HOME
            | VK_END
            | VK_PRIOR
            | VK_NEXT
    )
}

fn resolve_key(name: &str) -> Result<(VIRTUAL_KEY, u16, bool), CpahError> {
    let vk = key_name_to_vk(name)
        .ok_or_else(|| CpahError::InputFailed(format!("Unsupported key name: {name:?}")))?;
    let scancode = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) } as u16;
    let extended = is_extended_vk(vk);
    Ok((vk, scancode, extended))
}

fn send_scancode_key(
    vk: VIRTUAL_KEY,
    scancode: u16,
    extended: bool,
    key_up: bool,
) -> Result<(), CpahError> {
    let mut flags: KEYBD_EVENT_FLAGS = 0;
    if scancode != 0 {
        flags |= KEYEVENTF_SCANCODE;
    }
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }

    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scancode,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };

    let sent = unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
    if sent != 1 {
        return Err(CpahError::InputFailed(format!(
            "SendInput failed: {}",
            last_win32_error()
        )));
    }
    Ok(())
}

struct WinKeyGuard {
    vk: VIRTUAL_KEY,
    scancode: u16,
    extended: bool,
    active: bool,
}

impl WinKeyGuard {
    fn release(&mut self) -> Result<(), CpahError> {
        if self.active {
            self.active = false;
            send_scancode_key(self.vk, self.scancode, self.extended, true)?;
        }
        Ok(())
    }
}

impl Drop for WinKeyGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            let _ = send_scancode_key(self.vk, self.scancode, self.extended, true);
        }
    }
}

fn press_key_with_abort(
    key_name: &str,
    press_delay: Duration,
    abort_flag: &AtomicBool,
) -> Result<(), CpahError> {
    if abort_flag.load(Ordering::SeqCst) {
        return Err(CpahError::AutohackAborted);
    }

    let (vk, scancode, extended) = resolve_key(key_name)?;
    send_scancode_key(vk, scancode, extended, false)?;
    let mut guard = WinKeyGuard {
        vk,
        scancode,
        extended,
        active: true,
    };

    sleep_interruptible(press_delay, abort_flag)?;
    guard.release()?;

    if abort_flag.load(Ordering::SeqCst) {
        return Err(CpahError::AutohackAborted);
    }

    sleep_interruptible(press_delay, abort_flag)?;
    Ok(())
}

pub fn run_autohack_keys(
    config: &Config,
    key_sequence: &[String],
    _from_hotkey: bool,
    abort_flag: Arc<AtomicBool>,
) -> Result<(), CpahError> {
    if abort_flag.load(Ordering::SeqCst) {
        return Err(CpahError::AutohackAborted);
    }

    focus_game_window_hwnd(config)?;
    if abort_flag.load(Ordering::SeqCst) {
        return Err(CpahError::AutohackAborted);
    }

    let press_delay =
        Duration::from_millis(u64::from(config.autohack_keypress_delay).max(MIN_KEYPRESS_DELAY_MS));
    let reset_pause = Duration::from_millis(INITIAL_GRID_RESET_DELAY_MS);

    // Snap the grid cursor back to (0, 0) in case the pointer hovered over a cell.
    press_key_with_abort(
        &config.autohack_key_bindings.right,
        press_delay,
        &abort_flag,
    )?;
    sleep_interruptible(reset_pause, &abort_flag)?;
    press_key_with_abort(&config.autohack_key_bindings.left, press_delay, &abort_flag)?;
    sleep_interruptible(reset_pause, &abort_flag)?;

    for key in key_sequence {
        press_key_with_abort(key, press_delay, &abort_flag)?;
    }

    Ok(())
}

struct HotkeyBinding {
    id: i32,
    label: String,
    action: HotkeyAction,
    modifiers: HOT_KEY_MODIFIERS,
    vk: VIRTUAL_KEY,
}

struct ReloadRequest {
    bindings: Vec<HotkeyBinding>,
    reply_tx: SyncSender<Result<(), CpahError>>,
}

fn parsed_hotkey_to_binding(
    id: i32,
    label: String,
    action: HotkeyAction,
    parsed: &ParsedHotkey,
) -> Result<HotkeyBinding, CpahError> {
    let vk = key_name_to_vk(&parsed.key).ok_or_else(|| {
        CpahError::HotkeyRegistration(format!("{label}: unsupported key '{}'", parsed.key))
    })?;

    let mut modifiers: HOT_KEY_MODIFIERS = MOD_NOREPEAT;
    if parsed.ctrl {
        modifiers |= MOD_CONTROL;
    }
    if parsed.shift {
        modifiers |= MOD_SHIFT;
    }
    if parsed.alt {
        modifiers |= MOD_ALT;
    }
    if parsed.meta {
        modifiers |= MOD_WIN;
    }

    Ok(HotkeyBinding {
        id,
        label,
        action,
        modifiers,
        vk,
    })
}

fn collect_hotkey_bindings(config: &Config) -> Result<Vec<HotkeyBinding>, CpahError> {
    let mut bindings = Vec::new();

    if !config.analysis_hotkey.is_empty() {
        let parsed = parse_hotkey_spec(&config.analysis_hotkey)?;
        bindings.push(parsed_hotkey_to_binding(
            1,
            format!("analysis hotkey ({})", config.analysis_hotkey.join("+")),
            HotkeyAction::Analysis,
            &parsed,
        )?);
    }

    if !config.autohack_hotkey.is_empty() {
        let parsed = parse_hotkey_spec(&config.autohack_hotkey)?;
        bindings.push(parsed_hotkey_to_binding(
            2,
            format!("autohack hotkey ({})", config.autohack_hotkey.join("+")),
            HotkeyAction::Autohack,
            &parsed,
        )?);
    }

    if !config.abort_autohack_hotkey.is_empty() {
        let parsed = parse_hotkey_spec(&config.abort_autohack_hotkey)?;
        bindings.push(parsed_hotkey_to_binding(
            3,
            format!(
                "abort autohack hotkey ({})",
                config.abort_autohack_hotkey.join("+")
            ),
            HotkeyAction::AbortAutohack,
            &parsed,
        )?);
    }

    if !config.daemon_toggle_hotkey.is_empty() {
        for slot in 0..8usize {
            let mut tokens = config.daemon_toggle_hotkey.clone();
            tokens.push((slot + 1).to_string());
            let parsed = parse_hotkey_spec(&tokens)?;
            bindings.push(parsed_hotkey_to_binding(
                4 + slot as i32,
                format!("daemon toggle hotkey ({})", tokens.join("+")),
                HotkeyAction::DaemonToggle(slot),
                &parsed,
            )?);
        }
    }

    Ok(bindings)
}

fn apply_hotkey_bindings(
    bindings: &[HotkeyBinding],
    registered: &mut HashMap<i32, HotkeyAction>,
) -> Result<(), CpahError> {
    for &id in registered.keys() {
        unsafe {
            UnregisterHotKey(null_mut(), id);
        }
    }
    registered.clear();

    let mut failures = Vec::new();
    for binding in bindings {
        let ok = unsafe {
            RegisterHotKey(
                null_mut(),
                binding.id,
                binding.modifiers,
                u32::from(binding.vk),
            )
        };
        if ok == 0 {
            failures.push(format!("{}: {}", binding.label, last_win32_error()));
        } else {
            registered.insert(binding.id, binding.action);
        }
    }

    if failures.is_empty() {
        Ok(())
    } else {
        Err(CpahError::HotkeyRegistration(failures.join("; ")))
    }
}

pub struct HotkeyService {
    thread_id: u32,
    cmd_tx: mpsc::Sender<ReloadRequest>,
    thread: Option<JoinHandle<()>>,
}

impl HotkeyService {
    pub fn new(on_event: Arc<dyn Fn(HotkeyAction) + Send + Sync>) -> Result<Self, CpahError> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<u32>(1);
        let (cmd_tx, cmd_rx) = mpsc::channel::<ReloadRequest>();

        let handle = thread::Builder::new()
            .name("win32-hotkey-loop".to_string())
            .spawn(move || {
                let mut msg = MSG::default();
                unsafe {
                    // Force creation of the thread message queue before publishing thread_id.
                    PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                }
                let tid = unsafe { GetCurrentThreadId() };
                let _ = ready_tx.send(tid);

                let mut registered: HashMap<i32, HotkeyAction> = HashMap::new();

                loop {
                    let status = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
                    if status == 0 {
                        break;
                    }
                    if status == -1 {
                        log::error!("GetMessageW failed in hotkey loop: {}", last_win32_error());
                        break;
                    }

                    match msg.message {
                        WM_RELOAD => {
                            while let Ok(req) = cmd_rx.try_recv() {
                                let res = apply_hotkey_bindings(&req.bindings, &mut registered);
                                let _ = req.reply_tx.send(res);
                            }
                        }
                        WM_HOTKEY => {
                            let id = msg.wParam as i32;
                            if let Some(&action) = registered.get(&id) {
                                (on_event)(action);
                            }
                        }
                        _ => {}
                    }
                }

                for &id in registered.keys() {
                    unsafe {
                        UnregisterHotKey(null_mut(), id);
                    }
                }
            })
            .map_err(|err| {
                CpahError::HotkeyRegistration(format!("Failed to spawn hotkey thread: {err}"))
            })?;

        let thread_id = ready_rx.recv().map_err(|_| {
            CpahError::HotkeyRegistration(
                "Hotkey thread exited before initializing message queue".to_string(),
            )
        })?;

        Ok(Self {
            thread_id,
            cmd_tx,
            thread: Some(handle),
        })
    }

    pub fn reload_from_config(&mut self, config: &Config) -> Result<(), CpahError> {
        let bindings = collect_hotkey_bindings(config)?;
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);

        self.cmd_tx
            .send(ReloadRequest { bindings, reply_tx })
            .map_err(|_| {
                CpahError::HotkeyRegistration(
                    "Hotkey service thread is no longer running".to_string(),
                )
            })?;

        if unsafe { PostThreadMessageW(self.thread_id, WM_RELOAD, 0, 0) } == 0 {
            return Err(CpahError::HotkeyRegistration(format!(
                "Failed to wake hotkey thread: {}",
                last_win32_error()
            )));
        }

        reply_rx.recv().map_err(|_| {
            CpahError::HotkeyRegistration("Hotkey thread exited before replying".to_string())
        })?
    }
}

impl Drop for HotkeyService {
    fn drop(&mut self) {
        unsafe {
            PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_F11, VK_F12, VK_F20};

    #[test]
    fn key_name_to_vk_maps_arrows_nav_function_and_ascii_keys() {
        assert_eq!(key_name_to_vk("up"), Some(VK_UP));
        assert_eq!(key_name_to_vk("UpArrow"), Some(VK_UP));
        assert_eq!(key_name_to_vk("down"), Some(VK_DOWN));
        assert_eq!(key_name_to_vk("left"), Some(VK_LEFT));
        assert_eq!(key_name_to_vk("right"), Some(VK_RIGHT));
        assert_eq!(key_name_to_vk("enter"), Some(VK_RETURN));
        assert_eq!(key_name_to_vk("Return"), Some(VK_RETURN));
        assert_eq!(key_name_to_vk(" "), Some(VK_SPACE));
        assert_eq!(key_name_to_vk("space"), Some(VK_SPACE));
        assert_eq!(key_name_to_vk("tab"), Some(VK_TAB));
        assert_eq!(key_name_to_vk("esc"), Some(VK_ESCAPE));
        assert_eq!(key_name_to_vk("escape"), Some(VK_ESCAPE));
        assert_eq!(key_name_to_vk("backspace"), Some(VK_BACK));
        assert_eq!(key_name_to_vk("delete"), Some(VK_DELETE));
        assert_eq!(key_name_to_vk("insert"), Some(VK_INSERT));
        assert_eq!(key_name_to_vk("home"), Some(VK_HOME));
        assert_eq!(key_name_to_vk("end"), Some(VK_END));
        assert_eq!(key_name_to_vk("pageup"), Some(VK_PRIOR));
        assert_eq!(key_name_to_vk("pagedown"), Some(VK_NEXT));
        assert_eq!(key_name_to_vk("f1"), Some(VK_F1));
        assert_eq!(key_name_to_vk("F11"), Some(VK_F11));
        assert_eq!(key_name_to_vk("f12"), Some(VK_F12));
        assert_eq!(key_name_to_vk("f20"), Some(VK_F20));
        assert_eq!(key_name_to_vk("f21"), None);
        assert_eq!(key_name_to_vk("f"), Some(VK_A + 5));
        assert_eq!(key_name_to_vk("A"), Some(VK_A));
        assert_eq!(key_name_to_vk("1"), Some(VK_0 + 1));
        assert_eq!(key_name_to_vk("unknown"), None);
    }

    #[test]
    fn extended_keys_are_marked_correctly() {
        for vk in [
            VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_INSERT, VK_DELETE, VK_HOME, VK_END, VK_PRIOR,
            VK_NEXT,
        ] {
            assert!(is_extended_vk(vk));
        }
        assert!(!is_extended_vk(VK_A));
        assert!(!is_extended_vk(VK_RETURN));
        assert!(!is_extended_vk(VK_F11));
    }

    #[test]
    fn collect_hotkey_bindings_includes_default_hotkeys_and_daemons() {
        let cfg = Config::default();
        let bindings = collect_hotkey_bindings(&cfg).expect("default hotkeys must parse");
        assert_eq!(bindings.len(), 11);

        assert_eq!(bindings[0].id, 1);
        assert_eq!(bindings[0].action, HotkeyAction::Analysis);
        assert_eq!(
            bindings[0].modifiers,
            MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT
        );
        assert_eq!(bindings[0].vk, VK_A + (b'h' - b'a') as u16);

        assert_eq!(bindings[1].id, 2);
        assert_eq!(bindings[1].action, HotkeyAction::Autohack);

        assert_eq!(bindings[2].id, 3);
        assert_eq!(bindings[2].action, HotkeyAction::AbortAutohack);
        assert_eq!(bindings[2].modifiers, MOD_NOREPEAT);
        assert_eq!(bindings[2].vk, VK_F11);

        assert_eq!(bindings[3].id, 4);
        assert_eq!(bindings[3].action, HotkeyAction::DaemonToggle(0));
        assert_eq!(bindings[3].vk, VK_0 + 1);

        assert_eq!(bindings[10].id, 11);
        assert_eq!(bindings[10].action, HotkeyAction::DaemonToggle(7));
        assert_eq!(bindings[10].vk, VK_0 + 8);
    }

    #[test]
    fn collect_hotkey_bindings_skips_empty_hotkeys() {
        let mut cfg = Config::default();
        cfg.analysis_hotkey.clear();
        cfg.autohack_hotkey.clear();
        cfg.abort_autohack_hotkey.clear();
        cfg.daemon_toggle_hotkey.clear();

        let bindings = collect_hotkey_bindings(&cfg).expect("empty hotkeys are allowed");
        assert!(bindings.is_empty());
    }

    #[test]
    fn to_wide_null_appends_nul_terminator() {
        assert_eq!(to_wide_null("AB"), vec![b'A' as u16, b'B' as u16, 0]);
    }
}
