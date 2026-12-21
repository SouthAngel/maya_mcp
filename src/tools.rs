//! MCP 工具定义：eval 与连接状态查询。

use std::time::Duration;

use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock},
    schemars::JsonSchema,
    serde::Deserialize,
    serde_json::{Value, json},
    tool, tool_handler, tool_router,
};

use crate::maya::MayaClient;
use crate::status;
use crate::{log_error, log_info};

/// 单个工具输出的最大字符数
const MAX_OUTPUT_CHARS: usize = 30_000;

fn truncate(s: String) -> String {
    let count = s.chars().count();
    if count <= MAX_OUTPUT_CHARS {
        return s;
    }
    let head: String = s.chars().take(MAX_OUTPUT_CHARS).collect();
    format!("{head}\n\n…[输出已截断，原始长度 {count} 字符]")
}

fn value_to_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_else(|_| format!("{other}")),
    }
}

/// python op 的成功响应 → 展示文本
fn render_python_result(resp: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(so) = resp.get("stdout").and_then(Value::as_str)
        && !so.trim().is_empty()
    {
        parts.push(format!("stdout:\n{}", so.trim_end()));
    }
    if let Some(r) = resp.get("result") {
        parts.push(format!("result:\n{}", value_to_text(r)));
    }
    if parts.is_empty() {
        "执行成功（无返回值）".to_string()
    } else {
        parts.join("\n\n")
    }
}

