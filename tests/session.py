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
        self.send_response(200)
        self.end_headers()
        self.wfile.write(encode({"code": self.server.code}))

    def log_message(self, *args):
        pass


class Host:
    def __init__(self, server):
        self.endpoint = f"http://127.0.0.1:{server.server_port}/push"
        self.records = {}
        self.credential = "ready"
        self.used = 50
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
        if method == "host.data.quota.get":
            key = json.loads(body)["account_id"]
            assert key in {"a1", "a2"}
            now = int(time.time() * 1000)
            return {}, encode(dict(schema_version=1, account_id=key, observed_at_ms=now,
                                   windows=[dict(key="weekly", used_percent=self.used,
                                                 reset_at_ms=now + 60_000)]))
        if method == "host.state.get":
            return {"record": self.records.get(data["key"])}, b""
        if method == "host.state.put":
            previous = self.records.get(data["key"])
            assert data["expected_version"] == (previous["version"] if previous else None)
            version = (data["expected_version"] or 0) + 1
            self.records[data["key"]] = dict(value=data["value"], version=version, schema_version=1)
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

    def call(self, plugin, method="plugin.reconcile", stage="maintenance"):
        self.next_call += 2
        context = dict(instance_id="test", generation=1, incarnation="fixture", stage=stage,
                       call_id=self.next_call, timeout_ms=5000, resource_stream=False, resource_scope_id="test")
        write(plugin.stdin, dict(type="call", id=self.next_call, method=method, context=context), {})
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
                return header.get("error") or data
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
        server.code = 200
        threading.Thread(target=server.serve_forever, daemon=True).start()
        host = Host(server)
        plugin = host.session(binary)
        try:
            assert host.call(plugin) == {} and not server.notices
            host.used = 90
            host.credential = "expired"
            server.code = 400
            assert host.call(plugin)["code"] == "upstream"
            assert host.records["a1"]["version"] == 1
            server.code = 200
            assert host.call(plugin) == {}
            notice = server.notices[-1]
            assert "Team" in notice and "已过期" in notice and "weekly" in notice and "90" in notice
            assert "private@example.test" not in notice
            assert host.call(plugin) == {} and len(server.notices) == 2
            stop(plugin)
            plugin = host.session(binary)
            assert host.call(plugin) == {} and len(server.notices) == 2
            host.credential = "unknown"
            assert host.call(plugin) == {} and len(server.notices) == 2
            host.credential = "ready"
            assert host.call(plugin) == {} and "已就绪" in server.notices[-1]
            host.enabled = False
            assert host.call(plugin) == {} and "已停用" in server.notices[-1]
            assert len(server.notices) == 4
            stop(plugin)

            host.paged = True
            host.enabled = True
            host.used = 99
            plugin = host.session(binary, account_alerts=False, threshold=100)
            assert host.call(plugin) == {} and host.call(plugin) == {}
            assert len(server.notices) == 4
            host.used = 100
            assert host.call(plugin) == {} and host.call(plugin) == {}
            assert host.cursors[-4:] == [None, "a1", None, "a1"]
            assert len(server.notices) == 6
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
