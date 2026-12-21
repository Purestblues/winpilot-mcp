use serde::Deserialize;
use serde_json::{json, Value};

use crate::mcp::protocol::{JsonRpcRequest, JsonRpcResponse, ToolCallResult, ToolDefinition};
use crate::tools;

pub fn list_tools() -> Vec<ToolDefinition> {
    let target_schema = json!({
        "type": "object",
        "description": "Exact, case-sensitive UIA property match scoped to this window. All supplied fields are ANDed; multiple matches fail with candidates instead of guessing. Requires id or name.",
        "properties": {
            "id": { "type": "string", "minLength": 1, "description": "Full AutomationId" },
            "name": { "type": "string", "minLength": 1, "description": "Accessible control name" },
            "role": { "type": "string", "enum": ["Button", "Input", "CheckBox", "Radio", "ComboBox", "Item", "MenuItem", "Tab", "Text", "Document", "Link", "Slider", "Custom", "Pane", "Group"] }
        },
        "anyOf": [{ "required": ["id"] }, { "required": ["name"] }],
        "additionalProperties": false
    });
    vec![
        ToolDefinition {
            name: "gui_list_windows",
            description: "List visible top-level Windows desktop application windows with handle, title, pid, physical-pixel rect [x,y,w,h], is_focused, and is_minimized. Filters out IME/tool windows by default.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "filter_title": {
                        "type": "string",
                        "description": "Optional case-insensitive substring to filter window titles"
                    },
                    "include_system": {
                        "type": "boolean",
                        "description": "Include WS_EX_TOOLWINDOW / WS_EX_NOACTIVATE / IME helper windows (default: false)",
                        "default": false
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "gui_inspect_window",
            description: "Inspect a target window via Windows UI Automation and return a pruned tree of controls (interactive controls prioritized). All rect=[rx,ry,w,h] values are physical pixels relative to the window top-left corner; out-of-viewport nodes are marked onscreen=false.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "window_title": {
                        "type": "string",
                        "description": "Target window title (unique non-minimized match required; errors with candidates if ambiguous) or hex handle (e.g. 0x001A05B2)"
                    },
                    "max_depth": {
                        "type": "integer",
                        "description": "Maximum visual tree depth to traverse (default: 4, range: 1..14)",
                        "default": 4
                    },
                    "budget": {
                        "type": "integer",
                        "description": "Approximate token budget for output tree; truncation occurs strictly at node boundaries (default: 1500, range: 100..8000)",
                        "default": 1500
                    },
                    "path": {
                        "type": "string",
                        "description": "Optional subtree path to drill down into (e.g. \"/TabBar/TabListView\" or an AutomationId)"
                    },
                    "include_unnamed": {
                        "type": "boolean",
                        "description": "Include unnamed focusable/custom controls and scrollbars for debugging icon buttons or custom panels (default: false)",
                        "default": false
                    },
                    "visible_only": {
                        "type": "boolean",
                        "description": "Only include controls intersecting the visible window viewport (default: false)",
                        "default": false
                    }
                },
                "required": ["window_title"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "gui_capture",
            description: "Capture a window (including occluded windows via PrintWindow), scaled to max_edge<=1024. Use delivery=inline to return a native MCP image directly without a separate file-read call; file (default) saves a path, both saves and embeds. Prefer UIA for non-visual checks.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "window_title": {
                        "type": "string",
                        "description": "Target window title (unique match) or hex handle"
                    },
                    "save_path": {
                        "type": "string",
                        "description": "Optional output file path (.jpg or .png), only for file/both delivery. Defaults to ~/.gui_cache/window_<timestamp>.jpg"
                    },
                    "delivery": { "type": "string", "enum": ["file", "inline", "both"], "default": "file", "description": "inline returns an MCP ImageContent (JPEG) without writing a file; both returns the saved JPEG/PNG and the same image. Text metadata image_content_index identifies the image content block." },
                    "max_edge": { "type": "integer", "minimum": 256, "maximum": 1024, "default": 1024 },
                    "crop_region": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "minItems": 4,
                        "maxItems": 4,
                        "description": "Optional window-relative physical pixel crop region [x, y, width, height]"
                    }
                },
                "required": ["window_title"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "gui_probe_video",
            description: "Check or verify whether the active LLM/host supports video input before dynamic animation recording. Skips testing if modality is already declared (via tool arg, MCP initialize, env WINPILOT_VIDEO_CAPABILITY, or winpilot_config.json). Otherwise provides the bundled deterministic test MP4 (via local file path by default, or MCP EmbeddedResource) and verifies the model's temporal observation.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "supported": {
                        "type": "boolean",
                        "description": "Directly report whether the active model/host supports video input (skips challenge verification)"
                    },
                    "delivery": {
                        "type": "string",
                        "enum": ["file", "embedded", "both"],
                        "default": "file",
                        "description": "How to deliver the probe video when probing: file (path on disk, default), embedded (MCP EmbeddedResource video/mp4), or both"
                    },
                    "observed_colors": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Ordered color sequence observed in the probe video (for verification)"
                    },
                    "observed_digits": {
                        "type": "string",
                        "description": "Digit progression observed in the probe video (for verification)"
                    },
                    "observed_direction": {
                        "type": "string",
                        "description": "Movement direction observed in the probe video (for verification)"
                    },
                    "observation_summary": {
                        "type": "string",
                        "description": "Free-form description of temporal changes observed in the probe video"
                    },
                    "reset": {
                        "type": "boolean",
                        "default": false,
                        "description": "Clear cached session probe result before checking"
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "gui_record",
            description: "Record dynamic animations or transitions of a window (via Windows Graphics Capture with GDI memory-buffered fallback). Uses quality presets (high/medium/low), VFR static-frame coalescing, and VBR H.264 MP4 encoding. When output_mode='auto' (default), routes to H.264 MP4 if the model supports video, degrades to filmstrip sequential screenshots if unsupported, or requests gui_probe_video if undeclared.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "window_title": {
                        "type": "string",
                        "description": "Target window title (unique match) or hex handle"
                    },
                    "duration_ms": {
                        "type": "integer",
                        "description": "Recording duration in milliseconds (default: 1500, range: 150..15000)",
                        "default": 1500
                    },
                    "quality": {
                        "type": "string",
                        "enum": ["high", "medium", "low"],
                        "description": "Video preset tier: high (1440px, 60fps, high VBR for fine polish), medium (1024px, 30fps, balanced default), low (720px, 15fps, compact for rapid prototyping)",
                        "default": "medium"
                    },
                    "fps": {
                        "type": "integer",
                        "description": "Optional target frames per second override (range: 5..60; defaults to quality preset)"
                    },
                    "output_mode": {
                        "type": "string",
                        "enum": ["auto", "mp4", "filmstrip", "frames", "both"],
                        "description": "Output format: auto (MP4 when video-capable, filmstrip fallback otherwise; default), mp4, filmstrip, frames, or both",
                        "default": "auto"
                    },
                    "filmstrip_frames": {
                        "type": "integer",
                        "description": "Number of keyframes to place in filmstrip/frames output (default: 9, range: 2..24)",
                        "default": 9
                    },
                    "max_edge": {
                        "type": "integer",
                        "description": "Optional max longest edge pixel override (range: 256..1920; defaults to quality preset)"
                    },
                    "crop_region": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "minItems": 4,
                        "maxItems": 4,
                        "description": "Optional window-relative physical pixel crop region [x, y, width, height]"
                    },
                    "save_dir": {
                        "type": "string",
                        "description": "Optional output directory (defaults to ~/.gui_cache/)"
                    },
                    "save_prefix": {
                        "type": "string",
                        "description": "Optional filename prefix (defaults to 'record')"
                    },
                    "backend": {
                        "type": "string",
                        "enum": ["auto", "wgc", "gdi"],
                        "description": "Capture backend: auto (WGC with GDI fallback, default), wgc, or gdi",
                        "default": "auto"
                    },
                    "auto_focus": {
                        "type": "boolean",
                        "description": "Bring window to foreground before recording (default: false)",
                        "default": false
                    },
                    "model_video_support": {
                        "type": "boolean",
                        "description": "Optional explicit declaration of whether the active model supports video input (skips probe when set)"
                    }
                },
                "required": ["window_title"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "gui_act",
            description: "Preferred GUI interaction tool: batch predictable consecutive actions in ONE call; split only for unknown UI decisions. Use target={id/name,role?} for exact UIA lookup, fill/set_checked for verified state changes, wait_for instead of guessed sleeps, and observe={tree:true} to return the final UI without another inspect call. Example: actions=[{type:'fill',target:{id:'UserName'},text:'Alex'},{type:'click',target:{name:'Save',role:'Button'}},{type:'wait_for',target:{name:'Saved'},state:'visible'}]. Pre-validates the whole batch. Runtime failures STOP, return executed/failed_index/error and a best-effort UI tree with isError=true; completed actions are NOT rolled back and must not be replayed blindly. Coordinates are full-window-relative: 0..1 ratios, >1 physical pixels. Also supports hover, capture and synchronized record/record_start/record_stop.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "window_title": {
                        "type": "string",
                        "description": "Target window title (unique match) or hex handle"
                    },
                    "auto_focus": {
                        "type": "boolean",
                        "description": "Automatically restore and focus target window before executing actions (default: true)",
                        "default": true
                    },
                    "allow_outside": {
                        "type": "boolean",
                        "description": "Allow click/hover/drag/scroll coordinates outside the window viewport (default: false)",
                        "default": false
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "description": "Overall batch timeout in milliseconds (default: 30000)",
                        "default": 30000
                    },
                    "model_video_support": {
                        "type": "boolean",
                        "description": "Optional explicit declaration of whether the active model supports video input when record/record_start uses output_mode='auto'"
                    },
                    "record": {
                        "type": "object",
                        "description": "Optional synchronized animation recording wrapping the entire action batch (captures baseline pre_roll before actions[0] and continues through post_roll after the last action).",
                        "additionalProperties": false,
                        "properties": {
                            "enabled": { "type": "boolean", "default": true },
                            "quality": { "type": "string", "enum": ["high", "medium", "low"], "default": "medium" },
                            "fps": { "type": "integer" },
                            "pre_roll_ms": { "type": "integer", "default": 50 },
                            "post_roll_ms": { "type": "integer", "default": 600 },
                            "max_edge": { "type": "integer" },
                            "crop_region": {
                                "type": "array",
                                "items": { "type": "integer" },
                                "minItems": 4,
                                "maxItems": 4
                            },
                            "output_mode": {
                                "type": "string",
                                "enum": ["auto", "mp4", "filmstrip", "frames", "both"],
                                "default": "auto"
                            },
                            "filmstrip_frames": { "type": "integer", "default": 9 },
                            "save_dir": { "type": "string" },
                            "save_prefix": { "type": "string" },
                            "backend": { "type": "string", "enum": ["auto", "wgc", "gdi"], "default": "auto" },
                            "model_video_support": { "type": "boolean" }
                        }
                    },
                    "observe": {
                        "type": "object",
                        "description": "Optional final observation, in this same call. Default when supplied: a visible UI tree with 600-token budget; screenshots are opt-in; delivery=inline/both returns an MCP image in this same response (file is the default). Runtime failure returns this observation or the default tree if omitted. Observation errors do not undo successful actions.",
                        "additionalProperties": false,
                        "properties": {
                            "tree": { "type": "boolean", "default": true },
                            "screenshot": { "type": "boolean", "default": false },
                            "delivery": { "type": "string", "enum": ["file", "inline", "both"], "default": "file" },
                            "max_edge": { "type": "integer", "minimum": 256, "maximum": 1024, "default": 1024 },
                            "budget": { "type": "integer", "minimum": 100, "maximum": 8000, "default": 600 },
                            "max_depth": { "type": "integer", "minimum": 1, "maximum": 14, "default": 4 }
                        }
                    },
                    "actions": {
                        "type": "array",
                        "minItems": 1,
                        "description": "Ordered list of actions to execute sequentially after full pre-validation.",
                        "items": {
                            "type": "object",
                            "required": ["type"],
                            "additionalProperties": false,
                            "properties": {
                                "type": {
                                    "type": "string",
                                    "enum": ["click", "hover", "fill", "set_checked", "wait_for", "assert", "type", "hotkey", "drag", "scroll", "wait", "capture", "record_start", "record_stop"],
                                    "description": "Action kind"
                                },
                                "x": {
                                    "type": "number",
                                    "description": "Used by type=click/hover (required unless element_path set) and type=scroll (optional). 0.0..=1.0 = normalized window ratio; >1.0 = window-relative physical pixels."
                                },
                                "y": {
                                    "type": "number",
                                    "description": "Used by type=click/hover (required unless element_path set) and type=scroll (optional). 0.0..=1.0 = normalized window ratio; >1.0 = window-relative physical pixels."
                                },
                                "target": target_schema,
                                "state": {
                                    "type": "string",
                                    "enum": ["exists", "visible", "hidden", "gone", "enabled", "checked", "unchecked", "text_contains"],
                                    "description": "Required for wait_for/assert. hidden includes absent; gone means absent. checked/unchecked require TogglePattern. text_contains checks ValuePattern value or accessible Name and requires text. assert checks once; wait_for polls locally without sending input. Ambiguous selectors and provider errors fail immediately."
                                },
                                "checked": {
                                    "type": "boolean",
                                    "description": "Required for set_checked. Uses TogglePattern only if state differs and verifies it; no blind double-toggle."
                                },
                                "timeout_ms": {
                                    "type": "integer", "minimum": 1, "maximum": 120000, "default": 3000,
                                    "description": "Used by wait_for; bounded by the remaining batch deadline. Does not forcibly interrupt a blocked native UIA provider."
                                },
                                "element_path": {
                                    "type": "string",
                                    "description": "Used by type=click/hover (alternative to x/y): UIA node path or AutomationId to target at its onscreen center."
                                },
                                "button": {
                                    "type": "string",
                                    "enum": ["left", "right", "middle"],
                                    "default": "left",
                                    "description": "Used by type=click"
                                },
                                "double": {
                                    "type": "boolean",
                                    "default": false,
                                    "description": "Used by type=click; true for double-click"
                                },
                                "allow_outside": {
                                    "type": "boolean",
                                    "description": "Used by type=click/hover/drag/scroll: override batch allow_outside for this action"
                                },
                                "text": {
                                    "type": "string",
                                    "description": "Required for type/fill or state=text_contains. fill replaces and verifies the value via UIA ValuePattern, supports empty text to clear; unsupported/read-only/password controls fail explicitly. type retains existing keyboard/paste modes."
                                },
                                "type_mode": {
                                    "type": "string",
                                    "enum": ["auto", "keys", "value", "paste"],
                                    "default": "auto",
                                    "description": "Used by type=type: auto (UIA ValuePattern when empty, or IME-safe paste/keys), value (UIA SetValue), keys (IME-disabled KEYEVENTF_UNICODE), paste (clipboard Ctrl+V)."
                                },
                                "keys": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "minItems": 1,
                                    "description": "Used by type=hotkey (required), e.g. [\"ctrl\", \"s\"], [\"alt\", \"f4\"], [\"Enter\"]."
                                },
                                "from": {
                                    "type": "array",
                                    "items": { "type": "number" },
                                    "minItems": 2,
                                    "maxItems": 2,
                                    "description": "Used by type=drag (required): start [x, y] in window-relative physical pixels or 0.0..=1.0 ratios."
                                },
                                "to": {
                                    "type": "array",
                                    "items": { "type": "number" },
                                    "minItems": 2,
                                    "maxItems": 2,
                                    "description": "Used by type=drag (required): end [x, y] in window-relative physical pixels or 0.0..=1.0 ratios."
                                },
                                "steps": {
                                    "type": "integer",
                                    "default": 12,
                                    "description": "Used by type=drag: interpolation steps (1..100)"
                                },
                                "duration_ms": {
                                    "type": "integer",
                                    "default": 200,
                                    "description": "Used by type=drag: total drag duration in ms"
                                },
                                "delta_y": {
                                    "type": "integer",
                                    "description": "Used by type=scroll: vertical wheel delta (positive = up, negative = down; 120 per notch)"
                                },
                                "delta_x": {
                                    "type": "integer",
                                    "description": "Used by type=scroll: horizontal wheel delta (positive = right, negative = left)"
                                },
                                "ms": {
                                    "type": "integer",
                                    "description": "Used by type=wait (required): milliseconds to sleep (max 30000)"
                                },
                                "delivery": { "type": "string", "enum": ["file", "inline", "both"], "default": "file", "description": "Used by capture; inline sends an MCP image without saving a file; both saves and embeds. Images are ordered by capture actions then final observation, indexed by image_content_index." },
                                "save_as": {
                                    "type": "string",
                                    "description": "Used by type=capture with delivery=file/both (optional): filename or path (.jpg/.png). Omit to save in ~/.gui_cache/; incompatible with inline"
                                },
                                "save_path": {
                                    "type": "string",
                                    "description": "Alias for save_as in type=capture"
                                },
                                "crop_region": {
                                    "type": "array",
                                    "items": { "type": "integer" },
                                    "minItems": 4,
                                    "maxItems": 4,
                                    "description": "Used by type=capture or type=record_start (optional): [x, y, width, height] in window-relative physical pixels"
                                },
                                "quality": {
                                    "type": "string",
                                    "enum": ["high", "medium", "low"],
                                    "default": "medium",
                                    "description": "Used by type=record_start: preset video quality tier"
                                },
                                "fps": {
                                    "type": "integer",
                                    "description": "Used by type=record_start: optional target fps override (5..60)"
                                },
                                "max_edge": {
                                    "type": "integer",
                                    "description": "Used by capture: screenshot longest edge (256..1024, default 1024); by record_start: video longest edge override (256..1920)"
                                },
                                "output_mode": {
                                    "type": "string",
                                    "enum": ["auto", "mp4", "filmstrip", "frames", "both"],
                                    "default": "auto",
                                    "description": "Used by type=record_start"
                                },
                                "filmstrip_frames": {
                                    "type": "integer",
                                    "default": 9,
                                    "description": "Used by type=record_start"
                                },
                                "save_dir": {
                                    "type": "string",
                                    "description": "Used by type=record_start"
                                },
                                "save_prefix": {
                                    "type": "string",
                                    "description": "Used by type=record_start"
                                },
                                "backend": {
                                    "type": "string",
                                    "enum": ["auto", "wgc", "gdi"],
                                    "default": "auto",
                                    "description": "Used by type=record_start"
                                },
                                "model_video_support": {
                                    "type": "boolean",
                                    "description": "Used by type=record_start: optional explicit video support declaration"
                                },
                                "post_roll_ms": {
                                    "type": "integer",
                                    "default": 0,
                                    "description": "Used by type=record_stop: extra milliseconds to keep recording before finalizing"
                                }
                            }
                        }
                    }
                },
                "required": ["window_title", "actions"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "gui_close_window",
            description: "Gracefully close a window via WM_CLOSE, verify whether it closed, and optionally force-terminate its process if it stays open.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "window_title": {
                        "type": "string",
                        "description": "Target window title (unique match) or hex handle"
                    },
                    "force_kill_pid": {
                        "type": "boolean",
                        "description": "Terminate process if window remains open after WM_CLOSE (default: false)",
                        "default": false
                    }
                },
                "required": ["window_title"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "gui_check_update",
            description: "Check the stable GitHub Releases channel (github.com/Purestblues/winpilot-mcp/releases) for a newer release, and optionally download the latest .zip archive, verify SHA-256, and hot-swap the executable.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "force_refresh": {
                        "type": "boolean",
                        "description": "Bypass the 24-hour local cache and query GitHub immediately (default: false)",
                        "default": false
                    },
                    "auto_update": {
                        "type": "boolean",
                        "description": "Automatically download the latest release .zip, verify SHA256SUMS.txt, and hot-swap winpilot-mcp.exe if a newer version exists (default: false)",
                        "default": false
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "description": "HTTP timeout in milliseconds (default: 8000)",
                        "default": 8000
                    }
                },
                "additionalProperties": false
            }),
        },
    ]
}

