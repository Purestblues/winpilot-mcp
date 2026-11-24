use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};

use crate::win32::capture::default_cache_dir;
use crate::win32::encoder::OutputMode;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum VideoCapability {
    DeclaredSupported { source: String },
    DeclaredUnsupported { source: String },
    ProbedSupported { source: String },
    ProbedUnsupported { source: String },
    Unknown,
}

impl VideoCapability {
    pub fn is_supported(&self) -> Option<bool> {
        match self {
            VideoCapability::DeclaredSupported { .. } | VideoCapability::ProbedSupported { .. } => {
                Some(true)
            }
            VideoCapability::DeclaredUnsupported { .. }
            | VideoCapability::ProbedUnsupported { .. } => Some(false),
            VideoCapability::Unknown => None,
        }
    }

    pub fn source_label(&self) -> &str {
        match self {
            VideoCapability::DeclaredSupported { source }
            | VideoCapability::DeclaredUnsupported { source }
            | VideoCapability::ProbedSupported { source }
            | VideoCapability::ProbedUnsupported { source } => source.as_str(),
            VideoCapability::Unknown => "undeclared",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputRouting {
    Resolved {
        mode: OutputMode,
        capability: VideoCapability,
    },
    ProbeRequired,
}

#[derive(Default)]
struct SessionCapabilityState {
    init_declared: Option<(bool, String)>,
    probed: Option<(bool, String)>,
}

fn session_state() -> &'static RwLock<SessionCapabilityState> {
    static STATE: OnceLock<RwLock<SessionCapabilityState>> = OnceLock::new();
    STATE.get_or_init(|| RwLock::new(SessionCapabilityState::default()))
}

/// Inspect MCP `initialize` params for any client-declared video modality capability.
pub fn record_initialize_declaration(params: Option<&Value>) {
    let Some(p) = params else { return };
    let candidates = [
        ("initialize.capabilities.video", p.pointer("/capabilities/video")),
        (
            "initialize.capabilities.experimental.video",
            p.pointer("/capabilities/experimental/video"),
        ),
        (
            "initialize.capabilities.modalities.video",
            p.pointer("/capabilities/modalities/video"),
        ),
        (
            "initialize.clientInfo.videoSupport",
            p.pointer("/clientInfo/videoSupport"),
        ),
        (
            "initialize.modelCapabilities.video",
            p.pointer("/modelCapabilities/video"),
        ),
    ];

    for (src, val_opt) in candidates {
        if let Some(supported) = val_opt.and_then(parse_bool_or_str) {
            if let Ok(mut guard) = session_state().write() {
                guard.init_declared = Some((supported, src.to_string()));
            }
            return;
        }
    }
}

pub fn set_probed_capability(supported: bool, reason: impl Into<String>) {
    if let Ok(mut guard) = session_state().write() {
        guard.probed = Some((supported, reason.into()));
    }
}

pub fn reset_probed_capability() {
    if let Ok(mut guard) = session_state().write() {
        guard.probed = None;
    }
}

#[cfg(test)]
pub fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(())).lock().unwrap()
}

#[cfg(test)]
pub fn reset_all_session_capability_for_test() {
    if let Ok(mut guard) = session_state().write() {
        guard.init_declared = None;
        guard.probed = None;
    }
}

fn parse_bool_or_str(val: &Value) -> Option<bool> {
    if let Some(b) = val.as_bool() {
        return Some(b);
    }
    if let Some(s) = val.as_str() {
        return parse_capability_str(s);
    }
    None
}

pub fn parse_capability_str(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "supported" | "on" | "enabled" => Some(true),
        "false" | "0" | "no" | "unsupported" | "off" | "disabled" => Some(false),
        _ => None,
    }
}

fn check_env_declaration() -> Option<(bool, String)> {
    for var in ["WINPILOT_VIDEO_CAPABILITY", "WINPILOT_VIDEO_SUPPORT"] {
        if let Ok(val) = std::env::var(var) {
            if let Some(b) = parse_capability_str(&val) {
                return Some((b, format!("env:{var}")));
            }
        }
    }
    None
}

fn config_candidate_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(custom) = std::env::var("WINPILOT_CONFIG_PATH") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            paths.push(PathBuf::from(trimmed));
        }
    }
    paths.push(default_cache_dir().join("winpilot_config.json"));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            paths.push(dir.join("winpilot_config.json"));
        }
    }
    paths
}

fn check_config_declaration() -> Option<(bool, String)> {
    for path in config_candidate_paths() {
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<Value>(&content) else {
            continue;
        };
        for key in ["video_capability", "model_video_support", "video_support"] {
            if let Some(b) = json.get(key).and_then(parse_bool_or_str) {
                return Some((b, format!("config:{}", path.display())));
            }
        }
    }
    None
}

