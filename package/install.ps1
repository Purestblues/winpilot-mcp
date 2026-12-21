[CmdletBinding()]
param(
    [switch]$DryRun,
    [switch]$Uninstall,
    [switch]$PrintConfig,
    [switch]$CheckUpdate,
    [switch]$Update,
    [switch]$Json,
    [ValidateSet('auto', 'all', 'binary', 'qoder', 'codex', 'antigravity', 'claude', 'cursor', 'windsurf', 'cline', 'roo')]
    [string]$Target = 'auto',
    [string]$WorkspaceDir = '',
    [string]$UserHome = $HOME,
    [string]$AppDataDir = $env:APPDATA
)

$ErrorActionPreference = 'Stop'
$Root = Join-Path $UserHome '.winpilot'
$ExeTarget = Join-Path $Root 'bin\winpilot-mcp.exe'
$VersionPath = Join-Path $Root 'version.json'
$Stamp = (Get-Date -Format 'yyyyMMddHHmmssfff') + '.' + [guid]::NewGuid().ToString('N').Substring(0, 6)
$Changed = [System.Collections.Generic.List[string]]::new()
$Backups = [System.Collections.Generic.List[string]]::new()
$Log = [System.Collections.Generic.List[string]]::new()
$CanWriteLog = $false

function Write-ProgressLog([string]$Message) {
    $Log.Add($Message)
    if ($Json) { [Console]::Error.WriteLine($Message) } else { Write-Host $Message }
}

function Backup-File([string]$Path) {
    if (Test-Path -LiteralPath $Path) {
        $backup = "$Path.bak.$Stamp"
        Copy-Item -LiteralPath $Path -Destination $backup
        $Backups.Add($backup)
    }
}

function Write-Text([string]$Path, [string]$Content) {
    if ((Test-Path -LiteralPath $Path) -and [IO.File]::ReadAllText($Path) -ceq $Content) { return }
    if ($DryRun) { Write-ProgressLog "[DRY-RUN] Write $Path"; return }
    New-Item -ItemType Directory -Path (Split-Path -Parent $Path) -Force | Out-Null
    Backup-File $Path
    [IO.File]::WriteAllText($Path, $Content, [Text.UTF8Encoding]::new($false))
    $Changed.Add($Path)
}

function Read-ConfigJson([string]$Path) {
    if (!(Test-Path -LiteralPath $Path)) { return [pscustomobject]@{} }
    $raw = [IO.File]::ReadAllText($Path)
    if ([string]::IsNullOrWhiteSpace($raw)) { return [pscustomobject]@{} }
    try { $obj = ConvertFrom-Json -InputObject $raw } catch { throw "Invalid JSON in $Path. Refusing to overwrite it; use the host's supported settings interface to repair it." }
    if ($null -eq $obj -or $obj -isnot [pscustomobject]) { throw "Expected a JSON object in $Path" }
    if ($obj.PSObject.Properties.Name -contains 'mcpServers') {
        if ($null -eq $obj.mcpServers -or $obj.mcpServers -isnot [pscustomobject]) { throw "mcpServers must be an object in $Path" }
        if ($obj.mcpServers.PSObject.Properties.Name -contains 'gui_controller') {
            $entry = $obj.mcpServers.gui_controller
            if ($entry -isnot [pscustomobject] -or $entry.url -or [IO.Path]::GetFileName([string]$entry.command) -notmatch '^(winpilot-mcp|gui-agent-mcp)(\.exe)?$') {
                throw "gui_controller in $Path is not a recognized local WinPilot server; refusing to replace another connector."
            }
        }
    }
    return $obj
}

function Merge-Json([string]$Path, [bool]$Cline = $false) {
    $obj = Read-ConfigJson $Path
    if (-not ($obj.PSObject.Properties.Name -contains 'mcpServers')) {
        $obj | Add-Member mcpServers ([pscustomobject]@{})
    }
    if (-not ($obj.mcpServers.PSObject.Properties.Name -contains 'gui_controller')) {
        $entry = [pscustomobject]@{ command = $ExeTarget; args = @() }
        if ($Cline) { $entry | Add-Member disabled $false; $entry | Add-Member autoApprove @() }
        $obj.mcpServers | Add-Member gui_controller $entry
    } else {
        $entry = $obj.mcpServers.gui_controller
        if ($entry.command -ceq $ExeTarget -and $entry.PSObject.Properties.Name -contains 'args' -and @($entry.args).Count -eq 0) { return }
        $entry | Add-Member command $ExeTarget -Force
        $entry | Add-Member args @() -Force
    }
    Write-Text $Path (($obj | ConvertTo-Json -Depth 100) + "`n")
}