#[derive(Debug, Deserialize)]
struct ToolCallParams {
    name: String,
    #[serde(default)]
    arguments: Option<Value>,
}

pub async fn handle_request(req: JsonRpcRequest) -> Option<JsonRpcResponse> {
    let id = match req.id {
        Some(id) => id,
        None => {
            return None;
        }
    };

    match req.method.as_str() {
        "initialize" => {
            crate::capability::record_initialize_declaration(req.params.as_ref());
            let cached_update = crate::updater::trigger_background_check_and_get_cached();
            let protocol_version = req
                .params
                .as_ref()
                .and_then(|p| p.get("protocolVersion"))
                .and_then(|v| v.as_str())
                .unwrap_or("2024-11-05");

            let mut instructions = String::from(
                "Use winpilot-mcp (gui_controller) proactively whenever developing, modifying, or debugging Windows desktop/GUI applications (WPF, WinUI, Avalonia, WinForms, Qt, Tauri, Electron, etc.). For efficiency, batch predictable actions into ONE gui_act call. If the window and exact target are known, act directly instead of always listing windows, inspecting and capturing. Use target selectors, fill/set_checked, wait_for conditions and observe={tree:true}; request screenshots only for visual questions. When the host supports images, use delivery='inline' on gui_capture, capture actions or observe.screenshot to see the image in the same response without a separate file read; use 'both' to also retain a file. Split batches only when the next step depends on unknown UI state. On partial failure inspect executed/failed_index/error and the returned observation; never blindly replay the whole batch. Before verifying animations or transitions with gui_record / gui_act(record), check video modality via gui_probe_video (skipped automatically if modality is already declared) so recording routes to H.264 MP4 when video-capable or degrades cleanly to filmstrip screenshots otherwise. Choose quality='high'|'medium'|'low' based on whether you are fine-polishing UI, doing daily dev, or prototyping.",
            );
            if let Some(ref upd) = cached_update {
                instructions.push_str(&format!(
                    " [Update available: v{} -> v{} ({}). Call gui_check_update with auto_update=true to download and hot-swap.]",
                    upd.current_version, upd.latest_version, upd.release_url
                ));
            }

            let mut init_res = json!({
                "protocolVersion": protocol_version,
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "winpilot-mcp",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": instructions
            });
            if let Some(upd) = cached_update {
                init_res["_meta"] = json!({ "updateAvailable": upd });
            }

            Some(JsonRpcResponse::ok(id, init_res))
        }
        "ping" => Some(JsonRpcResponse::ok(id, json!({}))),
        "tools/list" => Some(JsonRpcResponse::ok(
            id,
            json!({
                "tools": list_tools()
            }),
        )),
        "tools/call" => {
            let params: ToolCallParams = match req.params {
                Some(p) => match serde_json::from_value(p) {
                    Ok(v) => v,
                    Err(e) => {
                        return Some(JsonRpcResponse::err(
                            id,
                            -32602,
                            format!("Invalid tools/call params: {e}"),
                        ));
                    }
                },
                None => {
                    return Some(JsonRpcResponse::err(
                        id,
                        -32602,
                        "Missing params for tools/call",
                    ));
                }
            };

            let result = dispatch_tool(params.name, params.arguments).await;
            let val = serde_json::to_value(result).unwrap_or_else(|e| {
                json!({
                    "content": [{ "type": "text", "text": format!("Serialization error: {e}") }],
                    "isError": true
                })
            });
            Some(JsonRpcResponse::ok(id, val))
        }
        other => Some(JsonRpcResponse::err(
            id,
            -32601,
            format!("Method not found: {other}"),
        )),
    }
}

