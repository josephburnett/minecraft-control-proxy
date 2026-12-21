"""Call mcbridge's tools from a script: one connection to the running proxy, many calls.

    from mcs import MC
    m = MC()
    print(m.call("status"))

Needs `make run` in another terminal; talks to it through `mcbridge connect`.
"""
import json, pathlib, subprocess

ROOT = pathlib.Path(__file__).resolve().parent.parent
class MC:
    def __init__(self):
        if not (ROOT / "mcbridge.sock").exists():
            raise SystemExit("The proxy is not running: start it with `make run` in another terminal.")
        self.p = subprocess.Popen([str(ROOT / "target/release/mcbridge"), "connect", "--config", str(ROOT / "mcbridge.json")], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
        self.n = 0
        self._rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "mc", "version": "0"}})
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}}) + "\n"); self.p.stdin.flush()
    def _rpc(self, method, params):
        self.n += 1
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n"); self.p.stdin.flush()
        while True:
            r = json.loads(self.p.stdout.readline())
            if r.get("id") == self.n: return r
    def call(self, name, args=None):
        r = self._rpc("tools/call", {"name": name, "arguments": args or {}})
        t = r["result"]["content"][0]["text"]
        try: return json.loads(t)
        except Exception: return t
