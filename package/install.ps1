# install.ps1: WinPilot MCP 安装、热升级、冒烟验证与卸载脚本
[CmdletBinding()]
param(
    [switch]$DryRun,
    [switch]$Uninstall,
    [switch]$Force,
    [switch]$PrintConfig,
    [switch]$CheckUpdate,
    [switch]$Update,
    [ValidateSet("", "codex", "antigravity", "claude", "cursor", "windsurf", "cline")]
    [string]$Target = "",
    [string]$WorkspaceDir = ""
)

$ErrorActionPreference = "Stop"

$PackageVersion = "0.5.0"
$GitHubReleasesApi = "https://api.github.com/repos/Purestblues/winpilot-mcp/releases/latest"
$Timestamp = Get-Date -Format "yyyyMMddHHmmss"
$GuiAgentRoot = Join-Path $HOME ".winpilot"
$TargetBinDir = Join-Path $GuiAgentRoot "bin"
$ExeTarget = Join-Path $TargetBinDir "winpilot-mcp.exe"
$LogPath = Join-Path $GuiAgentRoot "install.log"
$VersionPath = Join-Path $GuiAgentRoot "version.json"

$LogLines = [System.Collections.Generic.List[string]]::new()

function Write-Log {
    param([string]$Message, [string]$Level = "INFO")
    $ts = Get-Date -Format "yyyy-MM-dd HH:mm:ss"
    $line = "[$ts][$Level] $Message"
    $LogLines.Add($line)
    if ($Level -eq "WARN") {
        Write-Warning $Message
    } elseif ($Level -eq "VERBOSE") {
        Write-Verbose $Message
    } else {
        Write-Host $Message
    }
}

function Flush-LogFile {
    if ($DryRun -or $PrintConfig) { return }
    try {
        if (!(Test-Path $GuiAgentRoot)) {
            New-Item -ItemType Directory -Path $GuiAgentRoot -Force | Out-Null
        }
        $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::AppendAllLines($LogPath, $LogLines, $utf8NoBom)
    } catch {
        Write-Warning "Failed to write install log at ${LogPath}: $_"
    }
}

function Write-Utf8NoBom {
    param([string]$Path, [string]$Content)
    if ($DryRun) {
        Write-Log "[DRY-RUN] Would write file: $Path"
        return
    }
    $parent = Split-Path -Parent $Path
    if ($parent -and !(Test-Path $parent)) {
        New-Item -ItemType Directory -Path $parent -Force | Out-Null
    }
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $Content, $utf8NoBom)
}

function Backup-FileIfExists {
    param([string]$Path)
    if (!(Test-Path $Path)) { return $null }
    $bakPath = "$Path.bak.$Timestamp"
    if ($DryRun) {
        Write-Log "[DRY-RUN] Would backup: $Path -> $bakPath"
    } else {
        Copy-Item -Path $Path -Destination $bakPath -Force
        Write-Log "Backed up existing file: $bakPath" "VERBOSE"
    }
    return $bakPath
}

function Test-FileLocked {
    param([string]$Path)
    if (!(Test-Path $Path)) { return $false }
    try {
        $fs = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None)
        $fs.Close()
        return $false
    } catch [System.IO.IOException] {
        return $true
    } catch {
        return $false
    }
}

function Detect-JsonIndent {
    param([string]$RawText)
    foreach ($ln in ($RawText -split "\r?\n")) {
        if ($ln -match '^( +)"') {
            $len = $Matches[1].Length
            if ($len -eq 2) { return 2 }
            if ($len -ge 4) { return 4 }
        }
    }
    return 2
}

function Format-JsonWithIndent {
    param($Obj, [int]$IndentSpaces = 2)
    $rawJson = $Obj | ConvertTo-Json -Depth 16
    if ($IndentSpaces -eq 4) {
        return ($rawJson -replace "`r`n", "`n") + "`n"
    }
    $lines = $rawJson -split "\r?\n"
    $formatted = foreach ($ln in $lines) {
        if ($ln -match '^( +)(.*)$') {
            $groups = [int][math]::Floor($Matches[1].Length / 4)
            (" " * ($groups * $IndentSpaces)) + $Matches[2]
        } else {
            $ln
        }
    }
    return ($formatted -join "`n") + "`n"
}

