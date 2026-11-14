use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;

use crate::win32::capture::{capture_window, CaptureResult};
use crate::win32::input::{
    check_failsafe_corner, click, click_screen_point, drag, scroll, send_hotkey,
    type_text_with_mode, MouseButton, TypeMode,
};
use crate::win32::uia::{hit_test_point, resolve_element_center, HitTestInfo};
use crate::win32::window::{find_window, focus_window, get_window_rect};

#[derive(Debug, Deserialize)]
pub struct ActArgs {
    pub window_title: String,
    #[serde(default = "default_true")]
    pub auto_focus: bool,
    #[serde(default)]
    pub allow_outside: bool,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    pub actions: Vec<Value>,
}

fn default_true() -> bool {
    true
}

fn default_timeout_ms() -> u64 {
    30_000
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Click {
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        #[serde(default)]
        element_path: Option<String>,
        #[serde(default)]
        button: Option<String>,
        #[serde(default)]
        double: bool,
        #[serde(default)]
        allow_outside: Option<bool>,
    },
    Type {
        text: String,
        #[serde(default)]
        type_mode: TypeMode,
    },
    Hotkey {
        keys: Vec<String>,
    },
    Drag {
        from: [f64; 2],
        to: [f64; 2],
        #[serde(default = "default_drag_steps")]
        steps: u32,
        #[serde(default = "default_drag_duration")]
        duration_ms: u64,
        #[serde(default)]
        allow_outside: Option<bool>,
    },
    Scroll {
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        #[serde(default)]
        delta_y: Option<i32>,
        #[serde(default)]
        delta_x: Option<i32>,
        #[serde(default)]
        allow_outside: Option<bool>,
    },
    Wait {
        ms: u64,
    },
    Capture {
        #[serde(default)]
        save_as: Option<String>,
        #[serde(default)]
        save_path: Option<String>,
        #[serde(default)]
        crop_region: Option<[i32; 4]>,
    },
}

fn default_drag_steps() -> u32 {
    12
}

fn default_drag_duration() -> u64 {
    200
}

