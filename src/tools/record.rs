use anyhow::Result;
use serde::Deserialize;
use serde_json::{json, Value};
use windows::Win32::Foundation::HWND;

use crate::capability::{resolve_output_routing, OutputRouting};
use crate::probe_video::{ensure_probe_video_file, probe_video_uri, PROBE_CHALLENGE_PROMPT};
use crate::win32::capture::normalize_path_string;
use crate::win32::encoder::{OutputMode, QualityPreset};
use crate::win32::record::{record_window, CaptureBackend, RecordOptions};
use crate::win32::window::{find_window, focus_window};

#[derive(Debug, Deserialize)]
pub struct RecordArgs {
    pub window_title: String,
    #[serde(default = "default_duration_ms")]
    pub duration_ms: u64,
    #[serde(default)]
    pub quality: QualityPreset,
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default)]
    pub output_mode: OutputMode,
    #[serde(default = "default_filmstrip_frames")]
    pub filmstrip_frames: usize,
    #[serde(default)]
    pub max_edge: Option<u32>,
    #[serde(default)]
    pub crop_region: Option<[i32; 4]>,
    #[serde(default)]
    pub save_dir: Option<String>,
    #[serde(default)]
    pub save_prefix: Option<String>,
    #[serde(default)]
    pub backend: CaptureBackend,
    #[serde(default)]
    pub auto_focus: bool,
    #[serde(default)]
    pub model_video_support: Option<bool>,
}

fn default_duration_ms() -> u64 {
    1500
}

fn default_filmstrip_frames() -> usize {
    9
}

pub fn run(args: Value) -> Result<String> {
    let parsed: RecordArgs = serde_json::from_value(args)?;

    let (resolved_mode, capability) =
        match resolve_output_routing(parsed.output_mode, parsed.model_video_support) {
            OutputRouting::Resolved { mode, capability } => (mode, capability),
            OutputRouting::ProbeRequired => {
                let (probe_path, size_bytes) = ensure_probe_video_file()?;
                let path_str = normalize_path_string(&probe_path);
                let uri = probe_video_uri(&probe_path);
                let payload = json!({
                    "status": "probe_required",
                    "probe_video_path": path_str,
                    "probe_video_uri": uri,
                    "mime_type": "video/mp4",
                    "size_bytes": size_bytes,
                    "challenge": PROBE_CHALLENGE_PROMPT,
                    "note": "Model video modality is undeclared and unverified. Read `probe_video_path` and call `gui_probe_video` to verify support (or call `gui_probe_video` with `delivery: 'both'` for MCP EmbeddedResource, or pass `model_video_support` if already known)."
                });
                return Ok(serde_json::to_string(&payload)?);
            }
        };

    if parsed.auto_focus {
        let info = find_window(&parsed.window_title)?;
        focus_window(HWND(info.hwnd_raw as *mut _))?;
    }

    let fps = parsed
        .fps
        .unwrap_or_else(|| parsed.quality.default_fps())
        .clamp(5, 60);
    let max_edge = parsed
        .max_edge
        .unwrap_or_else(|| parsed.quality.default_max_edge())
        .clamp(256, 1920);

    let opts = RecordOptions {
        fps,
        max_edge,
        quality: parsed.quality,
        crop_region: parsed.crop_region,
        output_mode: resolved_mode,
        filmstrip_frames: parsed.filmstrip_frames.clamp(2, 24),
        save_dir: parsed.save_dir,
        save_prefix: parsed.save_prefix,
        backend: parsed.backend,
    };

    let mut res = record_window(&parsed.window_title, parsed.duration_ms, opts)?;
    if parsed.output_mode == OutputMode::Auto {
        let routing_note = match resolved_mode {
            OutputMode::Mp4 => format!(
                "Auto-routed to H.264 MP4 (video supported via {})",
                capability.source_label()
            ),
            OutputMode::Filmstrip => format!(
                "Degraded to filmstrip sequential screenshots (video unsupported via {})",
                capability.source_label()
            ),
            other => format!("Resolved output_mode={other:?}"),
        };
        res.notes.push(routing_note);
    }
    Ok(serde_json::to_string(&res)?)
}
