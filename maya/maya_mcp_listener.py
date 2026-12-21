# -*- coding: utf-8 -*-
"""maya_mcp_listener.py -- 在已打开的 Maya 内部运行的 UDP listener。

供 maya-mcp (Rust MCP 服务) 连接,在 Maya 主线程中执行 Python / MEL 代码并返回结果。
兼容 Python 2.6/2.7 (Maya 2014~2020) 与 Python 3 (Maya 2022+)。

启动方式(Maya Script Editor, Python 标签页执行一次):
    p = r"<本文件路径>"
    exec(compile(open(p, "rb").read(), p, "exec"))

说明: 必须以 "rb" 读取字节流再 compile,Py2/Py3 均可靠 --
    Py2 对含编码声明的 Unicode 字符串 exec 会报
    "SyntaxError: encoding declaration in Unicode string";
    Py3 直接 open() 文本模式则受系统区域编码影响(中文 Windows 为 cp936)。

也可加入 userSetup.py 实现随 Maya 自启:
    import maya.cmds as cmds
    cmds.evalDeferred(
        "p = r'<本文件路径>'; exec(compile(open(p, 'rb').read(), p, 'exec'))",
        lowestPriority=True,
    )

协议: 一个 datagram 承载一个 JSON 对象(UTF-8)。
    请求: {"sid": 123456, "id": 1, "op": "ping"|"python"|"mel", "code": "...", "args": {...}(可选,仅 python)}
    响应: {"id": 1, "ok": true, "result": ..., "stdout": "..."}
          {"id": 1, "ok": false, "error": "...", "traceback": "...", "stdout": "..."}

UDP 客户端会对同一请求重发(丢包/超时),因此本端按 (sid, id) 做去重: 同一请求只执行一次,
重复到达的请求直接回放缓存结果,避免脚本被重复执行。
sid 为客户端进程级会话 id: id 只在单进程内唯一, 多实例或客户端重启后会重复,
仅用 id 作键会误命中其它会话的旧响应(响应串位),故必须与 sid 组合。

python 执行命名空间已预置: cmds、mel、om2,以及请求参数 __mcp_args__ (dict)。
多语句支持: 最后一条"表达式语句"的值会作为 result 返回。
注意: print/log/异常/协议错误消息一律使用英文(规避 Py2 终端编码问题)。

字节串归一: 响应里的字节串(stdout、error、traceback、result 内部、dict 键)在序列化前
统一按 utf-8 -> 系统区域编码 -> gbk 试探解码。Py2 下非 ASCII 字节串若不归一, 会一路
走到 json 编码才抛 UnicodeDecodeError, 把整个响应退化成 "response is not JSON-serializable"。
派发模式: GUI 用 maya.utils.executeInMainThreadWithResult 回主线程执行;
batch/standalone 没有 idle 循环(派发出的回调永不执行、调用方会永久阻塞), 改用就地执行。
"""

import __future__  # 取 from __future__ import 的 compiler_flag(见 _run_python)
import ast
import errno
import json
import os
import socket
import sys
import threading
import time
import traceback

try:
    import builtins  # Py3
except ImportError:
    import __builtin__ as builtins  # Py2

if sys.version_info[0] >= 3:
    from io import StringIO  # Py3: 仅接受 unicode
else:
    from StringIO import StringIO  # Py2: 同时接受 str/unicode

try:
    from contextlib import redirect_stdout  # Py3.4+
except ImportError:
    class redirect_stdout(object):
        """Py2/Py3.3 以下的替代实现。"""

        def __init__(self, new_target):
            self._new_target = new_target
            self._old_target = None

        def __enter__(self):
            self._old_target = sys.stdout
            sys.stdout = self._new_target
            return self._new_target

        def __exit__(self, exc_type, exc_val, exc_tb):
            sys.stdout = self._old_target
            return False

try:
    _STRING_TYPES = basestring  # Py2: str + unicode
