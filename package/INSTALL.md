# WinPilot MCP 安装与宿主注册

入口是包内 `README.md`；版本取自 `manifest.json`。首次安装和从旧版升级使用同一条命令，无需选择安装模式。

## 命令

```powershell
# Agent 根据当前宿主填写 Target；先预览再执行。
powershell -NoProfile -File .\install.ps1 -Target qoder -DryRun -Json
powershell -NoProfile -File .\install.ps1 -Target qoder -Json

# 同一命令再次执行会检查并修复，不重复覆盖相同配置或复制相同程序。
# 如只需原始 MCP 配置片段：
powershell -NoProfile -File .\install.ps1 -Target qoder -PrintConfig -Json
```

`-Target`：`auto`（默认）、`qoder`、`codex`、`antigravity`、`claude`（Claude Desktop）、`cursor`、`windsurf`、`cline`、`roo`、`binary`、`all`。`all` 只应在用户明确要求配置所有检测到的宿主时使用。`auto` 遇到多宿主不擅自选择，Agent 应根据当前会话重新指定 Target，或使用返回配置注册当前客户端。

`-WorkspaceDir` 仅用于显式指定 Cursor 工作区配置；默认用户级安装。`-UserHome`、`-AppDataDir` 用于重定向安装位置和隔离测试，正常安装不要传测试目录。

## 机器可读返回

指定 `-Json` 时标准输出仅有一个 JSON 对象，进度输出到标准错误。成功退出码为 0，失败为 1。

- `status`：`dry_run` / `installed` / `updated` / `repaired` / `already_current` / `unregistered` / `error`。
- `operation`：本包检测出的安装、升级或同版修复操作。
- `version`、`previous_version`、`exe_path`：版本与固定安装路径。
- `target`、`detected_hosts`、`configured_hosts`：所选宿主、检测结果及预期/实际配置的宿主；`dry_run` 不代表已经写入。
- `mcp_registration`：`name: gui_controller` 和 `config: {command: <绝对路径>, args: []}`。
- `registration_required`：为 true 时，Agent 仍须通过当前宿主的正式接口注册，不能报告“已经可调用”。
- `smoke_test`：安装后 `status=ok`、正确版本和 `tools=8`。
- `changed_files`、`backups`：本次实际修改及恢复来源。
- `restart_required`：需要刷新宿主连接或工具 Schema；不授权终止宿主进程。

## Qoder Desktop：由 Agent 使用官方连接器工具注册

脚本 `-Target qoder` 安装程序和共享 Skill，但**不读取或编辑 Qoder 内部配置文件/数据库**。

有 `manage_app_mcp` 时：

1. 调用 `list_servers`，必要时分页，查找当前配置中的 `gui_controller`。不要凭显示名称捏造 target。
2. 若已有对应本地 WinPilot 连接器，使用列表返回的配置 target 调用 `get_server`，取得 `sourceRevision` 和 `supportedActions`。仅在支持更新时，以返回 target 和 `expectedSourceRevision` 更新 `config.command`、`config.args`；保留其他字段，不把脱敏配置整份写回。
3. 若没有，使用 `add`，`name=gui_controller`、`config` 取自脚本结果、用户级范围。若同名连接器属于其他产品/远程服务，停止并解释冲突，不覆盖它。
4. 若原连接器被用户禁用或需要授权，按宿主权限规则处理，不擅自解除限制。随后使用工具支持的重连动作；检查 `list_session_servers` 和实际工具列表，必要时告知用户重启宿主。
5. Skill 已写入脚本报告的路径；若当前 Qoder 不读取共享 Skill 目录，使用其官方 Skill 导入工具导入包内 Skill，不改内部索引或数据库。新版 MCP 自身的 Instructions 也包含批处理策略，Skill 未刷新不影响 MCP 冒烟验证。

其他 Agent 的注册工具名称可能不同，应使用其官方 MCP 管理入口，不能照搬 Qoder 工具名。

## 受影响文件

