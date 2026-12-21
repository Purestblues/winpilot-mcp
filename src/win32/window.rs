use anyhow::{anyhow, bail, Result};
use serde::Serialize;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    CloseHandle, SetLastError, BOOL, HWND, LPARAM, RECT, WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, TerminateProcess, PROCESS_TERMINATE,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowLongW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, PostMessageW, SetForegroundWindow, ShowWindow, GWL_EXSTYLE,
    SW_RESTORE, WM_CLOSE, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

#[derive(Debug, Clone, Serialize)]
pub struct WindowInfo {
    pub handle: String,
    pub title: String,
    pub pid: u32,
    /// Physical pixel bounds [x, y, width, height] from GetWindowRect
    pub rect: [i32; 4],
    pub is_focused: bool,
    pub is_minimized: bool,
    #[serde(skip)]
    pub hwnd_raw: isize,
}

#[derive(Debug, Serialize)]
pub struct CloseResult {
    pub status: &'static str,
    pub handle: String,
    pub title: String,
    pub pid: u32,
    pub method: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Enable Per-Monitor DPI Awareness v2 so GetWindowRect, PrintWindow, UIA, and SendInput
/// all operate in consistent physical screen pixels.
pub fn init_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn format_hwnd(hwnd: HWND) -> String {
    format!("0x{:08X}", hwnd.0 as usize)
}

fn read_window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = GetWindowTextW(hwnd, &mut buf);
        if copied <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..copied as usize])
    }
}

fn read_window_class(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 256];
        let len = GetClassNameW(hwnd, &mut buf);
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    unsafe {
        let mut cloaked: u32 = 0;
        let hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        hr.is_ok() && cloaked != 0
    }
}

fn is_system_or_ime_window(hwnd: HWND, title: &str) -> bool {
    unsafe {
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let is_app_window = (ex_style & WS_EX_APPWINDOW.0) != 0;
        let is_tool_or_noactivate =
            (ex_style & WS_EX_TOOLWINDOW.0) != 0 || (ex_style & WS_EX_NOACTIVATE.0) != 0;
        if is_tool_or_noactivate && !is_app_window {
            return true;
        }
    }

    let cls = read_window_class(hwnd).to_ascii_lowercase();
    if cls == "ime" || cls == "msctfime ui" || cls.contains("imecaret") {
        return true;
    }

    let t_lower = title.to_ascii_lowercase();
    if t_lower.contains("imecaretstate") || t_lower == "msctfime ui" || t_lower == "default ime" {
        return true;
    }

    false
}

fn inspect_hwnd(hwnd: HWND, fg_hwnd: HWND, include_system: bool) -> Option<WindowInfo> {
    unsafe {
        if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        if is_window_cloaked(hwnd) {
            return None;
        }
        let title = read_window_title(hwnd);
        if title.trim().is_empty() {
            return None;
        }
        if !include_system && is_system_or_ime_window(hwnd, &title) {
            return None;
        }
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return None;
        }
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w <= 0 || h <= 0 {
            return None;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));

        Some(WindowInfo {
            handle: format_hwnd(hwnd),
            title,
            pid,
            rect: [rc.left, rc.top, w, h],
            is_focused: hwnd == fg_hwnd,
            is_minimized: IsIconic(hwnd).as_bool(),
            hwnd_raw: hwnd.0 as isize,
        })
    }
}

struct EnumState {
    fg_hwnd: HWND,
    include_system: bool,
    windows: Vec<WindowInfo>,
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = &mut *(lparam.0 as *mut EnumState);
    if let Some(info) = inspect_hwnd(hwnd, state.fg_hwnd, state.include_system) {
        state.windows.push(info);
    }
    BOOL(1)
}

