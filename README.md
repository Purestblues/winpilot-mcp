# WinPilot MCP (`winpilot-mcp`)

A **single-binary, zero-dependency** Windows native GUI control & visual debug [Model Context Protocol (MCP)](https://modelcontextprotocol.io/) server written in Rust (`user32`, `gdi32`, `dwmapi`, `UIAutomation`).

Built for AI coding agents (Antigravity, Claude Desktop, Codex, Cursor, Windsurf, Cline, Roo Code) to build, launch, inspect, operate, screenshot, and verify Windows desktop applications end-to-end without Python, Node.js, `.NET`, or WebDriver runtime dependencies.

---

## Features

- **Single Native Binary (~0.8 MB)**: Statically linked against MSVC CRT (`+crt-static`) with zero external runtime dependencies on Windows x86_64.
- **Token-Efficient Inspection & Capture**:
  - `gui_capture` scales screenshots so the longest edge is `<= 1024px`, saves PNG/JPEG to disk (default `~/.gui_cache/`), and returns file paths instead of blowing up the LLM context window with Base64 blobs.
  - `gui_inspect_window` traverses deep UIA trees (including Avalonia / WPF custom/unnamed containers), prioritizes interactive controls (`Input`, `Button`, `ComboBox`, `CheckBox`, `Toggle`, `MenuItem`, etc.), truncates cleanly on node boundaries with `budget` & `path` drill-down, and annotates offscreen/clipped controls (`onscreen=false`, `visible_rect`).
- **Safe & Reliable Action Chains (`gui_act`)**:
  - All-or-nothing pre-validation before any mouse/keyboard input is sent.
  - Supports `click` (coordinates or `element_path`), `type`, `hotkey`, `drag`, `scroll`, `wait`, and `capture`.
  - **CJK IME-safe typing** (`type_mode`: `auto` / `value` / `keys` / `paste`) prevents Chinese/Japanese/Korean IME hijacking via UIA `ValuePattern`, clipboard save/restore injection, or temporary IME state suppression.
  - **Viewport guard & hit-testing**: Refuses out-of-viewport pointer clicks unless `allow_outside: true`, and returns UIA `ElementFromPoint` `hit_tests` diagnostics after clicks.
- **Per-Monitor DPI Awareness v2**: Physical pixel coordinates consistently across `gui_list_windows`, `gui_inspect_window`, `gui_capture`, and `gui_act`.
- **One-Command Host Setup**: `install.ps1` auto-detects installed MCP hosts, preserves existing config comments/custom keys (with timestamped `.bak.*` backups), hot-swaps locked binaries, verifies SHA256, installs the `gui-verify` skill, and runs a live stdio MCP smoke test.

---

## MCP Tools (5 Tools)

| Tool | Purpose |
| :--- | :--- |
| `gui_list_windows` | Enumerate visible top-level windows (filters IME/helper tool windows, reports `is_minimized` and hex `handle`). |
| `gui_inspect_window` | Extract a compact, interactive-first UI Automation tree with `budget`, `path` drill-down, `include_unnamed`, and `visible_only`. |
| `gui_capture` | Capture an application window (supports occluded capture via `PrintWindow` and region cropping), scaled to `<= 1024px` max edge. |
| `gui_act` | Pre-validate and run batched actions (`click`, `type`, `hotkey`, `drag`, `scroll`, `wait`, `capture`) with fail-safe corner & viewport checks. |
| `gui_close_window` | Send `WM_CLOSE` and verify shutdown, with optional `force_kill_pid` fallback. |

---

## Quick Start

### Option 1: Install from Release Archive

Download `winpilot-mcp-v0.3.0-win-x64.zip` from [Releases](https://github.com/Purestblues/winpilot-mcp/releases), extract it, and run:

```powershell
# Preview changes without touching disk
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -DryRun

# Install binary, configure detected AI hosts, install gui-verify skill, and run smoke test
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
```

Other installer options:

```powershell
# Print snippet for a specific host without writing files (codex|antigravity|claude|cursor|windsurf|cline)
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -PrintConfig -Target codex

# Uninstall MCP registrations and skills (keeps binary & .bak.* backups)
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Uninstall
```

### Option 2: Build from Source

Prerequisites: Rust MSVC toolchain on Windows (`x86_64-pc-windows-msvc`).

```powershell
# Run unit tests
cargo test

# Build release binary + SHA256SUMS.txt + release zip
powershell -NoProfile -ExecutionPolicy Bypass -File .\package.ps1
```

---

## CLI Self-Diagnostics

```powershell
winpilot-mcp.exe --version       # Print version
winpilot-mcp.exe --help          # Show CLI options
winpilot-mcp.exe --list-windows  # Dump visible desktop windows as JSON
winpilot-mcp.exe --selftest      # Run Win32 window enum + UIA + capture self-test
```

Without arguments, `winpilot-mcp.exe` runs the MCP JSON-RPC 2.0 server over stdio.

---

## Coordinate & DPI Semantics

1. Process starts with `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
2. Pixel coordinates across all 5 tools are **physical pixels**.
3. `gui_act` coordinates `(x, y)` are relative to the target window's outer bounding rectangle (`GetWindowRect` top-left origin):
   - `0.0 <= coord <= 1.0`: normalized ratio of window width/height.
   - `coord > 1.0`: physical pixel offset inside the window.

---

## Repository Layout

```text
├── src/
│   ├── main.rs            # CLI flags, DPI init, stdio JSON-RPC loop
│   ├── mcp/               # JSON-RPC 2.0 protocol types & MCP tool router
│   ├── tools/             # 5 MCP tool handlers & schema definitions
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
