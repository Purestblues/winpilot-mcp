use anyhow::Result;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::updater::{check_for_updates, download_and_apply_update};

#[derive(Debug, Deserialize)]
pub struct CheckUpdateArgs {
    #[serde(default)]
    pub force_refresh: bool,
    #[serde(default)]
    pub auto_update: bool,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_timeout_ms() -> u64 {
    8000
}

pub fn run(args: Value) -> Result<String> {
    let parsed: CheckUpdateArgs = if args.is_null() {
        serde_json::from_value(json!({}))?
    } else {
        serde_json::from_value(args)?
    };

    let info = check_for_updates(parsed.force_refresh, parsed.timeout_ms)?;
    if parsed.auto_update && info.update_available {
        let applied = download_and_apply_update(&info, parsed.timeout_ms.max(30_000))?;
        let payload = json!({
            "check": info,
            "applied": applied,
        });
        return Ok(serde_json::to_string(&payload)?);
    }

    Ok(serde_json::to_string(&info)?)
}