except NameError:
    _STRING_TYPES = str  # Py3

if sys.version_info[0] >= 3:
    _BYTE_TYPES = (bytes,)
else:
    # Py2 的 str 同时是 basestring 与字节串。字节串必须**先于** _STRING_TYPES 处理:
    # 否则像 u"中文".encode("gbk") 这种非 ASCII 字节串会被当成普通字符串原样放行,
    # 直到 json 编码阶段才抛 UnicodeDecodeError, 整个响应作废(见 _decode_bytes)。
    _BYTE_TYPES = (str,)

DEFAULT_HOST = "127.0.0.1"
DEFAULT_PORT = 5055
# NaN / ±Infinity 的哨兵: 它们不是合法 JSON, 处理见 _jsonable
_INF = float("inf")
_NEG_INF = float("-inf")
# 单个 UDP datagram 的载荷上限(与 Rust 端一致),超出时回错误而非发送残缺响应
MAX_PAYLOAD = 60000
# 已完成请求的响应缓存上限,用于对重发请求去重
_CACHE_LIMIT = 64

_NO_RESULT = object()
# RLock: start(force=True) 在持锁状态下会调用 stop(), 非重入 Lock 会自死锁
_state = {"server": None, "thread": None, "running": False, "lock": threading.RLock()}
# (sid, id) -> 响应 payload(不含 addr), 用于重发去重
_cache = {}
# _cache 的键插入顺序(淘汰用): Py2 的 dict 无序, 靠它保证淘汰的是**最旧**的键
_cache_order = []
# batch/standalone 判定缓存: -1 未探测, 0 否, 1 是。只在 start()(主线程)里探测一次,
# 避免收包线程反复调用 Maya 命令; 语义见 _batch_mode()。
_batch_flag = {"value": -1}


def _log(msg):
    # 日志绝不能反过来把收包线程干掉: _recv_loop 的 except 分支里也会调它,
    # 一旦 print 抛错(Maya 关闭输出窗口、Py2 终端编码问题等), 收包线程会静默退出。
    try:
        print("[maya-mcp] %s" % msg)
    except Exception:
        pass


# WSAECONNRESET 日志限流窗口(秒)。开文件/长任务期间 Maya 主线程被占用, 每个因超时
# 离开的客户端(ping 5s、check_connection 5s)都会在 listener socket 上埋一颗 pending
# reset, 逐条打印会刷屏, 且该日志只是"已识别并继续监听"的内部证据, 无需用户处理。
_RESET_LOG_WINDOW = 60.0
_reset_log = {"last": 0.0, "suppressed": 0}


def _log_client_reset():
    """限流打印 WSAECONNRESET: 每窗口最多一条, 附本窗口内被抑制的条数。"""
    now = time.time()
    if now - _reset_log["last"] < _RESET_LOG_WINDOW:
        _reset_log["suppressed"] += 1
        return
    extra = ""
    if _reset_log["suppressed"]:
        extra = " (%d similar messages suppressed)" % _reset_log["suppressed"]
    _reset_log["last"] = now
    _reset_log["suppressed"] = 0
    _log("recvfrom got WSAECONNRESET (a client timed out and left); keep listening" + extra)


def _decode_encodings():
    """字节串解码的候选编码(按序试探)。

    utf-8 优先(JSON / 现代工具链), 然后是系统区域编码(中文 Windows 为 cp936),
    最后补一个 gbk 兜底 —— 它只在 locale 不是 GB 系编码(如 POSIX / LANG=C 启动的
    Maya)而数据又是 GBK 时才真正生效。
    """
    cands = ["utf-8"]
    try:
        import locale
        pref = locale.getpreferredencoding()
        if pref:
            cands.append(pref)
    except Exception:
        pass
    cands.append("gbk")
    out = []
    for name in cands:
        if name.lower() not in [e.lower() for e in out]:
            out.append(name)
    return tuple(out)


_DECODE_ENCODINGS = _decode_encodings()


