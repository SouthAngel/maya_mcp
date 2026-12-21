//! Maya listener 的 UDP 客户端：单 datagram 请求/响应，带总超时与指数退避重发。
//!
//! UDP 无连接、无内置应答机制，因此这里实现一个带 `id` 的简单请求/响应协议：
//! - 绑定本地临时端口并对 Maya 监听端口做 `connect`（自动过滤来源）；
//! - 发送一条 JSON 请求 datagram；
//! - 在**单一总超时**预算内按**指数退避**重发，直到收到与 `id` 匹配的响应、
//!   重发次数用尽、或总超时耗尽。
//!
//! 因为 UDP 无连接，每次调用都重新拨号，避免共享 socket 的乱序收发。

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::net::UdpSocket;

/// 单个 UDP datagram 的载荷上限（留出协议头与安全余量）
const MAX_PAYLOAD: usize = 60_000;
/// 默认监听地址（与 maya/maya_mcp_listener.py 的 DEFAULT_HOST 保持一致）
const DEFAULT_HOST: &str = "127.0.0.1";
/// 默认监听端口（与 maya/maya_mcp_listener.py 的 DEFAULT_PORT 保持一致）
const DEFAULT_PORT: u16 = 5055;
/// 等待 Maya 响应的默认总超时（秒）
const DEFAULT_TIMEOUT_SECS: u64 = 120;
/// 首次重发间隔默认值（毫秒）
const DEFAULT_RETRANSMIT_MS: u64 = 1000;
/// 重发次数默认值（除首次发送外）；配合默认间隔使退避跨度覆盖默认总超时
const DEFAULT_RETRIES: u32 = 6;

#[derive(Debug, thiserror::Error)]
pub enum MayaError {
    #[error(
        "无法向 Maya listener ({host}:{port}) 发送请求: {reason}\n\
         请先在 Maya 的 Script Editor (Python 标签页) 中执行:\n\
         \x20 p = r\"<路径>/maya/maya_mcp_listener.py\"; exec(compile(open(p, \"rb\").read(), p, \"exec\"))"
    )]
    NotListening {
        host: String,
        port: u16,
        reason: String,
    },
    #[error(
        "等待 Maya 响应超时（已等待 {elapsed_ms}ms，重发 {retries} 次）。\
         Maya 主线程可能被模态对话框阻塞，或监听脚本未运行"
    )]
    Timeout { elapsed_ms: u64, retries: u32 },
    #[error("Maya listener 协议错误: {0}")]
    Protocol(String),
    #[error("{0}")]
    Script(String),
}

#[derive(Debug, Clone)]
pub struct MayaClient {
    pub host: String,
    pub port: u16,
    /// 等待响应的总超时预算
    pub timeout: Duration,
    /// 首次重发间隔，后续按指数退避翻倍
    pub retransmit: Duration,
    /// 除首次发送外的重发次数（最多发送 retries + 1 次）
    pub retries: u32,
}

static REQ_ID: AtomicU64 = AtomicU64::new(1);

/// 进程级会话 id。请求 id 只在单个进程内唯一，多实例或重启后会重复；
/// 监听端的去重缓存以 (sid, id) 为键，避免复用相同 id 时误命中旧响应。
static SID: OnceLock<u64> = OnceLock::new();

/// 生成进程级会话 id（时间纳秒低位异或 pid，重启后不会重复）。
fn session_id() -> u64 {
    *SID.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        nanos ^ (std::process::id() as u64).rotate_left(32)
    })
}

/// 解析 u64 环境变量值：缺失、非法或非正值时回退默认值。
///
/// 与 `env_u64` 拆开是为了可测：这里不碰进程环境，单测能安全并行。
/// 超时、重发间隔这类"必须为正"的配置统一走这里；`MAYA_MCP_RETRIES` 允许 0
/// （只发一次、不重发），因此单独读取。
fn parse_env_u64(raw: Option<&str>, default: u64) -> u64 {
    raw.and_then(|v| v.parse().ok())
        .filter(|&v| v > 0)
        .unwrap_or(default)
}

