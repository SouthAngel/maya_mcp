# -*- coding: utf-8 -*-
"""udp_e2e_test.py -- Maya MCP 的 UDP 端到端测试(无需 Maya)。

验证 Rust MCP 服务与 Maya UDP 监听端之间的完整链路:

1. 复用 maya_mcp_listener 的真实协议逻辑(_handle_datagram/_reply/_recv_loop),
   仅覆盖 _dispatch,使脚本在无 Maya 环境下直接执行,因此**无需 Maya** 即可运行。
2. 以 stdio 启动 Rust MCP 二进制,完成 MCP 握手(initialize / initialized)。
3. 调用 eval_python / eval_mel 工具,断言:
   - UDP 请求被监听端正确接收(op / code 原样到达, id 为整数);
   - 脚本 stdout 经 UDP 回传并由 MCP 工具返回;
   - 脚本异常被回传为工具错误;
   - MEL 分支可正常往返。
4. 直接对 _handle_datagram 验证并发/重启场景下的去重隔离: 同 id 不同 sid 不得互相命中,
   同 (sid, id) 重发才回放缓存。

用法::

    python maya/udp_e2e_test.py                       # 自动查找 release/debug 二进制
    python maya/udp_e2e_test.py --bin target/debug/maya_mcp.exe
    python maya/udp_e2e_test.py --verbose             # 打印 MCP 收发报文
"""

import argparse
import contextlib
import io
import json
import os
import socket
import subprocess
import sys
import traceback
from pathlib import Path

# 复用被测试的真实监听端模块。
sys.path.insert(0, str(Path(__file__).resolve().parent))
# 监听端在 import 时即自启动, 且把 0/空端口视为默认值; 这里先探测一个空闲端口,
# 让它绑定该端口, 避免与真实 Maya 抢占 5055。
_probe = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
_probe.bind(("127.0.0.1", 0))
os.environ["MAYA_MCP_PORT"] = str(_probe.getsockname()[1])
_probe.close()
import maya_mcp_listener  # noqa: E402

# MCP 握手使用的协议版本;服务器会回传其协商后的版本。
PROTOCOL_VERSION = "2025-06-18"


# ----------------------------------------------------------------------
# 无头监听端: 覆盖 _dispatch, 脱离 Maya 直接执行脚本
# ----------------------------------------------------------------------
def _headless_python(code, args):
    """不依赖 Maya 的 python 执行(仅测试用,捕获 stdout)。"""
    buf = io.StringIO()
    glb = {"__mcp_args__": args if isinstance(args, dict) else {}}
    try:
        with contextlib.redirect_stdout(buf):
            exec(compile(code, "<e2e>", "exec"), glb)
        return {"ok": True, "stdout": buf.getvalue()}
    except Exception:
        return {
            "ok": False,
            "error": "".join(traceback.format_exception_only(*sys.exc_info()[:2])).strip(),
            "traceback": traceback.format_exc(),
            "stdout": buf.getvalue(),
        }


def install_headless_dispatch():
    """把监听端的 _dispatch 换成无头实现, 并返回记录的请求列表。"""
    recorded = []

    def dispatch(req):
        recorded.append(req)
        op = req.get("op")
        if op == "python":
            return _headless_python(req.get("code", ""), req.get("args"))
        if op == "mel":
            return {"ok": True, "result": "mel-result"}
        if op == "ping":
            return {"ok": True, "result": "pong (headless)"}
        return {"ok": False, "error": "unknown op: %r" % (op,)}

    maya_mcp_listener._dispatch = dispatch
    return recorded