def _decode_bytes(b):
    """字节串 -> unicode。

    Py2 下 Maya 的 print 输出、异常信息、mel 返回值经常是**非 UTF-8 字节串**
    (中文 Windows 为 GBK)。若不在这里归一, 它们会一路走到
    json.dumps(...).encode("utf-8") 才抛 UnicodeDecodeError, 被 _reply 兜成
    "response is not JSON-serializable", 用户丢掉全部输出。
    """
    for enc in _DECODE_ENCODINGS:
        try:
            return b.decode(enc)
        except (UnicodeDecodeError, LookupError):
            continue
    return b.decode("utf-8", "replace")


def _repr_text(obj, limit=5000):
    """repr 兜底文本。

    Py2 下 repr() 可能返回含非 ASCII 的字节串(自定义 __repr__ 直接返回 GBK 字符串时),
    必须归一 —— 它嵌在 result 内部会绕过 _as_text_fields, 到 _reply 编码时把整条响应作废。
    """
    r = repr(obj)
    if isinstance(r, _BYTE_TYPES):
        r = _decode_bytes(r)
    if len(r) > limit:
        r = r[:limit] + "...[truncated]"
    return r


def _key_text(k):
    """dict 键的文本化。

    Py2 下 str(u"中文") 会抛 UnicodeEncodeError(隐式 ascii 编码), 所以键也要走
    _decode_bytes 或原样保留, 只有非字符串键才交给 str()。
    """
    if isinstance(k, _BYTE_TYPES):
        return _decode_bytes(k)
    if isinstance(k, _STRING_TYPES):
        return k
    s = str(k)
    return _decode_bytes(s) if isinstance(s, _BYTE_TYPES) else s


def _jsonable(obj, _depth=0):
    """把任意对象转换为可 JSON 序列化的结构;无法转换时退化为 repr。"""
    if _depth > 8:
        return _repr_text(obj)
    if isinstance(obj, _BYTE_TYPES):
        # 必须先于 _STRING_TYPES 判断: Py2 的 str 两边都算, 字节串要在这里归一。
        return _decode_bytes(obj)
    if isinstance(obj, float):
        # NaN / ±Infinity 不是合法 JSON。原样输出会让 Rust 端 serde_json 解析失败,
        # 整条响应被当成"非应答数据报"丢弃, 用户只看到超时;转成字符串更有用。
        if obj != obj or obj == _INF or obj == _NEG_INF:
            return repr(obj)
        return obj
    if obj is None or isinstance(obj, (bool, int, _STRING_TYPES)):
        return obj
    try:
        # 用 _reply 最终会执行的那一步做探测: Py2 下 json.dumps 对非 ASCII 字节串
        # 不报错但返回字节串, 紧跟的 .encode("utf-8") 才失败, 所以探测要把编码也做掉;
        # allow_nan=False 让嵌套的 NaN/Inf 同样通不过, 落到递归/ repr 兜底。
        json.dumps(obj, ensure_ascii=False, allow_nan=False).encode("utf-8")
        return obj
    except Exception:
        pass
    if isinstance(obj, dict):
        return dict((_key_text(k), _jsonable(v, _depth + 1)) for k, v in list(obj.items())[:500])
    if isinstance(obj, (list, tuple, set)):
        return [_jsonable(v, _depth + 1) for v in list(obj)[:2000]]
    return _repr_text(obj)


