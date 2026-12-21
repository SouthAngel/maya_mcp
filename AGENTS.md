# AGENTS.md

## 版本号约定

- 版本格式 `vX.Y.Z`，起始 `v0.1.0`。
- **每次变更将最小版本号（Z，patch）+1**，并在下方「变更记录」追加一条：日期 + 版本 + 变更摘要。
- 本文件是版本台账；`Cargo.toml` 与 `src/tools.rs`（tool_handler version）中的版本号对外展示时应与之同步。

## 当前版本

v0.1.8

## 变更记录

| 版本 | 日期 | 变更 |
|---|---|---|
| v0.1.8 | 2026-12-21 | .gitignore 检查：补忽略 .workbuddy/（Agent 本地记忆） |
| v0.1.7 | 2026-12-21 | install.ps1 注册路径改为 publish\maya_mcp.exe；需要构建时依次执行 build.ps1 + publish.ps1 |
| v0.1.6 | 2026-12-21 | 建立 AGENTS.md 版本记录约定（本条） |
| v0.1.5 | 2026-12-21 | 新增 publish.ps1 与 publish\ 发布目录：清理运行中 maya_mcp 进程后，拷贝最新 build 产物为固定命名 publish\maya_mcp.exe |
| v0.1.4 | 2026-12-21 | build.ps1 产物时间戳版本化（dist\maya_mcp_<yyyyMMdd_HHmmss>.exe，滚动保留 4 个）+ 稳定入口 dist\maya_mcp.exe；install.ps1 改为调用 build.ps1 并注册 dist 入口 |
| v0.1.3 | 2026-12-21 | 移除 list_scene_nodes / get_selected / get_scene_info 三个工具及 src/snippets（保留 eval_python / eval_mel / check_connection / maya_status_report） |
| v0.1.2 | 2026-10-27 | listener WSAECONNRESET 日志限流聚合（60s 窗口最多一条，附抑制计数），消除开文件时刷屏 |
| v0.1.1 | 2026-10-16 | 对抗审查修复：id=null 坏请求立即报错不烧重试预算；工具描述声明「超时 ≠ 取消」；非环回绑定 WARNING + README 信任模型；install.ps1 源码过期检测 + -ForceBuild |
| v0.1.0 | — | 基线版本 |
