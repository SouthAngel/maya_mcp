# maya_mcp installer (PowerShell)
#
# 1. Build Rust MCP server (via build.ps1 + publish.ps1 if binary missing or source is newer than binary; -ForceBuild to force)
# 2. Register MCP server to clients:
#    - Trae (~/.trae-cn/mcp.json or ~/.trae/mcp.json)
#    - CodeBuddy (~/.codebuddy/mcp.json)
#    - OpenCode (~/.config/opencode/opencode.json)
#    - Codex (~/.codex/config.toml)
# 3. Register Maya listener to per-version userSetup.py (Documents\maya\<ver>\scripts)
#
# Usage: powershell -ExecutionPolicy Bypass -File install.ps1 [-ForceBuild]
# Idempotent; timestamped backup before every write.

param([switch]$ForceBuild)

$ErrorActionPreference = 'Stop'

$ProjectRoot = $PSScriptRoot
# 注册给 MCP 客户端的是发布目录的固定命名产物 publish\maya_mcp.exe（由 publish.ps1 生成）
$ExePath = Join-Path $ProjectRoot 'publish\maya_mcp.exe'
$BuildScript = Join-Path $ProjectRoot 'build.ps1'
$PublishScript = Join-Path $ProjectRoot 'publish.ps1'
$ListenerPath = Join-Path $ProjectRoot 'maya\maya_mcp_listener.py'
$McpName = 'maya_mcp'

function Log($msg) { Write-Host $msg }

function Backup-File($path) {
    if (Test-Path $path) {
        $bak = "$path.bak-$(Get-Date -Format 'yyyyMMddHHmmss')"
        Copy-Item $path $bak
        Log "[backup] $path -> $bak"
    }
}

function Write-Utf8NoBom($path, $text) {
    [System.IO.File]::WriteAllText($path, $text, (New-Object System.Text.UTF8Encoding($false)))
}

# PS5.1 ConvertTo-Json misaligns indentation by key length and expands empty collections
# into multi-line blanks, so serialize here instead: 2-space indent, scalars via
# ConvertTo-Json -Compress (reliable escaping), containers expanded recursively.
# Output is valid JSON and round-trips through ConvertFrom-Json.
function Format-Json($value, [int]$indent = 0) {
    $pad = ' ' * $indent
    $inner = ' ' * ($indent + 2)
    if ($null -eq $value) { return 'null' }
    if ($value -is [bool]) { return $value.ToString().ToLower() }
    if ($value -is [string] -or $value -is [ValueType]) {
        return (ConvertTo-Json -InputObject $value -Compress)
    }
    if ($value -is [System.Collections.IDictionary]) {
        $keys = @($value.Keys)
        if ($keys.Count -eq 0) { return '{}' }
        $lines = foreach ($k in $keys) {
            "$inner$(ConvertTo-Json -InputObject ([string]$k) -Compress): $(Format-Json $value[$k] ($indent + 2))"
        }
        return "{`n$($lines -join ",`n")`n$pad}"
    }
    if ($value -is [System.Collections.IEnumerable]) {
        $items = @($value)
        if ($items.Count -eq 0) { return '[]' }
        $lines = foreach ($it in $items) { "$inner$(Format-Json $it ($indent + 2))" }
        return "[`n$($lines -join ",`n")`n$pad]"
    }
    $props = @($value.PSObject.Properties)
    if ($props.Count -eq 0) { return '{}' }
    $lines = foreach ($p in $props) {
        "$inner$(ConvertTo-Json -InputObject ([string]$p.Name) -Compress): $(Format-Json $p.Value ($indent + 2))"
    }
    return "{`n$($lines -join ",`n")`n$pad}"
}

# --- 1. build ---
# exe 缺失, 或源码比 exe 新(改代码后直接 install 会部署旧二进制), 或显式 -ForceBuild 时编译
function Test-BinaryStale {
    if (-not (Test-Path $ExePath)) { return $true }
    $exeTime = (Get-Item $ExePath).LastWriteTimeUtc
    $sources = @(Get-ChildItem (Join-Path $ProjectRoot 'src') -Recurse -File)
    $sources += Get-Item (Join-Path $ProjectRoot 'Cargo.toml')
    $lock = Join-Path $ProjectRoot 'Cargo.lock'
    if (Test-Path $lock) { $sources += Get-Item $lock }
    $newest = ($sources | Measure-Object -Property LastWriteTimeUtc -Maximum).Maximum
    return $newest -gt $exeTime
}