function Merge-McpJson {
    param(
        [string]$ConfigPath,
        [string]$HostLabel,
        [string]$ServerName,
        [hashtable]$ServerEntry
    )

    $root = $null
    $indent = 2
    $hadExistingEntry = $false

    if (Test-Path $ConfigPath) {
        $null = Backup-FileIfExists -Path $ConfigPath
        $raw = [System.IO.File]::ReadAllText($ConfigPath, [System.Text.Encoding]::UTF8).Trim()
        if ($raw.Length -gt 0) {
            $indent = Detect-JsonIndent -RawText $raw
            try {
                $root = $raw | ConvertFrom-Json
            } catch {
                Write-Log "Existing JSON at $ConfigPath was invalid; initializing fresh object (backup saved)." "WARN"
                $root = [PSCustomObject]@{}
            }
        }
    }

    if ($null -eq $root) {
        $root = [PSCustomObject]@{}
    }

    if (-not ($root.PSObject.Properties.Name -contains "mcpServers") -or $null -eq $root.mcpServers) {
        $root | Add-Member -NotePropertyName "mcpServers" -NotePropertyValue ([PSCustomObject]@{}) -Force
    }

    if ($root.mcpServers.PSObject.Properties.Name -contains $ServerName) {
        $hadExistingEntry = $true
        if (-not $Force) {
            Write-Log "[$HostLabel] Existing '$ServerName' entry detected in $ConfigPath; backed up and updating." "WARN"
        }
    }

    $entryObj = [PSCustomObject]$ServerEntry
    $root.mcpServers | Add-Member -NotePropertyName $ServerName -NotePropertyValue $entryObj -Force

    if ($DryRun) {
        $actionWord = if ($hadExistingEntry) { "update" } else { "add" }
        Write-Log "[DRY-RUN] Would $actionWord '$ServerName' in $ConfigPath"
        return
    }

    $jsonText = Format-JsonWithIndent -Obj $root -IndentSpaces $indent
    Write-Utf8NoBom -Path $ConfigPath -Content $jsonText
}

function Remove-McpJsonEntry {
    param(
        [string]$ConfigPath,
        [string]$HostLabel,
        [string]$ServerName
    )
    if (!(Test-Path $ConfigPath)) { return $false }
    $raw = [System.IO.File]::ReadAllText($ConfigPath, [System.Text.Encoding]::UTF8).Trim()
    if ($raw.Length -eq 0) { return $false }

    $indent = Detect-JsonIndent -RawText $raw
    try {
        $root = $raw | ConvertFrom-Json
    } catch {
        Write-Log "[$HostLabel] Could not parse $ConfigPath during uninstall; skipped." "WARN"
        return $false
    }

    if ($null -eq $root -or -not ($root.PSObject.Properties.Name -contains "mcpServers") -or $null -eq $root.mcpServers) {
        return $false
    }
    if (-not ($root.mcpServers.PSObject.Properties.Name -contains $ServerName)) {
        return $false
    }

    $null = Backup-FileIfExists -Path $ConfigPath
    if ($DryRun) {
        Write-Log "[DRY-RUN] Would remove '$ServerName' from $ConfigPath"
        return $true
    }

    $root.mcpServers.PSObject.Properties.Remove($ServerName)
    $jsonText = Format-JsonWithIndent -Obj $root -IndentSpaces $indent
    Write-Utf8NoBom -Path $ConfigPath -Content $jsonText
    Write-Log "[$HostLabel] Removed '$ServerName' from $ConfigPath"
    return $true
}

