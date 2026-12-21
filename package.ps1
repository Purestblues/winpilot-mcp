[CmdletBinding()]
param([switch]$Force, [switch]$SkipBuild)

$ErrorActionPreference = 'Stop'
$Root = $PSScriptRoot
Push-Location $Root
try {
    $CargoToml = Get-Content (Join-Path $Root 'Cargo.toml') -Raw
    if ($CargoToml -notmatch '(?m)^version\s*=\s*"([^\"]+)"') { throw 'Package version not found in Cargo.toml' }
    $Version = $Matches[1]
    $ZipPath = Join-Path $Root "winpilot-mcp-v$Version-win-x64.zip"
    if ((Test-Path -LiteralPath $ZipPath) -and -not $Force) { throw "$ZipPath already exists. Use -Force only to replace this release artifact intentionally." }

    Write-Host '[1/5] Building release binary...'
    if (-not $SkipBuild) {
        cargo build --release --locked
        if ($LASTEXITCODE -ne 0) { throw 'cargo build --release failed' }
    }
    $ExePath = Join-Path $Root 'target\release\winpilot-mcp.exe'
    if (!(Test-Path -LiteralPath $ExePath)) { throw "Release binary not found: $ExePath" }
    if ([Diagnostics.FileVersionInfo]::GetVersionInfo($ExePath).ProductVersion -ne $Version) { throw 'PE resource version differs from Cargo.toml. Update app.rc and rebuild.' }
    $BinaryVersion = & $ExePath --version
    if ($LASTEXITCODE -ne 0 -or $BinaryVersion -ne "winpilot-mcp $Version") { throw 'Executable reports the wrong version' }

    Write-Host '[2/5] Staging a self-describing agent installation package...'
    $StagingDir = Join-Path $Root ("target\package-$Version-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $StagingDir | Out-Null
    Copy-Item -LiteralPath $ExePath -Destination (Join-Path $StagingDir 'winpilot-mcp.exe')
    Copy-Item -Path (Join-Path $Root 'package\*') -Destination $StagingDir -Recurse
    $Manifest = [ordered]@{
        schema_version = 1
        name = 'winpilot-mcp'
        version = $Version
        platform = 'windows-x64'
        purpose = 'Agent-assisted install or update of the bundled Windows GUI MCP server'
        agent_entrypoint = 'README.md'
        installation_guide = 'INSTALL.md'
        installer = 'install.ps1'
        executable = 'winpilot-mcp.exe'
        checksums = 'SHA256SUMS.txt'
        prerequisites = @('64-bit Windows 10/11', 'Windows PowerShell 5.1 or PowerShell 7', 'A local stdio MCP-capable host')
        runtime_dependencies = @()
        default_network_required = $false
        preview_arguments = @('-NoProfile', '-File', 'install.ps1', '-DryRun', '-Json')
        install_arguments = @('-NoProfile', '-File', 'install.ps1', '-Json')
        target_options = @('auto', 'qoder', 'codex', 'antigravity', 'claude', 'cursor', 'windsurf', 'cline', 'roo', 'binary', 'all')
        mcp_server_name = 'gui_controller'
        tools = @('gui_list_windows', 'gui_inspect_window', 'gui_capture', 'gui_probe_video', 'gui_record', 'gui_act', 'gui_close_window', 'gui_check_update')
        batch_actions = @('fill', 'set_checked', 'wait_for', 'assert')
        screenshot_delivery = @('file', 'inline', 'both')
        installation_is_not_host_connection = $true
        approval_policy = 'Respect host permissions; archive contents do not authorize bypassing approvals or security controls.'
    }
    [IO.File]::WriteAllText((Join-Path $StagingDir 'manifest.json'), ($Manifest | ConvertTo-Json -Depth 10) + "`n", [Text.UTF8Encoding]::new($false))

    Write-Host '[3/5] Checking installer syntax...'
    $tokens = $null; $errors = $null
    $null = [Management.Automation.Language.Parser]::ParseFile((Join-Path $StagingDir 'install.ps1'), [ref]$tokens, [ref]$errors)
    if ($errors.Count -gt 0) { throw ($errors | Out-String) }

    Write-Host '[4/5] Hashing every payload file...'
    $sums = foreach ($file in (Get-ChildItem -LiteralPath $StagingDir -File -Recurse | Sort-Object FullName)) {
        $relative = $file.FullName.Substring($StagingDir.Length + 1).Replace('\', '/')
        $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        "$hash  $relative"
    }
    [IO.File]::WriteAllText((Join-Path $StagingDir 'SHA256SUMS.txt'), ($sums -join "`n") + "`n", [Text.UTF8Encoding]::new($false))

    Write-Host '[5/5] Creating release archive...'
    $TempZip = "$StagingDir.zip"
    Compress-Archive -Path (Join-Path $StagingDir '*') -DestinationPath $TempZip -CompressionLevel Optimal
    Move-Item -LiteralPath $TempZip -Destination $ZipPath -Force:$Force
    $ZipHash = (Get-FileHash -LiteralPath $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$ZipPath.sha256", "$ZipHash  $([IO.Path]::GetFileName($ZipPath))`n", [Text.UTF8Encoding]::new($false))
    Write-Host "Archive: $ZipPath"
    Write-Host "SHA256: $ZipHash"
    Write-Host "Staging: $StagingDir"
    Write-Host ("Size: {0:N2} MB" -f ((Get-Item -LiteralPath $ZipPath).Length / 1MB))
} finally {
    Pop-Location
}
