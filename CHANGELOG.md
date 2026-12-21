# Changelog

## v0.7.0 (2026-12-21)

- Batch UIA property reads with CacheRequest/BuildCache, reuse the session and window root, and stop exact-path traversal early. Re-query targets after UI changes, reject ambiguous path suffixes, and verify live geometry and window ancestry before acting.
- Replace fixed focus sleeps with foreground checks and a bounded wait; refuse keyboard input after focus is lost.
- Support native MCP screenshot images via file/inline/both delivery and max_edge in gui_capture, batch captures, and final observations; inline needs no file read or disk write.
- Extend real WPF regression coverage for image bytes/order, dynamic control replacement, duplicate IDs, minimized-window restore, and focus-loss protection.

## v0.6.0 (2026-12-21)

- Add exact semantic targets, verified fill/set_checked, conditional wait_for/assert, final observation and structured partial-failure results to gui_act.
- Prefer batched interaction and conditional verification in MCP instructions and the gui-verify skill.
- Ship an agent-first release archive with a manifest, full payload checksums, JSON installation reports, scoped host registration, idempotent repair and downgrade protection.
- Preserve existing configurations and backups; use Qoder's supported connector management interface rather than internal storage edits.
- Add isolated installer regression coverage and offline smoke tests; WINPILOT_DISABLE_UPDATE_CHECK=1 disables background update checks.

## v0.5.0 (2026-11-24)

- **Embedded Video Modality Probing (`gui_probe_video`)**:
  - Embedded a deterministic 1.5s H.264 MP4 probe asset (`assets/video_probe.mp4`) directly into the single-binary executable (`include_bytes!`).
  - Added `gui_probe_video` tool and capability resolution chain: honors declared modality (`model_video_support` arg, MCP `initialize` capabilities, `WINPILOT_VIDEO_CAPABILITY` / `WINPILOT_VIDEO_SUPPORT` env vars, or `winpilot_config.json`) without testing; otherwise delivers the probe video via local file path (`delivery: "file"`, default) or optional MCP `EmbeddedResource` (`delivery: "embedded"` / `"both"`) and validates temporal observation.
- **Quality Presets, Low-Overhead Capture & VFR/VBR H.264 Encoding**:
  - Added `quality` presets (`high`: `1440px`/`60fps`, `medium`: `1024px`/`30fps`, `low`: `720px`/`15fps`) to `gui_record` and `gui_act`.
  - Optimized WGC and GDI capture loops to skip scratch reallocations and CPU bilinear resampling on byte-identical frames.
  - Added Quality-based VBR (`ICodecAPI` + `MF_SINK_WRITER_ENCODER_CONFIG`), H.264 Main Profile, and static-frame sample duration coalescing in Media Foundation MP4 encoding to keep file size compact while preserving dynamic UI details.
- **Capability-Aware Auto Routing & Graceful Degradation (`output_mode: "auto"`)**:
  - `gui_record` and `gui_act` now default to `output_mode: "auto"`: automatically records H.264 MP4 when video capability is verified/declared, degrades to `filmstrip` sequential screenshots when unsupported, or returns `probe_required` before mutating UI state if undeclared.
- **GitHub Releases Update Channel & Hot-Swap Self-Update (`gui_check_update`)**:
  - Added zero-dependency Windows native **WinHTTP** update checker targeting `Purestblues/winpilot-mcp` stable releases (GitHub API with `/releases/latest` redirect fallback on rate limits).
  - Performs non-blocking 24h-cached background checks on MCP `initialize`, exposes `gui_check_update` and `--check-update` / `--self-update`, and supports automatic `.zip` download, `SHA256SUMS.txt` verification, and `.old.<timestamp>` hot-swap replacement (also supported in `install.ps1 -CheckUpdate` / `-Update`).

## v0.4.0 (2026-11-20)

