# maya_mcp

> 本项目由 AI 生成（AI-generated）

让 AI 助手直接操作已打开的 Maya：执行 Python/MEL、监控连接状态。

Rust 服务与 Maya 端通过 **UDP** 通信：每个请求一个 datagram（带 `id` 的请求/响应协议），
在总超时预算内按指数退避重发；Maya 端按 `(sid, id)` 去重，重发不会导致脚本重复执行。
Windows 上向未监听的端口发送会触发 ICMP 不可达，客户端立即报"对端不可达/未监听"并附启动指引；
Maya 主线程被占住（弹窗/长任务）才表现为超时。

## 安装

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1
```

脚本自动做三件事（幂等，每次写入前自动备份）：

1. 二进制缺失或源码比二进制新时执行 `build.ps1` + `publish.ps1`（`dist\` 时间戳版本化产物滚动保留 4 个；清理运行中的 maya_mcp 进程后把最新 build 拷贝为 `publish\maya_mcp.exe`；`-ForceBuild` 强制重建）。注册给客户端的服务器路径即 `publish\maya_mcp.exe`
2. 注册 MCP 服务器到客户端：

| 客户端 | 配置文件 |
|---|---|
| Trae | `~/.trae-cn/mcp.json`、`~/.trae/mcp.json` |
| CodeBuddy | `~/.codebuddy/mcp.json` |
| OpenCode | `~/.config/opencode/opencode.json` |
| Codex | `~/.codex/config.toml` |

3. 向 `Documents\maya\<版本>\scripts\userSetup.py` 追加 listener 自启动块

完成后重启 Maya（看到 `[maya-mcp] init: success` 即自启成功）和所用客户端即可。

### 手动安装

不跑脚本时，手动注册等效条目（`command` 换成你的 `maya_mcp.exe` 绝对路径）：

```jsonc
// Trae / CodeBuddy: mcp.json
{ "mcpServers": { "maya_mcp": { "command": "D:\\...\\maya_mcp.exe", "args": [], "env": {} } } }
```

```jsonc
// OpenCode: opencode.json
{ "mcp": { "maya_mcp": { "type": "local", "command": ["D:\\...\\maya_mcp.exe"], "enabled": true, "environment": {} } } }
```

```toml
# Codex: config.toml
[mcp_servers.maya_mcp]
command = "D:\\...\\maya_mcp.exe"
args = []
```

Maya 端自启动（追加到 userSetup.py，或 Script Editor 手动执行一次）：

```python
p = r"d:\001M\workspace\ait\maya_mcp\maya\maya_mcp_listener.py"
exec(compile(open(p, "rb").read(), p, "exec"))
```

## 发布

```powershell
powershell -ExecutionPolicy Bypass -File publish.ps1
```

先检查并结束运行中的 `maya_mcp` 进程（避免文件占用），再把最新 build 产物
（`dist\maya_mcp_<时间戳>.exe`，缺失时回退 `target\release\maya_mcp.exe`）
拷贝到 `publish\maya_mcp.exe`（固定命名）。

## 提供的工具

| 工具 | 用途 |
|---|---|
| `eval_python` / `eval_mel` | 在 Maya 主线程执行脚本，支持多语句、print 捕获、表达式返回值 |
| `check_connection` / `maya_status_report` | 探活；状态报告含 `UP / DEGRADED / DOWN` 与历史可用率 |

报错以 traceback 形式返回给 AI，便于自动修正。

## 配置

| 环境变量 | 默认 | 说明 |
|---|---|---|
| `MAYA_MCP_PORT` | `5055` | 监听端口（两侧需一致） |
| `MAYA_MCP_HOST` | `127.0.0.1` | 监听地址 |
| `MAYA_MCP_TIMEOUT_SECS` | `120` | 等待 Maya 响应的总超时 |
| `MAYA_MCP_RETRANSMIT_MS` | `1000` | 首次重发间隔，后续按指数退避翻倍 |
| `MAYA_MCP_RETRIES` | `6` | 除首次发送外的重发次数（最多发送 `retries + 1` 次）；`0` = 只发一次并等满总超时 |
| `MAYA_MCP_PROBE_SECS` | `30` | 后台监控间隔 |
| `MAYA_MCP_PROBE_TIMEOUT_SECS` | `5` | 单次探测超时（`check_connection`、状态报告与后台监控共用） |
| `MAYA_MCP_LOG_FILE` | `%LOCALAPPDATA%\maya_mcp\maya_mcp.log` | 服务端日志文件（5MB 轮转） |

## 安全与信任模型

listener **没有任何认证**：凡是能把 UDP datagram 送到 `MAYA_MCP_HOST:MAYA_MCP_PORT` 的进程，
都能在 Maya 里执行任意 Python/MEL。默认只绑定 `127.0.0.1`，此时本机其它进程同样可以投递请求——
这与"任何能操作这台机器的程序都能在 Script Editor 里执行代码"是同一信任级别，单用户开发机可接受。

- **不要把 `MAYA_MCP_HOST` 配成非环回地址**（如 `0.0.0.0` 或局域网 IP），那等于把 Maya 的
  任意代码执行权暴露给整个网络；listener 启动时检测到非环回绑定会打 WARNING 日志
- 多人共用的机器、不可信网络环境下请保持默认环回配置

## 常见问题

- **工具报超时/“未启动”** —— listener 没跑起来时，Windows 会因 ICMP 不可达立刻让客户端报"对端不可达/未监听"并附上启动指引；Maya 主线程被占住则表现为超时。两种情况都看 Maya 脚本编辑器的 `[maya-mcp] init:` 日志定位
- **多版本 Maya 同时开** —— 只有第一个绑到 5055，其余实例改用 `MAYA_MCP_PORT`
- **eval 卡住** —— Maya 主线程被弹窗或长任务占着，先处理 Maya 端
- **长任务被提前判超时** —— 调大 `MAYA_MCP_RETRIES`（重发次数）或 `MAYA_MCP_TIMEOUT_SECS`（总超时），让等待窗口覆盖脚本实际耗时
- **超时不等于取消** —— 客户端超时只是"放弃等待"，Maya 里的脚本仍会继续执行完毕。超时后不要盲目重试有副作用的代码（建节点、写文件等），否则同一脚本可能执行两遍
- **在 mayapy / `maya -batch` 批处理里使用** —— batch/standalone 没有 idle 循环，listener 会改用就地执行（启动日志 `batch=True dispatch=inline`，并会打一条 WARNING）。**只有部分能力**：Maya 命令必须在主线程执行，实测 `cmds.ls(long=True)` 这类 bool flag 在 2018/2024/2025 的非主线程上都会报 `Flag 'long' must be passed a boolean argument`（`mel.eval("ls -long")` 不受影响），因此 `eval_python` 在 batch 下调用这类命令会失败；GUI 下仍是主线程派发（`batch=False dispatch=main-thread`），没有这个限制
- **eval 返回 `response is not JSON-serializable`** —— 响应里有无法编码的内容。非 ASCII 字节串（中文 `print`、GBK 的 MEL 返回值）已自动按 utf-8 → 区域编码 → gbk 试探解码，正常不会再触发

## 测试

UDP 端到端测试无需 Maya：它在本地起一个复用真实协议逻辑的无头监听端，再以 stdio 启动 Rust 二进制做 MCP 握手并调用工具。

```powershell
cargo build --release
python maya\udp_e2e_test.py          # 加 --verbose 可打印 MCP 收发报文
```

listener 的跨版本兼容测试同样不需要 Maya（用假的 `maya` 包替换 `cmds`/`mel`/`utils`），覆盖 Py2.7 非 ASCII 字节串、GUI/batch 两种派发模式、去重与传输边界。改完 listener 后至少应跑 2018（唯一的 Py2.7）与一个 Py3 版本：

```powershell
& "C:\Program Files\Autodesk\Maya2018\bin\mayapy.exe" maya\listener_compat_test.py
& "C:\Program Files\Autodesk\Maya2025\bin\mayapy.exe" maya\listener_compat_test.py
```

## 结构

```
maya_mcp/
├── src/                         # Rust: MCP 服务器（rmcp + tokio，stdio）+ UDP 客户端
├── maya/                        # listener 脚本（Py2/Py3 兼容，Maya 2018~2025 实测）
│   ├── listener_compat_test.py  # 跨版本兼容/回归测试（无需 Maya）
│   └── udp_e2e_test.py          # 无头 UDP 端到端测试
├── install.ps1                  # 一键安装
├── build.ps1                    # 构建脚本（dist\ 版本化产物，滚动保留 4 个）
└── publish.ps1                  # 发布脚本（publish\maya_mcp.exe，固定命名）
```
