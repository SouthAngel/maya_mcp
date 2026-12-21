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
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
    }
    # 等进程真正退出、文件句柄释放后再拷贝。
    # 不用 Wait-Process: 对已退出进程对象可能触发 Id 参数校验终止错误(无法被 -ErrorAction 抑制)
    foreach ($p in $procs) {
        try { $p.WaitForExit(10000) | Out-Null } catch { }
    }
} else {
    Log "[publish] no running maya_mcp process"
}

# --- 2. 取最新 build 产物 ---
# 按 LastWriteTime 取新者, 不能只按 dist 文件名时间戳: 直接 cargo build(不经 build.ps1)
# 会让 target 更新而 dist 停留旧版, 只取 dist 会静默发布旧二进制
# 用 ArrayList: 5.1 中 @() + 单对象会解包成对象本身, 后续 += 触发 op_Addition 错误
$candidates = [System.Collections.ArrayList]::new()
$latest = Get-ChildItem (Join-Path $ProjectRoot 'dist') -Filter 'maya_mcp_*.exe' -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | Select-Object -First 1
if ($latest) { [void]$candidates.Add($latest) }
$release = Join-Path $ProjectRoot 'target\release\maya_mcp.exe'
if (Test-Path $release) { [void]$candidates.Add((Get-Item $release)) }
if ($candidates.Count -eq 0) {
    throw "[publish] no build output found; run build.ps1 first"
}
$source = ($candidates | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1).FullName

# --- 3. 拷贝到发布文件夹（固定命名） ---
if (-not (Test-Path $PublishDir)) {
    New-Item -ItemType Directory -Path $PublishDir -Force | Out-Null
}
# MCP 客户端可能在进程被杀后立刻自动拉起, 拷贝撞文件锁: 重试并在每轮失败后再杀一次
$copyOk = $false
for ($attempt = 1; $attempt -le 5; $attempt++) {
    try {
        Copy-Item $source $Target -Force
        $copyOk = $true
        break
    } catch {
        Log "[publish] copy attempt $attempt failed: $($_.Exception.Message)"
        Get-Process -Name 'maya_mcp' -ErrorAction SilentlyContinue | ForEach-Object {
            Log "[publish] stopping running process: PID $($_.Id)"
            Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue
        }
        Start-Sleep -Milliseconds 500
    }
}
if (-not $copyOk) {
    throw "[publish] cannot write $Target after 5 attempts (file still locked?)"
}

$size = (Get-Item $Target).Length / 1MB
Log ("[publish] OK: {0} ({1:N1} MB)" -f $Target, $size)
Log "[publish] source: $source"
