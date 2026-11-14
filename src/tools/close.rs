use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

use crate::win32::window::close_window;

#[derive(Debug, Deserialize)]
pub struct CloseWindowArgs {
    pub window_title: String,
    #[serde(default)]
    pub force_kill_pid: bool,
}

pub fn run(args: Value) -> Result<String> {
    let parsed: CloseWindowArgs = serde_json::from_value(args)?;
    let res = close_window(&parsed.window_title, parsed.force_kill_pid)?;
    Ok(serde_json::to_string(&res)?)
}