/// 解析端口环境变量值：缺失、非法、非正或超出 u16 时回退默认值。
///
/// 必须挡住 >65535：`70000 as u16` 会静默变成 4464，客户端连错端口而 listener 不监听。
fn parse_env_port(raw: Option<&str>, default: u16) -> u16 {
    u16::try_from(parse_env_u64(raw, default as u64)).unwrap_or(default)
}

/// 读取 u64 环境变量（语义见 `parse_env_u64`）。
pub(crate) fn env_u64(name: &str, default: u64) -> u64 {
    parse_env_u64(std::env::var(name).ok().as_deref(), default)
}

/// 读取端口环境变量（语义见 `parse_env_port`）。
pub(crate) fn env_port(name: &str, default: u16) -> u16 {
    parse_env_port(std::env::var(name).ok().as_deref(), default)
}

impl MayaClient {
    pub fn from_env() -> Self {
        let host = std::env::var("MAYA_MCP_HOST").unwrap_or_else(|_| DEFAULT_HOST.into());
        let port = env_port("MAYA_MCP_PORT", DEFAULT_PORT);
        let timeout_secs = env_u64("MAYA_MCP_TIMEOUT_SECS", DEFAULT_TIMEOUT_SECS);
        let retransmit_ms = env_u64("MAYA_MCP_RETRANSMIT_MS", DEFAULT_RETRANSMIT_MS);
        let retries = std::env::var("MAYA_MCP_RETRIES")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(DEFAULT_RETRIES);
        Self {
            host,
            port,
            timeout: Duration::from_secs(timeout_secs),
            retransmit: Duration::from_millis(retransmit_ms),
            retries,
        }
    }

    fn not_listening(&self, reason: String) -> MayaError {
        MayaError::NotListening {
            host: self.host.clone(),
            port: self.port,
            reason,
        }
    }

    /// 发送请求并等待响应。成功时返回完整响应 JSON（含 result/stdout 字段）。
    pub async fn call(&self, op: &str, code: &str, args: Value) -> Result<Value, MayaError> {
        let peer = format!("{}:{}", self.host, self.port);
        // connect 模式下 recv/send 只与 peer 交互，自动忽略其它来源的数据报。
        // 绑 0.0.0.0:0 而不是 127.0.0.1:0: MAYA_MCP_HOST 允许指向非环回地址, 写死环回会让
        // 那些 peer 因源地址不匹配而连不上。来源过滤仍由下面的 connect(peer) 负责。
        let socket = UdpSocket::bind("0.0.0.0:0")
            .await
            .map_err(|e| self.not_listening(format!("绑定本地端口失败: {e}")))?;
        socket
            .connect(&peer)
            .await
            .map_err(|e| self.not_listening(format!("connect 失败: {e}")))?;

        let id = REQ_ID.fetch_add(1, Ordering::Relaxed);
        let req = json!({
            "sid": session_id(),
            "id": id,
            "op": op,
            "code": code,
            "args": args,
        });
        let body = serde_json::to_vec(&req)
            .map_err(|e| MayaError::Protocol(format!("序列化请求失败: {e}")))?;
        if body.len() > MAX_PAYLOAD {
            return Err(MayaError::Protocol(format!(
                "请求过大: {} 字节超过单 datagram 上限 {} 字节",
                body.len(),
                MAX_PAYLOAD
            )));
        }

        let total = self.timeout;
        let started = Instant::now();
        match tokio::time::timeout(total, self.requester(&socket, &body, id, started)).await {
            Ok(result) => result,
            // 用实际耗时而非预算值：两者在"重发次数用尽"与"总超时到点"时并不相同。
            Err(_) => Err(MayaError::Timeout {
                elapsed_ms: started.elapsed().as_millis() as u64,
                retries: self.retries,
            }),
        }
    }

