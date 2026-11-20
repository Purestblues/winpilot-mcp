use serde::Deserialize;
use serde_json::{json, Value};

use crate::mcp::protocol::{JsonRpcRequest, JsonRpcResponse, ToolCallResult, ToolDefinition};
use crate::tools;

pub fn list_tools() -> Vec<ToolDefinition> {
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
            description: "Capture a screenshot of a window (works even when occluded via PrintWindow), downscale longest edge to <=1024px, save JPEG/PNG to disk, and return the file path and original physical size.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "window_title": {
                        "type": "string",
                        "description": "Target window title (unique match) or hex handle"
                    },
                    "save_path": {
                        "type": "string",
                        "description": "Optional output file path (.jpg or .png). Defaults to ~/.gui_cache/window_<timestamp>.jpg"
                    },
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
            name: "gui_record",
            description: "Record dynamic animations or transitions of a window at 5-60 fps (via Windows Graphics Capture with GDI memory-buffered fallback), outputting an H.264 MP4 video and/or an annotated timestamped filmstrip contact sheet plus pixel-motion timing metrics.",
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
                    "fps": {
                        "type": "integer",
                        "description": "Target frames per second (default: 30, range: 5..60)",
                        "default": 30
                    },
                    "output_mode": {
                        "type": "string",
                        "enum": ["both", "mp4", "filmstrip", "frames"],
                        "description": "Output format: both (H.264 MP4 + timestamped filmstrip grid, default), mp4, filmstrip (single grid image for image-only hosts), or frames (individual JPEGs)",
                        "default": "both"
                    },
                    "filmstrip_frames": {
                        "type": "integer",
                        "description": "Number of keyframes to place in filmstrip/frames output (default: 9, range: 2..24)",
                        "default": 9
                    },
                    "max_edge": {
                        "type": "integer",
                        "description": "Maximum pixel dimension along longest edge (default: 1024, range: 256..1920)",
                        "default": 1024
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
                    }
                },
                "required": ["window_title"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "gui_act",
            description: "Pre-validate and execute a batch of GUI actions on a window (all-or-nothing validation before execution). Coordinates are relative to the full window bounding rect (GetWindowRect): 0.0 <= c <= 1.0 is normalized ratio (1.0 = 100% edge); c > 1.0 is physical pixels. Supports synchronized animation recording via top-level `record` or `record_start`/`record_stop` actions, plus `hover` for pointer-over transitions. Example: [{\"type\":\"hover\",\"element_path\":\"/SubmitBtn\"},{\"type\":\"wait\",\"ms\":300}]",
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
                    "record": {
                        "type": "object",
                        "description": "Optional synchronized animation recording wrapping the entire action batch (captures baseline pre_roll before actions[0] and continues through post_roll after the last action).",
                        "additionalProperties": false,
                        "properties": {
                            "enabled": { "type": "boolean", "default": true },
                            "fps": { "type": "integer", "default": 30 },
                            "pre_roll_ms": { "type": "integer", "default": 50 },
                            "post_roll_ms": { "type": "integer", "default": 600 },
                            "max_edge": { "type": "integer", "default": 1024 },
                            "crop_region": {
                                "type": "array",
                                "items": { "type": "integer" },
                                "minItems": 4,
                                "maxItems": 4
                            },
                            "output_mode": {
                                "type": "string",
                                "enum": ["both", "mp4", "filmstrip", "frames"],
                                "default": "both"
                            },
                            "filmstrip_frames": { "type": "integer", "default": 9 },
                            "save_dir": { "type": "string" },
                            "save_prefix": { "type": "string" },
                            "backend": { "type": "string", "enum": ["auto", "wgc", "gdi"], "default": "auto" }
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
                                    "enum": ["click", "hover", "type", "hotkey", "drag", "scroll", "wait", "capture", "record_start", "record_stop"],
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
                                    "description": "Used by type=type (required). Supports CJK, ASCII, paths, and '\\n'."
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
                                "save_as": {
                                    "type": "string",
                                    "description": "Used by type=capture (optional): filename or path (.jpg/.png). Omit to save in ~/.gui_cache/"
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
                                "fps": {
                                    "type": "integer",
                                    "default": 30,
                                    "description": "Used by type=record_start: target fps (5..60)"
                                },
                                "max_edge": {
                                    "type": "integer",
                                    "default": 1024,
                                    "description": "Used by type=record_start: max longest edge in pixels"
                                },
                                "output_mode": {
                                    "type": "string",
                                    "enum": ["both", "mp4", "filmstrip", "frames"],
                                    "default": "both",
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
            let protocol_version = req
                .params
                .as_ref()
                .and_then(|p| p.get("protocolVersion"))
                .and_then(|v| v.as_str())
                .unwrap_or("2024-11-05");

            Some(JsonRpcResponse::ok(
                id,
                json!({
                    "protocolVersion": protocol_version,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "winpilot-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": "Use winpilot-mcp (gui_controller) proactively whenever developing, modifying, or debugging Windows desktop/GUI applications (WPF, WinUI, Avalonia, WinForms, Qt, Tauri, Electron, etc.) to launch, inspect UI Automation trees, interact with controls, capture screenshots, record animations/transitions (via gui_record or gui_act with record/hover), and verify visual/functional correctness before reporting completion."
                }),
            ))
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
        "gui_list_windows" => tools::list_windows::run(arguments),
        "gui_inspect_window" => tools::inspect::run(arguments.unwrap_or(Value::Null)),
        "gui_capture" => tools::capture::run(arguments.unwrap_or(Value::Null)),
        "gui_record" => tools::record::run(arguments.unwrap_or(Value::Null)),
        "gui_act" => tools::act::run(arguments.unwrap_or(Value::Null)),
        "gui_close_window" => tools::close::run(arguments.unwrap_or(Value::Null)),
        unknown => Err(anyhow::anyhow!("Unknown tool: {unknown}")),
    })
    .await;

    match join {
        Ok(Ok(output)) => ToolCallResult::text(output),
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
        let tools = list_resp.result.unwrap()["tools"].as_array().unwrap().clone();
        assert_eq!(tools.len(), 6);

        let rec_tool = tools.iter().find(|t| t["name"] == "gui_record").unwrap();
        assert!(rec_tool["inputSchema"]["properties"]["duration_ms"].is_object());
        assert!(rec_tool["inputSchema"]["properties"]["output_mode"].is_object());

        let act_tool = tools.iter().find(|t| t["name"] == "gui_act").unwrap();
        assert!(act_tool["inputSchema"]["properties"]["record"].is_object());
        let props = &act_tool["inputSchema"]["properties"]["actions"]["items"]["properties"];
        assert!(props["x"].is_object());
        assert!(props["y"].is_object());
        assert!(props["element_path"].is_object());
        assert!(props["type_mode"].is_object());
        assert!(props["allow_outside"].is_object());
        assert!(props["text"].is_object());
        assert!(props["keys"].is_object());
        assert!(props["ms"].is_object());
        assert!(props["save_path"].is_object());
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
}