async fn run_tool(
    op: &str,
    code: &str,
    args: Value,
    render: impl Fn(&Value) -> String,
) -> Result<CallToolResult, McpError> {
    let started = std::time::Instant::now();
    let client = MayaClient::from_env();
    // 脚本错误是"工具结果里的错误"(isError=true), 不是 MCP 协议错误, 所以两个分支
    // 都返回 Ok —— 原先外面再 match 一次 result 的 Err 分支永远不可达(死代码)。
    match client.call(op, code, args).await {
        Ok(resp) => {
            log_info!(
                "op={} code_len={} ok=true {}ms",
                op,
                code.len(),
                started.elapsed().as_millis()
            );
            Ok(CallToolResult::success(vec![ContentBlock::text(truncate(
                render(&resp),
            ))]))
        }
        Err(e) => {
            log_error!("op={} code_len={} failed: {}", op, code.len(), e);
            Ok(CallToolResult::error(vec![ContentBlock::text(truncate(
                e.to_string(),
            ))]))
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CodeArgs {
    /// 要执行的代码
    pub code: String,
}

#[derive(Debug, Clone)]
pub struct MayaMcp {
    tool_router: ToolRouter<Self>,
    history: status::History,
    probe_interval: Duration,
}

#[tool_router]
impl MayaMcp {
    pub fn new() -> Self {
        let history = status::new_history();
        let probe_interval = status::probe_interval();
        status::spawn_monitor(MayaClient::from_env(), probe_interval, history.clone());
        Self {
            tool_router: Self::tool_router(),
            history,
            probe_interval,
        }
    }

    /// 检查与 Maya listener 的连接是否正常
    #[tool(
        description = "检查与 Maya listener 的连接。返回 Maya 版本号；失败说明 listener 未启动。\
         使用短超时（探测超时而非工具执行超时），适合快速探活。"
    )]
    async fn check_connection(&self) -> Result<CallToolResult, McpError> {
        let mut client = MayaClient::from_env();
        client.timeout = status::probe_timeout();
        match status::probe_once(&client).await {
            Ok((ms, ver)) => {
                log_info!("tool=check_connection ok {}ms", ms);
                Ok(CallToolResult::success(vec![ContentBlock::text(truncate(
                    if ver.is_empty() {
                        "pong".to_string()
                    } else {
                        ver
                    },
                ))]))
            }
            Err(e) => {
                log_error!("tool=check_connection failed: {}", e);
                Ok(CallToolResult::error(vec![ContentBlock::text(truncate(e))]))
            }
        }
    }

    /// Maya Listener 状态报告
    #[tool(
        description = "生成 Maya Listener 状态报告：实时探测连接可用性与响应延迟，\
         并汇总后台周期监控的历史可用率。状态码: UP(正常) / DEGRADED(可用但延迟高) / DOWN(不可用)。"
    )]
    async fn maya_status_report(&self) -> Result<CallToolResult, McpError> {
        let client = MayaClient::from_env();
        let mut probe_client = client.clone();
        probe_client.timeout = status::probe_timeout();

        // 实时探测（await 期间不持有锁）
        let (status_code, probe_line) = match status::probe_once(&probe_client).await {
            Ok((ms, ver)) => {
                let code = if ms >= status::DEGRADE_MS {
                    "DEGRADED"
                } else {
                    "UP"
                };
                (
                    code,
                    format!(
                        "{} ms | Maya: {}",
                        ms,
                        if ver.is_empty() {
                            "(无版本信息)"
                        } else {
                            &ver
                        }
                    ),
                )
            }
            Err(e) => ("DOWN", format!("error: {}", e)),
        };

        // 历史样本汇总
        let (total, ok_n, avg_ms, last_err, last_ok) = {
            let q = self.history.lock().unwrap();
            let total = q.len();
            let ok_n = q.iter().filter(|s| s.ok).count();
            let lats: Vec<u128> = q.iter().filter_map(|s| s.latency_ms).collect();
            let avg_ms = if lats.is_empty() {
                None
            } else {
                Some(lats.iter().sum::<u128>() / lats.len() as u128)
            };
            let last_err = q.iter().rev().find(|s| !s.ok).map(|s| {
                (
                    s.error.clone().unwrap_or_default(),
                    s.at.elapsed().as_secs(),
                )
            });
            let last_ok = q.iter().rev().find(|s| s.ok).map(|s| {
                (
                    s.at.elapsed().as_secs(),
                    s.version.clone().unwrap_or_default(),
                )
            });
            (total, ok_n, avg_ms, last_err, last_ok)
        };

        let mut lines = vec![
            "=== Maya Listener 状态报告 ===".to_string(),
            format!("状态: {}", status_code),
            format!("端点: {}:{}", client.host, client.port),
            format!(
                "探测: UDP+ping | 超时 {}s | 监控间隔 {}s",
                probe_client.timeout.as_secs(),
                self.probe_interval.as_secs()
            ),
            format!("本次探测: {}", probe_line),
        ];
        log_info!("tool=maya_status_report status={}", status_code);
        if total == 0 {
            lines.push("历史监控: 尚无样本".to_string());
        } else {
            let pct = ok_n * 100 / total;
            lines.push(format!(
                "历史监控: 近 {} 次成功 {}/{} (可用率 {}%){}",
                total,
                ok_n,
                total,
                pct,
                avg_ms
                    .map(|m| format!(", 平均延迟 {} ms", m))
                    .unwrap_or_default()
            ));
        }
        match last_err {
            Some((err, age)) if status_code == "DOWN" => {
                lines.push(format!("最近失败: {}s 前 - {}", age, err));
            }
            _ => {}
        }
        if status_code == "DOWN" {
            match last_ok {
                Some((age, ver)) if !ver.is_empty() => {
                    lines.push(format!("最后可用: {}s 前 ({})", age, ver));
                }
                Some((age, _)) => lines.push(format!("最后可用: {}s 前", age)),
                None => lines.push("最后可用: 无记录".to_string()),
            }
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(truncate(
            lines.join("\n"),
        ))]))
    }

    /// 在 Maya 中执行 Python 代码
    #[tool(description = "在已打开的 Maya 的主线程中执行 Python 代码并返回结果。\
         支持多条语句，最后一条\"表达式语句\"的值会作为 result 返回；print 输出会作为 stdout 返回。\
         命名空间已预置：cmds (maya.cmds)、mel (maya.mel)、om2 (maya.api.OpenMaya)。\
         执行报错时会返回完整的错误信息，可据此修正代码后重试。\
         注意：超时 ≠ 取消——客户端超时只是放弃等待，Maya 中的脚本仍会继续执行完毕；\
         超时后不要盲目重试有副作用的代码（可能执行两遍），长任务应调大超时参数。")]
    async fn eval_python(
        &self,
        Parameters(args): Parameters<CodeArgs>,
    ) -> Result<CallToolResult, McpError> {
        run_tool("python", &args.code, json!({}), render_python_result).await
    }

    /// 获取 Maya 命令参考文档目录
    #[tool(
        description = "查询 Maya 命令用法/flag/示例时调用，返回 Maya 2018 命令参考文档目录路径，\
         按返回的文本引导读取文件。无需 Maya 在线。"
    )]
    async fn get_doc(&self) -> Result<CallToolResult, McpError> {
        let result = match tokio::task::spawn_blocking(crate::doc::get_doc).await {
            Ok(r) => r,
            Err(e) => Err(format!("doc extraction task failed: {e}")),
        };
        match result {
            Ok(loc) => {
                log_info!(
                    "tool=get_doc path={} from_cache={}",
                    loc.path.display(),
                    loc.from_cache
                );
                let v = json!({
                    "path": loc.path,
                    "from_cache": loc.from_cache,
                    "source_zip": loc.source_zip,
                    "message": crate::doc::doc_message(&loc.path),
                });
                Ok(CallToolResult::success(vec![ContentBlock::text(truncate(
                    value_to_text(&v),
                ))]))
            }
            Err(e) => {
                log_error!("tool=get_doc failed: {}", e);
                Ok(CallToolResult::error(vec![ContentBlock::text(
                    json!({ "error": e }).to_string(),
                )]))
            }
        }
    }

    /// 在 Maya 中执行 MEL 代码
    #[tool(
        description = "在已打开的 Maya 的主线程中执行 MEL 脚本并返回结果（MEL 的返回值是字符串）。\
         执行报错时会返回 MEL 错误信息。\
         注意：超时 ≠ 取消，超时后 Maya 中的脚本仍会执行完毕，勿盲目重试有副作用的代码。"
    )]
    async fn eval_mel(
        &self,
        Parameters(args): Parameters<CodeArgs>,
    ) -> Result<CallToolResult, McpError> {
        run_tool("mel", &args.code, json!({}), |resp| {
            resp.get("result")
                .map(value_to_text)
                .unwrap_or_else(|| "执行成功".into())
        })
        .await
    }
}

#[tool_handler(
    router = self.tool_router,
    name = "maya-mcp",
        version = "0.1.26",
    instructions = "该服务连接到一个已打开的 Maya 实例（通过 Maya 内运行的 listener 脚本），\
        可在其中执行 Python / MEL 代码。eval_python 的命名空间已预置 cmds/mel/om2。\
        若连接失败，请提示用户在 Maya 中执行: p = r\"<路径>/maya/maya_mcp_listener.py\"; \
        exec(compile(open(p, \"rb\").read(), p, \"exec\"))"
)]
impl ServerHandler for MayaMcp {}
