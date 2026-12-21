//! maya-mcp：在已打开的 Maya 中执行脚本的 MCP 服务器（stdio 传输）。
//!
//! 与 Maya listener 之间使用 UDP 通信：每个请求一个 datagram，带总超时与指数退避重发。
//!
//! 环境变量：
//! - `MAYA_MCP_HOST`：Maya listener 地址，默认 127.0.0.1
//! - `MAYA_MCP_PORT`：Maya listener 端口，默认 5055
//! - `MAYA_MCP_TIMEOUT_SECS`：等待 Maya 响应的总超时秒数，默认 120
//! - `MAYA_MCP_RETRANSMIT_MS`：首次重发间隔毫秒数，后续按指数退避翻倍，默认 1000
//! - `MAYA_MCP_RETRIES`：除首次发送外的重发次数，默认 6（允许 0，表示只发一次）
//! - `MAYA_MCP_PROBE_SECS`：后台监控间隔秒数，默认 30
//! - `MAYA_MCP_PROBE_TIMEOUT_SECS`：单次探测超时秒数，默认 5
//! - `MAYA_MCP_LOG_FILE`：日志文件路径，默认 %LOCALAPPDATA%\maya_mcp\maya_mcp.log
//! - `MAYA_MCP_DOC_ZIP`：cmds_doc.zip 路径，默认 exe 所在目录的上一级

mod doc;
mod log;
mod maya;
mod status;
mod tools;

use rmcp::ServiceExt;
use rmcp::transport::stdio;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    log::init();
    log_info!("server started");
    let service = tools::MayaMcp::new();
    let running = service.serve(stdio()).await?;
    running.waiting().await?;
    log_info!("server stopped");
    Ok(())
}