function Format-TomlLiteralPath {
    param([string]$Path)
    if ($Path -notmatch "'") {
        return "'$Path'"
    }
    $escaped = $Path.Replace('\', '\\').Replace('"', '\"')
    return "`"$escaped`""
}

function Merge-CodexToml {
    param(
        [string]$TomlPath,
        [string]$ExePath
    )
    $cmdLiteral = Format-TomlLiteralPath -Path $ExePath
    $defaultSection = "[mcp_servers.gui_controller]`ncommand = $cmdLiteral`nargs = []`n"
    $sectionPattern = '(?ms)^[ \t]*\[mcp_servers\.gui_controller\][ \t]*\r?\n.*?(?=^[ \t]*\[|\z)'

    if (Test-Path $TomlPath) {
        $null = Backup-FileIfExists -Path $TomlPath
        $raw = [System.IO.File]::ReadAllText($TomlPath, [System.Text.Encoding]::UTF8)
        if ($raw -match $sectionPattern) {
            $existingBlock = $Matches[0]
            $lines = $existingBlock -split "\r?\n"
            $outLines = [System.Collections.Generic.List[string]]::new()
            $customKeys = [System.Collections.Generic.List[string]]::new()
            $sawCommand = $false
            $sawArgs = $false

            foreach ($ln in $lines) {
                if ($ln -match '^[ \t]*command[ \t]*=') {
                    $outLines.Add("command = $cmdLiteral")
                    $sawCommand = $true
                } elseif ($ln -match '^[ \t]*args[ \t]*=') {
                    $outLines.Add("args = []")
                    $sawArgs = $true
                } else {
                    if ($ln -match '^[ \t]*([A-Za-z0-9_.-]+)[ \t]*=') {
                        $customKeys.Add($Matches[1])
                    }
                    $outLines.Add($ln)
                }
            }

            if (-not $sawCommand) { $outLines.Insert(1, "command = $cmdLiteral") }
            if (-not $sawArgs) { $outLines.Insert([Math]::Min(2, $outLines.Count), "args = []") }

            if ($customKeys.Count -gt 0) {
                Write-Log ("[Codex] Preserved custom keys in [mcp_servers.gui_controller]: " + ($customKeys -join ", "))
            } elseif (-not $Force) {
                Write-Log "[Codex] Existing [mcp_servers.gui_controller] found in $TomlPath; backed up and updating." "WARN"
            }

            if ($DryRun) {
                Write-Log "[DRY-RUN] Would update [mcp_servers.gui_controller] in $TomlPath"
                return
            }

            $mergedSection = (($outLines -join "`n").TrimEnd()) + "`n"
            if ($existingBlock.EndsWith("`n`n") -or $existingBlock.EndsWith("`r`n`r`n")) {
                $mergedSection += "`n"
            }
            $updated = [regex]::Replace($raw, $sectionPattern, [System.Text.RegularExpressions.MatchEvaluator]{ param($m) $mergedSection })
            Write-Utf8NoBom -Path $TomlPath -Content $updated
        } else {
            if ($DryRun) {
                Write-Log "[DRY-RUN] Would append [mcp_servers.gui_controller] to $TomlPath"
                return
            }
            $sep = if ($raw.Length -eq 0) { "" } elseif ($raw.EndsWith("`n")) { "`n" } else { "`n`n" }
            Write-Utf8NoBom -Path $TomlPath -Content ($raw + $sep + $defaultSection)
        }
    } else {
        if ($DryRun) {
            Write-Log "[DRY-RUN] Would create $TomlPath with [mcp_servers.gui_controller]"
            return
        }
        Write-Utf8NoBom -Path $TomlPath -Content $defaultSection
    }
}

function Remove-CodexTomlEntry {
    param([string]$TomlPath)
    if (!(Test-Path $TomlPath)) { return $false }
    $raw = [System.IO.File]::ReadAllText($TomlPath, [System.Text.Encoding]::UTF8)
    $sectionPattern = '(?ms)\r?\n?[ \t]*\[mcp_servers\.gui_controller\][ \t]*\r?\n.*?(?=^[ \t]*\[|\z)'
    if ($raw -notmatch $sectionPattern) { return $false }

    $null = Backup-FileIfExists -Path $TomlPath
    if ($DryRun) {
        Write-Log "[DRY-RUN] Would remove [mcp_servers.gui_controller] from $TomlPath"
        return $true
    }

    $updated = [regex]::Replace($raw, $sectionPattern, "")
    $updated = $updated.TrimEnd() + "`n"
    Write-Utf8NoBom -Path $TomlPath -Content $updated
    Write-Log "[Codex] Removed [mcp_servers.gui_controller] from $TomlPath"
    return $true
}

function Install-SkillFile {
    param(
        [string]$SkillSource,
        [string]$SkillTarget,
        [string]$HostLabel
    )
    if (!(Test-Path $SkillSource)) { return }
    if (Test-Path $SkillTarget) {
        $null = Backup-FileIfExists -Path $SkillTarget
        if (-not $Force) {
            Write-Log "[$HostLabel] Existing skill detected at $SkillTarget; backed up and updating." "WARN"
        }
    }
    if ($DryRun) {
        Write-Log "[DRY-RUN] Would copy SKILL.md -> $SkillTarget"
        return
    }
    $dir = Split-Path -Parent $SkillTarget
    if (!(Test-Path $dir)) {
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
    }
    Copy-Item -Path $SkillSource -Destination $SkillTarget -Force
}

function Remove-SkillFile {
    param([string]$SkillTarget, [string]$HostLabel)
    if (!(Test-Path $SkillTarget)) { return $false }
    if ($DryRun) {
        Write-Log "[DRY-RUN] Would remove skill: $SkillTarget"
        return $true
    }
    Remove-Item -Path $SkillTarget -Force
    Write-Log "[$HostLabel] Removed skill: $SkillTarget"

    $skillDir = Split-Path -Parent $SkillTarget
    if (Test-Path $skillDir) {
        $remaining = @(Get-ChildItem -Path $skillDir -Force)
        if ($remaining.Count -eq 0) {
            Remove-Item -Path $skillDir -Force
            Write-Log "[$HostLabel] Cleaned empty directory: $skillDir" "VERBOSE"
        } else {
            $names = ($remaining | ForEach-Object { $_.Name }) -join ", "
            Write-Log "[$HostLabel] Preserved backup/other files in ${skillDir}: $names"
        }
    }
    return $true
}

function Invoke-SmokeTest {
    param([string]$ExePath)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $ExePath
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.UTF8Encoding]::new($false)
    $psi.CreateNoWindow = $true

    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $proc = [System.Diagnostics.Process]::Start($psi)
    $writer = New-Object System.IO.StreamWriter($proc.StandardInput.BaseStream, [System.Text.UTF8Encoding]::new($false))
    $writer.AutoFlush = $true

    try {
        $initReq = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"install-smoke","version":"1.0"}}}'
        $writer.WriteLine($initReq)
        $initLine = $proc.StandardOutput.ReadLine()
        if (-not $initLine) {
            $errText = $proc.StandardError.ReadToEnd()
            throw "initialize returned empty response. stderr=$errText"
        }
        $initObj = $initLine | ConvertFrom-Json
        if (-not $initObj.result.serverInfo) {
            throw "Unexpected initialize response: $initLine"
        }

        $writer.WriteLine('{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}')
        $writer.WriteLine('{"jsonrpc":"2.0","id":2,"method":"tools/list"}')
        $toolsLine = $proc.StandardOutput.ReadLine()
        if (-not $toolsLine) {
            $errText = $proc.StandardError.ReadToEnd()
            throw "tools/list returned empty response. stderr=$errText"
        }
        $toolsObj = $toolsLine | ConvertFrom-Json
        $toolCount = $toolsObj.result.tools.Count
        if ($toolCount -lt 5) {
            throw "Expected >= 5 tools, got $toolCount"
        }
        $sw.Stop()
        Write-Log ("smoke test: OK ({0} tools, {1}ms)" -f $toolCount, $sw.ElapsedMilliseconds)
    } finally {
        try { $writer.Close() } catch {}
        if (-not $proc.HasExited) {
            $proc.WaitForExit(2000) | Out-Null
            if (-not $proc.HasExited) { $proc.Kill() }
        }
    }
}