    /// 重发循环：直到收到匹配 `id` 的响应或重发次数用尽。
    ///
    /// 每次等待窗口从 `self.retransmit` 起按 2 倍指数退避，上限为总超时预算；
    /// 最多发送 `self.retries + 1` 次。收到的响应在这里统一做 ok/error 判定。
    async fn requester(
        &self,
        socket: &UdpSocket,
        body: &[u8],
        id: u64,
        started: Instant,
    ) -> Result<Value, MayaError> {
        let mut buf = vec![0u8; MAX_PAYLOAD + 64];
        let mut interval = self.retransmit.max(Duration::from_millis(50));
        let mut remaining = self.retries;

        loop {
            socket
                .send(body)
                .await
                .map_err(|e| self.not_listening(format!("发送请求失败: {e}")))?;

            // 最后一次发送后再无重发机会, 等待窗口要吃满剩余预算 —— 否则
            // MAYA_MCP_RETRIES=0 会把有效等待压缩成一个重发间隔(默认 1s),
            // 让本来 2s 就能回来的慢响应被误判成超时。
            let wait = if remaining == 0 {
                self.timeout.saturating_sub(started.elapsed())
            } else {
                interval
            };
            match tokio::time::timeout(wait, socket.recv(&mut buf)).await {
                Ok(Ok(n)) => {
                    let Some(resp) = parse_response(&buf[..n]) else {
                        continue; // 非应答数据报（回环等），忽略
                    };
                    if resp.get("id").and_then(Value::as_u64) != Some(id) {
                        // listener 对无法解析的请求回 id=null 的坏请求错误。它永远匹配不到
                        // 任何在途 id, 按"旧响应"忽略只会烧完重试预算后报 Timeout, 真实
                        // 错误(请求本身有问题)对调用方不可见 —— 立即暴露并停止重发
                        // (同样的字节重发只会得到同样的错误)。
                        if resp.get("id").is_some_and(|v| v.is_null()) {
                            return Err(MayaError::Protocol(format!(
                                "listener 拒绝了请求: {}",
                                resp.get("error")
                                    .and_then(Value::as_str)
                                    .unwrap_or("bad request")
                            )));
                        }
                        continue; // 旧响应，忽略
                    }
                    return interpret(resp);
                }
                Ok(Err(e)) => {
                    // Windows 上向没有监听的 UDP 端口发送会回 ICMP 不可达, 下一次 recv
                    // 立刻拿到 WSAECONNRESET(10054)。若把它当成"协议错误"抛出, 用户就永远
                    // 看不到 NotListening 里那条"去 Maya Script Editor 跑 listener"的指引
                    // —— 而"listener 没启动"正是最常见的失败(本机已实测复现)。
                    use std::io::ErrorKind::{ConnectionRefused, ConnectionReset, NotConnected};
                    return Err(match e.kind() {
                        ConnectionReset | ConnectionRefused | NotConnected => {
                            self.not_listening(format!("对端不可达: {e}"))
                        }
                        _ => MayaError::Protocol(format!("接收响应失败: {e}")),
                    });
                }
                Err(_) => {
                    if remaining == 0 {
                        return Err(MayaError::Timeout {
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            retries: self.retries,
                        });
                    }
                    remaining -= 1;
                    // checked_mul: 初始间隔来自环境变量, 极大值下 *2 会 panic
                    interval = interval
                        .checked_mul(2)
                        .unwrap_or(self.timeout)
                        .min(self.timeout);
                }
            }
        }
    }
}

/// 判断一条数据报是否为应答（需同时含 `id` 与 `ok` 字段）。
fn parse_response(data: &[u8]) -> Option<Value> {
    let v: Value = serde_json::from_slice(data).ok()?;
    if v.get("id").is_none() || v.get("ok").is_none() {
        return None;
    }
    Some(v)
}

