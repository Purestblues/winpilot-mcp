use anyhow::{anyhow, bail, Result};
use serde::Deserialize;
use std::time::Duration;
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, SendInput, VkKeyScanW, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY, VK_BACK, VK_CAPITAL,
    VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F10, VK_F11, VK_F12, VK_F2,
    VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_HOME, VK_INSERT, VK_LEFT, VK_LWIN,
    VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SNAPSHOT, VK_SPACE, VK_TAB,
    VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, SendMessageW,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use super::uia::try_set_focused_value;
use super::window::get_window_rect;

const WM_IME_CONTROL: u32 = 0x0283;
const IMC_GETOPENSTATUS: usize = 0x0005;
const IMC_SETOPENSTATUS: usize = 0x0006;
const CF_UNICODETEXT_U32: u32 = 13;

#[derive(Debug, Clone, Copy, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TypeMode {
    #[default]
    Auto,
    Keys,
    Value,
    Paste,
}

#[derive(Debug, Clone, Copy)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

impl MouseButton {
    pub fn parse(s: Option<&str>) -> Result<Self> {
        match s.unwrap_or("left").trim().to_ascii_lowercase().as_str() {
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            "middle" => Ok(Self::Middle),
            other => bail!("Unsupported mouse button '{other}'. Expected: left, right, or middle."),
        }
    }
}

pub fn resolve_relative_coords(hwnd: HWND, x: f64, y: f64) -> Result<(i32, i32, [i32; 4])> {
    let rect = get_window_rect(hwnd)?;
    let [_, _, w, h] = rect;
    let rx = if (0.0..=1.0).contains(&x) {
        (x * w as f64).round() as i32
    } else {
        x.round() as i32
    };
    let ry = if (0.0..=1.0).contains(&y) {
        (y * h as f64).round() as i32
    } else {
        y.round() as i32
    };
    Ok((rx, ry, rect))
}

pub fn ensure_in_viewport(rx: i32, ry: i32, w: i32, h: i32, allow_outside: bool) -> Result<()> {
    if !allow_outside && (rx < 0 || ry < 0 || rx >= w || ry >= h) {
        bail!(
            "Target ({rx}, {ry}) is outside window viewport ({w}x{h}); node is out of view. Scroll first, use visible_rect, or pass allow_outside: true."
        );
    }
    Ok(())
}

pub fn resolve_screen_coords(
    hwnd: HWND,
    x: f64,
    y: f64,
    allow_outside: bool,
) -> Result<(i32, i32, i32, i32)> {
    let (rx, ry, [left, top, w, h]) = resolve_relative_coords(hwnd, x, y)?;
    ensure_in_viewport(rx, ry, w, h, allow_outside)?;
    Ok((left + rx, top + ry, rx, ry))
}

fn to_virtual_abs(sx: i32, sy: i32) -> (i32, i32) {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2);
        let dx = (((sx - vx) as i64 * 65535) / (vw - 1) as i64).clamp(0, 65535) as i32;
        let dy = (((sy - vy) as i64 * 65535) / (vh - 1) as i64).clamp(0, 65535) as i32;
        (dx, dy)
    }
}

fn send_inputs(inputs: &[INPUT]) -> Result<()> {
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        let os_err = std::io::Error::last_os_error();
        bail!(
            "SendInput only dispatched {sent}/{} events (os_error: {os_err}; target may be elevated/UIPI protected or desktop locked)",
            inputs.len()
        );
    }
    Ok(())
}

fn mouse_move_input(sx: i32, sy: i32) -> INPUT {
    let (dx, dy) = to_virtual_abs(sx, sy);
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse_button_input(flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

pub fn check_failsafe_corner(last_target: Option<(i32, i32)>) -> Result<()> {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt).is_ok() } {
        let near_corner = pt.x <= 2 && pt.y <= 2;
        let was_intentional = last_target.is_some_and(|(tx, ty)| tx <= 5 && ty <= 5);
        if near_corner && !was_intentional {
            bail!("Fail-safe triggered: cursor moved to top-left escape corner (0, 0)");
        }
    }
    Ok(())
}

pub fn move_mouse(sx: i32, sy: i32) -> Result<()> {
    send_inputs(&[mouse_move_input(sx, sy)])
}

pub fn hover(hwnd: HWND, x: f64, y: f64, allow_outside: bool) -> Result<(i32, i32, i32, i32)> {
    let (sx, sy, rx, ry) = resolve_screen_coords(hwnd, x, y, allow_outside)?;
    move_mouse(sx, sy)?;
    Ok((sx, sy, rx, ry))
}

