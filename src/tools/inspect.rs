use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

use crate::win32::uia::inspect_window;

#[derive(Debug, Deserialize)]
pub struct InspectWindowArgs {
    pub window_title: String,
    #[serde(default = "default_max_depth")]
    pub max_depth: usize,
    #[serde(default = "default_budget")]
    pub budget: usize,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub include_unnamed: bool,
    #[serde(default)]
    pub visible_only: bool,
}

fn default_max_depth() -> usize {
    4
}

fn default_budget() -> usize {
    1500
}

pub fn run(args: Value) -> Result<String> {
    let parsed: InspectWindowArgs = serde_json::from_value(args)?;
    inspect_window(
        &parsed.window_title,
        parsed.max_depth,
        parsed.budget,
        parsed.path.as_deref(),
        parsed.include_unnamed,
        parsed.visible_only,
    )
}