def _run_python(code, args):
    import maya.cmds as cmds
    import maya.mel as mel

    try:
        from maya.api import OpenMaya as om2
    except Exception:
        om2 = None

    try:
        tree = ast.parse(code, "<maya-mcp>", "exec")
    except SyntaxError as e:
        return {"ok": False, "error": "SyntaxError: %s" % e}

    glb = {
        "__name__": "__maya_mcp__",
        "__doc__": None,
        "__builtins__": builtins,
        "cmds": cmds,
        "mel": mel,
        "om2": om2,
        "__mcp_args__": args if isinstance(args, dict) else {},
    }

    # 尾表达式会被拆成**独立编译单元**, 不继承源码里的 `from __future__ import`:
    # 必须显式带上 compiler flags, 否则 Py2 下 `from __future__ import division` 之后的
    # `1 / 2` 会返回 0 而不是 0.5(实测)。dont_inherit=True: 不继承本模块自身的 future 状态。
    future_flags = 0
    for _node in tree.body:
        if isinstance(_node, ast.ImportFrom) and _node.module == "__future__":
            for _alias in _node.names:
                _feature = getattr(__future__, _alias.name, None)
                if _feature is not None:
                    future_flags |= _feature.compiler_flag

    stdout_io = StringIO()
    try:
        result = _NO_RESULT
        with redirect_stdout(stdout_io):
            if tree.body and isinstance(tree.body[-1], ast.Expr):
                last = tree.body[-1]
                tree.body = tree.body[:-1]
                if tree.body:
                    exec(compile(tree, "<maya-mcp>", "exec"), glb)
                result = eval(compile(ast.Expression(last.value), "<maya-mcp>", "eval",
                                      flags=future_flags, dont_inherit=True), glb)
            else:
                exec(compile(tree, "<maya-mcp>", "exec"), glb)
        payload = {"ok": True, "stdout": stdout_io.getvalue()}
        if result is not _NO_RESULT:
            payload["result"] = _jsonable(result)
        return payload
    except Exception:
        err = "".join(traceback.format_exception_only(*sys.exc_info()[:2])).strip()
        if _batch_mode() and "must be passed a boolean argument" in err:
            # batch 下没有 idle 循环可用, 命令是在收包线程里跑的; 而 Maya 命令要求主线程,
            # 实测 2018/2024/2025 的 cmds.ls(long=True) 在非主线程都会报这个错。给出出路。
            err += ("\n[batch/standalone] Maya commands must run on the main thread; off-thread "
                    "calls misparse bool flags (e.g. cmds.ls(long=True)). Use GUI Maya, or the "
                    "MEL form (mel.eval(\"ls -long\") is unaffected).")
        return {
            "ok": False,
            "error": err,
            "traceback": traceback.format_exc(),
            "stdout": stdout_io.getvalue(),
        }


def _run_mel(code):
    import maya.mel as mel

    try:
        result = mel.eval(code)
        return {"ok": True, "result": _jsonable(result)}
    except Exception as e:
        return {"ok": False, "error": str(e), "traceback": traceback.format_exc()}


def _batch_mode():
    """Maya 是否运行在 batch/standalone 模式(没有 idle 循环)。

    cmds.about 是 Maya 命令, 探测应在主线程完成: start() 会主动触发一次并缓存结果。
    探测失败**不缓存**(直接返回 False), 免得一次瞬时失败把 batch 会话永久钉死在
    会阻塞的主线程派发路径上。
    """
    if _batch_flag["value"] < 0:
        try:
            import maya.cmds as cmds

            _batch_flag["value"] = 1 if cmds.about(batch=True) else 0
        except Exception:
            return False
    return _batch_flag["value"] == 1


