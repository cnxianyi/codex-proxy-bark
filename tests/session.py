"""Exercise the packaged process through protocol v7 and a loopback Bark endpoint."""
import json
import signal
import struct
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from urllib.request import Request, urlopen


def encode(value):
    return json.dumps(value).encode()


def write(pipe, header, data=None, body=b""):
    data = b"" if data is None else encode(data)
    header = encode(dict(header, data_bytes=len(data)))
    pipe.write(struct.pack(">IQ", len(header), len(data) + len(body)) + header + data + body)
    pipe.flush()


def read(pipe):
    header_len, body_len = struct.unpack(">IQ", pipe.read(12))
    header = json.loads(pipe.read(header_len))
    size = header.get("data_bytes", 0)
    data = json.loads(pipe.read(size)) if size else None
    return header, data, pipe.read(body_len - size)


class Bark(BaseHTTPRequestHandler):
    def do_POST(self):
        assert self.path == "/push"
        assert self.headers.get_content_type() == "application/json"
        notice = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert notice["device_key"] == "fixture-device"
        assert set(notice) == {"device_key", "title", "body", "group"}
        self.server.notices.append(notice["body"])
        code = self.server.codes.pop(0) if self.server.codes else 200
        self.send_response(200)
        self.end_headers()
        self.wfile.write(encode({"code": code}))

    def log_message(self, *args):
        pass


class Host:
    def __init__(self, server):
        self.endpoint = f"http://127.0.0.1:{server.server_port}/push"
        self.records = {}
        self.credential = "ready"
        self.used = [40, 40]
        self.now = int(time.time() * 1000) - 100_000
        self.ends = [self.now + 18_000_000, self.now + 604_800_000]
        self.enabled = True
        self.body = b""
        self.paged = False
        self.cursors = []
        self.next_call = -1

    def callback(self, method, data, body):
        if method == "host.auth.list":
            query = json.loads(body)
            assert query["limit"] == 25
            self.cursors.append(query["cursor"])
            if self.paged and query["cursor"] == "a1":
                key, next_cursor = "a2", None
            else:
                assert query["cursor"] is None
                key, next_cursor = "a1", "a1" if self.paged else None
            account = dict(account_id=key, provider_id="openai", credential_revision=1,
                           name="Team", email="private@example.test", authentication_kind="oauth",
                           enabled=self.enabled, credential_state=self.credential, has_refresh_token=True)
            return {}, encode(dict(accounts=[account], next_cursor=next_cursor))
        if method == "host.data.quota.details":
            key = json.loads(body)["account_id"]
            assert key in {"a1", "a2"}
            windows = [
                dict(key=f"codex:{seconds}s", label=label, group="shortTerm", role=role,
                     used_percent=used, window_seconds=seconds, reset_at_ms=end, limit_reached=False)
                for seconds, label, role, used, end in zip(
                    [18000, 604800], ["5小时额度", "周额度"], ["secondary", "primary"], self.used, self.ends)
            ]
            return {}, encode(dict(schema_version=1, account_id=key, observed_at_ms=self.now,
                                   windows=windows, limit_reached=False))
        if method == "host.state.get":
            return {"record": self.records.get(data["key"])}, b""
        if method == "host.state.put":
            previous = self.records.get(data["key"])
            assert data["expected_version"] == (previous["version"] if previous else None)
            version = (data["expected_version"] or 0) + 1
            self.records[data["key"]] = dict(value=data["value"], version=version, schema_version=2)
            return {"version": version}, b""
        if method == "host.http.do_stream":
            assert data["url"] == self.endpoint and data["method"] == "POST"
            headers = {name: bytes(value).decode() for name, value in data["headers"]}
            with urlopen(Request(self.endpoint, body, headers=headers, method="POST"), timeout=2) as response:
                self.body = response.read()
                return dict(status=response.status, http_version="HTTP/1.1", headers=[],
                            stream="bark-response", trailers=[]), b""
        if method == "host.http.stream_read":
            body, self.body = self.body, b""
            return {"eof": not body}, body
        raise AssertionError(f"unexpected callback {method}")

    def call(self, plugin, method="plugin.reconcile", stage="maintenance", payload=b""):
        self.next_call += 2
        context = dict(instance_id="test", generation=1, incarnation="fixture", stage=stage,
                       call_id=self.next_call, timeout_ms=5000, resource_stream=False, resource_scope_id="test")
        write(plugin.stdin, dict(type="call", id=self.next_call, method=method, context=context), {}, payload)
        while True:
            header, data, body = read(plugin.stdout)
            kind = header["type"]
            if kind == "resume":
                write(plugin.stdin, dict(type="resumed", id=header["id"], epoch=header["epoch"]))
            elif kind == "callback":
                result, body = self.callback(header["method"], data, body)
                write(plugin.stdin, dict(type="result", id=header["id"]), result, body)
            elif kind in {"result", "error"}:
                assert header["id"] == self.next_call
                return header.get("error") or (json.loads(body) if body else data)
            else:
                assert kind in {"suspend", "callback_consumed"}

    def session(self, binary, **settings):
        plugin = subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        contributes = {"maintenance": {"id": "cnxianyi.bark-alerts.maintenance",
                                       "version": 1, "stages": ["maintenance"]}}
        hello = dict(protocol_version=7, artifact_sha256="0" * 64, plugin_id="cnxianyi.bark-alerts",
                     instance_id="test", generation=1, incarnation="fixture", contributes=contributes)
        write(plugin.stdin, dict(type="hello", handshake=hello),
              dict(device_key="fixture-device", endpoint=self.endpoint, **settings))
        assert read(plugin.stdout)[0]["type"] == "ready"
        assert self.call(plugin, "plugin.register", "registration")["contributes"]["maintenance"]["version"] == 1
        return plugin


