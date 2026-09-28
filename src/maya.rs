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

impl MayaClient {
    pub fn from_env() -> Self {
        let host = std::env::var("MAYA_MCP_HOST").unwrap_or_else(|_| "127.0.0.1".into());
        let port = std::env::var("MAYA_MCP_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(5055);
        let timeout_secs = std::env::var("MAYA_MCP_TIMEOUT_SECS")
            .ok()
            .and_then(|p| p.parse().ok())
            .filter(|&v| v > 0)
            .unwrap_or(DEFAULT_TIMEOUT_SECS);
        let retransmit_ms = std::env::var("MAYA_MCP_RETRANSMIT_MS")
            .ok()
            .and_then(|p| p.parse().ok())
            .filter(|&v| v > 0)
            .unwrap_or(DEFAULT_RETRANSMIT_MS);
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
        let socket = UdpSocket::bind("127.0.0.1:0")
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
            Err(_) => Err(MayaError::Timeout {
                elapsed_ms: total.as_millis() as u64,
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

            match tokio::time::timeout(interval, socket.recv(&mut buf)).await {
                Ok(Ok(n)) => {
                    let Some(resp) = parse_response(&buf[..n]) else {
                        continue; // 非应答数据报（回环等），忽略
                    };
                    if resp.get("id").and_then(Value::as_u64) != Some(id) {
                        continue; // 旧响应，忽略
                    }
                    return interpret(resp);
                }
                Ok(Err(e)) => return Err(MayaError::Protocol(format!("接收响应失败: {e}"))),
                Err(_) => {
                    if remaining == 0 {
                        return Err(MayaError::Timeout {
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            retries: self.retries,
                        });
                    }
                    remaining -= 1;
                    interval = (interval * 2).min(self.timeout);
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
        None => Err(MayaError::Protocol("响应缺少 ok 字段".into())),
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
}