# Handle -PrintConfig mode
if ($PrintConfig) {
    $hostKey = if ($Target) { $Target } else { "codex" }
    if ($hostKey -eq "codex") {
        $cmdLit = Format-TomlLiteralPath -Path $ExeTarget
        Write-Output "# Paste into $HOME\.codex\config.toml"
        Write-Output "[mcp_servers.gui_controller]"
        Write-Output "command = $cmdLit"
        Write-Output "args = []"
    } elseif ($hostKey -eq "cline") {
        $obj = @{
            mcpServers = @{
                gui_controller = @{
                    command     = $ExeTarget
                    args        = @()
                    disabled    = $false
                    autoApprove = @()
                }
            }
        }
        Write-Output (Format-JsonWithIndent -Obj $obj -IndentSpaces 2)
    } else {
        $obj = @{
            mcpServers = @{
                gui_controller = @{
                    command = $ExeTarget
                    args    = @()
                }
            }
        }
        Write-Output (Format-JsonWithIndent -Obj $obj -IndentSpaces 2)
    }
    exit 0
}

try {
    $SkillTargets = @(
        @{ Label = "Codex";       Path = (Join-Path $HOME ".codex\skills\gui-verify\SKILL.md") },
        @{ Label = "Antigravity"; Path = (Join-Path $HOME ".gemini\antigravity\skills\gui-verify\SKILL.md") },
        @{ Label = "Antigravity"; Path = (Join-Path $HOME ".gemini\config\skills\gui-verify\SKILL.md") },
        @{ Label = "Universal";   Path = (Join-Path $HOME ".agents\skills\gui-verify\SKILL.md") }
    )

    if ($CheckUpdate -or $Update) {
        $InstalledExe = if (Test-Path $ExeTarget) { $ExeTarget } else { Join-Path $PSScriptRoot "winpilot-mcp.exe" }
        Write-Log "Checking GitHub Releases (stable) for Purestblues/winpilot-mcp..."
        if (Test-Path $InstalledExe) {
            $jsonOut = & $InstalledExe --check-update
            if ($LASTEXITCODE -ne 0) {
                throw "Update check failed via $InstalledExe --check-update"
            }
            $info = $jsonOut | ConvertFrom-Json
        } else {
            $headers = @{ "User-Agent" = "winpilot-mcp-installer/$PackageVersion"; "Accept" = "application/vnd.github+json" }
            $rel = Invoke-RestMethod -Uri $GitHubReleasesApi -Headers $headers -TimeoutSec 10
            $zipAsset = $rel.assets | Where-Object { $_.name -like "*-win-x64.zip" } | Select-Object -First 1
            $latestClean = ($rel.tag_name -replace '^[vV]', '')
            $info = [PSCustomObject]@{
                current_version  = $PackageVersion
                latest_version   = $latestClean
                latest_tag       = $rel.tag_name
                update_available = ([version]$latestClean -gt [version]$PackageVersion)
                release_url      = $rel.html_url
                download_url     = if ($zipAsset) { $zipAsset.browser_download_url } else { $null }
            }
        }

        Write-Log ("Current: v{0} | Latest (stable): v{1} | Update available: {2}" -f $info.current_version, $info.latest_version, $info.update_available)
        if ($info.release_url) { Write-Log "Release page: $($info.release_url)" }

        if ($Update -and $info.update_available) {
            if ($DryRun) {
                Write-Log "[DRY-RUN] Would download $($info.download_url) and hot-swap $ExeTarget"
                exit 0
            }
            if (!(Test-Path $InstalledExe)) {
                throw "Installed binary not found; download $($info.download_url) and run install.ps1."
            }
            Write-Log "Downloading and applying update v$($info.latest_version)..."
            $applyOut = & $InstalledExe --self-update
            if ($LASTEXITCODE -ne 0) {
                throw "Self-update failed"
            }
            Write-Log $applyOut
        }
        exit 0
    }

    if ($Uninstall) {
        Write-Log "[1/3] Removing gui_controller MCP registrations..."
        if (Remove-CodexTomlEntry -TomlPath (Join-Path $HOME ".codex\config.toml")) {}
        if (Remove-McpJsonEntry -ConfigPath (Join-Path $HOME ".gemini\config\mcp_config.json") -HostLabel "Antigravity" -ServerName "gui_controller") {}
        if (Remove-McpJsonEntry -ConfigPath (Join-Path $env:APPDATA "Claude\claude_desktop_config.json") -HostLabel "Claude Desktop" -ServerName "gui_controller") {}
        if (Remove-McpJsonEntry -ConfigPath (Join-Path $HOME ".cursor\mcp.json") -HostLabel "Cursor" -ServerName "gui_controller") {}
        if ($WorkspaceDir) {
            if (Remove-McpJsonEntry -ConfigPath (Join-Path $WorkspaceDir ".cursor\mcp.json") -HostLabel "Cursor Workspace" -ServerName "gui_controller") {}
        }
        if (Remove-McpJsonEntry -ConfigPath (Join-Path $HOME ".codeium\windsurf\mcp_config.json") -HostLabel "Windsurf" -ServerName "gui_controller") {}
        if (Remove-McpJsonEntry -ConfigPath (Join-Path $env:APPDATA "Code\User\globalStorage\saoudrizwan.claude-dev\settings\cline_mcp_settings.json") -HostLabel "Cline" -ServerName "gui_controller") {}
        if (Remove-McpJsonEntry -ConfigPath (Join-Path $env:APPDATA "Code\User\globalStorage\rooveterinaryinc.roo-cline\settings\mcp_settings.json") -HostLabel "Roo Code" -ServerName "gui_controller") {}

        Write-Log "[2/3] Removing gui-verify skills..."
        foreach ($st in $SkillTargets) {
            $null = Remove-SkillFile -SkillTarget $st.Path -HostLabel $st.Label
        }

        Write-Log "[3/3] Updating installation metadata..."
        if (-not $DryRun -and (Test-Path $VersionPath)) {
            $verObj = [PSCustomObject]@{
                version        = $PackageVersion
                uninstalled_at = (Get-Date).ToString("o")
                exe_preserved  = $ExeTarget
                hosts          = @()
            }
            Write-Utf8NoBom -Path $VersionPath -Content (Format-JsonWithIndent -Obj $verObj -IndentSpaces 2)
        }
        Write-Log "Uninstall complete. Binary and .bak.* backups preserved in $GuiAgentRoot"
        exit 0
    }

    # Install / Hot-Upgrade flow
    Write-Log "[1/6] Verifying winpilot-mcp.exe integrity (first-run AV scan may take ~15-30s)..."
    $ExeSource = Join-Path $PSScriptRoot "winpilot-mcp.exe"
    if (!(Test-Path $ExeSource)) {
        throw "Cannot find winpilot-mcp.exe next to install.ps1 at $ExeSource"
    }

    $actualHash = (Get-FileHash -Path $ExeSource -Algorithm SHA256).Hash.ToLowerInvariant()
    $sumsFile = Join-Path $PSScriptRoot "SHA256SUMS.txt"
    if (Test-Path $sumsFile) {
        $sumContent = Get-Content -Path $sumsFile -Raw
        if ($sumContent -match '([0-9a-fA-F]{64})\s+\*?winpilot-mcp\.exe') {
            $expectedHash = $Matches[1].ToLowerInvariant()
            if ($actualHash -ne $expectedHash) {
                throw "SHA256 mismatch for winpilot-mcp.exe! Expected=$expectedHash Actual=$actualHash"
            }
            Write-Log "      SHA256 verified: $actualHash"
        }
    } else {
        Write-Log "      SHA256: $actualHash"
    }

    Write-Log "[2/6] Installing executable -> $ExeTarget"
    if ($DryRun) {
        if (Test-FileLocked -Path $ExeTarget) {
            Write-Log "[DRY-RUN] Target exe appears locked by a running host; would rename old exe to $ExeTarget.old.$Timestamp before copying." "WARN"
        }
        Write-Log "[DRY-RUN] Would copy $ExeSource -> $ExeTarget"
    } else {
        if (!(Test-Path $TargetBinDir)) {
            New-Item -ItemType Directory -Path $TargetBinDir -Force | Out-Null
        }
        # Clean up unlocked .old.* files from earlier upgrades (best-effort)
        Get-ChildItem -Path $TargetBinDir -Filter "winpilot-mcp.exe.old.*" -ErrorAction SilentlyContinue | ForEach-Object {
            Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue
        }

        try {
            Copy-Item -Path $ExeSource -Destination $ExeTarget -Force -ErrorAction Stop
        } catch [System.IO.IOException] {
            $oldExe = "$ExeTarget.old.$Timestamp"
            Write-Log "Existing winpilot-mcp.exe is locked by a running host; hot-swapping via rename -> $oldExe" "WARN"
            Move-Item -LiteralPath $ExeTarget -Destination $oldExe -Force -ErrorAction Stop
            Copy-Item -Path $ExeSource -Destination $ExeTarget -Force -ErrorAction Stop
            Write-Log "Hot-swap succeeded! Running host processes using the old binary will switch to v$PackageVersion after host restart." "WARN"
        }
    }

    Write-Log "[3/6] Detecting installed AI hosts & injecting MCP config..."
    $ConfiguredHosts = [System.Collections.Generic.List[string]]::new()
    $SkillSource = Join-Path $PSScriptRoot "skills\gui-verify\SKILL.md"
    $StandardEntry = @{ command = $ExeTarget; args = @() }
    $ClineEntry = @{ command = $ExeTarget; args = @(); disabled = $false; autoApprove = @() }
    $HostSkillInstalled = $false

    # Codex (TOML + Skill)
    $CodexDir = Join-Path $HOME ".codex"
    $CodexToml = Join-Path $CodexDir "config.toml"
    if ((Test-Path $CodexDir) -or (Test-Path $CodexToml)) {
        Merge-CodexToml -TomlPath $CodexToml -ExePath $ExeTarget
        Install-SkillFile -SkillSource $SkillSource -SkillTarget (Join-Path $CodexDir "skills\gui-verify\SKILL.md") -HostLabel "Codex"
        $HostSkillInstalled = $true
        $ConfiguredHosts.Add("Codex ($CodexToml)")
    }

    # Antigravity (JSON + Skill)
    $AntigravityDir = Join-Path $HOME ".gemini\antigravity"
    $GeminiConfigDir = Join-Path $HOME ".gemini\config"
    if ((Test-Path $AntigravityDir) -or (Test-Path $GeminiConfigDir)) {
        $GeminiMcpPath = Join-Path $GeminiConfigDir "mcp_config.json"
        Merge-McpJson -ConfigPath $GeminiMcpPath -HostLabel "Antigravity" -ServerName "gui_controller" -ServerEntry $StandardEntry
        if (Test-Path $AntigravityDir) {
            Install-SkillFile -SkillSource $SkillSource -SkillTarget (Join-Path $AntigravityDir "skills\gui-verify\SKILL.md") -HostLabel "Antigravity"
            $HostSkillInstalled = $true
        }
        if (Test-Path $GeminiConfigDir) {
            Install-SkillFile -SkillSource $SkillSource -SkillTarget (Join-Path $GeminiConfigDir "skills\gui-verify\SKILL.md") -HostLabel "Antigravity"
            $HostSkillInstalled = $true
        }
        $ConfiguredHosts.Add("Antigravity ($GeminiMcpPath)")
    }

    # Claude Desktop
    $ClaudeDir = Join-Path $env:APPDATA "Claude"
    if (Test-Path $ClaudeDir) {
        $ClaudeConfigPath = Join-Path $ClaudeDir "claude_desktop_config.json"
        Merge-McpJson -ConfigPath $ClaudeConfigPath -HostLabel "Claude Desktop" -ServerName "gui_controller" -ServerEntry $StandardEntry
        $ConfiguredHosts.Add("Claude Desktop ($ClaudeConfigPath)")
    }

    # Cursor
    $CursorGlobalDir = Join-Path $HOME ".cursor"
    if (Test-Path $CursorGlobalDir) {
        $CursorConfigPath = Join-Path $CursorGlobalDir "mcp.json"
        Merge-McpJson -ConfigPath $CursorConfigPath -HostLabel "Cursor" -ServerName "gui_controller" -ServerEntry $StandardEntry
        $ConfiguredHosts.Add("Cursor ($CursorConfigPath)")
    }
    if ($WorkspaceDir -and (Test-Path (Join-Path $WorkspaceDir ".cursor"))) {
        $WsCursorPath = Join-Path $WorkspaceDir ".cursor\mcp.json"
        Merge-McpJson -ConfigPath $WsCursorPath -HostLabel "Cursor Workspace" -ServerName "gui_controller" -ServerEntry $StandardEntry
        $ConfiguredHosts.Add("Cursor Workspace ($WsCursorPath)")
    }

    # Windsurf
    $WindsurfDir = Join-Path $HOME ".codeium\windsurf"
    if (Test-Path $WindsurfDir) {
        $WindsurfConfigPath = Join-Path $WindsurfDir "mcp_config.json"
        Merge-McpJson -ConfigPath $WindsurfConfigPath -HostLabel "Windsurf" -ServerName "gui_controller" -ServerEntry $StandardEntry
        $ConfiguredHosts.Add("Windsurf ($WindsurfConfigPath)")
    }

    # Cline & Roo Code
    $ClineSettingsDir = Join-Path $env:APPDATA "Code\User\globalStorage\saoudrizwan.claude-dev\settings"
    if (Test-Path $ClineSettingsDir) {
        $ClineConfigPath = Join-Path $ClineSettingsDir "cline_mcp_settings.json"
        Merge-McpJson -ConfigPath $ClineConfigPath -HostLabel "Cline" -ServerName "gui_controller" -ServerEntry $ClineEntry
        $ConfiguredHosts.Add("Cline ($ClineConfigPath)")
    }
    $RooSettingsDir = Join-Path $env:APPDATA "Code\User\globalStorage\rooveterinaryinc.roo-cline\settings"
    if (Test-Path $RooSettingsDir) {
        $RooConfigPath = Join-Path $RooSettingsDir "mcp_settings.json"
        Merge-McpJson -ConfigPath $RooConfigPath -HostLabel "Roo Code" -ServerName "gui_controller" -ServerEntry $ClineEntry
        $ConfiguredHosts.Add("Roo Code ($RooConfigPath)")
    }

    Write-Log "[4/6] Checking fallback universal skill (~/.agents/skills)..."
    $UniversalSkillPath = Join-Path $HOME ".agents\skills\gui-verify\SKILL.md"
    if (-not $HostSkillInstalled) {
        Install-SkillFile -SkillSource $SkillSource -SkillTarget $UniversalSkillPath -HostLabel "Universal"
    } elseif (Test-Path $UniversalSkillPath) {
        Write-Log "Skipping ~/.agents/skills to avoid duplicate registration (host-specific skill already installed; existing duplicate at $UniversalSkillPath)." "WARN"
    } else {
        Write-Log "      Skipped ~/.agents/skills (host-specific skill already installed)."
    }

    Write-Log "[5/6] Recording version metadata -> $VersionPath"
    $verData = [PSCustomObject]@{
        version      = $PackageVersion
        installed_at = (Get-Date).ToString("o")
        exe_path     = $ExeTarget
        sha256       = $actualHash
        hosts        = @($ConfiguredHosts)
    }
    Write-Utf8NoBom -Path $VersionPath -Content (Format-JsonWithIndent -Obj $verData -IndentSpaces 2)

    Write-Log "[6/6] Running MCP smoke test (initialize + tools/list)..."
    if ($DryRun) {
        Write-Log "[DRY-RUN] Would run smoke test against $ExeTarget"
    } else {
        Invoke-SmokeTest -ExePath $ExeTarget
    }

    Write-Log "Installation complete. Registered hosts ($($ConfiguredHosts.Count)):"
    foreach ($h in $ConfiguredHosts) {
        Write-Log "  - $h"
    }
}
finally {
    Flush-LogFile
}
