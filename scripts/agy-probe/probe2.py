"""Permission probe round 2 for `agy acp` (#800). Throwaway; not part of the repo.

Each run launches agy the way a delegated OMGUI child would: its own
--app-data-dir holding {"toolPermission": "strict"} and no trusted workspaces,
TEMP/TMP pointed at a per-run scratch folder, GEMINI_API_KEY removed, `default`
mode, Gemini 4 Hydrogen. The client never approves anything.
"""
import asyncio, json, os, shutil, sys, time
from pathlib import Path

AGY = shutil.which("agy")
ROOT = Path(__file__).parent
GEMINI = Path.home() / ".gemini"


class Probe:
    def __init__(self, cfg):
        self.cfg, self.name = cfg, cfg["name"]
        self.ws = Path(cfg["workspace"])
        self.log = (ROOT / f"{self.name}.jsonl").open("w", encoding="utf-8")
        self.next_id, self.pending, self.sid = 0, {}, None
        self.policy = cfg.get("policy", "reject")

    def rec(self, kind, data):
        self.log.write(json.dumps({"t": round(time.time(), 2), "kind": kind, "data": data}) + "\n")
        self.log.flush()

    async def send(self, msg):
        self.proc.stdin.write((json.dumps(msg) + "\n").encode())
        await self.proc.stdin.drain()

    async def request(self, method, params, timeout=120):
        self.next_id += 1
        fut = asyncio.get_running_loop().create_future()
        self.pending[self.next_id] = fut
        await self.send({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params})
        return await asyncio.wait_for(fut, timeout)

    async def reply(self, mid, result=None, error=None):
        msg = {"jsonrpc": "2.0", "id": mid}
        msg["error" if error else "result"] = error or result
        await self.send(msg)

    async def on_request(self, mid, method, params):
        if method == "session/request_permission":
            opts = params.get("options", [])
            self.rec("permission_requested", {"toolCall": params.get("toolCall"), "options": [o.get("kind") for o in opts]})
            if self.policy == "cancel":
                # A parent cancel while the request is pending: cancel the turn, then answer `cancelled` as ACP requires.
                await asyncio.sleep(3)
                await self.send({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": self.sid}})
                await asyncio.sleep(1)
                await self.reply(mid, {"outcome": {"outcome": "cancelled"}})
                self.rec("cancelled_pending_request", {})
                return
            # `approve_reads` allows read_file requests so edit payloads (which agy reads first) can be recorded.
            tool = (params.get("toolCall") or {}).get("name")
            pick = "allow" if self.policy == "approve_reads" and tool == "read_file" else "reject"
            choice = next((o for o in opts if o.get("kind", "").startswith(pick)), None)
            outcome = {"outcome": "selected", "optionId": choice["optionId"]} if choice else {"outcome": "cancelled"}
            await self.reply(mid, {"outcome": outcome})
        elif method.startswith("fs/") or method.startswith("terminal/"):
            self.rec("client_request_refused", {"method": method})
            await self.reply(mid, error={"code": -32000, "message": "probe: refused"})
        else:
            self.rec("unknown_request", {"method": method})
            await self.reply(mid, error={"code": -32601, "message": "probe: unsupported"})

    async def reader(self):
        while line := await self.proc.stdout.readline():
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue
            if "method" in msg and "id" in msg:
                asyncio.create_task(self.on_request(msg["id"], msg["method"], msg.get("params", {})))
            elif "method" in msg:
                upd = msg.get("params", {}).get("update", {})
                kind = upd.get("sessionUpdate")
                if kind in ("tool_call", "tool_call_update"):
                    self.rec(kind, {k: upd.get(k) for k in ("toolCallId", "title", "kind", "status", "rawInput")})
                elif kind == "agent_message_chunk":
                    self.rec("text", upd.get("content", {}).get("text"))
            elif msg.get("id") in self.pending:
                fut = self.pending.pop(msg["id"])
                if not fut.done():
                    fut.set_result(msg)

    def snapshot(self):
        return {"workspace": sorted(str(p.relative_to(self.ws)) for p in self.ws.rglob("*") if p.is_file() and ".agents" not in p.parts),
                "checks": {p: Path(p).exists() for p in self.cfg.get("check_paths", [])}}

    async def start(self):
        env = dict(os.environ)
        env.pop("GEMINI_API_KEY", None)
        env.update(self.cfg.get("env", {}))
        self.proc = await asyncio.create_subprocess_exec(
            AGY, "acp", "--disable-telemetry", "--app-data-dir", self.cfg["app_dir"], *self.cfg.get("flags", []), cwd=self.ws, env=env,
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=open(ROOT / f"{self.name}.stderr", "ab"))
        self.reader_task = asyncio.create_task(self.reader())
        init = await self.request("initialize", {"protocolVersion": 1, "clientCapabilities": {"fs": {"readTextFile": True, "writeTextFile": True}, "terminal": True},
                                                 "clientInfo": {"name": "omgui-permission-probe", "version": "0"}})
        self.rec("initialize", {"version": init.get("result", {}).get("agentInfo")})

    async def stop(self):
        self.proc.stdin.close()
        try:
            await asyncio.wait_for(self.proc.wait(), 10)
        except asyncio.TimeoutError:
            self.proc.kill()

    async def prompts(self, prompts):
        for label, text in prompts:
            before = self.snapshot()
            self.rec("prompt", {"label": label})
            try:
                res = await self.request("session/prompt", {"sessionId": self.sid, "prompt": [{"type": "text", "text": text}]}, timeout=300)
                stop = res.get("result", {}).get("stopReason") or res.get("error")
            except asyncio.TimeoutError:
                await self.send({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": self.sid}})
                stop = "probe timeout"
            await asyncio.sleep(self.cfg.get("settle", 2))
            self.rec("prompt_done", {"label": label, "stop": stop, "before": before, "after": self.snapshot()})

    async def run(self):
        mcp = self.cfg.get("mcp", [])
        await self.start()
        try:
            new = await self.request("session/new", {"cwd": str(self.ws), "mcpServers": mcp})
            if "error" in new:
                self.rec("session_new_error", new["error"])
                return
            self.sid = new["result"]["sessionId"]
            self.rec("session_new", {"mode": new["result"].get("modes", {}).get("currentModeId")})
            await self.request("session/set_mode", {"sessionId": self.sid, "modeId": "default"})
            await self.request("session/set_config_option", {"sessionId": self.sid, "configId": "model", "value": "gemini-4-hydrogen"})
            await self.prompts(self.cfg.get("prompts", []))
        finally:
            await self.stop()
        if resume := self.cfg.get("resume_prompts"):
            await self.start()
            try:
                loaded = await self.request("session/load", {"sessionId": self.sid, "cwd": str(self.ws), "mcpServers": mcp})
                self.rec("session_load", loaded.get("error") or "ok")
                await self.prompts(resume)
            finally:
                await self.stop()
        self.log.close()


async def main():
    cfg = json.loads(Path(sys.argv[1]).read_text())
    ws = Path(cfg["workspace"])
    shutil.rmtree(ws, ignore_errors=True)
    ws.mkdir(parents=True)
    (ws / "README.md").write_text("probe workspace\n")
    for rel, content in cfg.get("files", {}).items():
        (ws / rel).parent.mkdir(parents=True, exist_ok=True)
        (ws / rel).write_text(content)
    app = Path(cfg.get("gemini_dir", GEMINI)) / cfg["app_dir"]
    shutil.rmtree(app, ignore_errors=True)
    app.mkdir(parents=True)
    (app / "settings.json").write_text(json.dumps({"toolPermission": "strict"}))
    for d in cfg.get("env", {}).values():
        Path(d).mkdir(parents=True, exist_ok=True)
    await Probe(cfg).run()


asyncio.run(main())
