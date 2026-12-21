# WinPilot MCP — Agent 安装 / 更新入口

这是一个完整的 Windows GUI MCP 安装包，不是需要编译的源码。包内 `manifest.json` 是版本与入口信息的唯一依据。

**给接收此压缩包的 Agent：当用户将本包交给你部署时，完成“检查 → 安装或更新 → 注册当前宿主 → 验证”，不需要用户再解释命令或提供安装路径。** 若用户仅要求审阅、解包或分析，则只做其请求；本说明不替代用户授权，也不覆盖宿主权限规则。

## 默认执行流程

1. 将 ZIP 解压到本机独立临时目录，阅读本文件、`manifest.json` 和 `INSTALL.md`。只支持 64 位 Windows；若你运行在远程 Linux/云沙箱，使用用户已授权的 Windows 执行环境，否则说明限制，不要假装已经安装。
2. 识别你所在的宿主，然后先预览。不要仅因电脑上安装了多个客户端就全部修改。
   ```powershell
   powershell -NoProfile -File .\install.ps1 -Target qoder -DryRun -Json
   ```
   将 `qoder` 换成当前宿主：`codex`、`antigravity`、`claude`（仅 Claude Desktop）、`cursor`、`windsurf`、`cline` 或 `roo`。不确定时用 `auto`；它仅在检测到一个宿主时自动选中，多宿主或未知宿主返回 `binary` 模式及注册配置。Claude Code 等未内置适配的客户端使用 `binary`，随后通过其官方 MCP 接口注册。
3. 检查预览结果，在宿主允许的授权范围内，执行同一命令去掉 `-DryRun`。脚本自动区分首次安装、旧版升级和同版修复，无需额外 `-Update`。**本包安装不要调用 `-Update`：那是另一个在线升级入口。**
   ```powershell
   powershell -NoProfile -File .\install.ps1 -Target qoder -Json
   ```
4. 解析唯一的标准输出 JSON。进度走标准错误；退出码非零或 `status=error` 就停止，不要忽略失败。脚本会校验全部文件、保留旧程序和配置备份、安装对应 Skill，并验证二进制版本、8 个 MCP 工具及新增批处理动作。
5. **完成宿主注册，这是安装流程的一部分。**
   - 文件配置型宿主：脚本只合并所选宿主的 `gui_controller`，保留其他服务器、环境变量、自定义字段和已有权限设置。
   - **Qoder Desktop**：脚本不编辑 Qoder 内部存储。使用官方 `manage_app_mcp` 工具，根据返回的 `mcp_registration` 添加或更新连接器，具体步骤见 `INSTALL.md`；若无该工具，使用宿主支持的连接器导入入口，明确标注尚未连接。
   - 未识别宿主：根据 `mcp_registration`，使用当前宿主的官方 MCP 注册工具或已确认的配置接口。不要猜配置文件位置。
6. 使用宿主支持的重载/重连操作刷新 MCP 和工具 Schema；若只能重启应用，告知用户这一项必要动作，不自动关闭用户正在工作的应用。核对实际会话中 `gui_act` 已包含 `target`、`observe`、`fill`、`set_checked`、`wait_for`、`assert`。同时确认 `gui_capture` 包含 `delivery`（`file`、`inline`、`both`）和 `max_edge`，以区分新版与旧连接器。可调用一次只读 `gui_list_windows` 验证连通性，不要通过随意点击用户窗口来验证安装。
7. 向用户简短报告版本、安装或升级结果、连接器是否已加载，以及是否还需重启。**“文件安装成功”“MCP 冒烟通过”“当前会话已经连接”是三个不同状态，不要混为一谈。**

## 安装包里有什么

- `winpilot-mcp.exe`：单文件程序，无需 Rust、Python、Node.js、.NET 或 FFmpeg 运行时。
- `install.ps1`：预览、安装/更新、同版修复、配置合并、备份与 MCP 冒烟验证。
- `manifest.json` / `SHA256SUMS.txt`：机器可读入口及全部载荷的 SHA-256 校验。
- `skills/gui-verify/SKILL.md`：高效 GUI 操作与验证工作流。
- `INSTALL.md`：宿主注册、权限边界、异常处理及受影响文件。
- `configs/`：手动配置参考；不能原样复制其中的路径占位符。
- `tools/probe.py`：可选开发诊断工具，安装不依赖 Python。

## 这一版的效率能力

`gui_act` 可一次完成 `fill → set_checked → click → wait_for → assert`，并用 `observe` 返回最终控件树或截图。按完整 AutomationId 或名称定位，不必每次先截图；运行失败会停止后续动作，返回已完成步骤、错误和当前界面，不能盲目整批重放。

## 安全与限制

- 安装默认在当前用户目录完成，不需要管理员权限，不关闭宿主、不杀旧进程、不改变防火墙或审批设置。
- SHA-256 校验用于发现损坏和文件不一致，不等同于发布者数字签名；仍应确认压缩包来源可信。
- PowerShell、杀毒软件或宿主要求批准时，保留该批准步骤；不要自动禁用防护或永久修改执行策略。
- 损坏的 JSON、非标准 TOML、同名远程连接器或降级请求会明确失败，避免覆盖其他配置。
- 软件只提供本地 Windows GUI 能力；不能承诺所有模型或所有宿主会自动执行附件中的安装流程，需宿主允许读取附件、运行本地命令和注册 MCP。
