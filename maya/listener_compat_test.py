# -*- coding: utf-8 -*-
"""listener_compat_test.py -- maya_mcp_listener 的跨版本兼容/回归测试(无需 Maya)。

同一个脚本在 Python 2.7(Maya 2018 的 mayapy)与 Python 3(Maya 2022+ 的 mayapy,
或任意 CPython 3)下都能跑, 覆盖三件最容易出错的事:

1. **Py2.7 编码**: Py2 的 str 同时是 basestring 与 bytes。非 ASCII 字节串
   (中文 Windows 上 Maya 的 print / 异常信息 / mel 返回值常见 GBK)若被原样放行,
   会在 json 编码阶段抛 UnicodeDecodeError, 整个响应退化成
   "response is not JSON-serializable" —— 用户看不到任何输出。
2. **派发模式**: batch/standalone 下 Maya 没有 idle 循环,
   maya.utils.executeInMainThreadWithResult 从非主线程调用会**永久阻塞**;
   GUI 模式则必须仍然经过主线程派发。
3. **协议层**: (sid,id) 去重 / 超限改写 / 错误回传 / id 回显。

实现方式: 用假的 maya 包(cmds / mel / utils / api.OpenMaya)替换真 Maya,
监听端的协议与执行逻辑全部走真实代码, 因此无需 Maya 也能跑。

**盲区**(必须知道, 别把它当全部): 假 maya 的 `executeInMainThreadWithResult` 是同线程直调,
只能证明分支逻辑正确, 证明不了真实 Maya 的线程语义。实测: batch/standalone 下命令跑在收包线程,
`cmds.ls(long=True)` 在 Maya 2018 / 2024 / 2025 全部报 "Flag 'long' must be passed a boolean
argument", 而同一个调用在 GUI 主线程派发时正常 —— 这类问题只能在真实 Maya 上验证。

用法::

    mayapy maya/listener_compat_test.py                    # 自动跑 batch=0 与 batch=1 两轮
    mayapy maya/listener_compat_test.py --batch 1          # 只跑 batch(就地派发)
    mayapy maya/listener_compat_test.py --listener fix.py  # 测指定 listener(如修复前的备份)

退出码 0 = 全通过。本文件声明 utf-8(注释是中文), 但**打印一律英文**(控制台可能是
cp936, 中文表头会变乱码), 测试用的代码片段也一律由转义序列构造(如 u"\u4e2d\u6587")。
"""

import argparse
import json
import os
import socket
import subprocess
import sys
import tempfile
import types

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_LISTENER = os.path.join(HERE, "maya_mcp_listener.py")
# 中文: 用于验证非 ASCII 字节串/键名路径;源码用转义序列构造, 保持 ASCII 安全
CJK = u"\u4e2d\u6587"
IS_PY2 = sys.version_info[0] < 3

PASSED = []
FAILED = []
SKIPPED = []


def check(name, cond, detail=""):
    if cond:
        PASSED.append(name)
        print("  [PASS] %s" % name)
    else:
        FAILED.append(name)
        print("  [FAIL] %s :: %s" % (name, detail))


def skip(name, why):
    SKIPPED.append(name)
    print("  [SKIP] %s (%s)" % (name, why))


# ----------------------------------------------------------------------
# 假 maya 包: 记录 executeInMainThreadWithResult / executeDeferred 的调用次数
# ----------------------------------------------------------------------
def install_stub_maya(batch):
    calls = {"main_thread": 0, "deferred": 0}

    maya = types.ModuleType("maya")
    maya.__path__ = []
    api = types.ModuleType("maya.api")
    api.__path__ = []
    om = types.ModuleType("maya.api.OpenMaya")

    cmds = types.ModuleType("maya.cmds")

    def about(**kw):
        if kw.get("version"):
            return "stub"
        if kw.get("batch"):
            return batch
        return True

    cmds.about = about

    mel = types.ModuleType("maya.mel")
    mel.eval = lambda code: "MEL_RET"

    utils = types.ModuleType("maya.utils")

    def exec_in_main(f, *a, **kw):
        calls["main_thread"] += 1
        return f(*a, **kw)

    def exec_deferred(f, *a, **kw):
        calls["deferred"] += 1
        return f(*a, **kw)

    utils.executeInMainThreadWithResult = exec_in_main
    utils.executeDeferred = exec_deferred

    maya.cmds, maya.mel, maya.utils, maya.api = cmds, mel, utils, api
    api.OpenMaya = om
    sys.modules.update({
        "maya": maya,
        "maya.cmds": cmds,
        "maya.mel": mel,
        "maya.utils": utils,
        "maya.api": api,
        "maya.api.OpenMaya": om,
    })
    return calls


