use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;
use windows::Win32::Foundation::HWND;

use crate::win32::encoder::OutputMode;
use crate::win32::record::{record_window, CaptureBackend, RecordOptions};
use crate::win32::window::{find_window, focus_window};

#[derive(Debug, Deserialize)]
pub struct RecordArgs {
    pub window_title: String,
    #[serde(default = "default_duration_ms")]
    pub duration_ms: u64,
    #[serde(default = "default_fps")]
    pub fps: u32,
    #[serde(default)]
    pub output_mode: OutputMode,
    #[serde(default = "default_filmstrip_frames")]
    pub filmstrip_frames: usize,
    #[serde(default = "default_max_edge")]
    pub max_edge: u32,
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
}

fn default_duration_ms() -> u64 {
    1500
}

fn default_fps() -> u32 {
    30
}

fn default_filmstrip_frames() -> usize {
    9
}

fn default_max_edge() -> u32 {
    1024
}

pub fn run(args: Value) -> Result<String> {
    let parsed: RecordArgs = serde_json::from_value(args)?;
    if parsed.auto_focus {
        let info = find_window(&parsed.window_title)?;
        focus_window(HWND(info.hwnd_raw as *mut _))?;
    }

    let opts = RecordOptions {
        fps: parsed.fps.clamp(5, 60),
        max_edge: parsed.max_edge.clamp(256, 1920),
        crop_region: parsed.crop_region,
        output_mode: parsed.output_mode,
        filmstrip_frames: parsed.filmstrip_frames.clamp(2, 24),
        save_dir: parsed.save_dir,
        save_prefix: parsed.save_prefix,
        backend: parsed.backend,
    };

    let res = record_window(&parsed.window_title, parsed.duration_ms, opts)?;
    Ok(serde_json::to_string(&res)?)
}
