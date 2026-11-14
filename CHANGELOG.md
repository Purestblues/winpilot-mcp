# Changelog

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
