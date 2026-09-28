# maya_mcp

> 本项目由 AI 生成（AI-generated）

让 AI 助手直接操作已打开的 Maya：执行 Python/MEL、查询场景、监控连接状态。

Rust 服务与 Maya 端通过 **UDP** 通信：每个请求一个 datagram（带 `id` 的请求/响应协议），
在总超时预算内按指数退避重发；Maya 端按 `id` 去重，重发不会导致脚本重复执行。
UDP 无连接，因此"未启动"表现为请求超时而非连接被拒。

## 安装

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1
```

脚本自动做三件事（幂等，每次写入前自动备份）：

1. 二进制缺失时执行 `cargo build --release`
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

## 提供的工具

| 工具 | 用途 |
|---|---|
| `eval_python` / `eval_mel` | 在 Maya 主线程执行脚本，支持多语句、print 捕获、表达式返回值 |
| `get_selected` / `list_scene_nodes` / `get_scene_info` | 查询选择集、节点列表、场景概况 |
| `check_connection` / `maya_status_report` | 探活；状态报告含 `UP / DEGRADED / DOWN` 与历史可用率 |

报错以 traceback 形式返回给 AI，便于自动修正。

## 配置

| 环境变量 | 默认 | 说明 |
|---|---|---|
| `MAYA_MCP_PORT` | `5055` | 监听端口（两侧需一致） |
| `MAYA_MCP_HOST` | `127.0.0.1` | 监听地址 |
| `MAYA_MCP_TIMEOUT_SECS` | `120` | 等待 Maya 响应的总超时 |
| `MAYA_MCP_RETRANSMIT_MS` | `1000` | 首次重发间隔，后续按指数退避翻倍 |
| `MAYA_MCP_RETRIES` | `6` | 除首次发送外的重发次数（最多发送 `retries + 1` 次） |
| `MAYA_MCP_PROBE_SECS` | `30` | 后台监控间隔 |
| `MAYA_MCP_LOG_FILE` | `%LOCALAPPDATA%\maya_mcp\maya_mcp.log` | 服务端日志文件（5MB 轮转） |

## 常见问题

- **工具报超时/"未启动"** —— listener 没跑起来（UDP 无连接，未启动表现为超时），看 Maya 脚本编辑器的 `[maya-mcp] init:` 日志定位原因
- **多版本 Maya 同时开** —— 只有第一个绑到 5055，其余实例改用 `MAYA_MCP_PORT`
- **eval 卡住** —— Maya 主线程被弹窗或长任务占着，先处理 Maya 端
- **长任务被提前判超时** —— 调大 `MAYA_MCP_RETRIES`（重发次数）或 `MAYA_MCP_TIMEOUT_SECS`（总超时），让等待窗口覆盖脚本实际耗时

## 测试

UDP 端到端测试无需 Maya：它在本地起一个复用真实协议逻辑的无头监听端，再以 stdio 启动 Rust 二进制做 MCP 握手并调用工具。

```powershell
cargo build --release
python maya\udp_e2e_test.py          # 加 --verbose 可打印 MCP 收发报文
```

## 结构

```
maya_mcp/
├── src/                 # Rust: MCP 服务器（rmcp + tokio，stdio）+ UDP 客户端
├── maya/                # listener 脚本（Py2/Py3 兼容，Maya 2018~2025 实测）
│   └── udp_e2e_test.py  # 无头 UDP 端到端测试
├── install.ps1          # 一键安装
└── build.ps1            # 构建脚本
```