def free_port():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def load_listener(path, batch):
    """装好假 maya、挑一个空闲端口, 再按官方方式读源码 exec。"""
    calls = install_stub_maya(batch)
    port = free_port()
    os.environ["MAYA_MCP_PORT"] = str(port)
    ns = {"__name__": "__listener_compat_test__"}
    f = open(path, "rb")
    src = f.read()
    f.close()
    exec(compile(src, path, "exec"), ns)
    return ns, calls, port


# ----------------------------------------------------------------------
# UDP 客户端
# ----------------------------------------------------------------------
class Client(object):
    def __init__(self, port, timeout=10):
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.settimeout(timeout)
        self.addr = ("127.0.0.1", port)
        self.sid = 20261016
        self.n = 0

    def _await(self):
        try:
            raw, _ = self.sock.recvfrom(65536)
        except socket.timeout:
            return {"ok": False, "error": "TIMEOUT (listener never replied)"}
        return json.loads(raw.decode("utf-8"))

    def send_raw(self, req):
        self.sock.sendto(json.dumps(req).encode("utf-8"), self.addr)
        return self._await()

    def send_bytes(self, data):
        self.sock.sendto(data, self.addr)
        return self._await()

    def call(self, op, code, args=None, sid=None):
        self.n += 1
        req = {"sid": self.sid if sid is None else sid, "id": self.n, "op": op, "code": code}
        if args is not None:
            req["args"] = args
        return self.send_raw(req)


# ----------------------------------------------------------------------
# 用例
# ----------------------------------------------------------------------
def check_protocol(c):
    print("\n-- A. protocol / ping --")
    r = c.call("ping", "")
    check("ping responds", r.get("ok") is True, r)
    check("ping carries Maya version", "stub" in (r.get("result") or ""), r)


def check_python(c):
    print("\n-- B. python execution --")
    r = c.call("python", "x = 1\nx + 41")
    check("multi-statement + trailing expression", r.get("ok") is True and r.get("result") == 42, r)

    # 尾表达式被拆成独立编译单元, 不继承源码里的 from __future__;
    # Py2 下不带 flags 时 1/2 会返回 0(实测), Py3 本就是真除(该断言在 Py3 恒真)。
    r = c.call("python", "from __future__ import division\n1 / 2")
    check("future flags reach the trailing expression",
          r.get("ok") is True and r.get("result") == 0.5, r)

    if IS_PY2:
        r = c.call("python", "print 'py2 statement'\n7 * 6")
        want = "py2 statement\n"
    else:
        r = c.call("python", "print('py3 statement')\n7 * 6")
        want = "py3 statement\n"
    check("stdout captured + trailing expression",
          r.get("ok") is True and r.get("stdout") == want and r.get("result") == 42, r)

    r = c.call("python", '[cmds.about(version=True), mel.eval("x"), om2 is not None]')
    check("namespace has cmds/mel/om2", r.get("result") == ["stub", "MEL_RET", True], r)

    r = c.call("python", '__mcp_args__.get("k")', args={"k": "v"})
    check("__mcp_args__ injected", r.get("result") == "v", r)


