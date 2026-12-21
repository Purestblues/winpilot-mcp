use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;

use crate::capability::{resolve_output_routing, OutputRouting};
use crate::mcp::protocol::{ContentBlock, ToolCallResult};
use crate::probe_video::{ensure_probe_video_file, probe_video_uri, PROBE_CHALLENGE_PROMPT};
use crate::tools::capture::append_image;
use crate::win32::capture::{
    capture_window, default_max_edge, normalize_path_string, validate_capture_options,
    CaptureDelivery, CaptureResult,
};
use crate::win32::encoder::{OutputMode, QualityPreset, RecordResult};
use crate::win32::input::{
    check_failsafe_corner, click, click_screen_point, drag, hover, move_mouse, scroll, send_hotkey,
    type_text_with_mode, validate_hotkey, MouseButton, TypeMode,
};
use crate::win32::record::{CaptureBackend, RecordOptions, RecordingSession};
use crate::win32::uia::{
    action_error, inspect_window, ElementState, GuiActionError, HitTestInfo, TargetSelector,
    UiaSession,
};
use crate::win32::window::{find_window, focus_window, get_window_rect, is_window_focused};

#[derive(Debug, Deserialize)]
pub struct BatchRecordConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub quality: QualityPreset,
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default = "default_pre_roll_ms")]
    pub pre_roll_ms: u64,
    #[serde(default = "default_post_roll_ms")]
    pub post_roll_ms: u64,
    #[serde(default)]
    pub max_edge: Option<u32>,
    #[serde(default)]
    pub crop_region: Option<[i32; 4]>,
    #[serde(default)]
    pub output_mode: OutputMode,
    #[serde(default = "default_filmstrip_frames")]
    pub filmstrip_frames: usize,
    #[serde(default)]
    pub save_dir: Option<String>,
    #[serde(default)]
    pub save_prefix: Option<String>,
    #[serde(default)]
    pub backend: CaptureBackend,
    #[serde(default)]
    pub model_video_support: Option<bool>,
}