pub fn click_screen_point(sx: i32, sy: i32, button: MouseButton, double: bool) -> Result<()> {
    move_mouse(sx, sy)?;
    std::thread::sleep(Duration::from_millis(15));

    let (down, up) = match button {
        MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    };

    send_inputs(&[mouse_button_input(down), mouse_button_input(up)])?;
    if double {
        std::thread::sleep(Duration::from_millis(40));
        send_inputs(&[mouse_button_input(down), mouse_button_input(up)])?;
    }
    Ok(())
}

pub fn click(
    hwnd: HWND,
    x: f64,
    y: f64,
    button: MouseButton,
    double: bool,
    allow_outside: bool,
) -> Result<(i32, i32, i32, i32)> {
    let (sx, sy, rx, ry) = resolve_screen_coords(hwnd, x, y, allow_outside)?;
    click_screen_point(sx, sy, button, double)?;
    Ok((sx, sy, rx, ry))
}

pub fn drag(
    hwnd: HWND,
    from: [f64; 2],
    to: [f64; 2],
    steps: u32,
    duration_ms: u64,
    allow_outside: bool,
) -> Result<(i32, i32)> {
    let (sx0, sy0, _, _) = resolve_screen_coords(hwnd, from[0], from[1], allow_outside)?;
    let (sx1, sy1, _, _) = resolve_screen_coords(hwnd, to[0], to[1], allow_outside)?;

    move_mouse(sx0, sy0)?;
    std::thread::sleep(Duration::from_millis(20));
    send_inputs(&[mouse_button_input(MOUSEEVENTF_LEFTDOWN)])?;

    let step_count = steps.clamp(1, 100);
    let step_delay = (duration_ms / step_count as u64).max(4);
    for i in 1..=step_count {
        let t = i as f64 / step_count as f64;
        let ix = sx0 + ((sx1 - sx0) as f64 * t).round() as i32;
        let iy = sy0 + ((sy1 - sy0) as f64 * t).round() as i32;
        move_mouse(ix, iy)?;
        std::thread::sleep(Duration::from_millis(step_delay));
    }

    send_inputs(&[mouse_button_input(MOUSEEVENTF_LEFTUP)])?;
    Ok((sx1, sy1))
}

pub fn scroll(
    hwnd: HWND,
    x: Option<f64>,
    y: Option<f64>,
    delta_y: Option<i32>,
    delta_x: Option<i32>,
    allow_outside: bool,
) -> Result<Option<(i32, i32)>> {
    let mut moved = None;
    if let (Some(px), Some(py)) = (x, y) {
        let (sx, sy, _, _) = resolve_screen_coords(hwnd, px, py, allow_outside)?;
        move_mouse(sx, sy)?;
        std::thread::sleep(Duration::from_millis(15));
        moved = Some((sx, sy));
    }

    let mut events = Vec::new();
    if let Some(dy) = delta_y.filter(|&d| d != 0) {
        events.push(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: dy as u32,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    if let Some(dx) = delta_x.filter(|&d| d != 0) {
        events.push(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: dx as u32,
                    dwFlags: MOUSEEVENTF_HWHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    send_inputs(&events)?;
    Ok(moved)
}

fn vk_input(vk: VIRTUAL_KEY, key_up: bool, extended: bool) -> INPUT {
    let mut flags = windows::Win32::UI::Input::KeyboardAndMouse::KEYBD_EVENT_FLAGS(0);
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

struct ImeGuard {
    ime_wnd: HWND,
    prev_open: isize,
}

impl ImeGuard {
    fn temporarily_disable(target_hwnd: HWND) -> Self {
        unsafe {
            let fg = GetForegroundWindow();
            let active_hwnd = if !fg.0.is_null() { fg } else { target_hwnd };
            let ime_wnd = ImmGetDefaultIMEWnd(active_hwnd);
            if ime_wnd.0.is_null() {
                return Self {
                    ime_wnd: HWND::default(),
                    prev_open: 0,
                };
            }
            let prev_open = SendMessageW(
                ime_wnd,
                WM_IME_CONTROL,
                WPARAM(IMC_GETOPENSTATUS),
                LPARAM(0),
            )
            .0;
            if prev_open != 0 {
                let _ = SendMessageW(
                    ime_wnd,
                    WM_IME_CONTROL,
                    WPARAM(IMC_SETOPENSTATUS),
                    LPARAM(0),
                );
                std::thread::sleep(Duration::from_millis(15));
            }
            Self { ime_wnd, prev_open }
        }
    }
}

impl Drop for ImeGuard {
    fn drop(&mut self) {
        if !self.ime_wnd.0.is_null() && self.prev_open != 0 {
            unsafe {
                let _ = SendMessageW(
                    self.ime_wnd,
                    WM_IME_CONTROL,
                    WPARAM(IMC_SETOPENSTATUS),
                    LPARAM(self.prev_open),
                );
            }
        }
    }
}

fn is_cjk_keyboard_layout(target_hwnd: HWND) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        let active = if !fg.0.is_null() { fg } else { target_hwnd };
        let tid = GetWindowThreadProcessId(active, None);
        let hkl = GetKeyboardLayout(tid);
        let lang_id = (hkl.0 as usize) & 0xFFFF;
        let primary_lang = lang_id & 0x03FF;
        // Chinese (0x04), Japanese (0x11), Korean (0x12)
        matches!(primary_lang, 0x04 | 0x11 | 0x12)
    }
}

fn read_clipboard_unicode() -> Option<String> {
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return None;
        }
        let result = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT_U32).ok()?;
            let hglobal = HGLOBAL(handle.0);
            let ptr = GlobalLock(hglobal) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let s = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(hglobal);
            Some(s)
        })();
        let _ = CloseClipboard();
        result
    }
}

