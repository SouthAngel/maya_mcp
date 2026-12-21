# maya_mcp build script
#
# Usage: powershell -ExecutionPolicy Bypass -File build.ps1 [-Clean] [-KeepHistory 4]
#
# 每次编译把产物复制为 dist\maya_mcp_<yyyyMMdd_HHmmss>.exe（时间后缀作版本号），
# 同时更新稳定入口 dist\maya_mcp.exe（MCP 客户端注册的是它，滚动删除旧版本不会断链）；
# dist\maya_mcp_*.exe 版本滚动，只保留最近 $KeepHistory 个。

param(
    [switch]$Clean,
    [int]$KeepHistory = 4
)

$ErrorActionPreference = 'Stop'
$ProjectRoot = $PSScriptRoot
$ReleaseDir = Join-Path $ProjectRoot 'dist'
$StableExe = Join-Path $ReleaseDir 'maya_mcp.exe'

if ($KeepHistory -lt 1) { $KeepHistory = 1 }

Push-Location $ProjectRoot
try {
    if ($Clean) {
        Write-Host "[clean] cargo clean ..."
        cargo clean
        if ($LASTEXITCODE -ne 0) { throw "[clean] cargo clean failed" }
    }

    Write-Host "[build] cargo build --release ..."
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "[build] cargo build failed" }

    $exe = Join-Path $ProjectRoot 'target\release\maya_mcp.exe'
    if (-not (Test-Path $exe)) { throw "[build] binary not found: $exe" }
} finally {
    Pop-Location
}

if (-not (Test-Path $ReleaseDir)) {
    New-Item -ItemType Directory -Path $ReleaseDir -Force | Out-Null
}

$stamp = Get-Date -Format 'yyyyMMdd_HHmmss'
$versioned = Join-Path $ReleaseDir ("maya_mcp_{0}.exe" -f $stamp)
Copy-Item $exe $versioned -Force

# MCP 客户端配置指向稳定入口 dist\maya_mcp.exe；运行中的客户端会锁定它导致覆盖失败
try {
    Copy-Item $exe $StableExe -Force
} catch {
    throw "[build] cannot update $StableExe (close running maya_mcp clients and retry): $($_.Exception.Message)"
}

# 版本滚动：按文件名（时间戳）降序，删掉超出保留数的旧版本
$versions = @(Get-ChildItem $ReleaseDir -Filter 'maya_mcp_*.exe' | Sort-Object Name -Descending)
if ($versions.Count -gt $KeepHistory) {
    $versions | Select-Object -Skip $KeepHistory | ForEach-Object {
        Write-Host "[build] prune old version: $($_.Name)"
        Remove-Item $_.FullName -Force
    }
}

$size = (Get-Item $exe).Length / 1MB
Write-Host ("[build] OK: {0} ({1:N1} MB)" -f $versioned, $size)
Write-Host ("[build] version: {0} (stable: {1})" -f $stamp, $StableExe)