pub fn list_windows(filter_title: Option<&str>, include_system: bool) -> Result<Vec<WindowInfo>> {
    let mut state = EnumState {
        fg_hwnd: unsafe { GetForegroundWindow() },
        include_system,
        windows: Vec::new(),
    };
    unsafe {
        SetLastError(WIN32_ERROR(0));
        if let Err(e) = EnumWindows(
            Some(enum_windows_proc),
            LPARAM(&mut state as *mut EnumState as isize),
        ) {
            // Win32 EnumWindows returns FALSE with LastError=0 when the desktop has 0 windows
            if e.code().0 != 0 {
                return Err(anyhow!("EnumWindows failed: {e}"));
            }
        }
    }

    if let Some(filter) = filter_title.map(str::trim).filter(|s| !s.is_empty()) {
        let q = filter.to_lowercase();
        state
            .windows
            .retain(|w| w.title.to_lowercase().contains(&q));
    }

    Ok(state.windows)
}

fn format_candidates(matches: &[WindowInfo]) -> String {
    matches
        .iter()
        .take(8)
        .map(|w| {
            format!(
                "{{handle: \"{}\", title: \"{}\", pid: {}, focused: {}}}",
                w.handle, w.title, w.pid, w.is_focused
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn select_window_from_list(all: &[WindowInfo], query: &str) -> Result<WindowInfo> {
    let q_lower = query.to_lowercase();

    let exact: Vec<WindowInfo> = all
        .iter()
        .filter(|w| w.title.to_lowercase() == q_lower)
        .cloned()
        .collect();
    if exact.len() == 1 {
        return Ok(exact.into_iter().next().unwrap());
    }
    if exact.len() > 1 {
        bail!(
            "Multiple windows have exact title '{}'. Disambiguate using handle: [{}]",
            query,
            format_candidates(&exact)
        );
    }

    let fuzzy_all: Vec<WindowInfo> = all
        .iter()
        .filter(|w| w.title.to_lowercase().contains(&q_lower))
        .cloned()
        .collect();

    if fuzzy_all.is_empty() {
        let preview: Vec<String> = all
            .iter()
            .filter(|w| !w.is_minimized)
            .take(6)
            .map(|w| format!("\"{}\"", w.title))
            .collect();
        bail!(
            "No visible window matching '{}'. Active non-minimized windows: [{}]",
            query,
            preview.join(", ")
        );
    }

    let fuzzy_active: Vec<WindowInfo> = fuzzy_all
        .iter()
        .filter(|w| !w.is_minimized)
        .cloned()
        .collect();

    if fuzzy_active.is_empty() {
        bail!(
            "Window(s) matching '{}' are currently minimized (is_minimized=true). Pass the exact hex handle to target/restore: [{}]",
            query,
            format_candidates(&fuzzy_all)
        );
    }

    if fuzzy_active.len() > 1 {
        bail!(
            "Multiple windows ({}) match '{}'. Disambiguate by passing the exact hex handle or full title: [{}]",
            fuzzy_active.len(),
            query,
            format_candidates(&fuzzy_active)
        );
    }

    Ok(fuzzy_active.into_iter().next().unwrap())
}

pub fn find_window(window_title: &str) -> Result<WindowInfo> {
    let query = window_title.trim();
    if query.is_empty() {
        bail!("window_title must not be empty");
    }

    let fg_hwnd = unsafe { GetForegroundWindow() };

    // Support direct hex handle lookup e.g. "0x001A05B2"
    if let Some(hex) = query
        .strip_prefix("0x")
        .or_else(|| query.strip_prefix("0X"))
    {
        if let Ok(raw) = usize::from_str_radix(hex, 16) {
            let hwnd = HWND(raw as *mut _);
            if let Some(info) = inspect_hwnd(hwnd, fg_hwnd, true) {
                return Ok(info);
            }
            bail!("Window handle '{query}' is invalid or no longer visible");
        }
    }

    let all = list_windows(None, false)?;
    select_window_from_list(&all, query)
}

pub fn is_window_focused(hwnd: HWND) -> bool {
    unsafe {
        IsWindow(hwnd).as_bool() && !IsIconic(hwnd).as_bool() && GetForegroundWindow() == hwnd
    }
}

pub fn focus_window(hwnd: HWND) -> Result<()> {
    if is_window_focused(hwnd) {
        return Ok(());
    }
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            bail!("Target window handle is no longer valid");
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
        if is_window_focused(hwnd) {
            return Ok(());
        }
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let cur_tid = GetCurrentThreadId();
        let attached =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
    }
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        if is_window_focused(hwnd) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("FOCUS_LOST: Target window did not become foreground within 500ms");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn get_window_rect(hwnd: HWND) -> Result<[i32; 4]> {
    unsafe {
        let mut rc = RECT::default();
        GetWindowRect(hwnd, &mut rc).map_err(|e| anyhow!("GetWindowRect failed: {e}"))?;
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w <= 0 || h <= 0 {
            bail!("Window has invalid dimensions ({w}x{h})");
        }
        Ok([rc.left, rc.top, w, h])
    }
}

pub fn close_window(window_title: &str, force_kill_pid: bool) -> Result<CloseResult> {
    let info = find_window(window_title)?;
    let hwnd = HWND(info.hwnd_raw as *mut _);

    unsafe {
        PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0))
            .map_err(|e| anyhow!("PostMessageW(WM_CLOSE) failed: {e}"))?;
    }

    let poll_steps = if force_kill_pid { 10 } else { 4 };
    for _ in 0..poll_steps {
        std::thread::sleep(Duration::from_millis(50));
        if unsafe { !IsWindow(hwnd).as_bool() } {
            return Ok(CloseResult {
                status: "closed",
                handle: info.handle,
                title: info.title,
                pid: info.pid,
                method: "wm_close",
                note: None,
            });
        }
    }

    if force_kill_pid {
        unsafe {
            let proc_handle = OpenProcess(PROCESS_TERMINATE, false, info.pid)
                .map_err(|e| anyhow!("OpenProcess failed for pid {}: {e}", info.pid))?;
            let term_res = TerminateProcess(proc_handle, 1);
            let _ = CloseHandle(proc_handle);
            term_res.map_err(|e| anyhow!("TerminateProcess failed for pid {}: {e}", info.pid))?;
        }
        return Ok(CloseResult {
            status: "killed",
            handle: info.handle,
            title: info.title,
            pid: info.pid,
            method: "terminate_process",
            note: None,
        });
    }

    Ok(CloseResult {
        status: "close_requested_still_open",
        handle: info.handle,
        title: info.title,
        pid: info.pid,
        method: "wm_close",
        note: Some(
            "WM_CLOSE was sent, but the window is still open (it may have a confirmation/save dialog). Inspect or pass force_kill_pid: true."
                .to_string(),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_win(handle: &str, title: &str, pid: u32, is_minimized: bool) -> WindowInfo {
        WindowInfo {
            handle: handle.to_string(),
            title: title.to_string(),
            pid,
            rect: [0, 0, 800, 600],
            is_focused: false,
            is_minimized,
            hwnd_raw: 0,
        }
    }

    #[test]
    fn test_select_window_disambiguates_multiple_matches() {
        let wins = vec![
            mk_win("0x0001", "Doc1 - Notepad", 100, false),
            mk_win("0x0002", "Doc2 - Notepad", 101, false),
        ];
        let err = select_window_from_list(&wins, "Notepad")
            .unwrap_err()
            .to_string();
        assert!(err.contains("Multiple windows (2) match 'Notepad'"));
        assert!(err.contains("0x0001"));
        assert!(err.contains("0x0002"));

        let ok = select_window_from_list(&wins, "Doc2 - Notepad").unwrap();
        assert_eq!(ok.handle, "0x0002");
    }

    #[test]
    fn test_minimized_windows_excluded_from_fuzzy_match() {
        let wins = vec![
            mk_win("0x0001", "Docs - Chrome", 100, true),
            mk_win("0x0002", "Docs - Edge", 101, false),
        ];
        let ok = select_window_from_list(&wins, "Docs").unwrap();
        assert_eq!(ok.handle, "0x0002");

        let only_min = vec![mk_win("0x0001", "MinimizedApp", 100, true)];
        let err = select_window_from_list(&only_min, "Minimized")
            .unwrap_err()
            .to_string();
        assert!(err.contains("is_minimized=true"));
    }
}
