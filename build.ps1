# maya_mcp build script
#
# Usage: powershell -ExecutionPolicy Bypass -File build.ps1 [-Clean] [-KeepHistory 4]
#
# 每次编译把产物复制为 dist\maya_mcp_<yyyyMMdd_HHmmss>.exe（时间后缀作版本号），
# 版本滚动只保留最近 $KeepHistory 个。发布到 publish\maya_mcp.exe 由 publish.ps1 负责。

param(
    [switch]$Clean,
    [int]$KeepHistory = 4
)

$ErrorActionPreference = 'Stop'
$ProjectRoot = $PSScriptRoot
$ReleaseDir = Join-Path $ProjectRoot 'dist'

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

# 版本滚动：按文件名（时间戳）降序，删掉超出保留数的旧版本。
# 删除失败(旧版本正被运行/占用)降级为警告: 新产物已就绪, 清理失败不应中断构建链路
$versions = @(Get-ChildItem $ReleaseDir -Filter 'maya_mcp_*.exe' | Sort-Object Name -Descending)
if ($versions.Count -gt $KeepHistory) {
    $versions | Select-Object -Skip $KeepHistory | ForEach-Object {
        try {
            Remove-Item $_.FullName -Force
            Write-Host "[build] prune old version: $($_.Name)"
        } catch {
            Write-Host "[build] WARN: cannot prune $($_.Name) (in use?): $($_.Exception.Message)"
        }
    }
}

$size = (Get-Item $exe).Length / 1MB
Write-Host ("[build] OK: {0} ({1:N1} MB)" -f $versioned, $size)
Write-Host ("[build] version: {0}" -f $stamp)