fn write_clipboard_unicode(text: &str) -> Result<()> {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len() * std::mem::size_of::<u16>();

    unsafe {
        OpenClipboard(HWND::default()).map_err(|e| anyhow!("OpenClipboard failed: {e}"))?;
        let res = (|| -> Result<()> {
            EmptyClipboard().map_err(|e| anyhow!("EmptyClipboard failed: {e}"))?;
            let hglobal = GlobalAlloc(GMEM_MOVEABLE, byte_len)
                .map_err(|e| anyhow!("GlobalAlloc failed: {e}"))?;
            let ptr = GlobalLock(hglobal) as *mut u16;
            if ptr.is_null() {
                bail!("GlobalLock returned null");
            }
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
            let _ = GlobalUnlock(hglobal);
            SetClipboardData(CF_UNICODETEXT_U32, HANDLE(hglobal.0))
                .map_err(|e| anyhow!("SetClipboardData failed: {e}"))?;
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}

fn paste_text_via_clipboard(text: &str) -> Result<()> {
    let prev_clip = read_clipboard_unicode();

    // Split on '\n' so newlines trigger Enter cleanly in single-line and multi-line fields
    let normalized = text.replace("\r\n", "\n");
    let segments: Vec<&str> = normalized.split('\n').collect();
    for (idx, seg) in segments.iter().enumerate() {
        if !seg.is_empty() {
            write_clipboard_unicode(seg)?;
            std::thread::sleep(Duration::from_millis(10));
            send_hotkey(&["Control".to_string(), "V".to_string()])?;
            std::thread::sleep(Duration::from_millis(25));
        }
        if idx + 1 < segments.len() {
            send_inputs(&[
                vk_input(VK_RETURN, false, false),
                vk_input(VK_RETURN, true, false),
            ])?;
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    if let Some(old) = prev_clip {
        std::thread::sleep(Duration::from_millis(30));
        let _ = write_clipboard_unicode(&old);
    }
    Ok(())
}

fn type_unicode_keys(hwnd: HWND, text: &str) -> Result<()> {
    let _ime = ImeGuard::temporarily_disable(hwnd);
    let mut batch: Vec<INPUT> = Vec::with_capacity(64);

    for ch in text.chars() {
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            batch.push(vk_input(VK_RETURN, false, false));
            batch.push(vk_input(VK_RETURN, true, false));
        } else {
            let mut utf16 = [0u16; 2];
            for &unit in &*ch.encode_utf16(&mut utf16) {
                batch.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: unit,
                            dwFlags: KEYEVENTF_UNICODE,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                });
                batch.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: unit,
                            dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                });
            }
        }

        if batch.len() >= 60 {
            send_inputs(&batch)?;
            batch.clear();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    if !batch.is_empty() {
        send_inputs(&batch)?;
    }
    Ok(())
}

pub fn type_text_with_mode(hwnd: HWND, text: &str, mode: TypeMode) -> Result<&'static str> {
    match mode {
        TypeMode::Value => {
            try_set_focused_value(text, true)?;
            Ok("value")
        }
        TypeMode::Keys => {
            type_unicode_keys(hwnd, text)?;
            Ok("keys")
        }
        TypeMode::Paste => {
            paste_text_via_clipboard(text)?;
            Ok("paste")
        }
        TypeMode::Auto => {
            if !text.contains('\n') && !text.contains('\r') {
                if let Ok(true) = try_set_focused_value(text, false) {
                    return Ok("value");
                }
            }
            // Under CJK keyboard layouts, third-party TSF IMEs (e.g. metasequoia/Sogou) can
            // intercept VK_PACKET ASCII letters into pinyin composition. Paste bypasses TSF cleanly.
            if is_cjk_keyboard_layout(hwnd) && text.bytes().any(|b| b.is_ascii_alphabetic()) {
                if paste_text_via_clipboard(text).is_ok() {
                    return Ok("paste");
                }
            }
            type_unicode_keys(hwnd, text)?;
            Ok("keys")
        }
    }
}

fn parse_key(name: &str) -> Result<(VIRTUAL_KEY, bool)> {
    let k = name.trim().to_ascii_lowercase();
    let res = match k.as_str() {
        "ctrl" | "control" => (VK_CONTROL, false),
        "shift" => (VK_SHIFT, false),
        "alt" | "menu" => (VK_MENU, false),
        "win" | "lwin" | "super" | "meta" => (VK_LWIN, true),
        "enter" | "return" => (VK_RETURN, false),
        "tab" => (VK_TAB, false),
        "esc" | "escape" => (VK_ESCAPE, false),
        "backspace" | "back" => (VK_BACK, false),
        "del" | "delete" => (VK_DELETE, true),
        "ins" | "insert" => (VK_INSERT, true),
        "home" => (VK_HOME, true),
        "end" => (VK_END, true),
        "pageup" | "pgup" => (VK_PRIOR, true),
        "pagedown" | "pgdn" => (VK_NEXT, true),
        "up" => (VK_UP, true),
        "down" => (VK_DOWN, true),
        "left" => (VK_LEFT, true),
        "right" => (VK_RIGHT, true),
        "space" | " " => (VK_SPACE, false),
        "capslock" => (VK_CAPITAL, false),
        "printscreen" | "prtsc" => (VK_SNAPSHOT, true),
        "f1" => (VK_F1, false),
        "f2" => (VK_F2, false),
        "f3" => (VK_F3, false),
        "f4" => (VK_F4, false),
        "f5" => (VK_F5, false),
        "f6" => (VK_F6, false),
        "f7" => (VK_F7, false),
        "f8" => (VK_F8, false),
        "f9" => (VK_F9, false),
        "f10" => (VK_F10, false),
        "f11" => (VK_F11, false),
        "f12" => (VK_F12, false),
        _ => {
            let mut chars = name.trim().chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                if ch.is_ascii_alphanumeric() {
                    (VIRTUAL_KEY(ch.to_ascii_uppercase() as u16), false)
                } else {
                    let scan = unsafe { VkKeyScanW(ch as u16) };
                    if scan == -1 {
                        bail!("Unknown key '{name}'");
                    }
                    (VIRTUAL_KEY((scan & 0xFF) as u16), false)
                }
            } else {
                bail!("Unknown key '{name}'");
            }
        }
    };
    Ok(res)
}