if ($ForceBuild -or (Test-BinaryStale)) {
    if ($ForceBuild) { Log "[build] -ForceBuild requested, running build.ps1 + publish.ps1 ..." }
    elseif (-not (Test-Path $ExePath)) { Log "[build] binary missing, running build.ps1 + publish.ps1 ..." }
    else { Log "[build] source is newer than binary, running build.ps1 + publish.ps1 ..." }
    try { & $BuildScript } catch { throw "[build] build.ps1 failed: $($_.Exception.Message)" }
    # publish.ps1 会清理运行中的 maya_mcp 进程, 再把最新 build 拷贝为 publish\maya_mcp.exe
    try { & $PublishScript } catch { throw "[publish] publish.ps1 failed: $($_.Exception.Message)" }
    if (-not (Test-Path $ExePath)) {
        throw "[publish] binary not found after publish: $ExePath"
    }
} else {
    Log "[build] server binary up to date: $ExePath"
}

# --- 2a. register to mcpServers-style JSON clients (Trae / CodeBuddy) ---
function Add-StdMcpJson($path, $label) {
    $created = -not (Test-Path $path)
    $config = $null
    if (-not $created) {
        try { $config = Get-Content $path -Raw -Encoding UTF8 | ConvertFrom-Json }
        catch {
            Log "[warn] $path is not valid JSON ($($_.Exception.Message)); backup then recreate"
            Backup-File $path
            $config = $null
        }
    }
    if ($null -eq $config) {
        $config = [ordered]@{ mcpServers = [ordered]@{} }
    } elseif (-not $config.PSObject.Properties['mcpServers']) {
        $config | Add-Member -NotePropertyName mcpServers -NotePropertyValue ([ordered]@{})
    }
    $entry = [ordered]@{ command = $ExePath; args = @(); env = [ordered]@{} }
    $servers = $config.mcpServers
    # OrderedDictionary must be written via its indexer: Add-Member would only attach a
    # PSObject note property, which JSON serialization drops (entry silently lost).
    if ($servers -is [System.Collections.IDictionary]) { $servers[$McpName] = $entry }
    elseif ($servers.PSObject.Properties[$McpName]) { $servers.$McpName = $entry }
    else { $servers | Add-Member -NotePropertyName $McpName -NotePropertyValue $entry }

    Backup-File $path
    $dir = Split-Path $path -Parent
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    # PS5.1 ConvertTo-Json misaligns indentation and expands empty collections; use Format-Json
    Write-Utf8NoBom $path ((Format-Json $config) + "`n")
    $state = if ($created) { 'created' } else { 'updated' }
    Log "[$label] $state $path (server: $McpName)"
}

$stdTargets = @(
    @{ path = "$env:USERPROFILE\.trae-cn\mcp.json"; label = 'trae' },
    @{ path = "$env:USERPROFILE\.trae\mcp.json"; label = 'trae' },
    @{ path = "$env:USERPROFILE\.codebuddy\mcp.json"; label = 'codebuddy' }
)
foreach ($t in $stdTargets) { Add-StdMcpJson $t.path $t.label }

# --- 2b. register to OpenCode (~/.config/opencode/opencode.json) ---
function Add-OpenCodeMcp($path) {
    $created = -not (Test-Path $path)
    $config = $null
    if (-not $created) {
        try { $config = Get-Content $path -Raw -Encoding UTF8 | ConvertFrom-Json }
        catch {
            Log "[warn] $path is not valid JSON ($($_.Exception.Message)); backup then recreate"
            Backup-File $path
            $config = $null
        }
    }
    if ($null -eq $config) {
        # create with the key present: Add-Member on an OrderedDictionary is not visible to JSON
        $config = [ordered]@{ mcp = [ordered]@{} }
    } elseif (-not $config.PSObject.Properties['mcp']) {
        $config | Add-Member -NotePropertyName mcp -NotePropertyValue ([ordered]@{})
    }
    $entry = [ordered]@{
        type = 'local'
        command = @($ExePath)
        enabled = $true
        environment = [ordered]@{}
    }
    $mcp = $config.mcp
    if ($mcp -is [System.Collections.IDictionary]) { $mcp[$McpName] = $entry }
    elseif ($mcp.PSObject.Properties[$McpName]) { $mcp.$McpName = $entry }
    else { $mcp | Add-Member -NotePropertyName $McpName -NotePropertyValue $entry }

    Backup-File $path
    $dir = Split-Path $path -Parent
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    Write-Utf8NoBom $path ((Format-Json $config) + "`n")
    $state = if ($created) { 'created' } else { 'updated' }
    Log "[opencode] $state $path (server: $McpName)"
}