#[derive(Debug, Serialize)]
struct ClickHitResult {
    action_index: usize,
    point: [i32; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    hit_test: Option<HitTestInfo>,
}

#[derive(Debug, Serialize)]
struct ActSummary {
    status: &'static str,
    window: String,
    executed: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    hit_tests: Vec<ClickHitResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    captures: Vec<CaptureResult>,
}

fn validate_actions(raw_actions: Vec<Value>) -> Result<Vec<Action>> {
    if raw_actions.is_empty() {
        bail!("actions array must not be empty");
    }

    let mut validated = Vec::with_capacity(raw_actions.len());
    for (idx, val) in raw_actions.into_iter().enumerate() {
        if !val.is_object() {
            bail!("actions[{idx}]: expected an action object");
        }
        let action: Action = serde_json::from_value(val).map_err(|e| {
            let msg = e.to_string();
            if msg.contains("unknown variant") || msg.contains("missing field `type`") {
                anyhow::anyhow!("actions[{idx}].type: {msg}")
            } else {
                anyhow::anyhow!("actions[{idx}]: {msg}")
            }
        })?;

        match &action {
            Action::Click {
                x,
                y,
                element_path,
                button,
                ..
            } => {
                let has_path = element_path.as_deref().is_some_and(|s| !s.trim().is_empty());
                if !has_path {
                    match (x, y) {
                        (Some(xv), Some(yv)) if xv.is_finite() && yv.is_finite() => {}
                        _ => {
                            bail!("actions[{idx}]: click requires finite x and y, or element_path");
                        }
                    }
                }
                MouseButton::parse(button.as_deref())
                    .map_err(|e| anyhow::anyhow!("actions[{idx}].button: {e}"))?;
            }
            Action::Hotkey { keys } => {
                if keys.is_empty() {
                    bail!("actions[{idx}].keys: must contain at least one key");
                }
            }
            Action::Drag { from, to, .. } => {
                if !from[0].is_finite()
                    || !from[1].is_finite()
                    || !to[0].is_finite()
                    || !to[1].is_finite()
                {
                    bail!("actions[{idx}]: drag coordinates must be finite numbers");
                }
            }
            Action::Scroll {
                delta_y, delta_x, ..
            } => {
                if delta_y.unwrap_or(0) == 0 && delta_x.unwrap_or(0) == 0 {
                    bail!("actions[{idx}]: scroll requires non-zero delta_y or delta_x");
                }
            }
            _ => {}
        }

        validated.push(action);
    }
    Ok(validated)
}

pub fn run(args: Value) -> Result<String> {
    let parsed: ActArgs = serde_json::from_value(args)?;
    let actions = validate_actions(parsed.actions)?;

    let info = find_window(&parsed.window_title)?;
    let hwnd = HWND(info.hwnd_raw as *mut _);

    if parsed.auto_focus {
        focus_window(hwnd)?;
    }

    let timeout = Duration::from_millis(parsed.timeout_ms.clamp(500, 120_000));
    let start = Instant::now();
    let mut last_target: Option<(i32, i32)> = None;
    let mut executed = 0usize;
    let mut hit_tests = Vec::new();
    let mut captures = Vec::new();

    for (idx, action) in actions.iter().enumerate() {
        if start.elapsed() > timeout {
            bail!(
                "Batch execution timed out after {}ms at actions[{idx}]/{}",
                timeout.as_millis(),
                actions.len()
            );
        }
        if idx > 0 {
            check_failsafe_corner(last_target)?;
        }

        match action {
            Action::Click {
                x,
                y,
                element_path,
                button,
                double,
                allow_outside,
            } => {
                let btn = MouseButton::parse(button.as_deref())?;
                let allow_out = allow_outside.unwrap_or(parsed.allow_outside);
                let win_rect = get_window_rect(hwnd)?;
                let (sx, sy, rx, ry) = if let Some(ep) = element_path.as_deref().filter(|s| !s.trim().is_empty()) {
                    let (rx, ry) = resolve_element_center(hwnd, win_rect, ep)
                        .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
                    let sx = win_rect[0] + rx;
                    let sy = win_rect[1] + ry;
                    click_screen_point(sx, sy, btn, *double)
                        .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
                    (sx, sy, rx, ry)
                } else {
                    click(
                        hwnd,
                        x.unwrap_or(0.0),
                        y.unwrap_or(0.0),
                        btn,
                        *double,
                        allow_out,
                    )
                    .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?
                };
                last_target = Some((sx, sy));
                let hit = hit_test_point(sx, sy, win_rect[0], win_rect[1]);
                hit_tests.push(ClickHitResult {
                    action_index: idx,
                    point: [rx, ry],
                    hit_test: hit,
                });
            }
            Action::Type { text, type_mode } => {
                type_text_with_mode(hwnd, text, *type_mode)
                    .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
            }
            Action::Hotkey { keys } => {
                send_hotkey(keys).map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
            }
            Action::Drag {
                from,
                to,
                steps,
                duration_ms,
                allow_outside,
            } => {
                let allow_out = allow_outside.unwrap_or(parsed.allow_outside);
                let target = drag(hwnd, *from, *to, *steps, *duration_ms, allow_out)
                    .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
                last_target = Some(target);
            }
            Action::Scroll {
                x,
                y,
                delta_y,
                delta_x,
                allow_outside,
            } => {
                let allow_out = allow_outside.unwrap_or(parsed.allow_outside);
                if let Some(target) = scroll(hwnd, *x, *y, *delta_y, *delta_x, allow_out)
                    .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?
                {
                    last_target = Some(target);
                }
            }
            Action::Wait { ms } => {
                let remaining = timeout.saturating_sub(start.elapsed());
                let sleep_for = Duration::from_millis((*ms).min(30_000)).min(remaining);
                std::thread::sleep(sleep_for);
            }
            Action::Capture {
                save_as,
                save_path,
                crop_region,
            } => {
                let path = save_as.as_deref().or(save_path.as_deref());
                let cap = capture_window(&info.handle, path, *crop_region)
                    .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
                captures.push(cap);
            }
        }

        executed += 1;
    }

    let summary = ActSummary {
        status: "ok",
        window: info.title,
        executed,
        hit_tests,
        captures,
    };
    Ok(serde_json::to_string(&summary)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_validate_actions_reports_index() {
        let bad = vec![
            json!({"type": "type", "text": "hello"}),
            json!({"type": "bogus"}),
        ];
        let err = validate_actions(bad).unwrap_err().to_string();
        assert!(err.starts_with("actions[1].type:"), "unexpected err: {err}");

        let missing = vec![json!({"type": "type"})];
        let err2 = validate_actions(missing).unwrap_err().to_string();
        assert!(err2.starts_with("actions[0]:"), "unexpected err: {err2}");
        assert!(err2.contains("missing field `text`"));

        let bad_click = vec![json!({"type": "click"})];
        let err3 = validate_actions(bad_click).unwrap_err().to_string();
        assert!(err3.starts_with("actions[0]:"), "unexpected err: {err3}");
    }
}
