# Changelog

## v0.3.1 (2026-11-14)

- **增强 Agent 自动按需触发能力**：
  - 优化 `gui-verify` Skill 的 `description`，补充明确的触发时机（创建/修改/修复任何 Windows 桌面或 GUI 应用代码时主动触发），避免 Agent 仅停留在编译通过。
  - 在 MCP `initialize` 响应中新增 `instructions` 字段，向 MCP 宿主与 Agent 声明服务端适用场景与主动自测指引。

## v0.3.0 (2026-11-14)

### Fixed (P0 / P1 / P2)
- **P0-1 中文输入法串字/吞字**：`gui_act` 的 `type` 新增 `type_mode`（`auto` / `keys` / `value` / `paste`，默认 `auto`）。支持通过 UIA `ValuePattern.SetValue` 直接赋值；在 CJK 输入法布局下对含字母文本自动采用剪贴板安全注入（自动保存/恢复原剪贴板），并在键盘模式下通过 `ImmGetDefaultIMEWnd` + `WM_IME_CONTROL(IMC_SETOPENSTATUS, 0)` 临时关闭中文输入法状态。
- **P0-2 UI 树误剪未知容器子树**：修复 `uia.rs` 在遇到 `0x0` 矩形、`IsOffscreen=true` 或未列入映射表的容器（如 Avalonia `Pane`/`Custom`/`Group`）时提前 `return` 导致整棵子树丢失的根因；提高原始递归深度上限至 36；补全 `Toggle`（`TogglePattern`）、`Spinner`、`SplitButton`、`Header`、`StatusBar`、`Progress` 等控件；新增 `include_unnamed`、`visible_only` 参数，并为类名型列表项自动拼接子节点文本生成 `label="..."`。
- **P1-1 升级占用文件热切换**：`install.ps1` 在目标 `winpilot-mcp.exe` 被运行中宿主锁定时，自动重命名为 `winpilot-mcp.exe.old.<时间戳>` 后写入新版，并提示重启宿主切换；同时清理历史未锁定的 `.old.*` 文件。
- **P1-2 视口外坐标保护**：`gui_inspect_window` 对与窗口视口不相交的控件标注 `onscreen=false`，对部分裁切的控件附带 `visible_rect`；`gui_act` 的 `click`/`drag`/`scroll` 默认拒绝落在窗口视口外的坐标（可通过 `allow_outside: true` 放行）。
- **P2-5.1 / 5.2 路径与截断提示修复**：全局唯一化 `node.path`（解决不同透传容器下生成重复 `/Text[i]` 的问题）；截断页脚仅在确实存在可展开父容器时输出 `inspect path="..."`。
- **P2-5.3 避免 Skill 重复写入**：`install.ps1` 在已安装宿主专属 Skill（如 `~/.codex/skills`）时跳过 `~/.agents/skills`，并在检测到残留重复文件时给出告警。
- **P2-5.4 点击命中反馈与按路径点击**：`gui_act` 每次 `click` 后执行 UIA `ElementFromPoint` 命中测试并返回 `hit_tests` 诊断信息；`click` 新增 `element_path` 支持直接按 UIA 路径点击。
- **P2-5.5 最小化窗口标识**：`gui_list_windows` 返回 `is_minimized` 字段，且 `find_window` 模糊匹配默认跳过最小化窗口。
- **P2-5.6 / 5.7 Codex TOML 自定义键保留与空目录清理**：升级 Codex `config.toml` 时保留 `[mcp_servers.gui_controller]` 段内自定义键（如 `startup_timeout_sec`）；卸载后自动清理空的 `gui-verify` 目录并报告保留的备份文件。

## v0.2.0 (2026-11-14)
- Complete `gui_act` `inputSchema` with all action fields and example.
- `gui_inspect_window` budget/path drill-down, interactive-first ordering, and `onscreen=false` on degenerate rects.
- `gui_list_windows` IME/tool window filtering and multi-match disambiguation.
- CLI flags (`--version`, `--help`, `--list-windows`, `--selftest`), PE `VERSIONINFO`, Codex TOML support, `-DryRun`, `-Uninstall`, `-PrintConfig`, backups, SHA256 verification, and post-install smoke test.

## v0.1.0 (2026-11-14)
- Initial release of `WinPilot MCP` (`winpilot-mcp`, formerly `gui-agent-mcp`) with 5 core tools (`gui_list_windows`, `gui_inspect_window`, `gui_capture`, `gui_act`, `gui_close_window`).