def _run_in_main_thread(op, code, args):
    """监听线程调用:把执行调度到 Maya 主线程并阻塞等待结果。

    例外: batch/standalone 下 Maya 没有 idle 循环, executeInMainThreadWithResult 的
    回调永远不会被处理, 从收包线程调用它会让整条链路**永久阻塞** —— 表现为 listener
    启动正常却对所有请求静默超时, 连第一次派发都回不来。那种模式改为在收包线程就地
    执行; 这是对 Maya 线程规则的务实妥协, 仅限本来就没有 UI/主循环的 batch 场景。
    """

    def _runner():
        # 尽量不抛异常,统一返回 payload dict。
        # 注意必须接 **BaseException** 而不是 Exception: 用户脚本里的 sys.exit()/中断
        # 抛的是 SystemExit/KeyboardInterrupt, 不在 Exception 体系里; 实测一句
        # sys.exit(3) 会穿透下面所有 except Exception, 把收包线程打死(listener 表面
        # 还在 running, 此后所有请求永久超时)。这里把它转成普通错误响应。
        try:
            if op == "python":
                return _run_python(code, args)
            if op == "mel":
                return _run_mel(code)
            if op == "ping":
                import maya.cmds as cmds

                return {"ok": True, "result": "pong (Maya %s)" % cmds.about(version=True)}
            return {"ok": False, "error": "unknown op: %r" % (op,)}
        except BaseException:
            return {
                "ok": False,
                "error": "".join(traceback.format_exception_only(*sys.exc_info()[:2])).strip(),
                "traceback": traceback.format_exc(),
            }

    if _batch_mode():
        return _runner()
    try:
        import maya.utils

        return maya.utils.executeInMainThreadWithResult(_runner)
    except Exception:
        return {
            "ok": False,
            "error": "cannot dispatch to Maya main thread",
            "traceback": traceback.format_exc(),
        }


def _dispatch(req):
    """执行一次请求, 返回 payload dict(不含 id)。

    Maya 中 cmds 只能在主线程执行,故此处派发回主线程并阻塞等待结果。
    子类/测试可覆盖本方法, 以在无 Maya 环境下复用协议逻辑(见 udp_e2e_test.py)。
    """
    op = req.get("op")
    code = req.get("code", "")
    if op in ("python", "mel") and not isinstance(code, _STRING_TYPES):
        return {"ok": False, "error": "code must be a string"}
    return _run_in_main_thread(op, code, req.get("args"))


def _cache_key(req):
    """构造去重键 (sid, id)。

    非标量 JSON 值(如 list/dict)不可哈希, 直接用作字典键会抛 TypeError,
    故统一归一为字符串, 保证任何请求都能安全地参与去重。
    """
    sid = req.get("sid")
    rid = req.get("id")
    if not isinstance(sid, (int, float, _STRING_TYPES, type(None))):
        sid = str(sid)
    if not isinstance(rid, (int, float, _STRING_TYPES, type(None))):
        rid = str(rid)
    return (sid, rid)


def _remember(key, payload):
    """缓存已完成请求的响应(键为 (sid, id)), 供重发去重。

    淘汰必须**可预测地淘汰最旧的键**: 随便删一个(原先的写法)可能删掉刚写进去的项,
    让在途重发 cache miss 而重复执行带副作用的脚本。
    """
    if key[1] is None:
        return
    if key not in _cache:
        _cache_order.append(key)
    _cache[key] = payload
    while len(_cache_order) > _CACHE_LIMIT:
        _cache.pop(_cache_order.pop(0), None)


def _as_text_fields(payload):
    """把响应顶层字段里的字节串归一为 unicode(就地修改, 幂等)。

    result 已由 _jsonable 处理, 但 stdout / error / traceback 是直接塞进 payload 的
    (Py2 下是字节串), 必须在序列化前归一, 否则整个响应会退化成
    "response is not JSON-serializable"。处理的是缓存里的同一个 dict, 重复调用无副作用。
    """
    if not isinstance(payload, dict):
        return payload
    for k in list(payload.keys()):
        v = payload[k]
        if isinstance(v, _BYTE_TYPES):
            payload[k] = _decode_bytes(v)
    return payload


def _reply(addr, obj):
    """把响应回送到请求来源地址; 超限时改写为错误响应。"""
    sock = _state["server"]
    if sock is None:
        return
    obj = _as_text_fields(obj)
    try:
        # allow_nan=False: 宁可在这里抛错走下面的降级分支, 也不要发出 NaN/Infinity
        # 这种非法 JSON(Rust 端解析失败会静默丢弃整条响应)。
        data = json.dumps(obj, ensure_ascii=False, allow_nan=False).encode("utf-8")
    except Exception:
        data = json.dumps(
            {"id": obj.get("id"), "ok": False, "error": "response is not JSON-serializable"}
        ).encode("utf-8")
    if len(data) > MAX_PAYLOAD:
        data = json.dumps(
            {
                "id": obj.get("id"),
                "ok": False,
                "error": "response too large: %d bytes exceeds UDP datagram limit %d"
                % (len(data), MAX_PAYLOAD),
            }
        ).encode("utf-8")
    try:
        sock.sendto(data, addr)
    except socket.error:
        pass  # 对端已不可达, 忽略


