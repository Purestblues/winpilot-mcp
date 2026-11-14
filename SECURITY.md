# Security Policy

## Binary Signing & Integrity Verification

- Release binaries of `winpilot-mcp.exe` are currently **not Authenticode-signed**. Windows SmartScreen or Windows Defender / AMSI may take 15–30 seconds on first run or show an unrecognized publisher prompt.
- Every release archive ships with `SHA256SUMS.txt`. Running `install.ps1` automatically verifies the SHA256 hash of `winpilot-mcp.exe` before copying it.

Manual verification:

```powershell
Get-FileHash .\winpilot-mcp.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

## Privilege & Safety Model

- `winpilot-mcp.exe` runs under the current user's Medium Integrity Level and respects Windows UIPI (User Interface Privilege Isolation) — it cannot inject input into elevated (Administrator) windows from a non-elevated host.
- `gui_act` includes a top-left corner fail-safe (`0..2, 0..2`) and batch execution timeout guard (default 30s).
- Only enable this MCP server in trusted local development environments.
