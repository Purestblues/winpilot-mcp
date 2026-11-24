# WinPilot MCP (`winpilot-mcp`)

基于 Rust 与 Windows 原生 API（`user32` / `gdi32` / `dwmapi` / `UIAutomation`）构建的单文件零依赖 Windows GUI 控制与视觉调试 MCP Server。

## 核心特性

- **单文件零依赖**：静态链接 MSVC CRT，仅依赖 Windows 系统内置 DLL，无需 Python / Node.js / .NET / WebDriver。
- **Token 高效**：
  - `gui_capture` 将截图缩放到长边 `<= 1024px` 并存盘返回路径，不传 Base64 进上下文。
  - `gui_probe_video` 内嵌确定性 H.264 测试视频（支持本地路径与 MCP `EmbeddedResource` 两种投递策略），优先识别已声明模态（参数 / `initialize` / `WINPILOT_VIDEO_CAPABILITY` / `winpilot_config.json`），未声明时发送测试视频实测模型视频输入能力。
  - `gui_record` 支持 5–60fps 窗口动效录制（WGC + GDI 内存缓冲兜底），提供 `high` / `medium` / `low` 三档视频等级，采用静态帧时长合并与质量优先 VBR 编码输出通用 H.264 MP4；默认 `output_mode: "auto"` 在支持视频时输出 MP4，不支持时自动退化到带毫秒时间戳的 Filmstrip 连续截图方案。
  - `gui_inspect_window` 透传未知/深层容器并优先保留交互控件（`Input`、`Button`、`ComboBox`、`Toggle`、`MenuItem` 等），按节点边界截断并支持 `budget`、`path`、`include_unnamed` 与 `visible_only`；对视口外/退化矩形自动标记 `onscreen=false`。
  - `gui_act` 支持预校验整批动作链（`click` / `hover` / `type` / `hotkey` / `drag` / `scroll` / `wait` / `capture` / `record_start` / `record_stop`）与顶层 `record` 同步录制，`type` 支持 `type_mode`（`auto` / `value` / `keys` / `paste`）绕过中文输入法干扰，`click` 默认拦截窗口外坐标并返回 `hit_tests` 诊断。
- **命令行自检与更新**：
  - `winpilot-mcp.exe --version`
  - `winpilot-mcp.exe --help`
  - `winpilot-mcp.exe --list-windows`
  - `winpilot-mcp.exe --selftest`
  - `winpilot-mcp.exe --check-update`
  - `winpilot-mcp.exe --self-update`

## 坐标与 DPI 语义

1. 进程启动即启用 `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`。
2. `gui_list_windows`、`gui_inspect_window`、`gui_capture` 与 `gui_act` 返回和接收的像素坐标均为**物理像素**。在高 DPI（如 200% 缩放）下，物理像素是逻辑坐标的 2 倍，请勿混用来自非 DPI-aware 工具的逻辑坐标。
3. `gui_act` 中的 `x`、`y` 均以目标窗口完整外接矩形（`GetWindowRect`）左上角为原点：
   - `0.0 <= coord <= 1.0`：按窗口宽高归一化比例计算（`1.0` 表示 100% 右/下边界）。
   - `coord > 1.0`：视为窗口内物理像素偏移。

## 能力边界与已知限制

- **UIPI 权限隔离**：中权限（非管理员）进程无法向高权限（以管理员身份运行）窗口注入 `SendInput` 键鼠事件，也无法跨隔离桌面（如非交互沙箱桌面）注入。
- **最小化窗口**：对最小化窗口调用 `gui_capture` 会报错提示先恢复/聚焦，不会生成空图或黑图。
- **多窗口模糊匹配**：若 `window_title` 同时匹配多个窗口，`gui_inspect_window` / `gui_capture` / `gui_act` / `gui_close_window` 会拒绝猜测并列出候选十六进制 `handle`，请使用精确 `handle`（如 `0x001A05B2`）消歧。
- **跨平台**：仅支持 Windows（x86_64）。

## 快速验证探针

安装包附带 [tools/probe.py](tools/probe.py)（固定 UTF-8 编码，避免 Windows GBK 控制台打印中文/emoji 报错），可用于快速测试 `initialize`、`tools/list` 与工具调用。
