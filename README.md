# WinPilot MCP (`winpilot-mcp`)

A **single-binary, zero-dependency** Windows native GUI control & visual debug [Model Context Protocol (MCP)](https://modelcontextprotocol.io/) server written in Rust (`user32`, `gdi32`, `dwmapi`, `UIAutomation`).

Built for AI coding agents (Antigravity, Claude Desktop, Codex, Cursor, Windsurf, Cline, Roo Code) to build, launch, inspect, operate, screenshot, and verify Windows desktop applications end-to-end without Python, Node.js, `.NET`, or WebDriver runtime dependencies.

---

## Features

- **Single Native Binary**: Statically linked against MSVC CRT (`+crt-static`) with zero external runtime dependencies on Windows x86_64.
- **Token-Efficient Inspection & Capture**:
  - `gui_capture` scales screenshots to `max_edge` (256–1024, default 1024). `delivery: "file"` (default) saves PNG/JPEG to disk; `"inline"` returns a native MCP image without writing a file; `"both"` saves and embeds the same encoded bytes. Images are separate content blocks, never Base64 inside text JSON. These options also apply to `gui_act` capture actions and `observe.screenshot`.
  - UIA sessions, window roots and property cache requests are reused within a batch. Semantic selectors and bare AutomationIds use native property queries; full-path traversal stops on an exact match. Targets are re-queried for ambiguity and live geometry/ownership is checked before acting, rather than caching coordinates across UI changes.
  - Focusing an already-foreground window returns immediately. Other focus requests verify the foreground window with a bounded wait; `type`/`hotkey` stop with `FOCUS_LOST` if it is no longer the target, including with `auto_focus: false`.
  - `gui_inspect_window` traverses deep UIA trees (including Avalonia / WPF custom/unnamed containers), prioritizes interactive controls (`Input`, `Button`, `ComboBox`, `CheckBox`, `Toggle`, `MenuItem`, etc.), truncates cleanly on node boundaries with `budget` & `path` drill-down, and annotates offscreen/clipped controls (`onscreen=false`, `visible_rect`).
- **Dynamic Animation & Transition Verification (`gui_probe_video`, `gui_record`, & `gui_act` sync recording)**:
  - **Model Video Modality Probing (`gui_probe_video`)**: Ships an embedded deterministic 1.5s H.264 probe MP4 inside the binary. Skips probing if modality is already declared (tool arg, `initialize` capabilities, `WINPILOT_VIDEO_CAPABILITY`, or `winpilot_config.json`); otherwise delivers the test video (local file path by default, or MCP `EmbeddedResource` fallback) to verify temporal comprehension.
  - **Low-Overhead, Detail-Preserving Recording**: High-speed window recording (5–60 fps) via native **Windows Graphics Capture (WGC + D3D11)** with automatic **GDI memory-buffered fallback**, raw-frame dirty detection (skips CPU scaling on static frames), Quality-based VBR H.264 Main Profile MP4 encoding via Windows Media Foundation (`IMFSinkWriter`), and VFR-style static-frame duration coalescing (zero wasted bitrate on static UI while preserving dynamic transitions).
  - **Quality Presets (`quality`) & Auto-Degradation (`output_mode: "auto"`)**: Choose `high` (`1440px`, `60fps` for fine polish), `medium` (`1024px`, `30fps`, default), or `low` (`720px`, `15fps` for rapid prototyping). Routes to H.264 MP4 when video-capable and automatically degrades to timestamped `filmstrip` contact sheets when unsupported.
  - Reports motion metrics (`first_change_ms`, `last_change_ms`, `peak_motion_ms`, `static_ratio`) and supports **action-synchronized recording** (`record` wrapper or `record_start`/`record_stop` inside `gui_act`) plus `hover` actions so short 150–500ms transitions are captured from frame 0.
- **Safe & Reliable Action Chains (`gui_act`)**:
  - All-or-nothing pre-validation before any mouse/keyboard input is sent.
  - Supports `click` / `hover` (coordinates, `element_path`, or exact semantic `target`), verified `fill` / `set_checked`, local conditional `wait_for` / `assert`, and final `observe` in one call. Existing `type`, `hotkey`, `drag`, `scroll`, `wait`, `capture`, and recording actions remain available.
  - Partial failures report completed actions, the failed index and current observation; side-effecting actions are never automatically replayed.
  - **CJK IME-safe typing** (`type_mode`: `auto` / `value` / `keys` / `paste`) prevents Chinese/Japanese/Korean IME hijacking via UIA `ValuePattern`, clipboard save/restore injection, or temporary IME state suppression.
  - **Viewport guard & hit-testing**: Refuses out-of-viewport pointer clicks unless `allow_outside: true`, and returns UIA `ElementFromPoint` `hit_tests` diagnostics after clicks.
- **Per-Monitor DPI Awareness v2**: Physical pixel coordinates consistently across `gui_list_windows`, `gui_inspect_window`, `gui_capture`, and `gui_act`.
- **GitHub Releases Update Channel & Hot-Swap Self-Update (`gui_check_update`)**:
  - Checks `https://github.com/Purestblues/winpilot-mcp/releases` (stable channel) using Windows-native **WinHTTP** (zero TLS/HTTP crate bloat; GitHub Releases API with automatic `/releases/latest` redirect fallback if rate-limited).
  - Performs a non-blocking 24-hour cached background check on MCP `initialize` (`_meta.updateAvailable`), plus on-demand checks and one-click `.zip` download, `SHA256SUMS.txt` verification, and `.old.<timestamp>` binary hot-swap via `gui_check_update(auto_update=true)` or `winpilot-mcp.exe --self-update`.
- **Agent-First Installation & Updates**: Hand the release ZIP to a local Windows Agent. Its root README and manifest describe scoped host registration, installation/upgrades, idempotent repair, full-payload SHA-256 checks, backups, and offline stdio MCP smoke tests. `install.ps1 -Json` reports installation separately from live host connectivity; Qoder registration uses its official connector interface.

---

## MCP Tools (8 Tools)

| Tool | Purpose |
| :--- | :--- |
| `gui_list_windows` | Enumerate visible top-level windows (filters IME/helper tool windows, reports `is_minimized` and hex `handle`). |
| `gui_inspect_window` | Extract a compact, interactive-first UI Automation tree with `budget`, `path` drill-down, `include_unnamed`, and `visible_only`. |
| `gui_capture` | Capture an application window (supports occluded capture via `PrintWindow` and region cropping), scaled to `<= 1024px` max edge. |
| `gui_probe_video` | Detect or confirm active model video capability using declared modality or the embedded 1.5s H.264 probe MP4 (`file` / `embedded` / `both` delivery). |
| `gui_record` | Record window animations with `quality` presets (`high`/`medium`/`low`), VFR coalesced H.264 MP4, or auto-degraded `filmstrip` contact sheets. |
| `gui_act` | Batch semantic actions, verified `fill`/`set_checked`, local `wait_for`/`assert`, final `observe`, and synchronized recording; structured partial failures prevent blind replay. |
| `gui_close_window` | Send `WM_CLOSE` and verify shutdown, with optional `force_kill_pid` fallback. |
| `gui_check_update` | Check stable GitHub Releases for newer versions and optionally download, SHA-256 verify, and hot-swap `winpilot-mcp.exe`. |

---

## Screenshot Delivery

For visual verification in an image-capable host, use `gui_capture` with `{"window_title":"My App","delivery":"inline","max_edge":768}`, or add `"observe":{"tree":true,"screenshot":true,"delivery":"inline","max_edge":768}` to `gui_act`. No extra file read is needed.

The first MCP content block contains the JSON summary. Each `image_content_index` points to its image block in that same `content` array (first image is index 1). Batch capture images precede the final observation image, including on partial failure. `inline` uses JPEG and rejects `save_path`/`save_as`; `both` supports PNG via the filename extension. Prefer state assertions when no visual check is needed.

## Quick Start

### Option 1: Install from Release Archive

Use `winpilot-mcp-v0.7.0-win-x64.zip` built from this source (published archives are available under [Releases](https://github.com/Purestblues/winpilot-mcp/releases)). Hand it to an Agent that can read attachments and run local Windows commands, or extract it and follow its root README:

```powershell
# Replace qoder with the current host; preview before writing
powershell -NoProfile -File .\install.ps1 -Target qoder -DryRun -Json

# The same command installs, upgrades, or repairs the bundled version
powershell -NoProfile -File .\install.ps1 -Target qoder -Json

# Print registration settings without modifying files
powershell -NoProfile -File .\install.ps1 -Target codex -PrintConfig -Json

# Remove only the selected host registration and skill; preserve binary/backups
powershell -NoProfile -File .\install.ps1 -Target cursor -Uninstall -Json
```

The installer never edits Qoder's internal storage: the Agent completes registration through the host's supported MCP management interface. Host approvals and connector reloads may still be required. See [the installation guide](package/INSTALL.md) for targets, JSON results, recovery, and permissions.

### Option 2: Build from Source

Prerequisites: Rust MSVC toolchain on Windows (`x86_64-pc-windows-msvc`).

```powershell
# Run unit tests
cargo test

# Build release binary + manifest + payload checksums + release zip
powershell -NoProfile -File .\package.ps1

# Optional regression tests: Python 3.11+; isolated profiles under target/
python .\tests\installer_regression.py .\winpilot-mcp-v0.7.0-win-x64.zip

# Interactive GUI regression: opens and operates only its own WPF fixture
cargo test --release --test gui_batch -- --ignored --test-threads=1
```

---

## CLI Self-Diagnostics

```powershell
winpilot-mcp.exe --version       # Print version
winpilot-mcp.exe --help          # Show CLI options
winpilot-mcp.exe --list-windows  # Dump visible desktop windows as JSON
winpilot-mcp.exe --selftest      # Run Win32 window enum + UIA + capture self-test
winpilot-mcp.exe --check-update  # Check GitHub Releases (stable) for updates
winpilot-mcp.exe --self-update   # Download latest zip & hot-swap executable
```

Without arguments, `winpilot-mcp.exe` runs the MCP JSON-RPC 2.0 server over stdio.

---

## Coordinate & DPI Semantics

1. Process starts with `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
2. Pixel coordinates across GUI tools are **physical pixels**.
3. `gui_act` coordinates `(x, y)` are relative to the target window's outer bounding rectangle (`GetWindowRect` top-left origin):
   - `0.0 <= coord <= 1.0`: normalized ratio of window width/height.
   - `coord > 1.0`: physical pixel offset inside the window.

---

## Repository Layout

```text
├── src/
│   ├── main.rs            # CLI flags, DPI init, stdio JSON-RPC loop
│   ├── mcp/               # JSON-RPC 2.0 protocol types & MCP tool router
│   ├── tools/             # 8 MCP tool handlers & schema definitions
│   └── win32/             # Win32 window enum, GDI/PrintWindow capture, SendInput, UIA tree
├── package/
│   ├── install.ps1        # Multi-host installer, hot-swap upgrader, smoke test, uninstaller
│   ├── configs/           # Host MCP configuration templates
│   ├── skills/gui-verify/ # Agent workflow skill for desktop GUI verification
│   └── tools/probe.py     # Minimal UTF-8 stdio JSON-RPC probe
├── package.ps1            # Release build & archive packager
├── Cargo.toml
└── build.rs / app.rc      # Windows PE VERSIONINFO embedding
```

---

## License

[MIT](LICENSE)
