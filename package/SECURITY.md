# Security Policy

## 二进制签名与完整性校验

- 当前发布包中的 `winpilot-mcp.exe` **尚未进行商业代码签名（Authenticode NotSigned）**。在启用 SmartScreen 或严格应用控制策略的环境中，首次执行可能会弹出拦截提示，或触发 Windows Defender / AMSI 数十秒的首次扫描。
- 每次打包均会在压缩包根目录生成 `SHA256SUMS.txt`，`install.ps1` 安装时会自动核对 `winpilot-mcp.exe` 的 SHA256 哈希值（如不匹配将中止安装）。

手动校验命令：

```powershell
Get-FileHash .\winpilot-mcp.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

## 权限与安全模型

- `winpilot-mcp.exe` 仅在当前用户权限（通常为 Medium Integrity Level）下运行，遵循 Windows UIPI（用户界面特权隔离），无法操控高于自身权限的管理员窗口。
- `gui_act` 内置左上角鼠标逃逸 Fail-Safe（在批处理步骤间若检测到光标被移至 `(0..2, 0..2)` 且非上一动作目标，则中止执行）及批次超时保护（默认 30 秒）。
- 建议仅在受信任的本地开发环境启用本 MCP 服务。