- **Dynamic Animation & Transition Verification (`gui_record` & `gui_act` Sync Recording)**:
  - Added `gui_record` MCP tool to capture window animations/transitions at 5–60 fps using native **Windows Graphics Capture (WGC + D3D11)** with automatic **GDI memory-buffered fallback** and zero external binary dependencies.
  - Added dual output encoding: native **H.264 MP4** via Windows Media Foundation (`IMFSinkWriter`) and/or an **annotated timestamped filmstrip contact sheet** (`#1 +0ms`, `#2 +186ms +1.4%`, etc.) rendered with a built-in pixel bitmap font into a dedicated header bar above each tile.
  - Added `motion` timing metrics (`frames_captured`, `unique_frames`, `actual_fps`, `first_change_ms`, `last_change_ms`, `peak_motion_ms`, `peak_change_percent`, `static_ratio`).
  - Enhanced `gui_act` with `hover` action, batch-level `record` wrapper (`pre_roll_ms` / `post_roll_ms`), and inline `record_start` / `record_stop` actions so short UI transitions are captured from frame 0 without inter-call latency.
  - Updated `gui-verify` skill and MCP `instructions` for animation verification workflows.

## v0.3.1 (2026-11-14)

- **Proactive Agent Discovery & Triggering**:
  - Updated `gui-verify` skill `description` with explicit trigger conditions (whenever creating, modifying, or debugging Windows desktop/GUI apps) so Agents automatically invoke UI verification instead of stopping at compilation.
  - Added MCP `instructions` to the `initialize` response in `winpilot-mcp` so MCP hosts and Agents understand when to proactively use `gui_controller` tools.

## v0.3.0 (2026-11-14)

- Renamed project & binary to **WinPilot MCP** (`winpilot-mcp.exe`).
- **CJK IME-safe typing (`type_mode`)**: Added `auto` / `value` / `keys` / `paste` modes in `gui_act`, supporting UIA `ValuePattern.SetValue`, clipboard save/restore injection on CJK IME layouts, and temporary IME suppression via `ImmGetDefaultIMEWnd` + `WM_IME_CONTROL`.
- **Deep UIA Container Traversal**: Fixed premature subtree pruning on `0x0`, `IsOffscreen=true`, or unmapped containers (e.g., Avalonia `Pane`/`Custom`/`Group`), raised raw UIA traversal depth limit to 36, added `Toggle` (`TogglePattern`), `Spinner`, `SplitButton`, `Header`, `StatusBar`, `Progress`, plus `include_unnamed` and `visible_only` parameters and composite list-item labels.
- **Locked Binary Hot-Swap**: `install.ps1` renames locked executables (`winpilot-mcp.exe.old.<timestamp>`) on upgrade and cleans up stale unlocked `.old.*` files.
- **Viewport Protection & Hit-Test Diagnostics**: `gui_inspect_window` marks out-of-viewport nodes `onscreen=false` and includes `visible_rect` for partially clipped controls; `gui_act` blocks out-of-viewport pointer actions by default (`allow_outside: true` to override), returns UIA `ElementFromPoint` `hit_tests` after clicks, and supports `element_path` direct clicking.
- **Installer Polish**: Unique global `node.path` values, actionable truncation hints, duplicate universal-skill avoidance, `is_minimized` reporting and disambiguation skip, Codex TOML custom key preservation, and empty directory cleanup on `-Uninstall`.

## v0.2.0 (2026-11-14)

- Complete `gui_act` `inputSchema` with all action fields and example.
- `gui_inspect_window` budget/path drill-down, interactive-first ordering, and `onscreen=false` on degenerate rects.
- `gui_list_windows` IME/tool window filtering and multi-match disambiguation.
- CLI flags (`--version`, `--help`, `--list-windows`, `--selftest`), PE `VERSIONINFO`, Codex TOML support, `-DryRun`, `-Uninstall`, `-PrintConfig`, backups, SHA256 verification, and post-install smoke test.

## v0.1.0 (2026-11-14)

- Initial release with 5 core MCP tools (`gui_list_windows`, `gui_inspect_window`, `gui_capture`, `gui_act`, `gui_close_window`).
