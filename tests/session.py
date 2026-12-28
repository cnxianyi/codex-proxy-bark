"""Exercise the packaged process through RPC v9 and a loopback Bark endpoint."""
import base64
import json
import signal
import struct
import subprocess
import sys
import threading
import time
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, HTTPServer
from io import BytesIO
from pathlib import Path
from urllib.parse import parse_qs, urlparse
from urllib.request import Request, urlopen

MANIFEST = json.loads((Path(__file__).resolve().parents[1] / "plugin.json").read_text())
SCHEMAS = {item["namespace"]: item["schemaVersion"] for item in MANIFEST["state"]}
PROTOCOL_VERSION = 9
JSON_CONTENT_TYPE = base64.b64encode(b"application/json").decode()


def encode(value):
    return json.dumps(value).encode()


def write(pipe, header, data=None, body=b"", *, context=None):
    # Only Call carries context. Control frames have no data_bytes field.
    context = b"" if context is None else encode(context)
    data = b"" if data is None else encode(data)
    if context:
        header = dict(header, context_bytes=len(context))
    if data:
        header = dict(header, data_bytes=len(data))
    header = encode(header)
    payload = context + data + body
    pipe.write(struct.pack(">IQ", len(header), len(payload)) + header + payload)
    pipe.flush()


def read(pipe):
    header_len, payload_len = struct.unpack(">IQ", pipe.read(12))
    assert 0 < header_len <= 65536
    header = json.loads(pipe.read(header_len))
    if header["type"] in {"result", "error", "callback"}:
        size = header["data_bytes"]
        assert 0 < size <= payload_len
        return header, json.loads(pipe.read(size)), pipe.read(payload_len - size)
    assert "data_bytes" not in header and payload_len == 0
    return header, None, b""


