use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

use crate::win32::window::list_windows;

#[derive(Debug, Deserialize, Default)]
pub struct ListWindowsArgs {
    pub filter_title: Option<String>,
    #[serde(default)]
    pub include_system: bool,
}

pub fn run(args: Option<Value>) -> Result<String> {
    let parsed: ListWindowsArgs = match args {
        Some(v) if !v.is_null() => serde_json::from_value(v)?,
        _ => ListWindowsArgs::default(),
    };
    let windows = list_windows(parsed.filter_title.as_deref(), parsed.include_system)?;
    Ok(serde_json::to_string(&windows)?)
}