pub fn validate_hotkey(keys: &[String]) -> Result<()> {
    if keys.is_empty() {
        bail!("hotkey keys array must not be empty");
    }
    for key in keys {
        parse_key(key)?;
    }
    Ok(())
}

pub fn send_hotkey(keys: &[String]) -> Result<()> {
    if keys.is_empty() {
        bail!("hotkey keys array must not be empty");
    }
    let parsed: Vec<(VIRTUAL_KEY, bool)> =
        keys.iter().map(|k| parse_key(k)).collect::<Result<Vec<_>>>()?;

    let down_inputs: Vec<INPUT> = parsed
        .iter()
        .map(|&(vk, ext)| vk_input(vk, false, ext))
        .collect();
    send_inputs(&down_inputs)?;

    std::thread::sleep(Duration::from_millis(20));

    let up_inputs: Vec<INPUT> = parsed
        .iter()
        .rev()
        .map(|&(vk, ext)| vk_input(vk, true, ext))
        .collect();
    send_inputs(&up_inputs)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_keys() {
        assert_eq!(parse_key("Control").unwrap(), (VK_CONTROL, false));
        assert_eq!(parse_key("ctrl").unwrap(), (VK_CONTROL, false));
        assert_eq!(parse_key("Enter").unwrap(), (VK_RETURN, false));
        assert_eq!(parse_key("F4").unwrap(), (VK_F4, false));
        assert_eq!(parse_key("Delete").unwrap(), (VK_DELETE, true));
        assert_eq!(parse_key("a").unwrap().0, VIRTUAL_KEY(b'A' as u16));
        assert!(parse_key("UnknownKeyName").is_err());
    }

    #[test]
    fn test_mouse_button_parse() {
        assert!(matches!(MouseButton::parse(None).unwrap(), MouseButton::Left));
        assert!(matches!(MouseButton::parse(Some("RIGHT")).unwrap(), MouseButton::Right));
        assert!(matches!(MouseButton::parse(Some("middle")).unwrap(), MouseButton::Middle));
        assert!(MouseButton::parse(Some("side")).is_err());
    }

    #[test]
    fn test_viewport_bounds_check() {
        assert!(ensure_in_viewport(100, 100, 2880, 1704, false).is_ok());
        let err = ensure_in_viewport(2538, 6737, 2880, 1704, false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("outside window viewport"));
        assert!(ensure_in_viewport(2538, 6737, 2880, 1704, true).is_ok());
    }
}