class Bark(BaseHTTPRequestHandler):
    def do_POST(self):
        assert self.path == "/push"
        assert self.headers.get_content_type() == "application/json"
        notice = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert notice["device_key"] == "fixture-device"
        assert set(notice) == {"device_key", "title", "body", "group"}
        self.server.last_title = notice["title"]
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
        self.states = {key: {} for key in SCHEMAS}
        self.records = self.states["alerts"]
        self.credential = "ready"
        self.token_expires_at_ms = None
        self.plan = "team"
        self.used = [40, 40]
        self.now = int(time.time() * 1000) - 100_000
        self.ends = [self.now + 18_000_000, self.now + 604_800_000]
        self.enabled = True
        self.streams = {}
        self.next_stream = 0
        self.reason = None
        self.rules = []
        self.until = None
        self.probe = False
        self.admin_status = 200
        self.admin_calls = []
        self.account_status = "normal"
        self.members = []
        self.groups = []
        self.invalid_page = False
        self.usage_queries = []
        self.incomplete_usage = False
        self.usage_batch = None
        self.paged = False
        self.cursors = []
        self.next_call = -1

    def admin(self, uri):
        if uri.path == "/api/admin/accounts/quota":
            key, = parse_qs(uri.query)["accountId"]
            self.admin_calls.append(key)
            quota = dict(rateLimitReason=self.reason, protectionRules=self.rules,
                         rateLimitedUntil=self.until, recoveryProbeRequired=self.probe,
                         pausedWindows=[], modelRateLimits=[])
            return dict(account=dict(id=key, provider="openai", enabled=True, status=self.account_status,
                                     name="Team" if key == "a1" else "Backup", quota=quota))
        assert uri.path in {"/api/admin/accounts", "/api/admin/account-groups"}
        page = int(parse_qs(uri.query)["page"][0])
        data = self.members if uri.path.endswith("/accounts") else self.groups
        size = 3  # exercise hosts that return smaller pages
        items = data[(page - 1) * size:page * size]
        if self.invalid_page and page == 2:
            items = []
        return dict(items=items, page=dict(page=page, pageSize=size, total=len(data),
                                          totalPages=(len(data) + size - 1) // size))

    def callback(self, method, data, body):
        if method in {"host.auth.list", "host.auth.get_runtime"}:
            query = json.loads(body)
            if method == "host.auth.get_runtime":
                key = query["account_id"]
            else:
                assert query["limit"] == 25
                self.cursors.append(query["cursor"])
                if self.paged and query["cursor"] == "a1":
                    key, next_cursor = "a2", None
                else:
                    assert query["cursor"] is None
                    key, next_cursor = "a1", "a1" if self.paged else None
            account = dict(account_id=key, provider_id="openai", credential_revision=1,
                           name="Team" if key == "a1" else "Backup", email="private@example.test", authentication_kind="oauth",
                           enabled=self.enabled, credential_state=self.credential, has_refresh_token=True,
                           access_token_expires_at_ms=self.token_expires_at_ms, plan_type=self.plan)
            if method == "host.auth.get_runtime":
                return {}, encode(account)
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
            return {"record": self.states[data["namespace"]].get(data["key"])}, b""
        if method == "host.state.delete":
            records = self.states[data["namespace"]]
            assert data["expected_version"] == records[data["key"]]["version"]
            del records[data["key"]]
            return {"deleted": True}, b""
        if method == "host.state.put":
            records = self.states[data["namespace"]]
            previous = records.get(data["key"])
            assert data["expected_version"] == (previous["version"] if previous else None)
            version = (data["expected_version"] or 0) + 1
            schema = SCHEMAS[data["namespace"]]
            records[data["key"]] = dict(value=data["value"], version=version, schema_version=schema)
            return {"version": version}, b""
        if method == "host.http.dispatch":
            uri = urlparse(data["uri"])
            assert data["method"] == "GET"
            assert not uri.netloc and not body and not data["headers"]
            self.next_stream += 1
            handle = f"admin-{self.next_stream}"
            self.streams[handle] = encode(dict(code=200, data=self.admin(uri)))
            headers = [dict(name="content-type", value=JSON_CONTENT_TYPE)]
            return dict(status=self.admin_status, version="HTTP/1.1", headers=headers, session=False,
                        body=dict(kind="handle", handle=handle)), b""
        if method == "host.http.body_read":
            assert data["maximum_bytes"] == 256 * 1024
            handle = data["handle"]
            raw = self.streams[handle]
            if raw:
                self.streams[handle] = raw[211:]
            else:
                del self.streams[handle]
            return {"eof": not raw}, raw[:211]
        if method == "host.http.body_close":
            del self.streams[data["handle"]]
            return {}, b""
        if method == "host.usage.statistics.query":
            query = json.loads(body)
            assert query["group_by"] == "model"
            self.usage_queries.append(query["filter"]["records"])
            def row(model, count):
                group = dict(model=model, unassigned_contribution=False) if model else None
                metrics = dict(values={"request_count": str(count)}, native_request_count=str(count),
                               contribution_count="0", native_token_samples={}, contribution_token_samples={},
                               cost_coverage=dict(provider_reported="0", calculated="0", unavailable="0"), costs=[])
                return dict(kind="statistics", value=dict(group=group, metrics=metrics))
            batch = dict(complete=True, observation=dict(generated_at_ms=self.now, total_groups="2"),
                         items=[row(None, 128), row("model-a", 12), row("model-b", 116)])
            if query["filter"]["records"]["account_ref"] is None:
                metrics = batch["items"][0]["value"]["metrics"]
                metrics["values"].update(success_count="120", failure_count="5", incomplete_count="2",
                                         cancelled_count="1", total_tokens="8500", input_tokens="8000",
                                         output_tokens="500")
                metrics["costs"] = [dict(amount="1.25", currency="USD"), dict(amount="3", currency="CNY")]
                batch["complete"] = False
                if not self.incomplete_usage:
                    self.usage_batch = dict(complete=True, observation=batch["observation"],
                                            items=[batch["items"].pop()])
                    return {}, encode(dict(reader="usage", batch=batch))
            return {}, encode(dict(reader=None, batch=batch))
        if method == "host.usage.read.next":
            assert json.loads(body) == {"reader": "usage"} and self.usage_batch
            batch, self.usage_batch = self.usage_batch, None
            return {}, encode(batch)
        if method == "host.http.do_stream":
            assert data["url"] == self.endpoint and data["method"] == "POST"
            headers = {name: base64.b64decode(value, validate=True).decode() for name, value in data["headers"]}
            with urlopen(Request(self.endpoint, body, headers=headers, method="POST"), timeout=2) as response:
                self.next_stream += 1
                handle = f"bark-{self.next_stream}"
                self.streams[handle] = response.read()
                return dict(status=response.status, http_version="HTTP/1.1", headers=[["content-type", JSON_CONTENT_TYPE]],
                            stream=handle, trailers=[]), b""
        if method == "host.http.stream_read":
            assert data["maximum_bytes"] == 64 * 1024
            handle = data["stream"]
            body = self.streams[handle]
            if body:
                self.streams[handle] = b""
            else:
                del self.streams[handle]
            return {"eof": not body}, body
        raise AssertionError(f"unexpected callback {method}")

    def begin(self, plugin, method, stage, params, payload=b""):
        self.next_call += 2
        budget = 2000 if stage == "observation" else 5000
        context = dict(instance_id="test", generation=1, incarnation="fixture", stage=stage,
                       call_id=self.next_call, timeout_ms=budget, resource_stream=False, resource_scope_id="test")
        write(plugin.stdin, dict(type="call", id=self.next_call, method=method), params or {}, payload, context=context)
        return self.next_call

    def finish(self, plugin, calls):
        replies = {}
        while len(replies) < len(calls):
            header, data, body = read(plugin.stdout)
            kind = header["type"]
            if kind == "resume":
                write(plugin.stdin, dict(type="resumed", id=header["id"], epoch=header["epoch"]))
            elif kind == "callback":
                assert header["parent_id"] in calls
                result, body = self.callback(header["method"], data, body)
                write(plugin.stdin, dict(type="result", id=header["id"]), result, body)
            elif kind in {"result", "error"}:
                assert header["id"] in calls and header["id"] not in replies
                replies[header["id"]] = json.loads(body) if kind == "result" and body else data
            else:
                assert kind in {"suspend", "callback_consumed"}
        return [replies[call] for call in calls]

    def call(self, plugin, method="plugin.reconcile", stage="maintenance", payload=b"", params=None):
        call = self.begin(plugin, method, stage, params, payload)
        return self.finish(plugin, [call])[0]

    def hello(self, pipe, settings, version=PROTOCOL_VERSION):
        contributes = {"maintenance": {"id": "cnxianyi.bark-alerts.maintenance",
                                       "version": 1, "stages": ["maintenance"]},
                       "observer": {"id": "cnxianyi.bark-alerts.observer",
                                    "version": 2, "stages": ["observation"]}}
        hello = dict(protocol_version=version, artifact_sha256="0" * 64, plugin_id="cnxianyi.bark-alerts",
                     instance_id="test", generation=1, incarnation="fixture", contributes=contributes,
                     configuration=dict(device_key="fixture-device", endpoint=self.endpoint, **settings))
        write(pipe, dict(type="hello"), hello)

    def session(self, binary, **settings):
        plugin = subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.hello(plugin.stdin, settings)
        ready, _, _ = read(plugin.stdout)
        observe = any(settings.get(k) for k in ("error_alerts", "protection_alerts", "protection_recovery_alerts"))
        assert ready == dict(type="ready", protocol_version=PROTOCOL_VERSION, incarnation="fixture",
                             call_budgets={"observation": 15_000} if observe else {})
        registered = self.call(plugin, "plugin.register", "registration")["contributes"]
        assert registered["maintenance"]["version"] == 1 and registered["observer"]["version"] == 2
        return plugin

    def complete(self, plugin, number, outcome="failed", account="a1", age=0, wait=True):
        terminal = dict(outcome=outcome, attempt_count=3, send_state="sent", client_status_code=502)
        event = dict(request_id=f"request-{number}", event_id=f"request-{number}:terminal",
                     config_revision=1, operation="responses", provider="openai", account_id=account,
                     completed_at_ms=int(time.time() * 1000) - age, terminal=terminal, usage={})
        call = self.begin(plugin, "observer.observe", "observation", dict(event="request_completed", data=event))
        return self.finish(plugin, [call])[0] if wait else call


def stop(plugin):
    write(plugin.stdin, {"type": "shutdown"})
    assert plugin.wait(timeout=5) == 0
    plugin.stdin.close()
    plugin.stdout.close()


def test_protocol_mismatch(binary, server):
    # Send a well-formed v9 frame with an obsolete version in the handshake itself.
    request = BytesIO()
    Host(server).hello(request, {}, version=7)
    result = subprocess.run([binary], input=request.getvalue(), capture_output=True, timeout=5)
    assert result.returncode != 0 and not result.stdout and b"Handshake" in result.stderr


def test_access_token_expiry(binary, server):
    host = Host(server)
    server.notices.clear()
    plugin = host.session(binary, quota_alerts=False)
    try:
        host.token_expires_at_ms = host.ends[0]
        assert host.call(plugin) == {} and not server.notices
        # CPR can expire just the access token on 401 token_revoked, leaving credentials ready.
        host.token_expires_at_ms = host.now
        expired = "Team\n账号访问令牌已过期"
        assert host.call(plugin) == {} and server.notices == [expired]
        stop(plugin)
        plugin = host.session(binary, quota_alerts=False)
        for credential in ("ready", "expired", "ready"):
            host.credential = credential
            assert host.call(plugin) == {} and server.notices == [expired]
        host.token_expires_at_ms = host.ends[0]
        assert host.call(plugin) == {} and server.notices == [expired, "Team\n账号已就绪"]
        host.token_expires_at_ms = host.now
        assert host.call(plugin) == {} and server.notices == [expired, "Team\n账号已就绪", expired]
    finally:
        stop(plugin)


def test_error_alerts(binary, server):
    host = Host(server)
    server.notices.clear()
    settings = dict(account_alerts=False, quota_alerts=False, error_alerts=True,
                    body_template="{provider} · {account_name}\\n{content}")
    plugin = host.session(binary, **settings)
    try:
        for i in range(5):
            assert host.complete(plugin, i, age=5000) == {}
        assert host.complete(plugin, 1, age=5000) == {}  # duplicate delivery
        assert host.complete(plugin, 10, age=61_000) == {}
        assert host.complete(plugin, 11, "cancelled") == {}
        assert host.complete(plugin, 12, "succeeded") == {}
        assert not server.notices
        stop(plugin)
        plugin = host.session(binary, **settings)
        server.codes = [400]
        assert host.complete(plugin, 5, "incomplete", "a2")["code"] == "upstream"
        notice = "openai · Backup\n监控范围内 60 秒有 6 个请求报错，触发请求返回 HTTP 502"
        assert server.notices == [notice]
        stop(plugin)
        plugin = host.session(binary, **settings)
        assert host.call(plugin) == {} and server.notices == [notice, notice]
        for i in range(20, 35):
            assert host.complete(plugin, i) == {}
        assert len(host.states["errors"]["requests"]["value"]["recent"]) == 6
        assert host.call(plugin) == {} and len(server.notices) == 2
        assert not host.admin_calls and not host.cursors

        # Advance the stored window past its expiry without sleeping for a minute.
        for observed in host.states["errors"]["requests"]["value"]["recent"]:
            observed["at"] -= 61_000
        for i in range(40, 46):
            assert host.complete(plugin, i, "rejected", None) == {}
        assert len(server.notices) == 3 and server.notices[-1].startswith("openai · 未分配账号\n")
        for observed in host.states["errors"]["requests"]["value"]["recent"]:
            observed["at"] -= 61_000
        assert host.call(plugin) == {} and not host.states["errors"]
        assert not host.streams
    finally:
        stop(plugin)


def test_protection_alerts(binary, server):
    host = Host(server)
    server.notices.clear()
    settings = dict(account_alerts=False, quota_alerts=False, protection_alerts=True)
    plugin = host.session(binary, **settings)
    try:
        host.reason = "upstream_rate_limit"
        assert host.call(plugin) == {} and not server.notices
        host.reason = "error_protection"
        host.until = "2030-09-10T08:00:00Z"
        host.probe = True
        host.rules = [dict(id="r1", name="连续拒绝"), dict(id="r2", name="容量不足")]
        assert host.complete(plugin, 1) == {}
        assert server.notices == ["Team\n账号已触发错误保护，命中规则「连续拒绝」「容量不足」，等待探测成功后恢复"]
        host.until = "2030-09-10T09:00:00Z"
        host.rules.reverse()
        assert host.call(plugin) == {} and len(server.notices) == 1
        host.admin_status = 500
        assert host.call(plugin)["code"] == "fault" and not host.streams
        host.admin_status = 200
        stop(plugin)
        plugin = host.session(binary, **settings)
        assert host.call(plugin) == {} and len(server.notices) == 1
        host.rules = [dict(id="r3", name="请求失败")]
        host.probe = False
        server.codes = [400]
        assert host.call(plugin)["code"] == "upstream"
        assert host.call(plugin) == {} and host.call(plugin) == {}
        assert server.notices[1:] == ["Team\n账号已触发错误保护，命中规则「请求失败」"] * 2
        host.reason, host.rules = None, []
        assert host.call(plugin) == {} and len(server.notices) == 3 and not host.states["protection"]
        host.reason, host.rules = "error_protection", [dict(id="r3", name="请求失败")]
        assert host.call(plugin) == {} and len(server.notices) == 4
        assert host.complete(plugin, 2, account="a2") == {}
        assert len(server.notices) == 5 and server.notices[-1].startswith("Backup\n")
        # A higher-priority account status temporarily hides the deadline, but the rules remain.
        host.reason, host.until = None, None
        assert host.call(plugin) == {} and len(server.notices) == 5
        host.reason, host.until = "error_protection", "2030-09-10T09:00:00Z"
        assert host.call(plugin) == {} and len(server.notices) == 5
        host.until = "2030-09-11T09:00:00Z"
        assert host.call(plugin) == {} and len(server.notices) == 6
        assert not host.states["errors"] and not host.records and not host.streams
    finally:
        stop(plugin)


def test_concurrent_alerts(binary, server):
    host = Host(server)
    server.notices.clear()
    plugin = host.session(binary, error_alerts=True, protection_alerts=True)
    try:
        # The first five errors have no protection. The next batch crosses both thresholds.
        for i in range(5):
            assert host.complete(plugin, i) == {}
        host.reason = "error_protection"
        host.rules = [dict(id="r1", name="连续拒绝")]
        calls = [host.complete(plugin, i, wait=False) for i in range(5, 18)]
        assert host.finish(plugin, calls) == [{}] * len(calls)
        assert host.call(plugin) == {}
        assert sorted(server.notices) == sorted([
            "Team\n监控范围内 60 秒有 6 个请求报错，触发请求返回 HTTP 502",
            "Team\n账号已触发错误保护，命中规则「连续拒绝」",
        ])
        assert not host.streams
    finally:
        stop(plugin)


def member(number, status="normal", reason=None, group=None):
    return dict(id=f"a{number}", name=f"Team{number}", provider="openai", status=status,
                enabled=status != "disabled", errorReason=reason, modelAccess=dict(mode="all", models=[]),
                groups=[] if group is None else [dict(id=group, enabled=True)],
                quota=dict(rateLimitReason=None, rateLimitedUntil=None, protectionRules=[],
                           recoveryProbeRequired=False, pausedWindows=[], modelRateLimits=[], windows=[]))


def test_daily_report(binary, server):
    host = Host(server)
    server.notices.clear()
    # Keep the simulated local time near noon even when CI runs just before midnight.
    now = datetime.now(timezone.utc)
    hours = 12 - now.hour
    offset = f"{hours:+03}:00"
    end = now.astimezone(timezone(timedelta(hours=hours))).replace(hour=0, minute=0, second=0, microsecond=0)
    start = end - timedelta(days=1)
    day = start.date().isoformat()
    host.members = [member(1), member(2, "rate_limited"), member(3, "error", "access_token_expired"),
                    member(4, "quota_exhausted"), member(5, "disabled")]
    # CPR counts an account with a single blocked model group as available.
    host.members[1]["provider"] = "antigravity"
    host.members[1]["quota"]["windows"] = [
        dict(key="model-weekly", accountWide=False, stale=False, limitReached=False,
             groupDeniedUntil=(now + timedelta(hours=1)).isoformat()),
    ]
    settings = dict(account_alerts=False, quota_alerts=False, daily_report=True, merge_notifications=True,
                    daily_report_utc_offset=offset, body_template="{provider} · {account_name}\\n{content}")
    plugin = host.session(binary, daily_report_time="23:59", **settings)
    try:
        host.invalid_page = True
        assert host.call(plugin) == {} and not host.usage_queries and not server.notices
        stop(plugin)
        plugin = host.session(binary, daily_report_time="00:00", **settings)
        assert host.call(plugin)["code"] == "fault" and not host.usage_queries
        host.invalid_page = False
        host.incomplete_usage = True
        assert host.call(plugin)["code"] == "fault" and not server.notices and not host.states["daily"]
        host.incomplete_usage = False
        server.codes = [400]
        assert host.call(plugin)["code"] == "upstream" and not host.states["daily"]
        assert host.call(plugin) == {} and server.last_title == "Codex Proxy 日报"
        assert len(server.notices) == 2 and server.notices[0] == server.notices[1]
        text = server.notices[-1]
        assert text.startswith(f"全站 · {day}（UTC{offset}）\n请求 128 次，成功率 93.8%")
        assert "成功 120 · 失败 5 · 未完成 2 · 取消 1" in text
        assert "已统计 Token 8500 · 输入 8000 · 输出 500" in text
        assert "1.25 USD、3 CNY" in text and "主要模型 model-b（116 次）" in text
        assert "当前可用账号 2 / 5" in text and "凭据异常 1 个" in text and "额度耗尽 1 个" in text
        assert host.states["daily"]["last_date"]["value"] == day and not host.states["delivery"]
        assert not host.cursors and not host.usage_batch
        assert host.usage_queries[-1] == dict(start_ms=int(start.timestamp() * 1000),
                                              end_ms=int(end.timestamp() * 1000), account_ref=None,
                                              provider=None, model=None, client_key_ref=None)
        # Once acknowledged, a restart and another due poll must not re-read the directory or usage.
        host.admin_status = 500
        assert host.call(plugin) == {}
        stop(plugin)
        plugin = host.session(binary, daily_report_time="00:00", **settings)
        assert host.call(plugin) == {} and len(host.usage_queries) == 3 and len(server.notices) == 2
    finally:
        stop(plugin)


def test_pools(binary, server):
    host = Host(server)
    server.notices.clear()
    host.members = [member(i) for i in range(6)]
    settings = dict(account_alerts=False, quota_alerts=False, pool_alerts=True,
                    pool_thresholds="5, 3，1,3", pool_model="model-b")
    plugin = host.session(binary, **settings)
    try:
        assert host.call(plugin) == {} and not server.notices
        host.members[0]["scheduleDuty"] = "offDuty"
        host.invalid_page = True
        assert host.call(plugin)["code"] == "fault" and not server.notices
        host.invalid_page = False
        host.members[1]["status"] = "rate_limited"
        host.members[1]["quota"]["modelRateLimits"] = [dict(model="model-a")]
        assert host.call(plugin) == {} and "可用 5 / 6" in server.notices[-1]
        assert "排班限制 1 个" in server.notices[-1]
        host.members[1]["quota"]["modelRateLimits"] = [dict(model="model-b")]
        assert host.call(plugin) == {} and len(server.notices) == 1
        host.members[2]["modelAccess"] = dict(mode="denylist", models=["model-b"])
        assert host.call(plugin) == {} and "可用 3 / 6" in server.notices[-1]
        host.members[3] = member(3, "quota_exhausted")
        host.members[3]["quota"]["windows"] = [
            dict(key="week", accountWide=True, stale=False, limitReached=True, resetAt="2099-01-02T05:30:00+08:00"),
            dict(key="5h", accountWide=True, stale=False, limitReached=False, resetAt="2099-01-01T02:00:00+08:00"),
        ]
        host.members[4] = member(4, "error", "account_banned")
        assert host.call(plugin) == {} and "可用 1 / 6" in server.notices[-1]
        assert "01-02 05:30 +08:00" in server.notices[-1]
        host.members[5] = member(5, "disabled")
        assert host.call(plugin) == {} and "已无可用账号" in server.notices[-1]
        assert host.call(plugin) == {} and len(server.notices) == 4
        host.members[5] = member(5, group="g1")
        host.groups = [dict(id="g1", name="主力", enabled=True, memberCount=1, modelAccess=dict(mode="all", models=[]))]
        assert host.call(plugin) == {} and len(server.notices) == 4
        host.groups[0]["modelAccess"] = dict(mode="allowlist", models=["model-a"])
        assert host.call(plugin) == {} and "分组「主力」" in server.notices[-1]
        assert "已无可用账号" in server.notices[-1] and len(server.notices) == 5
        host.members = []
        assert host.call(plugin)["code"] == "fault" and len(server.notices) == 6
        host.groups[0]["memberCount"] = 0
        assert host.call(plugin) == {} and len(server.notices) == 6
        assert host.call(plugin) == {} and len(server.notices) == 6
        assert not host.cursors and not host.streams
    finally:
        stop(plugin)


def test_batch(binary, server):
    host = Host(server)
    server.notices.clear()
    host.members = [member(i) for i in range(7)]
    host.members[0] = member(0, "error", "account_banned")
    plugin = host.session(binary, account_alerts=False, quota_alerts=False, batch_alerts=True)
    try:
        assert host.call(plugin) == {} and not server.notices
        for i, reason in enumerate(["account_banned", "credential_invalid", "credential_expired"], 1):
            host.members[i] = member(i, "error", reason)
            assert host.call(plugin) == {} and not server.notices
        host.members[1] = member(1)
        assert host.call(plugin) == {}
        host.members[1] = member(1, "error", "credential_invalid")
        assert host.call(plugin) == {} and not server.notices
        host.members[4] = member(4, "error", "access_token_expired")
        assert host.call(plugin) == {} and len(server.notices) == 1
        assert "5 分钟内有 4 个不同账号" in server.notices[0] and "Team0" not in server.notices[0]
        assert all(f"Team{i}" in server.notices[0] for i in range(1,5))
        host.members[5] = member(5, "error", "account_banned")
        assert host.call(plugin) == {} and len(server.notices) == 1
        recent = host.states["batch"]["credentials"]["value"]["recent"]
        for key in recent:
            recent[key] -= 301_000
        host.members[6] = member(6, "error", "account_banned")
        assert host.call(plugin) == {} and len(server.notices) == 1
    finally:
        stop(plugin)


def test_quota_activity(binary, server):
    host = Host(server)
    host.used = [32, 71]
    server.notices.clear()
    settings = dict(account_alerts=False, quota_alerts=False, five_hour_recovery_alerts=True,
                    weekly_recovery_alerts=True, consumption_alerts=True)
    plugin = host.session(binary, **settings)
    try:
        assert host.call(plugin) == {} and not server.notices
        host.now += 1000
        host.used = [52, 72]
        assert host.call(plugin) == {} and not server.notices
        stop(plugin)
        plugin = host.session(binary, **settings)
        host.now += 1000
        host.used = [78, 73]
        assert host.call(plugin) == {} and len(server.notices) == 1
        notice = server.notices[0]
        assert "5小时额度消耗异常" in notice and "32.0% → 78.0%" in notice
        assert "46.0 个百分点" in notice and "128 次请求，主要模型 model-b" in notice
        assert host.usage_queries[0]["account_ref"] == "a1"
        host.now += 1000
        host.used = [83, 100]
        assert host.call(plugin) == {} and len(server.notices) == 2
        assert "周额度消耗异常" in server.notices[-1]
        host.account_status = "quota_exhausted"
        host.records["a1"]["value"]["windows"]["codex:18000s"]["reset_at_ms"] = host.now + 1
        assert host.call(plugin) == {} and len(server.notices) == 2
        host.now += 1000
        host.used = [5, 100]
        assert host.call(plugin) == {} and len(server.notices) == 3
        assert "5小时额度已恢复，剩余 95.0%" in server.notices[-1]
        assert "周额度剩余 0.0%" in server.notices[-1] and "当前状态为额度耗尽" in server.notices[-1]
        host.now += 1000
        host.account_status = "normal"
        host.used = [9, 2]
        assert host.call(plugin) == {} and len(server.notices) == 4
        assert "周额度已恢复" in server.notices[-1] and "账号状态正常" in server.notices[-1]
        assert host.call(plugin) == {} and len(server.notices) == 4
        assert len(host.usage_queries) == 2
        host.plan = "plus"
        host.now += 1000
        host.used = [95, 90]
        assert host.call(plugin) == {} and len(server.notices) == 4
    finally:
        stop(plugin)


def test_recovery_and_migration(binary, server):
    host = Host(server)
    server.notices.clear()
    plugin = host.session(binary, account_alerts=False, quota_alerts=False, protection_recovery_alerts=True)
    try:
        for ns, previous in [("alerts", {"status": "ready", "windows": {"codex:18000s": dict(
                reset_at_ms=host.ends[0], observed_at_ms=host.now, notified=[50, 80])}}),
                ("protection", dict(rules=["r1"], until=None))]:
            upgrade = dict(namespace=ns, from_schema_version=SCHEMAS[ns]-1, to_schema_version=SCHEMAS[ns],
                           records=[dict(key="a1", version=3, value=previous)])
            result = host.call(plugin, "plugin.state.migrate", "configuration", encode(upgrade))
            change, = result["changes"]
            assert change["action"] == "replace" and change["key"] == "a1"
            if ns == "alerts":
                assert change["value"]["windows"]["codex:18000s"]["notified"] == [50, 80]
            else:
                assert change["value"]["rules"] == ["r1"] and change["value"]["since_ms"] is None
        host.reason = "error_protection"
        host.rules = [dict(id="r1", name="连续拒绝")]
        assert host.call(plugin) == {} and not server.notices
        host.states["protection"]["a1"]["value"]["since_ms"] -= 120_000
        host.rules, host.reason, host.account_status = [], "upstream_rate_limit", "rate_limited"
        server.codes = [400]
        assert host.call(plugin)["code"] == "upstream" and host.states["protection"]
        assert host.call(plugin) == {} and not host.states["protection"]
        assert "错误保护已解除，原规则「连续拒绝」" in server.notices[-1]
        assert "约 2 分" in server.notices[-1] and "账号限流" in server.notices[-1]
        assert host.call(plugin) == {} and len(server.notices) == 2
    finally:
        stop(plugin)


def test_merged_delivery(binary, server):
    host = Host(server)
    server.notices.clear()
    settings = dict(merge_notifications=True, error_alerts=True, threshold=50, additional_thresholds="80",
                    pool_alerts=True, body_template="【{account_name}】{content}")
    host.members = [member(1)]
    plugin = host.session(binary, **settings)
    try:
        for i in range(6):
            assert host.complete(plugin, i) == {}
        assert not server.notices and host.states["delivery"]["queue"]["value"]["pending"]
        host.used = [81, 82]
        host.credential = "expired"
        server.codes = [400]
        assert host.call(plugin)["code"] == "upstream" and len(server.notices) == 1
        assert server.notices[0].count("【Team】") == 6
        assert all(value in server.notices[0] for value in ("请求报错", "凭据已过期", "5小时额度", "周额度"))
        stop(plugin)
        plugin = host.session(binary, **settings)
        assert host.call(plugin) == {} and server.notices == [server.notices[0]] * 2
        assert host.call(plugin) == {} and len(server.notices) == 2
        host.credential = "ready"
        assert host.call(plugin) == {} and "账号已就绪" in server.notices[-1]
        host.credential = "expired"
        assert host.call(plugin) == {} and len(server.notices) == 3
        host.members = [member(1, "disabled")]
        assert host.call(plugin) == {} and "已无可用账号" in server.notices[-1]
        assert not host.states["delivery"]["queue"]["value"]["pending"]
        assert len(server.notices) == 4
    finally:
        stop(plugin)


def test_split_and_cooldown(binary, server):
    host = Host(server)
    server.notices.clear()
    template = "提醒" * 205 + "{account_name}\\n{content}"
    plugin = host.session(binary, merge_notifications=True, body_template=template, threshold=50)
    try:
        host.used = [52, 90]
        server.codes = [200, 400]
        assert host.call(plugin)["code"] == "upstream"
        assert len(server.notices) == 2
        assert "5小时额度" in server.notices[0] and "周额度" in server.notices[1]
        assert all(len(body.encode()) <= 2048 for body in server.notices)
        assert host.call(plugin) == {} and server.notices[1:] == [server.notices[1]] * 2
        host.credential = "expired"
        assert host.call(plugin) == {}
        host.credential = "ready"
        assert host.call(plugin) == {}
        sent = host.states["delivery"]["queue"]["value"]["sent"]
        for key in sent:
            sent[key] -= 601_000
        host.credential = "expired"
        assert host.call(plugin) == {} and len(server.notices) == 6
        assert "账号凭据已过期" in server.notices[-1]
    finally:
        stop(plugin)


def main(binary):
    with HTTPServer(("127.0.0.1", 0), Bark) as server:
        server.notices = []
        server.codes = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        test_protocol_mismatch(binary, server)
        host = Host(server)
        settings = dict(threshold=50, additional_thresholds="80", weekly_thresholds="70,90",
                        body_template=r"【{account_name}】\n{content}")
        plugin = host.session(binary, **settings)
        def poll():
            host.now += 1
            return host.call(plugin)
        try:
            assert poll() == {} and not server.notices
            for i in range(6):
                assert host.complete(plugin, i) == {}
            assert not server.notices and not host.admin_calls and not host.states["errors"]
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
            migration = dict(namespace="alerts", from_schema_version=1, to_schema_version=3, records=[old])
            result = host.call(plugin, "plugin.state.migrate", "configuration", encode(migration))
            change, = result["changes"]
            assert change["key"] == "a1" and change["action"] == "replace"
            assert all(w["notified"] == [80] for w in change["value"]["windows"].values())
            host.records["a1"] = dict(value=change["value"], version=1, schema_version=3)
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
            test_access_token_expiry(binary, server)
            test_error_alerts(binary, server)
            test_protection_alerts(binary, server)
            test_concurrent_alerts(binary, server)
            test_daily_report(binary, server)
            test_pools(binary, server)
            test_batch(binary, server)
            test_quota_activity(binary, server)
            test_recovery_and_migration(binary, server)
            test_merged_delivery(binary, server)
            test_split_and_cooldown(binary, server)
        finally:
            if plugin.poll() is None:
                plugin.kill()
                plugin.wait()
            server.shutdown()
    print("Bark session test passed")


if __name__ == "__main__":
    signal.alarm(30)
    main(str(Path(sys.argv[1]).resolve()))