# ----------------------------------------------------------------------
# MCP stdio 客户端
# ----------------------------------------------------------------------
class McpStdioClient:
    def __init__(self, args, env, verbose=False):
        self.verbose = verbose
        self.proc = subprocess.Popen(
            args,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
        )
        self._id = 0

    def _send(self, obj):
        line = json.dumps(obj) + "\n"
        if self.verbose:
            print("  -> " + line.rstrip())
        self.proc.stdin.write(line.encode("utf-8"))
        self.proc.stdin.flush()

    def _recv(self):
        while True:
            line = self.proc.stdout.readline()
            if not line:
                err = self.proc.stderr.read().decode("utf-8", errors="replace")
                raise RuntimeError("MCP server closed stdout. stderr:\n" + err)
            line = line.strip()
            if not line:
                continue
            if self.verbose:
                print("  <- " + line.decode("utf-8", errors="replace"))
            return json.loads(line.decode("utf-8"))

    def request(self, method, params):
        self._id += 1
        rid = self._id
        self._send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        while True:
            msg = self._recv()
            if msg.get("id") != rid:
                continue  # 跳过通知等无关消息
            if "error" in msg:
                raise RuntimeError("MCP error: %r" % msg["error"])
            return msg["result"]

    def notify(self, method, params=None):
        msg = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        self._send(msg)

    def initialize(self):
        info = self.request(
            "initialize",
            {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "udp-e2e-test", "version": "1.0"},
            },
        )
        self.notify("notifications/initialized")
        return info

    def call_tool(self, name, arguments):
        return self.request("tools/call", {"name": name, "arguments": arguments})

    def close(self):
        try:
            self.proc.stdin.close()
        except OSError:
            pass
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.proc.kill()


# ----------------------------------------------------------------------
# 辅助
# ----------------------------------------------------------------------
def find_binary(explicit):
    if explicit:
        p = Path(explicit)
        if not p.exists():
            raise SystemExit("binary not found: %s" % p)
        return str(p)
    root = Path(__file__).resolve().parent.parent
    for rel in (
        "target/release/maya_mcp.exe",
        "target/release/maya_mcp",
        "target/debug/maya_mcp.exe",
        "target/debug/maya_mcp",
    ):
        cand = root / rel
        if cand.exists():
            return str(cand)
    raise SystemExit("no Rust binary found, run `cargo build --release` or pass --bin")


def result_text(tool_result):
    """从 tools/call 结果中取出文本内容。"""
    parts = []
    for item in tool_result.get("content", []):
        if item.get("type") == "text":
            parts.append(item.get("text", ""))
    return "\n".join(parts)


class Cases:
    def __init__(self):
        self.passed = 0
        self.failed = 0

    def check(self, name, cond, detail=""):
        if cond:
            self.passed += 1
            print("  [PASS] %s" % name)
        else:
            self.failed += 1
            print("  [FAIL] %s %s" % (name, detail))


def find_request(recorded, op, code):
    for req in recorded:
        if req.get("op") == op and req.get("code") == code:
            return req
    return None


def dedup_isolation_check(cases, recorded):
    """直接调用 _handle_datagram, 验证去重键为 (sid, id) 而非裸 id。

    回归问题: id 只在单个客户端进程内唯一, 多实例或客户端重启后会重复;
    若仅按 id 去重, 新会话的请求会命中旧会话缓存, 造成响应串位。
    """
    replies = []
    orig_reply = maya_mcp_listener._reply
    maya_mcp_listener._reply = lambda addr, obj: replies.append(obj)

    def send(sid, rid, code):
        req = json.dumps({"sid": sid, "id": rid, "op": "python", "code": code})
        maya_mcp_listener._handle_datagram(req.encode("utf-8"), ("127.0.0.1", 1))

    try:
        before = len(recorded)
        send(100, 1, 'print("first")')
        send(200, 1, 'print("second")')  # 同 id 不同 sid: 必须重新执行
        send(100, 1, 'print("first")')  # 同 (sid, id): 命中缓存, 不重复执行
        executed = len(recorded) - before
        cases.check("same id with new sid is not cross-hit", executed == 2,
                    "executed=%d (expect 2)" % executed)
        cases.check("same (sid, id) replays cache without re-executing", len(replies) == 3,
                    "replies=%d (expect 3)" % len(replies))
        if len(replies) == 3:
            cases.check("replies are not shuffled across sessions",
                        str(replies[0].get("stdout", "")).strip() == "first"
                        and str(replies[1].get("stdout", "")).strip() == "second",
                        "stdout=%r" % [r.get("stdout") for r in replies])
    finally:
        maya_mcp_listener._reply = orig_reply