/// 把响应 JSON 转换为结果：`ok=true` 直接返回；`ok=false` 组装为脚本错误。
fn interpret(resp: Value) -> Result<Value, MayaError> {
    match resp.get("ok").and_then(Value::as_bool) {
        Some(true) => Ok(resp),
        Some(false) => {
            let mut msg = resp
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_string();
            if let Some(tb) = resp.get("traceback").and_then(Value::as_str) {
                msg.push_str("\n\n");
                msg.push_str(tb);
            }
            if let Some(so) = resp.get("stdout").and_then(Value::as_str)
                && !so.trim().is_empty()
            {
                msg.push_str("\n\nstdout:\n");
                msg.push_str(so.trim_end());
            }
            Err(MayaError::Script(msg))
        }
        None => Err(MayaError::Protocol("响应里 ok 字段不是布尔值".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::UdpSocket as StdUdpSocket;
    use std::sync::mpsc;

    fn test_client(port: u16) -> MayaClient {
        MayaClient {
            host: "127.0.0.1".into(),
            port,
            timeout: Duration::from_secs(2),
            retransmit: Duration::from_millis(100),
            retries: 5,
        }
    }

    /// 起一个阻塞 UDP server 模拟 Maya 端，按 `reply` 回包并回填相同 id。
    fn spawn_mock_maya(reply: fn(&Value) -> Value) -> u16 {
        let server = StdUdpSocket::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut buf = [0u8; 65536];
            while let Ok((n, peer)) = server.recv_from(&mut buf) {
                let req: Value = serde_json::from_slice(&buf[..n]).unwrap();
                let resp = reply(&req);
                let _ = server.send_to(&serde_json::to_vec(&resp).unwrap(), peer);
            }
        });
        port
    }

    /// 黑洞 server：收包但不回应，并上报累计收到的包数。
    fn spawn_blackhole() -> (u16, mpsc::Receiver<usize>) {
        let server = StdUdpSocket::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 65536];
            let mut count = 0usize;
            while server.recv_from(&mut buf).is_ok() {
                count += 1;
                let _ = tx.send(count);
            }
        });
        (port, rx)
    }

    /// 捕获型 server：回 `ok` 应答并把收到的请求经 channel 上报。
    fn spawn_capturing_maya() -> (u16, mpsc::Receiver<Value>) {
        let server = StdUdpSocket::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 65536];
            while let Ok((n, peer)) = server.recv_from(&mut buf) {
                let req: Value = serde_json::from_slice(&buf[..n]).unwrap();
                let _ = tx.send(req.clone());
                let resp = json!({"id": req["id"], "ok": true, "result": "ok"});
                let _ = server.send_to(&serde_json::to_vec(&resp).unwrap(), peer);
            }
        });
        (port, rx)
    }

    #[tokio::test]
    async fn call_returns_maya_result() {
        let port = spawn_mock_maya(
            |req| json!({"id": req["id"], "ok": true, "result": "pong (Maya 2024)"}),
        );
        let resp = test_client(port)
            .call("ping", "", json!({}))
            .await
            .expect("call 应成功");
        assert_eq!(resp["result"], "pong (Maya 2024)");
    }

    #[tokio::test]
    async fn call_carries_stable_sid_and_increasing_id() {
        let (port, rx) = spawn_capturing_maya();
        let client = test_client(port);
        client
            .call("ping", "", json!({}))
            .await
            .expect("首次调用应成功");
        client
            .call("python", "1 + 1", json!({}))
            .await
            .expect("二次调用应成功");

        let first = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("应收到首个请求");
        let second = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("应收到第二个请求");
        let sid = first["sid"].as_u64().expect("请求必须携带 sid");
        assert_eq!(
            sid,
            second["sid"].as_u64().unwrap(),
            "同一进程内 sid 应稳定"
        );
        assert_eq!(sid, session_id(), "应与 session_id() 一致");
        let id1 = first["id"].as_u64().unwrap();
        let id2 = second["id"].as_u64().unwrap();
        assert!(id2 > id1, "id 应递增，实际 {id1} -> {id2}");
    }

    #[tokio::test]
    async fn call_maps_error_response_to_script_error() {
        let port = spawn_mock_maya(|req| {
            json!({
                "id": req["id"],
                "ok": false,
                "error": "ValueError: boom",
                "traceback": "Traceback (most recent call last): ...",
            })
        });
        let err = test_client(port)
            .call("python", "raise ValueError('boom')", json!({}))
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("ValueError: boom"), "实际: {msg}");
        assert!(msg.contains("Traceback"), "实际: {msg}");
    }

    /// listener 对解析失败的请求回 id=null 的坏请求错误；客户端必须立即把真实错误
    /// 暴露出来，而不是按"旧响应"忽略后烧完重试预算只报 Timeout。
    #[tokio::test]
    async fn bad_request_reply_surfaces_error_instead_of_timeout() {
        let port = spawn_mock_maya(|_req| {
            json!({"id": null, "ok": false, "error": "bad request: invalid json"})
        });
        let mut client = test_client(port);
        client.timeout = Duration::from_secs(2);
        client.retransmit = Duration::from_millis(100);
        client.retries = 5;
        let err = client
            .call("python", "x", json!({}))
            .await
            .unwrap_err();
        assert!(
            matches!(err, MayaError::Protocol(ref m) if m.contains("bad request")),
            "应立即返回协议错误而不是烧完重试预算，实际: {err}"
        );
    }

    #[tokio::test]
    async fn call_stops_after_retries_exhausted() {
        let (port, _rx) = spawn_blackhole();
        let mut client = test_client(port);
        client.timeout = Duration::from_secs(5);
        client.retransmit = Duration::from_millis(50);
        client.retries = 2;
        let err = client.call("mel", "x", json!({})).await.unwrap_err();
        assert!(
            matches!(err, MayaError::Timeout { retries: 2, .. }),
            "应因重发次数用尽而超时，实际: {err}"
        );
    }

    #[tokio::test]
    async fn call_sends_retries_plus_one_datagrams() {
        let (port, rx) = spawn_blackhole();
        let mut client = test_client(port);
        client.timeout = Duration::from_secs(5);
        client.retransmit = Duration::from_millis(50);
        client.retries = 3;
        let err = client.call("mel", "x", json!({})).await.unwrap_err();
        assert!(
            matches!(err, MayaError::Timeout { retries: 3, .. }),
            "实际: {err}"
        );

        let mut last = 0usize;
        while let Ok(c) = rx.recv_timeout(Duration::from_millis(500)) {
            last = c;
        }
        assert_eq!(last, 4, "应发送 retries+1 次，实际 {last}");
    }

    #[tokio::test]
    async fn call_rejects_overlong_request() {
        let (port, _rx) = spawn_blackhole();
        let huge = "x".repeat(MAX_PAYLOAD + 1);
        let err = test_client(port)
            .call("python", &huge, json!({}))
            .await
            .unwrap_err();
        assert!(
            matches!(err, MayaError::Protocol(ref m) if m.contains("过大")),
            "实际: {err}"
        );
    }

    /// retries=0 以前会把有效等待压缩成一个重发间隔（默认 1s），慢响应被误判超时。
    #[tokio::test]
    async fn zero_retries_waits_almost_the_whole_budget_and_sends_once() {
        let (port, rx) = spawn_blackhole();
        let mut client = test_client(port);
        client.timeout = Duration::from_secs(3);
        client.retransmit = Duration::from_millis(100);
        client.retries = 0;
        let err = client.call("ping", "", json!({})).await.unwrap_err();
        assert!(
            matches!(err, MayaError::Timeout { retries: 0, elapsed_ms } if elapsed_ms >= 2000),
            "retries=0 应吃满预算而不是只等一个重发间隔，实际: {err}"
        );
        let mut sent = 0usize;
        while rx.recv_timeout(Duration::from_millis(300)).is_ok() {
            sent += 1;
        }
        assert_eq!(sent, 1, "retries=0 只应发送 1 次，实际 {sent}");
    }

    /// 纯函数，不改进程环境，测试可并行。
    #[test]
    fn env_parsing_falls_back_on_bad_values() {
        assert_eq!(parse_env_u64(None, 42), 42, "缺失 -> 默认值");
        assert_eq!(parse_env_u64(Some("abc"), 42), 42, "非法 -> 默认值");
        assert_eq!(parse_env_u64(Some("0"), 42), 42, "0 -> 默认值");
        assert_eq!(parse_env_u64(Some("7"), 42), 7);
        assert_eq!(parse_env_port(None, 5055), 5055);
        assert_eq!(parse_env_port(Some("6000"), 5055), 6000);
        assert_eq!(
            parse_env_port(Some("70000"), 5055),
            5055,
            ">65535 必须回退默认值，不能静默截断成 4464"
        );
        assert_eq!(parse_env_port(Some("65536"), 5055), 5055);
    }
}
