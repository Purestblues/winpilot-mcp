# WinPilot MCP 安装与配置指南

本文档说明如何将 `winpilot-mcp.exe` 与配套 `gui-verify` Skill 安装到本机开发环境。请先阅读下方的**受影响文件清单**，并在符合宿主策略及获得用户确认后执行安装脚本。

---

## 1. 受影响文件与目录清单

运行 `install.ps1` 时，仅会按本机已探测到的宿主目录执行以下写入（修改任何现有文件前都会先生成 `*.bak.<时间戳>` 备份）：

- **程序本体与安装记录**：
  - `%USERPROFILE%\.winpilot\bin\winpilot-mcp.exe`
  - `%USERPROFILE%\.winpilot\version.json`
  - `%USERPROFILE%\.winpilot\install.log`
- **Codex**（若存在 `~/.codex`）：
  - `~/.codex/config.toml`（仅追加或更新 `[mcp_servers.gui_controller]` 段，保留原有注释与其他配置）
  - `~/.codex/skills/gui-verify/SKILL.md`
- **Antigravity**（若存在 `~/.gemini/config` 或 `~/.gemini/antigravity`）：
  - `~/.gemini/config/mcp_config.json`（在 `mcpServers` 中写入 `gui_controller`）
  - `~/.gemini/antigravity/skills/gui-verify/SKILL.md` 及 `~/.gemini/config/skills/gui-verify/SKILL.md`
- **Claude Desktop**（若存在 `%APPDATA%\Claude`）：
  - `%APPDATA%\Claude\claude_desktop_config.json`
- **Cursor**（若存在 `~/.cursor` 或指定 `-WorkspaceDir` 下的 `.cursor`）：
  - `~/.cursor/mcp.json`
- **Windsurf**（若存在 `~/.codeium/windsurf`）：
  - `~/.codeium/windsurf/mcp_config.json`
- **Cline / Roo Code**（若存在对应 VS Code `globalStorage` 目录）：
  - `%APPDATA%\Code\User\globalStorage\saoudrizwan.claude-dev\settings\cline_mcp_settings.json`
  - `%APPDATA%\Code\User\globalStorage\rooveterinaryinc.roo-cline\settings\mcp_settings.json`
- **通用 Skill 目录**（仅在未匹配到上述宿主专属 Skill 时写入）：
  - `~/.agents/skills/gui-verify/SKILL.md`

---

## 2. 安装命令

> **提示**：首次运行未签名的新二进制或脚本时，Windows Defender / AMSI 首次扫描可能耗时 15~30 秒，脚本每一步都会输出实时进度，请勿中断。

1. **预览将修改的文件（Dry-Run，不写入磁盘）**：
   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File ./install.ps1 -DryRun
   ```

2. **执行安装与自动冒烟验证**：
   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File ./install.ps1
   ```
   安装结束后会自动拉起 `winpilot-mcp.exe` 执行 `initialize` + `tools/list` 冒烟测试并输出工具数量与耗时。

3. **仅打印单个宿主的已替换路径配置片段（不改动任何文件）**：
   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File ./install.ps1 -PrintConfig -Target codex
   ```
   `-Target` 可选值：`codex`、`antigravity`、`claude`、`cursor`、`windsurf`、`cline`。

4. **卸载（仅移除各宿主中的 `gui_controller` 配置与 `gui-verify` Skill，保留备份与程序文件）**：
   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File ./install.ps1 -Uninstall
   ```

---

## 3. 手动配置说明

不要直接复制 `configs/` 中的模板——模板中的 `__GUI_AGENT_EXE__` 为显式占位符，手工使用时必须替换为实际绝对路径（例如 `C:\Users\<user>\.winpilot\bin\winpilot-mcp.exe`），或使用 `-PrintConfig` 生成对应片段。

---

## 4. 可用工具一览（5 个 MCP 工具）

- `gui_list_windows`: 列出桌面可视窗口（默认过滤 IME 与辅助工具窗口）。
- `gui_inspect_window`: 抓取精简可交互 UI 树，支持 `budget` 与 `path` 子树下钻。
- `gui_capture`: 对窗口截图（支持遮挡捕获与裁剪），等比缩放长边 `<= 1024px` 落盘。
- `gui_act`: 预校验并批量执行 `click` / `type` / `hotkey` / `drag` / `scroll` / `wait` / `capture`。
- `gui_close_window`: 发送 `WM_CLOSE` 并核验关闭状态，支持 `force_kill_pid` 兜底。