程序固定安装至 `%USERPROFILE%\.winpilot\bin\winpilot-mcp.exe`，避免宿主配置指向稍后会被清理的解压目录；元数据和日志在同级 `.winpilot` 下。升级保留 `winpilot-mcp.exe.old.<时间戳>`，不杀正在使用旧版本的进程；旧会话需重连后才使用新程序。

仅修改所选宿主的已知公开配置位置：

| Target | MCP 配置 |
| --- | --- |
| codex | `~/.codex/config.toml` 的 `[mcp_servers.gui_controller]` |
| antigravity | `~/.gemini/config/mcp_config.json` |
| claude | `%APPDATA%/Claude/claude_desktop_config.json` |
| cursor | `~/.cursor/mcp.json`；显式 WorkspaceDir 时另加工作区 `.cursor/mcp.json` |
| windsurf | `~/.codeium/windsurf/mcp_config.json` |
| cline | `%APPDATA%/Code/User/globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json` |
| roo | `%APPDATA%/Code/User/globalStorage/rooveterinaryinc.roo-cline/settings/mcp_settings.json` |
| qoder / binary | 不直接写宿主配置，由 Agent 根据安装报告注册 |

Skill：Codex 写入 `~/.codex/skills/gui-verify/SKILL.md`；Antigravity 写入 `~/.gemini/antigravity/skills/gui-verify/SKILL.md`；其他目标使用 `~/.agents/skills/gui-verify/SKILL.md`。已存在的共享 Skill 也会同步，配置与 Skill 修改前保留 `.bak.<时间戳>`。

JSON 只替换当前 WinPilot 的启动路径与参数，保留其他 MCP、自定义 env、disabled、autoApprove 等设置。TOML 保留注释、其他表和自定义键；复杂多行 command/args 或带引号的目标表交由宿主接口处理，不冒险重写。

## 验证和异常恢复

- 安装前验证包内每个校验项，校验缺失或不匹配立即退出；再核对 PE 版本和 MCP 握手版本。
- 配置预检查失败时不替换二进制；二进制先暂存校验，再重命名切换，切换失败尝试恢复旧路径。
- 安装前后均做有超时的 `initialize` / `tools/list` 验证，并检查新增批处理动作。
- 冒烟子进程设置 `WINPILOT_DISABLE_UPDATE_CHECK=1`，不检查网络更新；安装不下载依赖。正常 MCP 会话仍可按原行为在后台检查新版本，用户也可在宿主 env 中明确设置该变量禁用后台检查。
- 安装不是覆盖所有文件的完整事务：如果后续写配置或验证失败，错误 JSON 保留已修改文件与备份列表，Agent 应按现场修复；不循环重试、不删除无关文件。
- 防降级始终开启。若已安装版本更新，停止而不是用旧附件覆盖；损坏包应重新取得，不跳过校验。
- 首次启动可能受系统安全扫描影响。脚本只对自己启动的冒烟进程设置超时，不结束其他应用。

## 卸载与在线升级

本包已含最新待安装程序，通常不需要以下命令。

```powershell
# 仅移除所选宿主的 WinPilot 注册和 Skill，保留程序、元数据、备份。
powershell -NoProfile -File .\install.ps1 -Target cursor -Uninstall -Json

# 显式在线检查 / 在线更新；使用已安装程序访问 GitHub Releases。
powershell -NoProfile -File .\install.ps1 -CheckUpdate
powershell -NoProfile -File .\install.ps1 -Update
```

Qoder 的卸载还需要 Agent 使用官方连接器工具移除对应注册，不会通过脚本修改内部存储。

## 8 个工具

`gui_list_windows`、`gui_inspect_window`、`gui_capture`、`gui_probe_video`、`gui_record`、`gui_act`、`gui_close_window`、`gui_check_update`。

功能验证优先批量 `gui_act`，使用语义 target、fill/set_checked、条件 wait_for/assert 和操作后 observe，避免逐步截图及模型轮询。