def check_encoding(c):
    print("\n-- C. non-ASCII byte strings (encoding regression) --")
    if IS_PY2:
        r = c.call("python", u'print u"%s".encode("utf-8")' % CJK)
        check("utf-8 byte stdout is decoded", r.get("stdout") == CJK + "\n", r)
        r = c.call("python", u'print u"%s".encode("gbk")' % CJK)
        check("gbk byte stdout is decoded", r.get("stdout") == CJK + "\n", r)
    else:
        skip("byte-string stdout", "Py3 prints bytes as repr, not the Py2 failure path")

    r = c.call("python", u'u"%s".encode("utf-8")' % CJK)
    check("utf-8 byte result is decoded", r.get("ok") is True and r.get("result") == CJK, r)
    r = c.call("python", u'u"%s".encode("gbk")' % CJK)
    check("gbk byte result is decoded", r.get("ok") is True and r.get("result") == CJK, r)

    r = c.call("python", u'{"%s": 1, "nested": {"k": u"%s".encode("gbk")}}' % (CJK, CJK))
    res = r.get("result")
    ok = (r.get("ok") is True and isinstance(res, dict) and res.get(CJK) == 1
          and isinstance(res.get("nested"), dict) and res["nested"].get("k") == CJK)
    check("cjk dict key + nested byte value survive", ok, r)

    if IS_PY2:
        r = c.call("python", u'print "%s"' % CJK)
        check("byte-string literal source returns usable response",
              r.get("ok") is True and CJK in (r.get("stdout") or ""), r)
    else:
        skip("byte-string literal source", "Py3 byte literals are not the Py2 failure path")


def check_errors(c):
    print("\n-- D. error paths --")
    r = c.call("python", 'import sys\nprint("before")\nraise ValueError("boom")')
    check("runtime error -> ok=false", r.get("ok") is False, r)
    check("error names the exception", "ValueError" in (r.get("error") or ""), r)
    check("traceback attached", "Traceback" in (r.get("traceback") or ""), r)
    check("partial stdout kept on error", r.get("stdout") == "before\n", r)

    r = c.call("python", "def broken(:")
    check("syntax error -> SyntaxError",
          r.get("ok") is False and "SyntaxError" in (r.get("error") or ""), r)

    r = c.call("mel", "polySphere;")
    check("mel op roundtrip", r.get("ok") is True and r.get("result") == "MEL_RET", r)

    r = c.call("nope", "")
    check("unknown op -> error", r.get("ok") is False and "unknown op" in (r.get("error") or ""), r)

    # BaseException(如 sys.exit)不是 Exception: 修好之前它会穿透所有防护、打死收包线程(实测)。
    r = c.call("python", "import sys\nsys.exit(3)")
    check("sys.exit script -> error payload mentioning SystemExit",
          r.get("ok") is False and "SystemExit" in (r.get("error") or ""), r)
    r = c.call("python", "1 + 1")
    check("listener still answers after a sys.exit script",
          r.get("ok") is True and r.get("result") == 2, r)


def check_transport(c):
    print("\n-- E. transport edges --")
    r = c.send_bytes(b'{"id": 1, "op"')
    check("bad JSON datagram -> error reply",
          r.get("ok") is False and "bad request" in (r.get("error") or ""), r)

    r = c.send_bytes(b"5")
    check("valid JSON but not an object -> error reply (never silent)",
          r.get("ok") is False and "must be an object" in (r.get("error") or ""), r)

    r = c.call("python", 'float("nan")')
    check("NaN result is stringified, not invalid JSON",
          r.get("ok") is True and r.get("result") == "nan", r)

    r = c.call("python", '[float("nan"), float("inf"), 1]')
    check("nested NaN/Inf are stringified too", r.get("result") == ["nan", "inf", 1], r)

    r = c.call("python", '"a" * 70000')
    check("oversize response rewritten to error",
          r.get("ok") is False and "too large" in (r.get("error") or ""), r)

    c.n += 1
    rid = c.n
    r = c.send_raw({"sid": c.sid, "id": rid, "op": "ping", "code": ""})
    check("response echoes request id", r.get("id") == rid, r)