def stop(plugin):
    write(plugin.stdin, {"type": "shutdown"})
    assert plugin.wait(timeout=5) == 0
    plugin.stdin.close()
    plugin.stdout.close()


def main(binary):
    with HTTPServer(("127.0.0.1", 0), Bark) as server:
        server.notices = []
        server.codes = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        host = Host(server)
        settings = dict(threshold=50, additional_thresholds="80", weekly_thresholds="70,90",
                        body_template=r"【{account_name}】\n{content}")
        plugin = host.session(binary, **settings)
        def poll():
            host.now += 1
            return host.call(plugin)
        try:
            assert poll() == {} and not server.notices
            host.used = [85, 69]
            server.codes = [200, 400]
            assert poll()["code"] == "upstream"
            assert server.notices == ["【Team】\n5小时额度已用 85.0%（达到 50%）",
                                      "【Team】\n5小时额度已用 85.0%（达到 80%）"]
            assert host.records["a1"]["value"]["windows"]["codex:18000s"]["notified"] == [50]
            stop(plugin)
            plugin = host.session(binary, **settings)
            assert poll() == {} and server.notices[1:] == [server.notices[1]] * 2
            host.used = [55, 92]
            assert poll() == {}
            assert server.notices[-2:] == ["【Team】\n周额度已用 92.0%（达到 70%）",
                                           "【Team】\n周额度已用 92.0%（达到 90%）"]
            host.used = [88, 97]
            assert poll() == {} and len(server.notices) == 5
            host.credential = "expired"
            assert poll() == {} and server.notices[-1] == "【Team】\n账号凭据已过期"
            host.credential = "unknown"
            assert poll() == {} and len(server.notices) == 6
            host.credential = "ready"
            assert poll() == {} and server.notices[-1] == "【Team】\n账号已就绪"
            stop(plugin)

            # Adding a reached level sends it once. Removing and restoring a sent
            # level within the same cycle must keep its delivery history.
            count = len(server.notices)
            plugin = host.session(binary, threshold=50, additional_thresholds="85", weekly_thresholds="90")
            assert poll() == {} and server.notices[count:] == ["Team\n5小时额度已用 88.0%（达到 85%）"]
            stop(plugin)
            plugin = host.session(binary, **settings)
            assert poll() == {} and len(server.notices) == count + 1
            stop(plugin)

            # A stored v1 notification is preserved by the host's migration callback.
            plugin = host.session(binary, threshold=80, additional_thresholds="95")
            old = dict(key="a1", version=3, value={"status":"ready","windows":{
                "codex:18000s":host.now - 1, "codex:604800s":host.ends[1]}})
            migration = dict(namespace="alerts", from_schema_version=1, to_schema_version=2, records=[old])
            result = host.call(plugin, "plugin.state.migrate", "configuration", encode(migration))
            change, = result["changes"]
            assert change["key"] == "a1" and change["action"] == "replace"
            assert all(w["notified"] == [80] for w in change["value"]["windows"].values())
            host.records["a1"] = dict(value=change["value"], version=1, schema_version=2)
            host.used = [81, 81]
            count = len(server.notices)
            assert poll() == {} and server.notices[count:] == ["Team\n5小时额度已用 81.0%（达到 80%）"]
            host.used = [81, 95]
            assert poll() == {} and server.notices[-1] == "Team\n周额度已用 95.0%（达到 95%）"
            # Resume with only the weekly window having crossed its last reset.
            host.records["a1"]["value"]["windows"]["codex:604800s"]["reset_at_ms"] = host.now + 1
            count = len(server.notices)
            assert poll() == {}
            assert server.notices[count:] == ["Team\n周额度已用 95.0%（达到 80%）",
                                              "Team\n周额度已用 95.0%（达到 95%）"]
            host.enabled = False
            assert poll() == {} and server.notices[-1] == "Team\n账号已停用"
            stop(plugin)

            host.paged = True
            host.enabled = True
            host.used = [99, 70]
            plugin = host.session(binary, account_alerts=False, threshold=100)
            count = len(server.notices)
            assert poll() == {} and poll() == {} and len(server.notices) == count
            host.used = [100, 70]
            assert poll() == {} and poll() == {}
            assert host.cursors[-4:] == [None, "a1", None, "a1"]
            assert len(server.notices) == count + 2
            stop(plugin)
        finally:
            if plugin.poll() is None:
                plugin.kill()
                plugin.wait()
            server.shutdown()
    print("Bark session test passed")


if __name__ == "__main__":
    signal.alarm(30)
    main(str(Path(sys.argv[1]).resolve()))