# ----------------------------------------------------------------------
# 主流程
# ----------------------------------------------------------------------
def run(bin_path, verbose):
    recorded = install_headless_dispatch()
    cases = Cases()
    # 先跑不依赖二进制的协议层回归(去重隔离)。
    dedup_isolation_check(cases, recorded)
    if maya_mcp_listener.bound_address() is None:
        maya_mcp_listener.start(port=0, host="127.0.0.1")
    port = maya_mcp_listener.bound_address()[1]
    print("Mock Maya UDP listener: 127.0.0.1:%d" % port)

    env = dict(os.environ)
    env.update({
        "MAYA_MCP_HOST": "127.0.0.1",
        "MAYA_MCP_PORT": str(port),
        "MAYA_MCP_TIMEOUT_SECS": "3",
        "MAYA_MCP_RETRANSMIT_MS": "300",
        "MAYA_MCP_RETRIES": "2",
        "MAYA_MCP_PROBE_SECS": "3600",
    })

    client = McpStdioClient([bin_path], env=env, verbose=verbose)

    try:
        info = client.initialize()
        server_name = info.get("serverInfo", {}).get("name")
        print("MCP handshake done: %s (protocolVersion=%s)"
              % (server_name, info.get("protocolVersion")))
        cases.check("MCP server name is maya-mcp", server_name == "maya-mcp",
                    "actual: %r" % server_name)

        # 1) eval_python: stdout 经 UDP 回传。
        script = 'print("hello from mock maya")'
        res = client.call_tool("eval_python", {"code": script})
        text = result_text(res)
        cases.check("eval_python stdout roundtrip", text.strip() == "stdout:\nhello from mock maya",
                    "actual: %r" % text)
        cases.check("eval_python not marked as error", not res.get("isError"),
                    "isError=%r" % res.get("isError"))

        # 请求原样到达监听端(校验协议字段)。
        got = find_request(recorded, "python", script)
        cases.check("UDP request reached listener", got is not None)
        if got is not None:
            cases.check("request id is integer", isinstance(got.get("id"), int),
                        "id=%r" % got.get("id"))

        # 2) 计算结果同样回传。
        res = client.call_tool("eval_python", {"code": "print(21 * 2)"})
        cases.check("computed result roundtrip", "42" in result_text(res),
                    "actual: %r" % result_text(res))

        # 3) 脚本异常 -> 工具错误, 且携带错误信息。
        res = client.call_tool("eval_python", {"code": 'raise ValueError("boom")'})
        text = result_text(res)
        cases.check("exception marked as tool error", bool(res.get("isError")),
                    "isError=%r" % res.get("isError"))
        cases.check("exception text contains ValueError/boom",
                    "ValueError" in text and "boom" in text, "actual: %r" % text)

        # 4) eval_mel 分支往返。
        res = client.call_tool("eval_mel", {"code": "polySphere;"})
        cases.check("eval_mel roundtrip", "mel-result" in result_text(res),
                    "actual: %r" % result_text(res))

    finally:
        client.close()
        maya_mcp_listener.stop()

    print("\nResult: %d passed, %d failed" % (cases.passed, cases.failed))
    return cases.failed == 0


def main():
    parser = argparse.ArgumentParser(description="Maya MCP UDP end-to-end test")
    parser.add_argument("--bin", help="path to Rust MCP binary (default: auto-detect)")
    parser.add_argument("--verbose", action="store_true", help="print MCP frames and stderr")
    args = parser.parse_args()

    bin_path = find_binary(args.bin)
    print("Using binary: %s\n" % bin_path)
    ok = run(bin_path, args.verbose)
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()