# prefer existing opencode.json/jsonc; else create opencode.json
$ocJson = "$env:USERPROFILE\.config\opencode\opencode.json"
$ocJsonc = "$env:USERPROFILE\.config\opencode\opencode.jsonc"
$ocPath = if (Test-Path $ocJsonc) { $ocJsonc } else { $ocJson }
Add-OpenCodeMcp $ocPath

# --- 2c. register to Codex (~/.codex/config.toml) ---
function Add-CodexToml($path) {
    $text = ''
    if (Test-Path $path) { $text = [System.IO.File]::ReadAllText($path) }
    # TOML basic string: escape backslashes (String.Replace avoids regex substitution semantics)
    $cmd = $ExePath.Replace('\', '\\')
    $block = "[mcp_servers.$McpName]`ncommand = `"$cmd`"`nargs = []`n"
    if ($text -match '(?m)^\[mcp_servers\.' + [regex]::Escape($McpName) + '\]') {
        $pattern = '(?ms)^\[mcp_servers\.' + [regex]::Escape($McpName) + '\].*?(?=^\[|\z)'
        $new = [regex]::Replace($text, $pattern, $block)
        if ($new -eq $text) { Log "[codex] skipped $path (already registered)"; return }
        Backup-File $path
        Write-Utf8NoBom $path $new
        Log "[codex] updated $path (server: $McpName)"
    } else {
        $sep = if ($text -and -not $text.EndsWith("`n")) { "`n`n" } else { '' }
        Backup-File $path
        Write-Utf8NoBom $path ($text + $sep + $block)
        Log "[codex] appended $path (server: $McpName)"
    }
}

Add-CodexToml "$env:USERPROFILE\.codex\config.toml"

# --- 3. register to Maya userSetup ---
$listenerBlock = @"

# >>> maya_mcp (managed block - auto-generated by maya_mcp/install.ps1) >>>
try:
    exec(compile(open(r"$ListenerPath", "rb").read(), r"$ListenerPath", "exec"))
except Exception as _e:
    print("[maya-mcp] listener start failed: %s" % _e)
# <<< maya_mcp (managed block) <<<
"@

function Add-ListenerBlock($userSetup) {
    $dir = Split-Path $userSetup -Parent
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    if (Test-Path $userSetup) {
        $existing = [System.IO.File]::ReadAllText($userSetup)
        if ($existing.Contains('maya_mcp (managed block)')) {
            if ($existing.Contains($ListenerPath)) { return 'skipped' }
            # 项目移动/改名后, 旧块里的绝对路径已失效: 命中标记但路径不符时整块替换而非跳过,
            # 否则 Maya 每次启动都打 "listener start failed" 且永远无法自愈。
            Backup-File $userSetup
            $blockRe = '(?ms)^# >>> maya_mcp \(managed block.*?^# <<< maya_mcp \(managed block\) <<<'
            $updated = [regex]::Replace($existing, $blockRe, $listenerBlock.TrimStart())
            [System.IO.File]::WriteAllText($userSetup, $updated)
            return 'updated (stale listener path)'
        }
    }
    Backup-File $userSetup
    [System.IO.File]::AppendAllText($userSetup, $listenerBlock)
    return 'appended'
}

$mayaRoot = if ($env:MAYA_APP_DIR) { $env:MAYA_APP_DIR } else { Join-Path $env:USERPROFILE 'Documents\maya' }
if (-not (Test-Path $mayaRoot)) { throw "[maya] Maya home dir not found: $mayaRoot" }

# Shared scripts dir may be ACL-protected (DENY) on some setups -> fall back to per-version dirs
$shared = Join-Path $mayaRoot 'scripts'
try {
    $result = Add-ListenerBlock (Join-Path $shared 'userSetup.py')
    Log "[maya] $(Join-Path $shared 'userSetup.py'): $result"
} catch [System.UnauthorizedAccessException] {
    Log "[maya] shared scripts dir is write-protected (DENY ACL); using per-version dirs"
}

$versions = Get-ChildItem $mayaRoot -Directory |
    Where-Object { $_.Name -match '^20\d\d$' } |
    Sort-Object Name
foreach ($v in $versions) {
    $us = Join-Path $v.FullName 'scripts\userSetup.py'
    # 单个版本失败(DENY ACL/只读)不能中断整个安装, 否则其余版本被静默跳过
    try { Log "[maya] $us : $(Add-ListenerBlock $us)" }
    catch { Log "[maya] $us : FAILED - $($_.Exception.Message)" }
}

Log "=== done ==="
Log "next steps:"
Log "  1. restart Maya -> listener starts automatically (see [maya-mcp] banner)"
Log "  2. restart/reload your MCP client (Trae / CodeBuddy / OpenCode / Codex)"
Log "  3. note: if multiple Maya versions run simultaneously, only the first binds port 5055"
