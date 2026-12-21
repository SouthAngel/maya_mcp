# maya_mcp publish script
#
# Usage: powershell -ExecutionPolicy Bypass -File publish.ps1
#
# 1. 检查并清理运行中的 maya_mcp 进程（避免文件占用导致拷贝失败）
# 2. 从 build 产物中取最新一份（dist 时间戳版本与 target\release 按修改时间取新者）
# 3. 拷贝到最终发布文件夹 publish\，固定命名 maya_mcp.exe

$ErrorActionPreference = 'Stop'
$ProjectRoot = $PSScriptRoot
$PublishDir = Join-Path $ProjectRoot 'publish'
$Target = Join-Path $PublishDir 'maya_mcp.exe'

function Log($msg) { Write-Host $msg }

# --- 1. 清理运行中的 maya_mcp 进程 ---
$procs = @(Get-Process -Name 'maya_mcp' -ErrorAction SilentlyContinue)
if ($procs.Count -gt 0) {
    foreach ($p in $procs) {
        Log "[publish] stopping running process: PID $($p.Id) ($($p.Path))"
        Stop-Process -Id $p.Id -Force
    }
    # 等进程真正退出、文件句柄释放后再拷贝
    $procs | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
} else {
    Log "[publish] no running maya_mcp process"
}

# --- 2. 取最新 build 产物 ---
# 按 LastWriteTime 取新者, 不能只按 dist 文件名时间戳: 直接 cargo build(不经 build.ps1)
# 会让 target 更新而 dist 停留旧版, 只取 dist 会静默发布旧二进制
$candidates = @()
$latest = Get-ChildItem (Join-Path $ProjectRoot 'dist') -Filter 'maya_mcp_*.exe' -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | Select-Object -First 1
if ($latest) { $candidates += $latest }
$release = Join-Path $ProjectRoot 'target\release\maya_mcp.exe'
if (Test-Path $release) { $candidates += Get-Item $release }
if ($candidates.Count -eq 0) {
    throw "[publish] no build output found; run build.ps1 first"
}
$source = ($candidates | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1).FullName

# --- 3. 拷贝到发布文件夹（固定命名） ---
if (-not (Test-Path $PublishDir)) {
    New-Item -ItemType Directory -Path $PublishDir -Force | Out-Null
}
try {
    Copy-Item $source $Target -Force
} catch {
    throw "[publish] cannot write $Target (file still locked?): $($_.Exception.Message)"
}

$size = (Get-Item $Target).Length / 1MB
Log ("[publish] OK: {0} ({1:N1} MB)" -f $Target, $size)
Log "[publish] source: $source"
