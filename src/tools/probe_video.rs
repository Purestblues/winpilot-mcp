use anyhow::Result;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::capability::{
    reset_probed_capability, resolve_video_capability, set_probed_capability, VideoCapability,
};
use crate::mcp::protocol::ToolCallResult;
use crate::probe_video::{
    ensure_probe_video_file, probe_video_uri, verify_probe_observation, EMBEDDED_PROBE_VIDEO,
    PROBE_CHALLENGE_PROMPT,
};
use crate::win32::capture::normalize_path_string;

#[derive(Debug, Clone, Copy, Deserialize, serde::Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProbeDelivery {
    #[default]
    File,
    Embedded,
    Both,
}

#[derive(Debug, Deserialize)]
pub struct ProbeVideoArgs {
    #[serde(default)]
    pub supported: Option<bool>,
    #[serde(default)]
    pub delivery: ProbeDelivery,
    #[serde(default)]
    pub observed_colors: Option<Vec<String>>,
    #[serde(default)]
    pub observed_digits: Option<String>,
    #[serde(default)]
    pub observed_direction: Option<String>,
    #[serde(default)]
    pub observation_summary: Option<String>,
    #[serde(default)]
    pub reset: bool,
}

pub fn run_result(args: Value) -> Result<ToolCallResult> {
    let parsed: ProbeVideoArgs = if args.is_null() {
        serde_json::from_value(json!({}))?
    } else {
        serde_json::from_value(args)?
    };

    if parsed.reset {
        reset_probed_capability();
    }

    // 1. If explicit supported flag submitted, record it immediately.
    if let Some(supported) = parsed.supported {
        set_probed_capability(supported, "explicit_probe_report");
        let payload = json!({
            "status": "verified",
            "video_supported": supported,
            "routing_mode": if supported { "mp4" } else { "filmstrip" },
            "source": "explicit_probe_report"
        });
        return Ok(ToolCallResult::text(serde_json::to_string(&payload)?));
    }

    // 2. If observation answers are submitted, verify temporal comprehension.
    let has_observation = parsed.observed_colors.is_some()
        || parsed.observed_digits.is_some()
        || parsed.observed_direction.is_some()
        || parsed.observation_summary.is_some();

    if has_observation {
        let outcome = verify_probe_observation(
            parsed.observed_colors.as_deref(),
            parsed.observed_digits.as_deref(),
            parsed.observed_direction.as_deref(),
            parsed.observation_summary.as_deref(),
        );
        set_probed_capability(outcome.passed, &outcome.reason);
        let payload = json!({
            "status": "verified",
            "video_supported": outcome.passed,
            "reason": outcome.reason,
            "routing_mode": if outcome.passed { "mp4" } else { "filmstrip" }
        });
        return Ok(ToolCallResult::text(serde_json::to_string(&payload)?));
    }

    // 3. Otherwise, check if modality is already declared or cached.
    let current = resolve_video_capability(None);
    match &current {
        VideoCapability::DeclaredSupported { source } => {
            let payload = json!({
                "status": "already_declared",
                "video_supported": true,
                "source": source,
                "routing_mode": "mp4",
                "note": "Model video modality is already declared; probe test skipped."
            });
            return Ok(ToolCallResult::text(serde_json::to_string(&payload)?));
        }
        VideoCapability::DeclaredUnsupported { source } => {
            let payload = json!({
                "status": "already_declared",
                "video_supported": false,
                "source": source,
                "routing_mode": "filmstrip",
                "note": "Model lacks video modality per declaration; degrading to sequential screenshots."
            });
            return Ok(ToolCallResult::text(serde_json::to_string(&payload)?));
        }
        VideoCapability::ProbedSupported { source } if !parsed.reset => {
            let payload = json!({
                "status": "already_probed",
                "video_supported": true,
                "source": source,
                "routing_mode": "mp4"
            });
            return Ok(ToolCallResult::text(serde_json::to_string(&payload)?));
        }
        VideoCapability::ProbedUnsupported { source } if !parsed.reset => {
            let payload = json!({
                "status": "already_probed",
                "video_supported": false,
                "source": source,
                "routing_mode": "filmstrip"
            });
            return Ok(ToolCallResult::text(serde_json::to_string(&payload)?));
        }
        _ => {}
    }

    // 4. Undeclared & unprobed: materialize embedded probe video and send challenge.
    let (path, size_bytes) = ensure_probe_video_file()?;
    let path_str = normalize_path_string(&path);
    let uri = probe_video_uri(&path);

    let payload = json!({
        "status": "probe_required",
        "video_path": path_str,
        "video_uri": uri,
        "mime_type": "video/mp4",
        "size_bytes": size_bytes,
        "delivery": parsed.delivery,
        "challenge": PROBE_CHALLENGE_PROMPT,
        "fallback_hint": "If reading local MP4 fails, retry gui_probe_video with delivery='embedded' (or 'both'), or report supported=false to degrade to filmstrip screenshots."
    });
    let text = serde_json::to_string(&payload)?;

    match parsed.delivery {
        ProbeDelivery::File => Ok(ToolCallResult::text(text)),
        ProbeDelivery::Embedded | ProbeDelivery::Both => {
            let bytes = if EMBEDDED_PROBE_VIDEO.is_empty() {
                std::fs::read(&path)?
            } else {
                EMBEDDED_PROBE_VIDEO.to_vec()
            };
            Ok(ToolCallResult::text_with_resource(
                text,
                uri,
                "video/mp4",
                &bytes,
            ))
        }
    }
}
