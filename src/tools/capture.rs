use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

use crate::win32::capture::capture_window;

#[derive(Debug, Deserialize)]
pub struct CaptureArgs {
    pub window_title: String,
    pub save_path: Option<String>,
    pub crop_region: Option<[i32; 4]>,
}

pub fn run(args: Value) -> Result<String> {
    let parsed: CaptureArgs = serde_json::from_value(args)?;
    let res = capture_window(
        &parsed.window_title,
        parsed.save_path.as_deref(),
        parsed.crop_region,
    )?;
    Ok(serde_json::to_string(&res)?)
}
