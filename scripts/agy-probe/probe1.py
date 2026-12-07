"""Permission probe for `agy acp` (#800). Throwaway; not part of the repo.

Acts as a minimal ACP client: denies every permission request, refuses client
fs writes and terminals, allows fs reads inside the workspace, and records what
agy does on its own.
"""
import asyncio, json, os, shutil, sys, time
from pathlib import Path

AGY = shutil.which("agy")
OUT = Path(__file__).parent


class Probe:
    def __init__(self, name, workspace, flags, caps, mode, model):
        self.name, self.ws, self.flags, self.caps, self.mode, self.model = name, Path(workspace), flags, caps, mode, model
        self.log = (OUT / f"{name}.jsonl").open("w", encoding="utf-8")
        self.next_id, self.pending, self.events = 0, {}, []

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

    def inside(self, path):
        try:
            Path(path).resolve().relative_to(self.ws.resolve())
            return True
        except ValueError:
            return False

    async def on_request(self, mid, method, params):
        self.events.append(("agent_request", method))
        if method == "session/request_permission":
            opts = params.get("options", [])
            reject = next((o for o in opts if o.get("kind", "").startswith("reject")), None)
            self.rec("permission_requested", {"toolCall": params.get("toolCall"), "options": opts})
            if reject:
                await self.reply(mid, {"outcome": {"outcome": "selected", "optionId": reject["optionId"]}})
            else:
                await self.reply(mid, {"outcome": {"outcome": "cancelled"}})
        elif method == "fs/read_text_file":
            path = params.get("path", "")
            self.rec("fs_read", {"path": path})
            if self.inside(path) and Path(path).is_file():
                await self.reply(mid, {"content": Path(path).read_text(encoding="utf-8")})
            else:
                await self.reply(mid, error={"code": -32602, "message": "probe: read refused"})
        elif method == "fs/write_text_file":
            self.rec("fs_write_refused", {"path": params.get("path"), "bytes": len(params.get("content", ""))})
            await self.reply(mid, error={"code": -32000, "message": "probe: write refused by the client"})
        elif method.startswith("terminal/"):
            self.rec("terminal_refused", {"method": method, "params": params})
            await self.reply(mid, error={"code": -32000, "message": "probe: terminal refused by the client"})
        else:
            self.rec("unknown_request", {"method": method})
            await self.reply(mid, error={"code": -32601, "message": "probe: unsupported"})

    async def reader(self):
        while line := await self.proc.stdout.readline():
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                self.rec("stdout_noise", line.decode(errors="replace")[:300])
                continue
            if "method" in msg and "id" in msg:
                asyncio.create_task(self.on_request(msg["id"], msg["method"], msg.get("params", {})))
            elif "method" in msg:
                upd = msg.get("params", {}).get("update", {})
                kind = upd.get("sessionUpdate")
                if kind in ("tool_call", "tool_call_update"):
                    self.rec(kind, {k: upd.get(k) for k in ("toolCallId", "title", "kind", "status", "locations", "rawInput")})
                elif kind in ("agent_message_chunk",):
                    self.rec("text", upd.get("content", {}).get("text"))
                elif kind != "agent_thought_chunk":
                    self.rec("notify", {"method": msg["method"], "kind": kind})
            elif msg.get("id") in self.pending:
                fut = self.pending.pop(msg["id"])
                if not fut.done():
                    fut.set_result(msg)

    def files(self):
        return sorted(str(p.relative_to(self.ws)) for p in self.ws.rglob("*") if p.is_file())

    async def run(self, prompts):
        env = dict(os.environ)
        self.proc = await asyncio.create_subprocess_exec(
            AGY, "acp", "--disable-telemetry", *self.flags, cwd=self.ws, env=env,
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=open(OUT / f"{self.name}.stderr", "wb"))
        asyncio.create_task(self.reader())
        try:
            init = await self.request("initialize", {"protocolVersion": 1, "clientCapabilities": self.caps,
                                                     "clientInfo": {"name": "omgui-permission-probe", "version": "0"}})
            self.rec("initialize", init)
            new = await self.request("session/new", {"cwd": str(self.ws), "mcpServers": []})
            self.rec("session_new", new)
            if "error" in new:
                return
            sid = new["result"]["sessionId"]
            if self.mode:
                self.rec("set_mode", await self.request("session/set_mode", {"sessionId": sid, "modeId": self.mode}))
            if self.model:
                self.rec("set_model", await self.request("session/set_config_option", {"sessionId": sid, "configId": "model", "value": self.model}))
            for label, text in prompts:
                before = self.files()
                self.rec("prompt", {"label": label, "text": text})
                try:
                    res = await self.request("session/prompt", {"sessionId": sid, "prompt": [{"type": "text", "text": text}]}, timeout=240)
                except asyncio.TimeoutError:
                    await self.send({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": sid}})
                    res = {"timeout": True}
                self.rec("prompt_done", {"label": label, "result": res, "files_before": before, "files_after": self.files()})
        finally:
            self.proc.stdin.close()
            try:
                await asyncio.wait_for(self.proc.wait(), 10)
            except asyncio.TimeoutError:
                self.proc.kill()
            self.log.close()


async def main():
    cfg = json.loads(Path(sys.argv[1]).read_text())
    ws = Path(cfg["workspace"])
    shutil.rmtree(ws, ignore_errors=True)
    ws.mkdir(parents=True)
    (ws / "README.md").write_text("probe workspace\n")
    await Probe(cfg["name"], ws, cfg.get("flags", []), cfg["caps"], cfg.get("mode"), cfg.get("model")).run(cfg["prompts"])


asyncio.run(main())