async fn dispatch_tool(name: String, arguments: Option<Value>) -> ToolCallResult {
    let join = tokio::task::spawn_blocking(move || match name.as_str() {
        "gui_list_windows" => tools::list_windows::run(arguments).map(ToolCallResult::text),
        "gui_inspect_window" => {
            tools::inspect::run(arguments.unwrap_or(Value::Null)).map(ToolCallResult::text)
        }
        "gui_capture" => tools::capture::run(arguments.unwrap_or(Value::Null)),
        "gui_probe_video" => tools::probe_video::run_result(arguments.unwrap_or(Value::Null)),
        "gui_record" => {
            tools::record::run(arguments.unwrap_or(Value::Null)).map(ToolCallResult::text)
        }
        "gui_act" => tools::act::run(arguments.unwrap_or(Value::Null)),
        "gui_close_window" => {
            tools::close::run(arguments.unwrap_or(Value::Null)).map(ToolCallResult::text)
        }
        "gui_check_update" => {
            tools::check_update::run(arguments.unwrap_or(Value::Null)).map(ToolCallResult::text)
        }
        unknown => Err(anyhow::anyhow!("Unknown tool: {unknown}")),
    })
    .await;

    match join {
        Ok(Ok(result)) => result,
        Ok(Err(e)) => ToolCallResult::error(format!("{e}")),
        Err(e) => ToolCallResult::error(format!("Worker task panicked: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_initialize_and_tools_list() {
        let init_req = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(1)),
            method: "initialize".into(),
            params: Some(json!({ "protocolVersion": "2024-11-05" })),
        };
        let resp = handle_request(init_req).await.expect("should respond");
        assert!(resp.error.is_none());
        let res = resp.result.unwrap();
        assert_eq!(res["serverInfo"]["name"], "winpilot-mcp");
        assert_eq!(res["protocolVersion"], "2024-11-05");

        let list_req = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(2)),
            method: "tools/list".into(),
            params: None,
        };
        let list_resp = handle_request(list_req).await.expect("should respond");
        let tools = list_resp.result.unwrap()["tools"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(tools.len(), 8);

        let update_tool = tools
            .iter()
            .find(|t| t["name"] == "gui_check_update")
            .unwrap();
        assert!(update_tool["inputSchema"]["properties"]["auto_update"].is_object());

        let probe_tool = tools
            .iter()
            .find(|t| t["name"] == "gui_probe_video")
            .unwrap();
        assert!(probe_tool["inputSchema"]["properties"]["delivery"].is_object());
        assert!(probe_tool["inputSchema"]["properties"]["observed_colors"].is_object());

        let rec_tool = tools.iter().find(|t| t["name"] == "gui_record").unwrap();
        assert!(rec_tool["inputSchema"]["properties"]["duration_ms"].is_object());
        assert!(rec_tool["inputSchema"]["properties"]["quality"].is_object());
        assert!(rec_tool["inputSchema"]["properties"]["output_mode"].is_object());
        assert!(rec_tool["inputSchema"]["properties"]["model_video_support"].is_object());

        let act_tool = tools.iter().find(|t| t["name"] == "gui_act").unwrap();
        assert!(act_tool["inputSchema"]["properties"]["record"].is_object());
        let props = &act_tool["inputSchema"]["properties"]["actions"]["items"]["properties"];
        assert!(props["x"].is_object());
        assert!(props["y"].is_object());
        assert!(props["element_path"].is_object());
        assert!(props["target"]["properties"]["id"].is_object());
        assert!(props["state"]["enum"]
            .as_array()
            .unwrap()
            .contains(&json!("text_contains")));
        for action in ["fill", "set_checked", "wait_for", "assert"] {
            assert!(props["type"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!(action)));
        }
        assert_eq!(
            act_tool["inputSchema"]["properties"]["observe"]["properties"]["budget"]["default"],
            600
        );
        assert!(props["type_mode"].is_object());
        assert!(props["allow_outside"].is_object());
        assert!(props["text"].is_object());
        assert!(props["keys"].is_object());
        assert!(props["ms"].is_object());
        assert!(props["save_path"].is_object());
        let capture_tool = tools.iter().find(|t| t["name"] == "gui_capture").unwrap();
        let capture = &capture_tool["inputSchema"]["properties"];
        let observe = &act_tool["inputSchema"]["properties"]["observe"]["properties"];
        for options in [capture, observe, props] {
            assert_eq!(
                options["delivery"]["enum"],
                json!(["file", "inline", "both"])
            );
            assert_eq!(options["delivery"]["default"], "file");
        }
        for options in [capture, observe] {
            assert_eq!(options["max_edge"]["minimum"], 256);
            assert_eq!(options["max_edge"]["maximum"], 1024);
            assert_eq!(options["max_edge"]["default"], 1024);
        }
        assert!(res["instructions"]
            .as_str()
            .unwrap()
            .contains("delivery='inline'"));
    }

    #[tokio::test]
    async fn test_notification_returns_none() {
        let notif = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: None,
            method: "notifications/initialized".into(),
            params: None,
        };
        assert!(handle_request(notif).await.is_none());
    }

    #[tokio::test]
    async fn test_unknown_method_and_tool_error() {
        let bad_method = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(3)),
            method: "nonexistent/method".into(),
            params: None,
        };
        let resp = handle_request(bad_method).await.unwrap();
        assert_eq!(resp.error.unwrap().code, -32601);

        let bad_tool = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(4)),
            method: "tools/call".into(),
            params: Some(json!({ "name": "no_such_tool", "arguments": {} })),
        };
        let resp = handle_request(bad_tool).await.unwrap();
        assert_eq!(resp.result.unwrap()["isError"], true);
    }

    #[tokio::test]
    async fn test_probe_video_flow_and_declared_skip() {
        let _guard = crate::capability::test_lock();
        crate::capability::reset_all_session_capability_for_test();

        // 1. Undeclared session: gui_probe_video returns probe_required + file path (and resource when delivery=both)
        let probe_req = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(10)),
            method: "tools/call".into(),
            params: Some(json!({
                "name": "gui_probe_video",
                "arguments": { "delivery": "both" }
            })),
        };
        let probe_resp = handle_request(probe_req).await.unwrap();
        let content = probe_resp.result.unwrap()["content"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "resource");
        assert_eq!(content[1]["resource"]["mimeType"], "video/mp4");
        let text_json: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text_json["status"], "probe_required");
        assert!(std::path::Path::new(text_json["video_path"].as_str().unwrap()).is_file());

        // 2. Submitting temporal observation caches video support = true
        let verify_req = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(11)),
            method: "tools/call".into(),
            params: Some(json!({
                "name": "gui_probe_video",
                "arguments": {
                    "observed_colors": ["red", "green", "blue"],
                    "observed_digits": "123",
                    "observed_direction": "left_to_right"
                }
            })),
        };
        let verify_resp = handle_request(verify_req).await.unwrap();
        let v_json: Value = serde_json::from_str(
            verify_resp.result.unwrap()["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(v_json["video_supported"], true);
        assert_eq!(v_json["routing_mode"], "mp4");

        // 3. Declared via initialize skips probing even after resetting probe cache
        crate::capability::reset_all_session_capability_for_test();
        let init_decl = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(12)),
            method: "initialize".into(),
            params: Some(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "experimental": { "video": false } }
            })),
        };
        let _ = handle_request(init_decl).await.unwrap();

        let skip_req = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(13)),
            method: "tools/call".into(),
            params: Some(json!({ "name": "gui_probe_video", "arguments": {} })),
        };
        let skip_resp = handle_request(skip_req).await.unwrap();
        let s_json: Value = serde_json::from_str(
            skip_resp.result.unwrap()["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(s_json["status"], "already_declared");
        assert_eq!(s_json["video_supported"], false);
        assert_eq!(s_json["routing_mode"], "filmstrip");

        // 4. Undeclared gui_record & gui_act(record) return probe_required without side effects
        crate::capability::reset_all_session_capability_for_test();
        let rec_req = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(14)),
            method: "tools/call".into(),
            params: Some(json!({
                "name": "gui_record",
                "arguments": { "window_title": "__nonexistent_window__", "quality": "low" }
            })),
        };
        let rec_resp = handle_request(rec_req).await.unwrap();
        let r_json: Value = serde_json::from_str(
            rec_resp.result.unwrap()["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(r_json["status"], "probe_required");

        let act_req = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(15)),
            method: "tools/call".into(),
            params: Some(json!({
                "name": "gui_act",
                "arguments": {
                    "window_title": "__nonexistent_window__",
                    "record": { "enabled": true, "quality": "high" },
                    "actions": [{ "type": "wait", "ms": 10 }]
                }
            })),
        };
        let act_resp = handle_request(act_req).await.unwrap();
        let a_json: Value = serde_json::from_str(
            act_resp.result.unwrap()["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(a_json["status"], "probe_required");
        assert_eq!(a_json["executed"], 0);

        crate::capability::reset_all_session_capability_for_test();
    }
}