impl BatchRecordConfig {
    fn to_record_options(&self, resolved_mode: OutputMode) -> RecordOptions {
        RecordOptions {
            fps: self
                .fps
                .unwrap_or_else(|| self.quality.default_fps())
                .clamp(5, 60),
            max_edge: self
                .max_edge
                .unwrap_or_else(|| self.quality.default_max_edge())
                .clamp(256, 1920),
            quality: self.quality,
            crop_region: self.crop_region,
            output_mode: resolved_mode,
            filmstrip_frames: self.filmstrip_frames.clamp(2, 24),
            save_dir: self.save_dir.clone(),
            save_prefix: self.save_prefix.clone(),
            backend: self.backend,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ActArgs {
    pub window_title: String,
    #[serde(default = "default_true")]
    pub auto_focus: bool,
    #[serde(default)]
    pub allow_outside: bool,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub model_video_support: Option<bool>,
    #[serde(default)]
    pub record: Option<BatchRecordConfig>,
    #[serde(default)]
    pub observe: Option<ObserveOptions>,
    pub actions: Vec<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ObserveOptions {
    pub tree: bool,
    pub screenshot: bool,
    pub delivery: CaptureDelivery,
    pub max_edge: u32,
    pub budget: usize,
    pub max_depth: usize,
}

impl Default for ObserveOptions {
    fn default() -> Self {
        Self {
            tree: true,
            screenshot: false,
            delivery: CaptureDelivery::File,
            max_edge: default_max_edge(),
            budget: 600,
            max_depth: 4,
        }
    }
}

#[derive(Debug, Serialize)]
struct Observation {
    #[serde(skip_serializing_if = "Option::is_none")]
    tree: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    capture: Option<CaptureResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    errors: Vec<String>,
}

fn observe_window(
    handle: &str,
    options: &ObserveOptions,
    images: &mut Vec<ContentBlock>,
) -> Observation {
    let mut observation = Observation {
        tree: None,
        capture: None,
        errors: Vec::new(),
    };
    if options.tree {
        match inspect_window(handle, options.max_depth, options.budget, None, false, true) {
            Ok(tree) => observation.tree = Some(tree),
            Err(e) => observation.errors.push(format!("inspect: {e}")),
        }
    }
    if options.screenshot {
        match capture_window(handle, None, None, options.delivery, options.max_edge) {
            Ok(mut capture) => {
                append_image(&mut capture, images);
                observation.capture = Some(capture);
            }
            Err(e) => observation.errors.push(format!("capture: {e}")),
        }
    }
    observation
}

fn default_wait_timeout_ms() -> u64 {
    3000
}

fn default_true() -> bool {
    true
}

fn default_timeout_ms() -> u64 {
    30_000
}

fn default_pre_roll_ms() -> u64 {
    50
}

fn default_post_roll_ms() -> u64 {
    600
}

fn default_filmstrip_frames() -> usize {
    9
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Click {
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        #[serde(default)]
        element_path: Option<String>,
        #[serde(default)]
        target: Option<TargetSelector>,
        #[serde(default)]
        button: Option<String>,
        #[serde(default)]
        double: bool,
        #[serde(default)]
        allow_outside: Option<bool>,
    },
    Hover {
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        #[serde(default)]
        element_path: Option<String>,
        #[serde(default)]
        target: Option<TargetSelector>,
        #[serde(default)]
        allow_outside: Option<bool>,
    },
    Fill {
        target: TargetSelector,
        text: String,
    },
    SetChecked {
        target: TargetSelector,
        checked: bool,
    },
    WaitFor {
        target: TargetSelector,
        state: ElementState,
        #[serde(default)]
        text: Option<String>,
        #[serde(default = "default_wait_timeout_ms")]
        timeout_ms: u64,
    },
    Assert {
        target: TargetSelector,
        state: ElementState,
        #[serde(default)]
        text: Option<String>,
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
        #[serde(default)]
        delivery: CaptureDelivery,
        #[serde(default = "default_max_edge")]
        max_edge: u32,
    },
    RecordStart {
        #[serde(default)]
        quality: QualityPreset,
        #[serde(default)]
        fps: Option<u32>,
        #[serde(default)]
        max_edge: Option<u32>,
        #[serde(default)]
        crop_region: Option<[i32; 4]>,
        #[serde(default)]
        output_mode: OutputMode,
        #[serde(default = "default_filmstrip_frames")]
        filmstrip_frames: usize,
        #[serde(default)]
        save_dir: Option<String>,
        #[serde(default)]
        save_prefix: Option<String>,
        #[serde(default)]
        backend: CaptureBackend,
        #[serde(default)]
        model_video_support: Option<bool>,
    },
    RecordStop {
        #[serde(default)]
        post_roll_ms: u64,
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
    handle: String,
    executed: usize,
    elapsed_ms: u128,
    #[serde(skip_serializing_if = "Option::is_none")]
    failed_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<GuiActionError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    observation: Option<Observation>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    hit_tests: Vec<ClickHitResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    captures: Vec<CaptureResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recording: Option<RecordResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    recordings: Vec<RecordResult>,
}

fn validate_point_target(
    idx: usize,
    kind: &str,
    x: &Option<f64>,
    y: &Option<f64>,
    element_path: &Option<String>,
    target: &Option<TargetSelector>,
) -> Result<()> {
    if let Some(target) = target {
        target
            .validate()
            .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
        if element_path.is_some() || x.is_some() || y.is_some() {
            bail!("actions[{idx}]: target cannot be combined with element_path or x/y");
        }
        return Ok(());
    }
    let has_path = element_path
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    if has_path && (x.is_some() || y.is_some()) {
        bail!("actions[{idx}]: element_path cannot be combined with x/y");
    }
    if !has_path {
        match (x, y) {
            (Some(xv), Some(yv)) if xv.is_finite() && yv.is_finite() => {}
            _ => {
                bail!("actions[{idx}]: {kind} requires finite x and y, or element_path");
            }
        }
    }
    Ok(())
}

fn validate_actions(raw_actions: Vec<Value>, has_batch_record: bool) -> Result<Vec<Action>> {
    if raw_actions.is_empty() {
        bail!("actions array must not be empty");
    }

    let mut validated = Vec::with_capacity(raw_actions.len());
    let mut active_recording = false;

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
                target,
                button,
                ..
            } => {
                validate_point_target(idx, "click", x, y, element_path, target)?;
                MouseButton::parse(button.as_deref())
                    .map_err(|e| anyhow::anyhow!("actions[{idx}].button: {e}"))?;
            }
            Action::Hover {
                x,
                y,
                element_path,
                target,
                ..
            } => {
                validate_point_target(idx, "hover", x, y, element_path, target)?;
            }
            Action::Fill { target, .. } | Action::SetChecked { target, .. } => {
                target
                    .validate()
                    .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
            }
            Action::WaitFor {
                target,
                state,
                text,
                ..
            }
            | Action::Assert {
                target,
                state,
                text,
            } => {
                target
                    .validate()
                    .and_then(|_| state.validate(text.as_deref()))
                    .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
                if let Action::WaitFor { timeout_ms, .. } = &action {
                    if *timeout_ms == 0 || *timeout_ms > 120_000 {
                        bail!("actions[{idx}].timeout_ms: must be 1..120000");
                    }
                }
            }
            Action::Hotkey { keys } => {
                validate_hotkey(keys).map_err(|e| anyhow::anyhow!("actions[{idx}].keys: {e}"))?;
            }
            Action::Capture {
                crop_region,
                delivery,
                max_edge,
                save_as,
                save_path,
            } => {
                validate_capture_options(
                    *delivery,
                    *max_edge,
                    save_as.as_deref().or(save_path.as_deref()),
                )
                .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
                if crop_region.is_some_and(|[_, _, w, h]| w <= 0 || h <= 0) {
                    bail!("actions[{idx}].crop_region: width and height must be positive");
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
            Action::RecordStart { crop_region, .. } => {
                if has_batch_record {
                    bail!("actions[{idx}]: cannot mix record_start with batch-level record config");
                }
                if active_recording {
                    bail!(
                        "actions[{idx}]: record_start called while a recording is already active"
                    );
                }
                if let Some([_, _, cw, ch]) = crop_region {
                    if *cw <= 0 || *ch <= 0 {
                        bail!("actions[{idx}].crop_region: width and height must be positive");
                    }
                }
                active_recording = true;
            }
            Action::RecordStop { .. } => {
                if has_batch_record {
                    bail!("actions[{idx}]: cannot mix record_stop with batch-level record config");
                }
                if !active_recording {
                    bail!("actions[{idx}]: record_stop called without an active record_start");
                }
                active_recording = false;
            }
            _ => {}
        }

        validated.push(action);
    }

    if active_recording {
        bail!("actions: unclosed record_start without matching record_stop");
    }

    Ok(validated)
}

fn execute_pointer_target<F>(
    idx: usize,
    hwnd: HWND,
    x: Option<f64>,
    y: Option<f64>,
    center: Option<(i32, i32)>,
    allow_outside: bool,
    on_screen_point: F,
    on_relative_coords: impl FnOnce(HWND, f64, f64, bool) -> Result<(i32, i32, i32, i32)>,
) -> Result<(i32, i32, i32, i32, [i32; 4])>
where
    F: FnOnce(i32, i32) -> Result<()>,
{
    let win_rect = get_window_rect(hwnd)?;
    let (sx, sy, rx, ry) = if let Some((rx, ry)) = center {
        let sx = win_rect[0] + rx;
        let sy = win_rect[1] + ry;
        on_screen_point(sx, sy).map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
        (sx, sy, rx, ry)
    } else {
        on_relative_coords(hwnd, x.unwrap_or(0.0), y.unwrap_or(0.0), allow_outside)
            .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?
    };
    Ok((sx, sy, rx, ry, win_rect))
}

fn build_probe_required_json() -> Result<String> {
    let (probe_path, size_bytes) = ensure_probe_video_file()?;
    let path_str = normalize_path_string(&probe_path);
    let uri = probe_video_uri(&probe_path);
    let payload = json!({
        "status": "probe_required",
        "executed": 0,
        "probe_video_path": path_str,
        "probe_video_uri": uri,
        "mime_type": "video/mp4",
        "size_bytes": size_bytes,
        "challenge": PROBE_CHALLENGE_PROMPT,
        "note": "No GUI actions were executed yet. Model video modality is undeclared and unverified; read `probe_video_path` and call `gui_probe_video` first (or pass `model_video_support: true/false`)."
    });
    Ok(serde_json::to_string(&payload)?)
}

fn session(uia: &mut Option<UiaSession>) -> Result<&UiaSession> {
    if uia.is_none() {
        *uia = Some(UiaSession::new()?);
    }
    Ok(uia.as_ref().unwrap())
}

fn pointer_center(
    hwnd: HWND,
    path: Option<&str>,
    target: Option<&TargetSelector>,
    uia: &mut Option<UiaSession>,
) -> Result<Option<(i32, i32)>> {
    if let Some(target) = target {
        return session(uia)?.center(hwnd, target).map(Some);
    }
    path.filter(|s| !s.trim().is_empty())
        .map(|path| session(uia)?.path_center(hwnd, path))
        .transpose()
}

fn poll_until(deadline: Instant, mut check: impl FnMut() -> Result<bool>) -> Result<bool> {
    let mut interval = Duration::from_millis(30);
    while Instant::now() < deadline {
        if check()? {
            return Ok(Instant::now() <= deadline);
        }
        std::thread::sleep(interval.min(deadline.saturating_duration_since(Instant::now())));
        interval = (interval * 2).min(Duration::from_millis(150));
    }
    Ok(false)
}

fn structured_error(error: anyhow::Error) -> GuiActionError {
    match error.downcast::<GuiActionError>() {
        Ok(error) => error,
        Err(error) => GuiActionError {
            code: "ACTION_FAILED",
            message: error.to_string(),
            candidates: Vec::new(),
        },
    }
}

pub fn run(args: Value) -> Result<ToolCallResult> {
    let total_start = Instant::now();
    let parsed: ActArgs = serde_json::from_value(args)?;
    if let Some(observe) = &parsed.observe {
        validate_capture_options(observe.delivery, observe.max_edge, None)?;
        if !(100..=8000).contains(&observe.budget) || !(1..=14).contains(&observe.max_depth) {
            bail!("observe requires budget=100..8000 and max_depth=1..14");
        }
    }
    let batch_record_opts = parsed.record.as_ref().filter(|r| r.enabled);
    let actions = validate_actions(parsed.actions, batch_record_opts.is_some())?;

    // Preflight capability routing before focusing or sending any GUI input
    let resolved_batch_mode = if let Some(cfg) = batch_record_opts {
        let per_call = cfg.model_video_support.or(parsed.model_video_support);
        match resolve_output_routing(cfg.output_mode, per_call) {
            OutputRouting::Resolved { mode, .. } => Some(mode),
            OutputRouting::ProbeRequired => {
                return build_probe_required_json().map(ToolCallResult::text)
            }
        }
    } else {
        None
    };

    for action in &actions {
        if let Action::RecordStart {
            output_mode,
            model_video_support,
            ..
        } = action
        {
            let per_call = (*model_video_support).or(parsed.model_video_support);
            if matches!(
                resolve_output_routing(*output_mode, per_call),
                OutputRouting::ProbeRequired
            ) {
                return build_probe_required_json().map(ToolCallResult::text);
            }
        }
    }

    let info = find_window(&parsed.window_title)?;
    let hwnd = HWND(info.hwnd_raw as *mut _);

    if parsed.auto_focus {
        focus_window(hwnd)?;
    }

    let timeout = Duration::from_millis(parsed.timeout_ms.clamp(500, 120_000));
    let start = Instant::now();

    let mut batch_session =
        if let (Some(cfg), Some(mode)) = (batch_record_opts, resolved_batch_mode) {
            let sess = RecordingSession::start(hwnd, cfg.to_record_options(mode))?;
            if cfg.pre_roll_ms > 0 {
                let pre = Duration::from_millis(cfg.pre_roll_ms.min(2000));
                std::thread::sleep(pre);
            }
            Some(sess)
        } else {
            None
        };

    let mut active_session: Option<RecordingSession> = None;
    let mut last_target: Option<(i32, i32)> = None;
    let mut executed = 0usize;
    let mut hit_tests = Vec::new();
    let mut captures = Vec::new();
    let mut images = Vec::new();
    let mut recordings = Vec::new();
    let mut uia = None;
    let mut failure = None;
    let mut failed_index = None;
    let deadline = start + timeout;

    for (idx, action) in actions.iter().enumerate() {
        let result = (|| -> Result<()> {
            if Instant::now() >= deadline {
                return Err(action_error("BATCH_TIMEOUT", "Batch deadline exceeded"));
            }
            if idx > 0 {
                check_failsafe_corner(last_target)?;
            }

            if matches!(action, Action::Type { .. } | Action::Hotkey { .. })
                && !is_window_focused(hwnd)
            {
                return Err(action_error(
                    "FOCUS_LOST",
                    "Target is not foreground; no keyboard input was sent",
                ));
            }
            match action {
                Action::Click {
                    x,
                    y,
                    element_path,
                    target,
                    button,
                    double,
                    allow_outside,
                } => {
                    let btn = MouseButton::parse(button.as_deref())?;
                    let allow_out = allow_outside.unwrap_or(parsed.allow_outside);
                    let (sx, sy, rx, ry, win_rect) = execute_pointer_target(
                        idx,
                        hwnd,
                        *x,
                        *y,
                        pointer_center(hwnd, element_path.as_deref(), target.as_ref(), &mut uia)?,
                        allow_out,
                        |px, py| click_screen_point(px, py, btn, *double),
                        |h, cx, cy, ao| click(h, cx, cy, btn, *double, ao),
                    )?;
                    last_target = Some((sx, sy));
                    let hit = session(&mut uia)
                        .ok()
                        .and_then(|uia| uia.hit_test(sx, sy, win_rect[0], win_rect[1]));
                    hit_tests.push(ClickHitResult {
                        action_index: idx,
                        point: [rx, ry],
                        hit_test: hit,
                    });
                }
                Action::Hover {
                    x,
                    y,
                    element_path,
                    target,
                    allow_outside,
                } => {
                    let allow_out = allow_outside.unwrap_or(parsed.allow_outside);
                    let (sx, sy, rx, ry, win_rect) = execute_pointer_target(
                        idx,
                        hwnd,
                        *x,
                        *y,
                        pointer_center(hwnd, element_path.as_deref(), target.as_ref(), &mut uia)?,
                        allow_out,
                        move_mouse,
                        hover,
                    )?;
                    last_target = Some((sx, sy));
                    let hit = session(&mut uia)
                        .ok()
                        .and_then(|uia| uia.hit_test(sx, sy, win_rect[0], win_rect[1]));
                    hit_tests.push(ClickHitResult {
                        action_index: idx,
                        point: [rx, ry],
                        hit_test: hit,
                    });
                }
                Action::Fill { target, text } => session(&mut uia)?.fill(hwnd, target, text)?,
                Action::SetChecked { target, checked } => {
                    session(&mut uia)?.set_checked(hwnd, target, *checked)?
                }
                Action::WaitFor {
                    target,
                    state,
                    text,
                    timeout_ms,
                } => {
                    let wait_deadline =
                        (Instant::now() + Duration::from_millis(*timeout_ms)).min(deadline);
                    let uia = session(&mut uia)?;
                    if !poll_until(wait_deadline, || {
                        check_failsafe_corner(last_target)?;
                        uia.matches(hwnd, target, *state, text.as_deref())
                    })? {
                        let code = if Instant::now() >= deadline {
                            "BATCH_TIMEOUT"
                        } else {
                            "WAIT_TIMEOUT"
                        };
                        return Err(action_error(
                            code,
                            format!("Condition {state:?} was not met before deadline"),
                        ));
                    }
                }
                Action::Assert {
                    target,
                    state,
                    text,
                } => {
                    if !session(&mut uia)?.matches(hwnd, target, *state, text.as_deref())? {
                        return Err(action_error(
                            "ASSERT_FAILED",
                            format!("Condition {state:?} was not met"),
                        ));
                    }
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
                    delivery,
                    max_edge,
                } => {
                    let path = save_as.as_deref().or(save_path.as_deref());
                    let mut cap =
                        capture_window(&info.handle, path, *crop_region, *delivery, *max_edge)
                            .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
                    append_image(&mut cap, &mut images);
                    captures.push(cap);
                }
                Action::RecordStart {
                    quality,
                    fps,
                    max_edge,
                    crop_region,
                    output_mode,
                    filmstrip_frames,
                    save_dir,
                    save_prefix,
                    backend,
                    model_video_support,
                } => {
                    let per_call = (*model_video_support).or(parsed.model_video_support);
                    let resolved_mode = match resolve_output_routing(*output_mode, per_call) {
                        OutputRouting::Resolved { mode, .. } => mode,
                        OutputRouting::ProbeRequired => OutputMode::Filmstrip,
                    };
                    let opts = RecordOptions {
                        fps: fps.unwrap_or_else(|| quality.default_fps()).clamp(5, 60),
                        max_edge: max_edge
                            .unwrap_or_else(|| quality.default_max_edge())
                            .clamp(256, 1920),
                        quality: *quality,
                        crop_region: *crop_region,
                        output_mode: resolved_mode,
                        filmstrip_frames: (*filmstrip_frames).clamp(2, 24),
                        save_dir: save_dir.clone(),
                        save_prefix: save_prefix.clone(),
                        backend: *backend,
                    };
                    let sess = RecordingSession::start(hwnd, opts)
                        .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
                    active_session = Some(sess);
                }
                Action::RecordStop { post_roll_ms } => {
                    if *post_roll_ms > 0 {
                        let remaining = timeout.saturating_sub(start.elapsed());
                        let sleep_for =
                            Duration::from_millis((*post_roll_ms).min(10_000)).min(remaining);
                        std::thread::sleep(sleep_for);
                    }
                    if let Some(sess) = active_session.take() {
                        let res = sess
                            .stop_and_encode()
                            .map_err(|e| anyhow::anyhow!("actions[{idx}]: {e}"))?;
                        recordings.push(res);
                    }
                }
            }
            Ok(())
        })();
        if !matches!(action, Action::Assert { .. } | Action::Capture { .. }) {
            if let Some(uia) = &uia {
                uia.invalidate();
            }
        }
        match result {
            Ok(()) => executed += 1,
            Err(error) => {
                failure = Some(structured_error(error));
                failed_index = Some(idx);
                break;
            }
        }
    }

    let mut warnings = Vec::new();
    if let Some(sess) = active_session.take() {
        match sess.stop_and_encode() {
            Ok(recording) => recordings.push(recording),
            Err(e) => warnings.push(format!("Incomplete recording: {e}")),
        }
    }
    let recording = if let Some(sess) = batch_session.take() {
        if let Some(cfg) = batch_record_opts {
            if cfg.post_roll_ms > 0 {
                let remaining = timeout.saturating_sub(start.elapsed());
                let sleep_for = Duration::from_millis(cfg.post_roll_ms.min(10_000)).min(remaining);
                std::thread::sleep(sleep_for);
            }
        }
        match sess.stop_and_encode() {
            Ok(recording) => Some(recording),
            Err(e) => {
                if failure.is_none() {
                    failure = Some(structured_error(e));
                } else {
                    warnings.push(format!("Batch recording: {e}"));
                }
                None
            }
        }
    } else {
        None
    };

    let failed = failure.is_some();
    let default_observe = ObserveOptions::default();
    let observation = parsed
        .observe
        .as_ref()
        .or(if failed { Some(&default_observe) } else { None })
        .map(|options| observe_window(&info.handle, options, &mut images));
    let summary = ActSummary {
        status: if failed { "partial" } else { "ok" },
        window: info.title,
        handle: info.handle,
        executed,
        elapsed_ms: total_start.elapsed().as_millis(),
        failed_index,
        error: failure,
        recovery: failed.then_some("Stopped without replay. executed counts completed actions; the failed action may have side effects. Inspect this result before retrying; never replay the whole batch blindly."),
        observation,
        warnings,
        hit_tests,
        captures,
        recording,
        recordings,
    };
    let mut result = ToolCallResult::text(serde_json::to_string(&summary)?);
    result.content.extend(images);
    result.is_error = failed;
    Ok(result)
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
        let err = validate_actions(bad, false).unwrap_err().to_string();
        assert!(err.starts_with("actions[1].type:"), "unexpected err: {err}");

        let missing = vec![json!({"type": "type"})];
        let err2 = validate_actions(missing, false).unwrap_err().to_string();
        assert!(err2.starts_with("actions[0]:"), "unexpected err: {err2}");
        assert!(err2.contains("missing field `text`"));

        let bad_click = vec![json!({"type": "click"})];
        let err3 = validate_actions(bad_click, false).unwrap_err().to_string();
        assert!(err3.starts_with("actions[0]:"), "unexpected err: {err3}");

        let bad_hover = vec![json!({"type": "hover"})];
        let err4 = validate_actions(bad_hover, false).unwrap_err().to_string();
        assert!(err4.starts_with("actions[0]:"), "unexpected err: {err4}");
    }

    #[test]
    fn test_new_actions_preflight() {
        let valid = vec![
            json!({"type":"fill", "target":{"id":"Input"}, "text":""}),
            json!({"type":"set_checked", "target":{"name":"Enable","role":"CheckBox"}, "checked":true}),
            json!({"type":"click", "target":{"name":"Save","role":"Button"}}),
            json!({"type":"wait_for", "target":{"id":"Status"}, "state":"text_contains", "text":"Saved"}),
            json!({"type":"assert", "target":{"id":"Enable"}, "state":"checked"}),
        ];
        assert!(validate_actions(valid, false).is_ok());
        for invalid in [
            json!({"type":"click", "target":{}}),
            json!({"type":"click", "target":{"name":""}}),
            json!({"type":"click", "target":{"role":"Button"}}),
            json!({"type":"click", "target":{"name":"Save"}, "x":0.5,"y":0.5}),
            json!({"type":"click", "target":{"id":"Save"}, "element_path":"/Save"}),
            json!({"type":"fill", "target":{"name":"Name","typo":true}, "text":"a"}),
            json!({"type":"set_checked", "target":{"id":"Enable"}}),
            json!({"type":"wait_for", "target":{"id":"Status"}, "state":"text_contains"}),
            json!({"type":"wait_for", "target":{"id":"Status"}, "state":"visible", "timeout_ms":0}),
            json!({"type":"wait_for", "target":{"id":"Status"}, "state":"visible", "timeout_ms":120001}),
            json!({"type":"assert", "target":{"id":"Status"}, "state":"visible", "text":"ignored"}),
            json!({"type":"hotkey", "keys":["ctrl","UnknownKeyName"]}),
            json!({"type":"capture", "crop_region":[0,0,0,10]}),
            json!({"type":"capture", "max_edge":255}),
            json!({"type":"capture", "max_edge":1025}),
            json!({"type":"capture", "delivery":"inline", "save_as":"x.jpg"}),
            json!({"type":"capture", "delivery":"inline", "save_path":"x.jpg"}),
            json!({"type":"capture", "delivery":"embedded"}),
        ] {
            let error =
                validate_actions(vec![json!({"type":"wait","ms":0}), invalid.clone()], false)
                    .unwrap_err();
            assert!(
                error.to_string().starts_with("actions[1]"),
                "{invalid}: {error}"
            );
        }
    }

    #[test]
    fn test_wait_checks_immediately_and_propagates_errors() {
        let mut calls = 0;
        assert!(poll_until(Instant::now() + Duration::from_secs(1), || {
            calls += 1;
            Ok(true)
        })
        .unwrap());
        assert_eq!(calls, 1);
        assert!(!poll_until(Instant::now(), || panic!("expired wait queried UI")).unwrap());
        assert!(!poll_until(Instant::now() + Duration::from_millis(5), || Ok(false)).unwrap());
        let err = poll_until(Instant::now() + Duration::from_secs(1), || {
            Err(action_error("ELEMENT_AMBIGUOUS", "two controls"))
        })
        .unwrap_err();
        assert_eq!(structured_error(err).code, "ELEMENT_AMBIGUOUS");
    }

    #[test]
    fn test_invalid_observe_and_action_fail_before_window_lookup() {
        for args in [
            json!({"window_title":"", "observe":{"budget":1}, "actions":[{"type":"wait","ms":0}]}),
            json!({"window_title":"", "actions":[{"type":"fill","target":{},"text":"x"}]}),
        ] {
            let error = run(args).unwrap_err().to_string();
            assert!(!error.contains("window_title"), "{error}");
        }
    }

    #[test]
    fn test_validate_record_pairing_and_batch_conflict() {
        let unclosed = vec![json!({"type": "record_start"})];
        assert!(validate_actions(unclosed, false).is_err());

        let orphan_stop = vec![json!({"type": "record_stop"})];
        assert!(validate_actions(orphan_stop, false).is_err());

        let conflict = vec![
            json!({"type": "record_start"}),
            json!({"type": "record_stop"}),
        ];
        assert!(validate_actions(conflict, true).is_err());

        let valid = vec![
            json!({"type": "record_start", "fps": 30}),
            json!({"type": "hover", "x": 0.5, "y": 0.5}),
            json!({"type": "wait", "ms": 200}),
            json!({"type": "record_stop", "post_roll_ms": 100}),
        ];
        assert!(validate_actions(valid, false).is_ok());
    }
}