def check_dedup(c):
    print("\n-- F. retransmit dedup --")
    # 文件名带 pid: 并发跑多份测试、或上次异常退出留下残留时不会互相串。
    mark = os.path.join(tempfile.gettempdir(), "mcp_listener_compat_mark_%d.txt" % os.getpid())
    if os.path.exists(mark):
        try:
            os.remove(mark)
        except Exception:
            pass
    code = "open(%r, 'a').write('x')" % mark

    def runs():
        if not os.path.exists(mark):
            return 0
        f = open(mark)
        n = len(f.read())
        f.close()
        return n

    req = {"sid": 777, "id": 900, "op": "python", "code": code}
    for _ in range(3):
        c.send_raw(req)
    got = runs()
    check("same (sid,id) executed exactly once", got == 1, "runs=%d" % got)

    c.send_raw({"sid": 778, "id": 900, "op": "python", "code": code})
    got = runs()
    check("same id / different sid executes again", got == 2, "runs=%d" % got)

    if os.path.exists(mark):
        try:
            os.remove(mark)
        except Exception:
            pass


def check_dispatch(calls, batch):
    print("\n-- G. dispatch mode --")
    if batch:
        check("batch: no main-thread hop (that path deadlocks)",
              calls["main_thread"] == 0, "main_thread calls=%d" % calls["main_thread"])
        skip("gui: listener start deferred to idle", "batch mode does not defer")
    else:
        check("gui: dispatch goes through executeInMainThreadWithResult",
              calls["main_thread"] > 0, "main_thread calls=%d" % calls["main_thread"])
        check("gui: listener start deferred to idle",
              calls["deferred"] == 1, "deferred calls=%d" % calls["deferred"])


def run_once(listener, batch):
    ns, calls, port = load_listener(listener, batch)
    print("listener : %s" % listener)
    print("python   : %s" % sys.version.replace("\n", " "))
    print("bound    : %r (batch=%s)" % (ns["bound_address"](), batch))
    # 跨语言契约: Rust 客户端里的 MAX_PAYLOAD 必须与本值一致, 单侧改动会静默错位。
    check("MAX_PAYLOAD pinned to 60000 (must match the Rust client)",
          ns["MAX_PAYLOAD"] == 60000, ns["MAX_PAYLOAD"])
    c = Client(port)
    check_protocol(c)
    check_python(c)
    check_encoding(c)
    check_errors(c)
    check_transport(c)
    check_dedup(c)
    check_dispatch(calls, batch)
    try:
        ns["stop"]()
    except Exception:
        pass
    print("\nRESULT: %d passed, %d failed, %d skipped" % (len(PASSED), len(FAILED), len(SKIPPED)))
    if FAILED:
        print("FAILED: %s" % ", ".join(FAILED))
    return 0 if not FAILED else 1


def main():
    ap = argparse.ArgumentParser(description="maya_mcp listener cross-version regression test")
    ap.add_argument("--listener", default=DEFAULT_LISTENER,
                    help="path of the listener source to test")
    ap.add_argument("--batch", default=None, choices=["0", "1"],
                    help="batch mode of the maya stub (0=gui, 1=batch)")
    args = ap.parse_args()

    listener = os.path.abspath(args.listener)
    if not os.path.exists(listener):
        raise SystemExit("listener not found: %s" % listener)

    if args.batch is None:
        # 两轮各起一个子进程: listener 的模块级状态与端口不能在同一进程里复位。
        rc = 0
        for b in ("0", "1"):
            print("=" * 68)
            print("batch=%s  (0=gui dispatch, 1=batch inline dispatch)" % b)
            print("=" * 68)
            cmd = [sys.executable, os.path.abspath(__file__), "--listener", listener, "--batch", b]
            rc = rc | subprocess.call(cmd)
            print("")
        sys.exit(1 if rc else 0)

    sys.exit(run_once(listener, args.batch == "1"))


if __name__ == "__main__":
    main()