function Toml-Command {
    if ($ExeTarget -notmatch "'") { return "'$ExeTarget'" }
    return '"' + $ExeTarget.Replace('\', '\\').Replace('"', '\"') + '"'
}

function Merge-Toml([string]$Path) {
    $raw = if (Test-Path -LiteralPath $Path) { [IO.File]::ReadAllText($Path) } else { '' }
    $pattern = '(?ms)^[ \t]*\[mcp_servers\.gui_controller\][ \t]*(?:#[^\r\n]*)?(?:\r?\n|\z).*?(?=^[ \t]*\[|\z)'
    $command = 'command = ' + (Toml-Command)
    if ([regex]::Matches($raw, $pattern).Count -gt 1) { throw "Duplicate TOML gui_controller table in $Path" }
    if ($raw -match $pattern) {
        $block = $Matches[0]
        $lines = [System.Collections.Generic.List[string]]::new()
        $hasCommand = $false
        $hasArgs = $false
        foreach ($line in ($block -split '\r?\n')) {
            if ($line -match '^\s*command\s*=') {
                if ($hasCommand -or $line.Contains("'''") -or $line.Contains('"""') -or $line -notmatch '^\s*command\s*=\s*(?:"(?<basic>(?:\\.|[^"\\])*)"|\x27(?<literal>[^\x27]*)\x27)\s*(?<comment>#.*)?$') { throw "Unsupported TOML command in $Path requires host-assisted configuration" }
                $comment = $Matches['comment']
                $existingCommand = if ($Matches['literal']) { $Matches['literal'] } else { $Matches['basic'].Replace('\\', '\') }
                if ([IO.Path]::GetFileName($existingCommand) -notmatch '^(winpilot-mcp|gui-agent-mcp)(\.exe)?$') { throw "gui_controller in $Path is not a recognized local WinPilot server" }
                $lines.Add($command + $(if ($comment) { ' ' + $comment })); $hasCommand = $true
            } elseif ($line -match '^\s*args\s*=') {
                if ($hasArgs -or $line -notmatch '^\s*args\s*=\s*\[.*\]\s*(?<comment>#.*)?$') { throw "Unsupported TOML args in $Path requires host-assisted configuration" }
                $lines.Add('args = []' + $(if ($Matches['comment']) { ' ' + $Matches['comment'] })); $hasArgs = $true
            } else { $lines.Add($line) }
        }
        if (-not $hasCommand) { $lines.Insert(1, $command) }
        if (-not $hasArgs) { $lines.Insert(1, 'args = []') }
        $section = ($lines -join "`n").TrimEnd() + "`n`n"
        $updated = [regex]::Replace($raw, $pattern, [Text.RegularExpressions.MatchEvaluator]{ param($m) $section })
    } else {
        if ($raw -match '(?m)^[ \t]*\[[^\r\n]*gui_controller') {
            throw "Unsupported TOML gui_controller table in $Path requires host-assisted configuration"
        }
        $updated = $raw.TrimEnd() + "`n`n[mcp_servers.gui_controller]`n$command`nargs = []`n`n"
    }
    Write-Text $Path $updated
}

function Install-Skill([string]$Path) {
    $source = Join-Path $PSScriptRoot 'skills\gui-verify\SKILL.md'
    if ((Test-Path -LiteralPath $Path) -and (Get-FileHash -LiteralPath $Path).Hash -eq (Get-FileHash -LiteralPath $source).Hash) { return }
    if ($DryRun) { Write-ProgressLog "[DRY-RUN] Install skill $Path"; return }
    New-Item -ItemType Directory -Path (Split-Path -Parent $Path) -Force | Out-Null
    Backup-File $Path
    Copy-Item -LiteralPath $source -Destination $Path -Force
    $Changed.Add($Path)
}

function Verify-Package {
    $sums = Join-Path $PSScriptRoot 'SHA256SUMS.txt'
    if (!(Test-Path -LiteralPath $sums)) { throw 'SHA256SUMS.txt is missing; use the complete release archive.' }
    $seen = @{}
    foreach ($line in [IO.File]::ReadAllLines($sums)) {
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        if ($line -notmatch '^([0-9a-fA-F]{64})  ([^\r\n]+)$') { throw 'Malformed SHA256SUMS.txt' }
        $expected = $Matches[1]; $relative = $Matches[2]
        if ([IO.Path]::IsPathRooted($relative) -or $relative -match '(^|[\\/])\.\.([\\/]|$)|:') { throw 'Unsafe path in SHA256SUMS.txt' }
        if ($seen.ContainsKey($relative)) { throw "Duplicate checksum entry: $relative" }
        $path = Join-Path $PSScriptRoot $relative
        if (!(Test-Path -LiteralPath $path -PathType Leaf) -or (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ine $expected) { throw "SHA256 verification failed: $relative" }
        $seen[$relative] = $true
    }
    foreach ($required in @('winpilot-mcp.exe', 'install.ps1', 'manifest.json', 'README.md', 'INSTALL.md', 'skills/gui-verify/SKILL.md')) {
        if (-not $seen.ContainsKey($required)) { throw "Missing checksum: $required" }
    }
    $manifest = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'manifest.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($manifest.name -ne 'winpilot-mcp' -or $manifest.platform -ne 'windows-x64') { throw 'Unsupported package manifest' }
    $null = [version]$manifest.version
    return $manifest
}

function Read-RpcLine($Process) {
    $task = $Process.StandardOutput.ReadLineAsync()
    if (-not $task.Wait(30000)) { throw 'MCP smoke test timed out after 30 seconds' }
    if (-not $task.Result) { throw 'MCP process closed stdout before replying' }
    return ($task.Result | ConvertFrom-Json)
}

function Invoke-Smoke([string]$Exe, [string]$ExpectedVersion) {
    $psi = [Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $Exe
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    $psi.CreateNoWindow = $true
    $psi.EnvironmentVariables['WINPILOT_DISABLE_UPDATE_CHECK'] = '1'
    $psi.EnvironmentVariables['USERPROFILE'] = $UserHome
    $process = [Diagnostics.Process]::Start($psi)
    $stderr = $process.StandardError.ReadToEndAsync()
    try {
        $process.StandardInput.WriteLine('{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"winpilot-installer","version":"1"}}}')
        $init = Read-RpcLine $process
        if ($init.result.serverInfo.name -ne 'winpilot-mcp' -or $init.result.serverInfo.version -ne $ExpectedVersion) { throw 'MCP version does not match package manifest' }
        $process.StandardInput.WriteLine('{"jsonrpc":"2.0","method":"notifications/initialized"}')
        $process.StandardInput.WriteLine('{"jsonrpc":"2.0","id":2,"method":"tools/list"}')
        $reply = Read-RpcLine $process
        $names = @($reply.result.tools | ForEach-Object { $_.name })
        foreach ($name in $Manifest.tools) { if ($names -notcontains $name) { throw "MCP tool missing: $name" } }
        $act = $reply.result.tools | Where-Object name -eq 'gui_act'
        foreach ($action in @('fill', 'set_checked', 'wait_for', 'assert')) {
            if ($act.inputSchema.properties.actions.items.properties.type.enum -notcontains $action) { throw "gui_act action missing: $action" }
        }
        if (-not $act.inputSchema.properties.observe -or -not $act.inputSchema.properties.actions.items.properties.target) { throw 'gui_act target/observe schema missing' }
        $capture = $reply.result.tools | Where-Object name -eq 'gui_capture'
        foreach ($options in @($capture.inputSchema.properties, $act.inputSchema.properties.actions.items.properties, $act.inputSchema.properties.observe.properties)) {
            if (-not $options.max_edge) { throw 'Screenshot max_edge schema missing' }
            foreach ($mode in $Manifest.screenshot_delivery) {
                if ($options.delivery.enum -notcontains $mode) { throw "Screenshot delivery mode missing: $mode" }
            }
        }
        return [pscustomobject]@{ status = 'ok'; version = $ExpectedVersion; tools = $names.Count }
    } finally {
        $process.StandardInput.Close()
        if (-not $process.WaitForExit(2000)) { $process.Kill(); $process.WaitForExit() }
        $process.Dispose()
    }
}

function Report($Result) {
    if ($Json -or $PrintConfig) { Write-Output ($Result | ConvertTo-Json -Depth 20) }
    else {
        Write-ProgressLog ("Result: {0}; version: {1}; executable: {2}" -f $Result.status, $Result.version, $ExeTarget)
        if ($Result.registration_required) { Write-ProgressLog 'Binary ready; the agent must register mcp_registration using its host settings tool. See INSTALL.md.' }
        if ($Result.restart_required) { Write-ProgressLog 'Reload this MCP connector (or restart the host) to load the new binary and tool schemas.' }
    }
}

try {
    if ($env:OS -ne 'Windows_NT' -or -not [Environment]::Is64BitOperatingSystem) { throw 'This package requires 64-bit Windows.' }
    if (@($Uninstall, $PrintConfig, $CheckUpdate, $Update | Where-Object { $_ }).Count -gt 1) { throw 'Choose only one installer operation.' }
    $Manifest = Verify-Package
    $PackageVersion = $Manifest.version
    $Hosts = @(
        @{ Key='codex'; Kind='toml'; Config=(Join-Path $UserHome '.codex\config.toml'); Detect=(Join-Path $UserHome '.codex'); Skills=@((Join-Path $UserHome '.codex\skills\gui-verify\SKILL.md')) },
        @{ Key='antigravity'; Kind='json'; Config=(Join-Path $UserHome '.gemini\config\mcp_config.json'); Detect=(Join-Path $UserHome '.gemini'); Skills=@((Join-Path $UserHome '.gemini\antigravity\skills\gui-verify\SKILL.md')) },
        @{ Key='claude'; Kind='json'; Config=(Join-Path $AppDataDir 'Claude\claude_desktop_config.json'); Detect=(Join-Path $AppDataDir 'Claude'); Skills=@() },
        @{ Key='cursor'; Kind='json'; Config=(Join-Path $UserHome '.cursor\mcp.json'); Detect=(Join-Path $UserHome '.cursor'); Skills=@() },
        @{ Key='windsurf'; Kind='json'; Config=(Join-Path $UserHome '.codeium\windsurf\mcp_config.json'); Detect=(Join-Path $UserHome '.codeium\windsurf'); Skills=@() },
        @{ Key='cline'; Kind='json'; Config=(Join-Path $AppDataDir 'Code\User\globalStorage\saoudrizwan.claude-dev\settings\cline_mcp_settings.json'); Detect=(Join-Path $AppDataDir 'Code\User\globalStorage\saoudrizwan.claude-dev'); Skills=@() },
        @{ Key='roo'; Kind='json'; Config=(Join-Path $AppDataDir 'Code\User\globalStorage\rooveterinaryinc.roo-cline\settings\mcp_settings.json'); Detect=(Join-Path $AppDataDir 'Code\User\globalStorage\rooveterinaryinc.roo-cline'); Skills=@() }
    )
    $Detected = @($Hosts | Where-Object { Test-Path -LiteralPath $_.Detect } | ForEach-Object { $_.Key })
    if ((Test-Path (Join-Path $UserHome '.qoder')) -or (Test-Path (Join-Path $UserHome '.qoder-cn'))) { $Detected += 'qoder' }
    $SelectedKey = $Target
    if ($Target -eq 'auto') { $SelectedKey = if ($Detected.Count -eq 1) { $Detected[0] } else { 'binary' } }
    $Selected = @($Hosts | Where-Object { $_.Key -eq $SelectedKey -or ($SelectedKey -eq 'all' -and $Detected -contains $_.Key) })
    if ($WorkspaceDir -and $SelectedKey -in @('cursor', 'all')) {
        $Selected += @{ Key='cursor-workspace'; Kind='json'; Config=(Join-Path $WorkspaceDir '.cursor\mcp.json'); Skills=@() }
    }
    $SkillPaths = @($Selected | ForEach-Object { $_.Skills })
    $UniversalSkill = Join-Path $UserHome '.agents\skills\gui-verify\SKILL.md'
    $NeedsQoderRegistration = $SelectedKey -eq 'qoder' -or ($SelectedKey -eq 'all' -and $Detected -contains 'qoder')
    if ($SkillPaths.Count -eq 0 -or @($Selected | Where-Object { $_.Skills.Count -eq 0 }).Count -gt 0 -or $NeedsQoderRegistration -or (Test-Path -LiteralPath $UniversalSkill)) { $SkillPaths += $UniversalSkill }
    $Entry = [ordered]@{ command = $ExeTarget; args = @() }
    if ($PrintConfig) {
        if ($SelectedKey -eq 'codex' -and -not $Json) { Write-Output ("[mcp_servers.gui_controller]`ncommand = " + (Toml-Command) + "`nargs = []") }
        else { Report ([ordered]@{ mcpServers = @{ gui_controller = $Entry } }) }
        exit 0
    }
    if ($CheckUpdate -or $Update) {
        if (!(Test-Path -LiteralPath $ExeTarget)) { throw 'Install the bundled version before checking online updates.' }
        $flag = if ($Update -and -not $DryRun) { '--self-update' } else { '--check-update' }
        $output = & $ExeTarget $flag
        if ($LASTEXITCODE -ne 0) { throw "Online update command failed: $flag" }
        Write-Output $output
        exit 0
    }
    $report = [ordered]@{
        status = 'planned'; version = $PackageVersion; previous_version = $null; operation = 'install'
        exe_path = $ExeTarget; detected_hosts = $Detected; target = $SelectedKey
        configured_hosts = @($Selected | ForEach-Object { $_.Key }); skill_paths = $SkillPaths
        registration_required = ($Selected.Count -eq 0 -or $NeedsQoderRegistration)
        mcp_registration = @{ name = 'gui_controller'; config = $Entry }
        qoder_registration = 'Use manage_app_mcp list_servers/get_server, then add or update using returned target/sourceRevision. Never edit internal Qoder storage.'
        restart_required = $false; smoke_test = @{ status = 'not_run' }; changed_files = @(); backups = @()
    }
    if ($Uninstall) {
        foreach ($hostSpec in $Selected) {
            $path = $hostSpec.Config
            if (!(Test-Path -LiteralPath $path)) { continue }
            if ($hostSpec.Kind -eq 'json') {
                $obj = Read-ConfigJson $path
                if ($obj.mcpServers -and $obj.mcpServers.PSObject.Properties.Name -contains 'gui_controller') {
                    $obj.mcpServers.PSObject.Properties.Remove('gui_controller')
                    Write-Text $path (($obj | ConvertTo-Json -Depth 100) + "`n")
                }
            } else {
                $raw = [IO.File]::ReadAllText($path)
                $clean = [regex]::Replace($raw, '(?ms)^\s*\[mcp_servers\.gui_controller(?:\.[^\]]+)?\][^\r\n]*\r?\n.*?(?=^\s*\[|\z)', '')
                Write-Text $path $clean
            }
        }
        foreach ($path in $SkillPaths) {
            if (!(Test-Path -LiteralPath $path)) { continue }
            if ($DryRun) { Write-ProgressLog "[DRY-RUN] Remove skill $path" }
            else { Backup-File $path; Remove-Item -LiteralPath $path; $Changed.Add($path) }
        }
        $report.status = if ($DryRun) { 'dry_run' } else { 'unregistered' }
        $report.operation = 'uninstall'; $report.restart_required = $true
        $report.changed_files = @($Changed); $report.backups = @($Backups)
        Report $report
        exit 0
    }

    Write-ProgressLog "Verified package v$PackageVersion; target=$SelectedKey"
    $source = Join-Path $PSScriptRoot 'winpilot-mcp.exe'
    $sourceVersion = [Diagnostics.FileVersionInfo]::GetVersionInfo($source).ProductVersion
    if ($sourceVersion -ne $PackageVersion) { throw 'Executable resource version differs from manifest.' }
    $sourceHash = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash.ToLowerInvariant()
    $replaceBinary = $true
    if (Test-Path -LiteralPath $ExeTarget) {
        $installedVersion = [Diagnostics.FileVersionInfo]::GetVersionInfo($ExeTarget).ProductVersion
        $report.previous_version = $installedVersion
        if ($installedVersion -and [version]$installedVersion -gt [version]$PackageVersion) { throw "Installed v$installedVersion is newer than this v$PackageVersion package; downgrade refused." }
        $replaceBinary = (Get-FileHash -LiteralPath $ExeTarget -Algorithm SHA256).Hash -ine $sourceHash
        $report.operation = if ($installedVersion -and [version]$installedVersion -lt [version]$PackageVersion) { 'update' } else { 'repair' }
    }
    $originalDryRun = $DryRun
    try {
        $DryRun = $true
        foreach ($hostSpec in $Selected) {
            if ($hostSpec.Kind -eq 'toml') { Merge-Toml $hostSpec.Config } else { Merge-Json $hostSpec.Config ($hostSpec.Key -in @('cline', 'roo')) }
        }
    } finally { $DryRun = $originalDryRun }
    if ($DryRun) {
        if ($replaceBinary) { Write-ProgressLog "[DRY-RUN] $($report.operation) binary $ExeTarget (preserve old executable, rollback on copy failure)" }
        foreach ($path in $SkillPaths) { Install-Skill $path }
        $report.status = 'dry_run'; $report.restart_required = $replaceBinary
        Report $report
        exit 0
    }

    $report.smoke_test = Invoke-Smoke $source $PackageVersion
    $CanWriteLog = $true
    if ($replaceBinary) {
        New-Item -ItemType Directory -Path (Split-Path -Parent $ExeTarget) -Force | Out-Null
        $pending = "$ExeTarget.pending.$Stamp"
        Copy-Item -LiteralPath $source -Destination $pending
        $old = $null
        try {
            if ((Get-FileHash -LiteralPath $pending -Algorithm SHA256).Hash -ine $sourceHash) { throw 'Staged executable hash mismatch' }
            if (Test-Path -LiteralPath $ExeTarget) {
                $old = "$ExeTarget.old.$Stamp"
                Move-Item -LiteralPath $ExeTarget -Destination $old
                $Backups.Add($old)
            }
            Move-Item -LiteralPath $pending -Destination $ExeTarget
            $Changed.Add($ExeTarget)
        } catch {
            if ($old -and (Test-Path -LiteralPath $old) -and !(Test-Path -LiteralPath $ExeTarget)) { Move-Item -LiteralPath $old -Destination $ExeTarget }
            throw
        } finally {
            if (Test-Path -LiteralPath $pending) { Remove-Item -LiteralPath $pending }
        }
    }
    foreach ($hostSpec in $Selected) {
        if ($hostSpec.Kind -eq 'toml') { Merge-Toml $hostSpec.Config } else { Merge-Json $hostSpec.Config ($hostSpec.Key -in @('cline', 'roo')) }
    }
    foreach ($path in $SkillPaths) { Install-Skill $path }
    $report.smoke_test = Invoke-Smoke $ExeTarget $PackageVersion
    if ($Changed.Count -gt 0 -or !(Test-Path -LiteralPath $VersionPath)) {
        $metadata = [ordered]@{ version=$PackageVersion; installed_at=(Get-Date).ToString('o'); exe_path=$ExeTarget; sha256=$sourceHash }
        Write-Text $VersionPath (($metadata | ConvertTo-Json) + "`n")
    }
    $report.status = if ($Changed.Count -eq 0) { 'already_current' } elseif ($report.operation -eq 'install') { 'installed' } elseif ($report.operation -eq 'update') { 'updated' } else { 'repaired' }
    $report.changed_files = @($Changed); $report.backups = @($Backups)
    $report.restart_required = ($Changed.Count -gt 0 -or $report.registration_required)
    Report $report
} catch {
    if ($Json) { Write-Output (@{ status='error'; message=$_.Exception.Message; changed_files=@($Changed); backups=@($Backups) } | ConvertTo-Json -Depth 10) }
    else { [Console]::Error.WriteLine($_.Exception.Message) }
    exit 1
} finally {
    if ($CanWriteLog -and -not $DryRun) {
        try {
            New-Item -ItemType Directory -Path $Root -Force | Out-Null
            [IO.File]::AppendAllLines((Join-Path $Root 'install.log'), $Log, [Text.UTF8Encoding]::new($false))
        } catch { [Console]::Error.WriteLine("Could not write install log: $_") }
    }
}