/// Resolve current model's video capability following priority:
/// 1. Explicit per-call declaration (`model_video_support`)
/// 2. MCP `initialize` client declaration
/// 3. Environment variable (`WINPILOT_VIDEO_CAPABILITY` / `WINPILOT_VIDEO_SUPPORT`)
/// 4. Local config file (`winpilot_config.json`)
/// 5. Session live probe cache
/// 6. Unknown (triggers embedded test video probe)
pub fn resolve_video_capability(per_call_declared: Option<bool>) -> VideoCapability {
    if let Some(supported) = per_call_declared {
        return if supported {
            VideoCapability::DeclaredSupported {
                source: "tool_arg:model_video_support".into(),
            }
        } else {
            VideoCapability::DeclaredUnsupported {
                source: "tool_arg:model_video_support".into(),
            }
        };
    }

    if let Ok(guard) = session_state().read() {
        if let Some((supported, ref src)) = guard.init_declared {
            return if supported {
                VideoCapability::DeclaredSupported {
                    source: src.clone(),
                }
            } else {
                VideoCapability::DeclaredUnsupported {
                    source: src.clone(),
                }
            };
        }
    }

    if let Some((supported, src)) = check_env_declaration() {
        return if supported {
            VideoCapability::DeclaredSupported { source: src }
        } else {
            VideoCapability::DeclaredUnsupported { source: src }
        };
    }

    if let Some((supported, src)) = check_config_declaration() {
        return if supported {
            VideoCapability::DeclaredSupported { source: src }
        } else {
            VideoCapability::DeclaredUnsupported { source: src }
        };
    }

    if let Ok(guard) = session_state().read() {
        if let Some((supported, ref src)) = guard.probed {
            return if supported {
                VideoCapability::ProbedSupported {
                    source: src.clone(),
                }
            } else {
                VideoCapability::ProbedUnsupported {
                    source: src.clone(),
                }
            };
        }
    }

    VideoCapability::Unknown
}

/// Resolve effective OutputMode using declared/probed capability when `requested == Auto`.
pub fn resolve_output_routing(
    requested: OutputMode,
    per_call_declared: Option<bool>,
) -> OutputRouting {
    let capability = resolve_video_capability(per_call_declared);
    if requested != OutputMode::Auto {
        return OutputRouting::Resolved {
            mode: requested,
            capability,
        };
    }

    match capability.is_supported() {
        Some(true) => OutputRouting::Resolved {
            mode: OutputMode::Mp4,
            capability,
        },
        Some(false) => OutputRouting::Resolved {
            mode: OutputMode::Filmstrip,
            capability,
        },
        None => OutputRouting::ProbeRequired,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_capability_priority_and_routing() {
        let _guard = test_lock();
        reset_all_session_capability_for_test();

        // When undeclared & unprobed, Auto requires probe
        assert_eq!(
            resolve_output_routing(OutputMode::Auto, None),
            OutputRouting::ProbeRequired
        );

        // Explicit output_mode bypasses auto probe gate
        match resolve_output_routing(OutputMode::Filmstrip, None) {
            OutputRouting::Resolved { mode, .. } => assert_eq!(mode, OutputMode::Filmstrip),
            OutputRouting::ProbeRequired => panic!("explicit filmstrip should not require probe"),
        }

        // Per-call declaration resolves immediately without probing
        match resolve_output_routing(OutputMode::Auto, Some(true)) {
            OutputRouting::Resolved { mode, capability } => {
                assert_eq!(mode, OutputMode::Mp4);
                assert_eq!(capability.is_supported(), Some(true));
            }
            OutputRouting::ProbeRequired => panic!("declared true should resolve to mp4"),
        }

        match resolve_output_routing(OutputMode::Auto, Some(false)) {
            OutputRouting::Resolved { mode, capability } => {
                assert_eq!(mode, OutputMode::Filmstrip);
                assert_eq!(capability.is_supported(), Some(false));
            }
            OutputRouting::ProbeRequired => panic!("declared false should degrade to filmstrip"),
        }

        // Session probe cache works
        set_probed_capability(true, "probe_test");
        match resolve_output_routing(OutputMode::Auto, None) {
            OutputRouting::Resolved { mode, .. } => assert_eq!(mode, OutputMode::Mp4),
            OutputRouting::ProbeRequired => panic!("probed true should resolve to mp4"),
        }

        reset_all_session_capability_for_test();
    }
}
