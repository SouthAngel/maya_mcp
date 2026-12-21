# AGENTS.md

## 版本号约定

- 版本格式 `vX.Y.Z`，起始 `v0.1.0`。
- **仅在代码修改时将最小版本号（Z，patch）+1**，并在下方「变更记录」追加一条：日期 + 版本 + 变更摘要。
- **改 md 或数据文件时版本号保持不变**；变更记录仍可追加条目，沿用当前版本号。
- 本文件是版本台账；`Cargo.toml` 与 `src/tools.rs`（tool_handler version）中的版本号对外展示时应与之同步。

## 当前版本

v0.1.26

## 变更记录

| 版本 | 日期 | 变更 |
|---|---|---|
| v0.1.26 | 2026-12-21 | publish.ps1 修复 PowerShell 5.1 兼容：Wait-Process 对已退出进程触发 Id 校验终止错误改 .NET WaitForExit；@() += 单对象解包改 ArrayList；拷贝加 5 次重试+再杀进程（MCP 客户端自动拉起竞态）；5.1/7 双版本实测通过 |
| v0.1.25 | 2026-12-21 | 实现 get_doc 工具（src/doc.rs）：解压 cmds_doc.zip 到临时目录 maya_mcp_cmd_doc 并返回路径+文本引导；无参数、缓存复用、LFS 指针检测、zip-slip 防护、失败返回 {error}；新增 zip 依赖（仅 deflate）；9 个单元测试 |
| v0.1.24 | 2026-12-21 | 版本号规则修订：仅代码修改递增 patch；md/数据文件变更版本号保持不变（本条起生效，不递增） |
| v0.1.24 | 2026-12-21 | 修订 process/get_doc_plan.md：工具描述简化；解压失败返回错误值 {error}（不含 path/message）；版本号同步 0.1.24（Cargo.toml/tools.rs） |
| v0.1.23 | 2026-12-21 | 修订 process/get_doc_plan.md：去掉 force 参数（无任何参数）；工具描述改为引导 LLM 查询文档时主动调用；返回值新增 message 文本引导（"文档文件保存在 xx 目录…"）；版本号同步 0.1.23（Cargo.toml/tools.rs） |
| v0.1.22 | 2026-12-21 | 新增 process/get_doc_plan.md：get_doc 工具设计计划（读 cmds_doc.zip 解压到临时目录 maya_mcp_cmd_doc 并返回路径；仅计划未实现）；版本号同步 0.1.22（Cargo.toml/tools.rs） |
| v0.1.21 | 2026-12-21 | 放弃 cmds 代码检查设计计划，删除 process/code_check_design.md（process/ 目录与 gitignore 保留备用）；版本号同步 0.1.21（Cargo.toml/tools.rs） |
| v0.1.20 | 2026-12-21 | 修订 process/code_check_design.md：完全文本匹配——不判断语言（去掉 language 参数与语言识别）、不处理转义/注释/字符串（去掉 mask），两套模式直接作用于原始文本；字符串/注释误报列为宽松定位的自觉代价；版本号同步 0.1.20（Cargo.toml/tools.rs） |
| v0.1.19 | 2026-12-21 | 修订 process/code_check_design.md：定位改为宽松检查（标记可能有错误处供核对）；每条标记附带 cmds_doc 完整参考信息（L2+L3）与文件路径；输出字符预算（单条≤2000/总量≤16000 可配置），超出缩略并标记 truncated；版本号同步 0.1.19（Cargo.toml/tools.rs） |
| v0.1.18 | 2026-12-21 | 重构 process/code_check_design.md：仅保留最终方案（纯文本匹配/仅查已知命令/统一提示不分级不阻断），明确做什么/不做什么清单，移除历史决策记录（架构对比/AST 讨论/演进取舍）；版本号同步 0.1.18（Cargo.toml/tools.rs） |
| v0.1.17 | 2026-12-21 | 修订 process/code_check_design.md：检查范围收窄为仅查已知命令（索引内），未知命令跳过不提示（消除版本漂移误报）；首期规则仅剩疑似未知 flag；版本号同步 0.1.17（Cargo.toml/tools.rs） |
| v0.1.16 | 2026-12-21 | 修订 process/code_check_design.md：检查输出统一为提示信息，取消 error/warning 分级，检查错误不阻断运行；版本号同步 0.1.16（Cargo.toml/tools.rs） |
| v0.1.15 | 2026-12-21 | 新增 process/ 过程文件夹并加入 .gitignore（过程产物不入库）；code_check_design.md 由 docs/ 移入 process/，移除空 docs/；版本号同步 0.1.15（Cargo.toml/tools.rs） |
| v0.1.14 | 2026-12-21 | 新增 docs/code_check_design.md：cmds 命令代码检查功能设计评估记录（架构对比/AST 取舍/双语法处理/纯文本匹配方案，仅建议未实现）；版本号同步 0.1.14（Cargo.toml/tools.rs） |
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
