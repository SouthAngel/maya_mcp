# AGENTS.md

## 版本号约定

- 版本格式 `vX.Y.Z`，起始 `v0.1.0`。
- **每次变更将最小版本号（Z，patch）+1**，并在下方「变更记录」追加一条：日期 + 版本 + 变更摘要。
- 本文件是版本台账；`Cargo.toml` 与 `src/tools.rs`（tool_handler version）中的版本号对外展示时应与之同步。

## 当前版本

v0.1.13

## 变更记录

| 版本 | 日期 | 变更 |
|---|---|---|
| v0.1.13 | 2026-12-21 | cmds_doc 压缩为 cmds_doc.zip（6.9 MB）并纳入 Git LFS（.gitattributes 跟踪）；.gitignore 忽略 cmds_doc/ 原始目录（本地解压使用）；版本号同步 0.1.13（Cargo.toml/tools.rs） |
| v0.1.12 | 2026-12-21 | cmds_doc 新增 llm_index/ 三级 LLM JSON 索引：L1 catalog.json（1174 条目录）/ L2 cards（命令卡，flag 清单不含说明）/ L3 details（flag 全文说明 + 示例），离线解析官方 HTML 生成，0 解析错误；版本号同步 0.1.12（Cargo.toml/tools.rs） |
| v0.1.11 | 2026-12-21 | cmds_doc 清理：移除 json/ 衍生数据（1174 个解析 JSON）及 index.json 中的 json 引用，保留官方原始 HTML 与索引；版本号同步 0.1.11（Cargo.toml/tools.rs） |
| v0.1.10 | 2026-12-21 | 新增 cmds_doc/：Maya 2018 Python 命令参考全量抓取（1174 命令，原始 HTML + 结构化 JSON + index.json，0 失败）；版本号同步 0.1.10（Cargo.toml/tools.rs） |
| v0.1.9 | 2026-12-21 | 审查修复：publish 按 mtime 取最新 build（防直接 cargo build 后发布旧版）；build 移除无主的 dist 稳定入口、滚动清理失败降级警告；版本号同步 0.1.9（Cargo.toml/tools.rs）；_is_loopback 去 DNS 改纯本地判断；batch 错误提示改英文；README 首段与 instructions 措辞修正 |
| v0.1.8 | 2026-12-21 | .gitignore 检查：补忽略 .workbuddy/（Agent 本地记忆） |
| v0.1.7 | 2026-12-21 | install.ps1 注册路径改为 publish\maya_mcp.exe；需要构建时依次执行 build.ps1 + publish.ps1 |
| v0.1.6 | 2026-12-21 | 建立 AGENTS.md 版本记录约定（本条） |
| v0.1.5 | 2026-12-21 | 新增 publish.ps1 与 publish\ 发布目录：清理运行中 maya_mcp 进程后，拷贝最新 build 产物为固定命名 publish\maya_mcp.exe |
| v0.1.4 | 2026-12-21 | build.ps1 产物时间戳版本化（dist\maya_mcp_<yyyyMMdd_HHmmss>.exe，滚动保留 4 个）+ 稳定入口 dist\maya_mcp.exe；install.ps1 改为调用 build.ps1 并注册 dist 入口 |
| v0.1.3 | 2026-12-21 | 移除 list_scene_nodes / get_selected / get_scene_info 三个工具及 src/snippets（保留 eval_python / eval_mel / check_connection / maya_status_report） |
| v0.1.2 | 2026-10-27 | listener WSAECONNRESET 日志限流聚合（60s 窗口最多一条，附抑制计数），消除开文件时刷屏 |
| v0.1.1 | 2026-10-16 | 对抗审查修复：id=null 坏请求立即报错不烧重试预算；工具描述声明「超时 ≠ 取消」；非环回绑定 WARNING + README 信任模型；install.ps1 源码过期检测 + -ForceBuild |
| v0.1.0 | — | 基线版本 |