def _handle_datagram(data, addr):
    """处理一个请求 datagram: 解析 -> 去重 -> 执行 -> 回包。"""
    try:
        req = json.loads(data.decode("utf-8"))
    except Exception as e:
        _reply(addr, {"id": None, "ok": False, "error": "bad request: %s" % e})
        return
    if not isinstance(req, dict):
        # 合法 JSON 但不是对象(如 5 / [] / "x"): 后面 req.get 会抛 AttributeError,
        # 被 _recv_loop 吞成一条日志后不回包, 调用方只能等满超时 —— 必须显式回错。
        _reply(addr, {"id": None, "ok": False,
                      "error": "bad request: top-level JSON must be an object"})
        return

    req_id = req.get("id")
    req_sid = req.get("sid")
    op = req.get("op")
    key = _cache_key(req)

    # 去重: 客户端会重发同一 (sid, id) 的请求, 已完成的直接回放缓存结果, 不重复执行。
    if req_id is not None:
        cached = _cache.get(key)
        if cached is not None:
            _reply(addr, cached)
            return

    payload = _dispatch(req)
    payload["id"] = req_id
    if op != "ping":
        # 心跳(ping)全程静默, 仅记录真实请求
        _log("request op=%s sid=%s id=%s from %s:%s" % (op, req_sid, req_id, addr[0], addr[1]))
    _remember(key, payload)
    _reply(addr, payload)


def _recv_loop(sock):
    # 短暂超时以便周期性检查停止标志。
    try:
        sock.settimeout(0.5)
    except socket.error:
        return
    while _state["running"]:
        try:
            data, addr = sock.recvfrom(65536)
        except socket.timeout:
            continue
        except socket.error as e:
            # Windows 专属陷阱(实测): 应答发向已超时离开的客户端 socket 后, **下一次**
            # recvfrom 会抛 WSAECONNRESET(10054)。这是"客户端超时离开"的正常副作用,
            # 绝不能当作"socket 已被 stop() 关闭"而退出循环 —— 否则只要出现过一次
            # 客户端超时, 监听就永久不可达(压力实验复现)。errno 的取值: Py2 下是
            # 10054, Py3 下是 ECONNRESET(104)、winerror=10054。
            err_no = getattr(e, "errno", None)
            if err_no == errno.ECONNRESET or err_no == 10054 or getattr(e, "winerror", None) == 10054:
                _log_client_reset()
                continue
            break  # socket 已被 stop() 关闭
        try:
            _handle_datagram(data, addr)
        except BaseException:
            # 单个请求的异常不得终止收包线程, 否则 listener 会静默失效。
            # 同样必须接 BaseException: SystemExit/KeyboardInterrupt 不是 Exception,
            # _runner 之外任何一处漏网(未来的改动)都会从这里穿透打死整个循环。
            _log("handler error: %s" % traceback.format_exc())


def _maya_version():
    """Maya 版本号(无 maya 环境时返回 unknown)。"""
    try:
        import maya.cmds as cmds
        return str(cmds.about(version=True))
    except Exception:
        return "unknown"


def bound_address():
    """返回当前监听地址 (host, port); 未运行时返回 None。"""
    sock = _state["server"]
    if sock is None:
        return None
    return sock.getsockname()[:2]


