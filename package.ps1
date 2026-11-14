# package.ps1: 构建发布版二进制、生成 SHA256SUMS.txt 并打包 winpilot-mcp 发布包
$ErrorActionPreference = "Stop"

$Root = $PSScriptRoot
Push-Location $Root
try {
    $CargoToml = Get-Content (Join-Path $Root "Cargo.toml") -Raw
    if ($CargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        $Version = "0.3.0"
    }

    Write-Host "[1/4] Building release binary..."
    cargo build --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed"
    }

    $ExePath = Join-Path $Root "target\release\winpilot-mcp.exe"
    if (!(Test-Path $ExePath)) {
        throw "Release binary not found at $ExePath"
    }

    $SizeBytes = (Get-Item $ExePath).Length
    $SizeMB = [math]::Round($SizeBytes / 1MB, 2)
    Write-Host ("      Binary size: {0} MB ({1} bytes)" -f $SizeMB, $SizeBytes)
    if ($SizeBytes -ge 5MB) {
        Write-Warning "Binary size exceeds 5MB target!"
    }

    Write-Host "[2/4] Staging package contents..."
    $StagingDir = Join-Path $Root "target\package-staging"
    if (Test-Path $StagingDir) {
        Remove-Item -Path $StagingDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $StagingDir -Force | Out-Null

    Copy-Item -Path $ExePath -Destination (Join-Path $StagingDir "winpilot-mcp.exe") -Force
    Copy-Item -Path (Join-Path $Root "package\*") -Destination $StagingDir -Recurse -Force

    Write-Host "[3/4] Generating SHA256SUMS.txt..."
    $Hash = (Get-FileHash -Path (Join-Path $StagingDir "winpilot-mcp.exe") -Algorithm SHA256).Hash.ToLowerInvariant()
    $SumsContent = "$Hash  winpilot-mcp.exe`n"
    [System.IO.File]::WriteAllText(
        (Join-Path $StagingDir "SHA256SUMS.txt"),
        $SumsContent,
        [System.Text.UTF8Encoding]::new($false)
    )
    Write-Host "      SHA256: $Hash"

    $ZipPath = Join-Path $Root "winpilot-mcp-v$Version-win-x64.zip"
    if (Test-Path $ZipPath) {
        Remove-Item -Path $ZipPath -Force
    }

    Write-Host "[4/4] Creating $ZipPath..."
    Compress-Archive -Path (Join-Path $StagingDir "*") -DestinationPath $ZipPath -CompressionLevel Optimal

    $ZipSizeMB = [math]::Round((Get-Item $ZipPath).Length / 1MB, 2)
    Write-Host "Done! Package created at $ZipPath ($ZipSizeMB MB)"
}
finally {
    Pop-Location
}