def _is_loopback(host):
    """host 是否指向本机环回(127.x / localhost)。

    只做纯本地判断, 不做 DNS 解析: 本函数在 start() 持锁期间调用, gethostbyname
    遇到解析慢的域名会冻结 Maya UI 数秒至数十秒。非数字 host 一律按非环回处理
    (宁可多警告)。
    """
    if host == "localhost":
        return True
    try:
        socket.inet_aton(host)
    except socket.error:
        return False
    return host.startswith("127.")


def start(port=None, host=None, force=False):
    """启动 listener(幂等)。已运行时除非 force=True 否则跳过。"""
    with _state["lock"]:
        if _state["server"] is not None:
            if force:
                _log("init: force=True, restarting ...")
                stop()
            else:
                _log("already running on %s:%s" % _state["server"].getsockname()[:2])
                return
        if port is None:
            try:
                port = int(os.environ.get("MAYA_MCP_PORT", ""))
            except ValueError:
                port = 0
            if port <= 0:
                port = DEFAULT_PORT
        if host is None:
            host = os.environ.get("MAYA_MCP_HOST") or DEFAULT_HOST
        # 在主线程把 batch 判定探测掉并缓存, 收包线程之后不再调用 Maya 命令
        batch = _batch_mode()
        _log("init: maya=%s python=%s batch=%s dispatch=%s"
             % (_maya_version(), sys.version.split()[0], batch,
                "inline" if batch else "main-thread"))
        if batch:
            # 必须让用户知道: batch 下命令跑在收包线程, 而 Maya 要求主线程调用,
            # 部分命令(cmds.ls 一类的 bool flag)会被误解析, 详见 _run_python 的错误提示。
            _log("init: WARNING - batch/standalone runs commands off the main thread;"
                 " some cmds calls with bool flags will fail. Prefer GUI Maya.")
        if not _is_loopback(host):
            # 无认证协议: 非环回绑定等于把任意代码执行权暴露给网络, 必须让用户看见
            _log("init: WARNING - non-loopback bind on %s: any process that can reach"
                 " this address can execute arbitrary Python/MEL in Maya (no auth)."
                 " Use 127.0.0.1 unless the network is fully trusted." % host)
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        if hasattr(socket, "SO_EXCLUSIVEADDRUSE"):
            # Windows: UDP 默认允许重复绑定同端口, 用 SO_EXCLUSIVEADDRUSE 禁止双 listener
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
        else:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            sock.bind((host, port))
        except socket.error as e:
            sock.close()
            _log("init: bind failed on %s:%s (%s)" % (host, port, e))
            raise RuntimeError(
                "cannot bind %s:%s (%s). Port may be in use, try: start(port=xxxx)" % (host, port, e)
            )
        _state["server"] = sock
        _state["running"] = True
        thread = threading.Thread(target=_recv_loop, args=(sock,), name="maya-mcp-listener")
        thread.daemon = True
        _state["thread"] = thread
        thread.start()
        _log("init: success - listening on %s:%s (udp, ops: ping / python / mel)"
             % sock.getsockname()[:2])


def stop():
    with _state["lock"]:
        sock = _state["server"]
        thread = _state["thread"]
        _state["server"] = None
        _state["thread"] = None
        _state["running"] = False
    if sock is not None:
        try:
            sock.close()
        except Exception:
            pass
    if thread is not None:
        thread.join(timeout=2)
    if sock is not None:
        _log("stopped")


def status():
    sock = _state["server"]
    if sock is None:
        print("[maya-mcp] stopped")
    else:
        print("[maya-mcp] running on %s:%s" % sock.getsockname()[:2])


# 直接 exec 本文件即自动启动(幂等)
# GUI Maya 延迟到主线程空闲时执行(userSetup 阶段 Maya 尚在初始化);
# batch/standalone 模式 deferred 回调不会触发, 直接启动; 无 Maya 环境同样直接启动
def _auto_start():
    try:
        import maya.utils

        if _batch_mode():
            start()
        else:
            maya.utils.executeDeferred(start)
    except Exception:
        start()


_auto_start()