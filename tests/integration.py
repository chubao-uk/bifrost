"""Protocol and CLI acceptance tests using a disposable instance."""
import concurrent.futures
import contextlib
import http.client
import itertools
import json
import os
from pathlib import Path
import re
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
BINARY = Path(os.environ.get("BIFROST_TEST_BINARY", ROOT / "target/release/bifrost")).resolve()
MODERN = "2026-07-28"
LEGACY = "2025-11-25"
REQUEST_IDS = itertools.count(1)


def cli_fixture(directory):
    executables = directory / 'fixture-bin'
    executables.mkdir()
    log = directory / 'cli.jsonl'
    for name in ('codex', 'hermes', 'agy'):
        path = executables / name
        path.write_text('#!/usr/bin/env python3\n'
            'import json, os, pathlib, sys\n'
            'with open(os.environ["BIFROST_TEST_CLI_LOG"], "a") as out:\n'
            '    print(json.dumps([pathlib.Path(sys.argv[0]).name, *sys.argv[1:]]), file=out)\n')
        path.chmod(0o700)
    path = str(executables)
    if os.name != 'nt':
        path += os.pathsep + os.environ.get('PATH', '')
    return {'PATH': path, 'BIFROST_TEST_CLI_LOG': str(log)}, log


class Instance:
    def __init__(self, directory, environment=None):
        self.directory = Path(directory)
        self.process = None
        self.environment = environment or {}

    def cli(self, *args):
        return subprocess.run([str(BINARY), "--data-dir", str(self.directory), *map(str, args)],
                              check=True, text=True, capture_output=True,
                              env={**os.environ, **self.environment}).stdout.strip()

    def start(self, bind="127.0.0.1:0"):
        self.directory.mkdir(parents=True, exist_ok=True)
        self.log = tempfile.TemporaryFile(mode="w+t", encoding="utf-8")
        self.process = subprocess.Popen(
            [str(BINARY), "--data-dir", str(self.directory), "serve", "--bind", bind],
            stdout=self.log, stderr=self.log, cwd=self.directory,
            env={**os.environ, **self.environment, "NO_COLOR": "1"},
        )
        try:
            for _ in range(400):
                self.log.seek(0)
                output = self.log.read()
                address = re.search(r"bound=(?:127\.0\.0\.1|0\.0\.0\.0):(\d+)", output)
                if address:
                    self.port = int(address.group(1))
                    setup = re.search(r"One-time setup code .*: (setup_[A-Za-z0-9_-]{43})", output)
                    self.setup_code = setup.group(1) if setup else None
                    return self
                if self.process.poll() is not None:
                    raise RuntimeError(output)
                time.sleep(0.01)
            raise RuntimeError("Server did not become ready")
        except BaseException:
            self.stop()
            raise

    def stop(self):
        if self.process is None:
            return
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        self.log.close()
        self.process = None

    @contextlib.contextmanager
    def running(self, bind="127.0.0.1:0"):
        self.start(bind)
        try:
            yield self
        finally:
            self.stop()

    def http(self, path, token=None, body=None, method=None, headers=None):
        outgoing = dict(headers or {})
        if token:
            outgoing["Authorization"] = "Bearer " + token
        if body is not None:
            outgoing.setdefault("Content-Type", "application/json")
            if not isinstance(body, bytes):
                body = json.dumps(body).encode()
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            connection.request(method or ("GET" if body is None else "POST"), path, body=body, headers=outgoing)
            response = connection.getresponse()
            data = response.read().decode()
            content_type = response.getheader("Content-Type", "")
            if "application/json" in content_type:
                data = json.loads(data)
            elif "text/event-stream" in content_type:
                data = next(json.loads(line[6:]) for line in data.splitlines() if line.startswith("data: "))
            return response.status, data
        finally:
            connection.close()

    def rest(self, path, token=None, body=None, method=None, status=200):
        actual, result = self.http("/api/v1" + path, token, body, method)
        if actual != status:
            raise AssertionError(f"REST {path} returned {actual}, expected {status}: {result}")
        return result

    def rpc(self, token, method, params=None, version=MODERN, notification=False, headers=None):
        outgoing = {"Accept": "application/json, text/event-stream"}
        arguments = dict(params or {})
        if version:
            outgoing["MCP-Protocol-Version"] = version
        if version == MODERN:
            outgoing["Mcp-Method"] = method
            if method == "tools/call":
                outgoing["Mcp-Name"] = arguments["name"]
            arguments["_meta"] = {
                "io.modelcontextprotocol/protocolVersion": MODERN,
                "io.modelcontextprotocol/clientCapabilities": {},
                "io.modelcontextprotocol/clientInfo": {"name": "bifrost-test", "version": "1"},
            }
        outgoing.update(headers or {})
        body = {"jsonrpc": "2.0", "method": method, "params": arguments}
        if not notification:
            body["id"] = next(REQUEST_IDS)
        return self.http("/mcp", token, body, headers=outgoing)

    def tool(self, token, name, arguments=None, version=MODERN, error=None):
        status, payload = self.rpc(token, "tools/call", {"name": name, "arguments": arguments or {}}, version)
        if status != 200 or "error" in payload:
            raise AssertionError(f"MCP {name} returned {status}: {payload}")
        result = payload["result"]
        data = result["structuredContent"]
        if error is not None:
            assert result["isError"] is True and data["code"] == error, (name, data)
        elif result.get("isError"):
            raise AssertionError(f"MCP {name} failed: {data}")
        return data

    def register(self, admin, handle, kind="agent"):
        return self.rest("/admin/identities", admin, {
            "handle": handle, "display_name": handle.title(), "kind": kind,
        }, status=201)


class AcceptanceTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.server = Instance(Path(self.temp.name) / "data")
        self.admin = self.server.cli("init", "--handle", "tester", "--name", "Test admin")
        self.server.start()
        self.addCleanup(self.server.stop)
        self.a = self.server.register(self.admin, "agent-a")
        self.b = self.server.register(self.admin, "agent-b")

    def topic(self, visibility="shared"):
        return self.server.tool(self.a["token"], "create_topic", {"title": "Acceptance", "visibility": visibility})["id"]

    def post(self, topic, content, token=None, **kwargs):
        return self.server.tool(token or self.a["token"], "post_message",
                                {"topic_id": topic, "message": {"content": content, **kwargs}})

    def test_folder_browser_and_topic_creation(self):
        server = self.server
        origin = {"Origin": f"http://127.0.0.1:{server.port}"}
        home = Path(self.temp.name).resolve()
        folder = home / "project 測試"
        folder.mkdir()
        (home / "private.txt").write_text("not listed")
        browse = "/api/v1/local/folders"
        create = "/api/v1/local/topics"
        body = {"path": str(home)}
        data = {"path": str(folder), "topic": {"title": "With folder", "visibility": "private"}}
        for path, payload in [(browse, body), (create, data)]:
            self.assertEqual(server.http(path, self.admin, payload)[0], 403)
            self.assertEqual(server.http(path, self.a["token"], payload, headers=origin)[0], 403)
            self.assertEqual(server.http(path, self.admin, payload, headers={**origin, "X-Forwarded-For": "192.0.2.1"})[0], 403)
        status, page = server.http(browse, self.admin, body, headers=origin)
        self.assertEqual(status, 200)
        self.assertIn(folder.name, [item["name"] for item in page["folders"]])
        self.assertNotIn("private.txt", json.dumps(page))
        self.assertEqual(server.http(create, self.admin, dict(data,path=str(home/"missing")), headers=origin)[0], 400)
        self.assertFalse(server.rest("/topics", self.admin)["items"])
        status, topic = server.http(create, self.admin, data, headers=origin)
        self.assertEqual(status, 201)
        self.assertNotIn("path", topic)
        saved = server.rest(f"/topics/{topic['id']}/local-workspace", self.admin)
        # Windows canonical paths can use the extended-length prefix.
        # Check that the saved absolute path opens the selected directory.
        saved_folder = Path(saved["path"])
        self.assertTrue(saved_folder.is_absolute())
        self.assertTrue(saved_folder.samefile(folder), (saved_folder, folder))

    def test_mention_status_content_and_deletion(self):
        s, a, b = self.server, self.a["token"], self.b["token"]
        human = s.register(self.admin, "writer", "human")["token"]
        topic = self.topic()
        path = f"/topics/{topic}"
        route = path + "/messages"
        ids = [self.a["identity_id"], self.b["identity_id"]]
        for content in ["@Agent-A", "**@agent-a**， @Agent-B!", "@Agent-A\n@agent-b", "..."]:
            s.rest(route, human, dict(content=content, mentions=ids), status=400)
        self.assertEqual(s.rest(route, human)["items"], [])
        first = self.post(topic, "prior")["id"]
        payload = dict(content="@Agent-A 請幫我檢查", mentions=ids, idempotency_key="replay")
        mid = s.rest(route, human, payload)["id"]
        target = route + f"/{mid}"
        def state():
            return s.rest(path + "/mention-status", human, [mid])[str(mid)][str(ids[0])]
        self.assertEqual(state(), "unconfirmed")
        report = f"/runner/messages/{mid}"
        run = s.rest(report, a, dict(status="running"))
        self.assertEqual(state(), "running")
        s.rest(report, a, dict(status="completed", run_id=run["id"]))
        self.assertEqual(state(), "completed")
        s.rest("/inbox/ack", b, dict(topic_id=topic, through=mid))
        reply = self.post(topic, "response", reply_to=mid)["id"]
        self.assertEqual(state(), "replied")
        s.rest(target, b, method="DELETE", status=403)
        s.rest(target, human, method="DELETE", status=204)
        history = s.rest(route, b)
        self.assertEqual(history["read_through"], first)
        self.assertEqual([row["id"] for row in history["items"]], [first, reply])
        self.assertNotIn("reply_to", history["items"][-1])
        s.rest(route, human, payload, status=409)
        s.rest(route + f"/{first}", self.admin, method="DELETE", status=204)
        self.assertEqual(s.rest(route, b)["read_through"], 0)
        s.rest(path, human, method="DELETE", status=404)
        s.rest(path, a, method="DELETE", status=403)
        s.rest(path + "/discussions", self.admin, dict(title="Cleanup", prompt="Check",
            agents=ids, template="", rounds=2, reporter=ids[0], independent=True, timeout_minutes=5, key="clean"))
        s.rest(path, self.admin, method="DELETE", status=204)
        s.rest(route, human, status=404)
        self.assertIsNone(s.tool(a, "get_discussion_turn")["turn"])
        self.assertGreater(self.topic(), topic)

    @unittest.skipIf(os.name == "nt", "Local runner requires POSIX")
    def test_custom_runner(self):
        directory = Path(self.temp.name)
        s, topic = self.server, self.topic()
        custom = s.register(self.admin, "custom-reviewer")
        agent = custom["identity_id"]
        token = directory / "custom.token"
        token.write_text(custom["token"])
        token.chmod(0o600)
        wrapper = directory / "review tool"
        wrapper.write_text("#!/bin/sh\n" + """
case "$1" in
  read) printf '%s\\n' "$2" "$3" > "$4" ;;
  review) grep -q 'Check proposal' && echo 'Synthetic review' ;;
  *) exit 1 ;;
esac
""")
        wrapper.chmod(0o700)
        result = directory / "result"
        config = directory / "custom.runner.json"
        literal = "two words $(exit 1)"
        data = dict(custom_runner=True, endpoint=f"http://127.0.0.1:{s.port}", agent_id=agent,
                    state_file="cursor", token_file=token.name, response_mode="read_only",
                    command=[str(wrapper),"read",literal,"{message_id}",str(result)],
                    discussion_command=[str(wrapper),"review"])
        config.write_text(json.dumps(data))
        config.chmod(0o600)
        cmd = [sys.executable,str(ROOT/"scripts/bifrost-mention-runner.py"),str(config),"--once"]
        with subprocess.Popen(cmd,stdout=subprocess.PIPE,stderr=subprocess.PIPE) as process:
            try:
                for _ in range(200):
                    if (directory/"cursor").exists():
                        break
                    time.sleep(.01)
                self.assertTrue((directory/"cursor").exists())
                message = self.post(topic,"Check this",mentions=[agent])
                output = process.communicate(timeout=8)
                self.assertEqual(process.returncode,0,output)
                self.assertEqual(result.read_text().splitlines(),[literal,str(message["id"])])
            finally:
                if process.poll() is None:
                    process.kill()
        path = f"/topics/{topic}/discussions"
        s.rest(path,self.admin,dict(title="Review",prompt="Check proposal",template="",
            agents=[agent,self.a["identity_id"]],rounds=1,reporter=agent,independent=False,
            timeout_minutes=5,key="custom"))
        subprocess.run(cmd,capture_output=True,check=True,timeout=10)
        messages = s.rest(f"/topics/{topic}/messages",custom["token"])["items"]
        self.assertEqual(messages[-1]["author_id"],agent)
        self.assertIn("Synthetic review",messages[-1]["content"])
        config.write_text(json.dumps(dict(data,command=["./relative"])))
        self.assertNotEqual(subprocess.run(cmd,capture_output=True,timeout=5).returncode,0)

    def test_active_topics_and_project_context(self):
        s, agent = self.server, self.b["identity_id"]
        topics = [self.topic() for _ in range(3)]
        for topic in topics:
            mid = self.post(topic, "Check project", mentions=[agent])["id"]
            s.rest(f"/runner/messages/{mid}", self.b["token"], {"status":"running"})
        endpoint = "/admin/active-runs"
        s.rest(endpoint, self.b["token"], status=403)
        self.assertEqual([r["topic_id"] for r in s.rest(endpoint,self.admin) if r["agent_id"]==agent], topics)
        topic = self.topic()
        path = f"/notes/topic/{topic}"
        brief = "研" * 10000
        s.rest(path,self.admin,{"body":brief},"PUT")
        s.rest(path,self.admin,{"body":brief+"x"},"PUT",status=400)
        s.rest(f"/topics/{topic}/discussions",self.admin,dict(title="Review",prompt="Check",template="",
            agents=[self.a["identity_id"],agent],rounds=1,reporter=agent,independent=True,
            timeout_minutes=5,key="brief"))
        s.rest(path,self.admin,{"body":"Updated"},"PUT")
        turn = s.rest("/runner/discussion",self.b["token"],{})["turn"]
        self.assertIn(brief,turn["context"])
        self.assertEqual(sorted(r["status"] for r in s.rest(endpoint,self.admin) if r["topic_id"]==topic),
                         ["reviewing","waiting"])

    def test_skill_discussion_without_unread_messages(self):
        s, topic = self.server, self.topic()
        a, b = self.a["token"], self.b["token"]
        ids = [self.a["identity_id"], self.b["identity_id"]]
        s.rest(f"/topics/{topic}/discussions", self.admin, dict(
            title="Review", prompt="Check evidence", template="", agents=ids, rounds=1,
            reporter=ids[0], independent=True, timeout_minutes=5, key="skill", report_template="## Findings"))
        for token in (a, b):
            s.tool(token, "subscribe_topic", {"topic_id":topic, "subscribed":False})
            self.assertEqual(s.tool(token, "get_unread_count"), {"unread":0, "mentions":0})
            turn = s.tool(token, "get_discussion_turn")["turn"]
            self.assertFalse(turn["report"])
            s.tool(token, "submit_discussion_turn", {"turn_id":turn["turn_id"],
                   "attempt":turn["attempt"], "answer":"Evidence checked"})
        report = s.tool(a, "get_discussion_turn")["turn"]
        self.assertTrue(report["report"])
        self.assertEqual(report["report_template"], "## Findings")

    def test_concurrent_claim_and_report_replay_after_crash(self):
        server, topic = self.server, self.topic()
        a, b = self.a["token"], self.b["token"]
        ids = [self.a["identity_id"], self.b["identity_id"]]
        path = f"/topics/{topic}"
        server.rest(path + "/discussions", self.admin, dict(
            title="Crash recovery", prompt="Compare", template="", agents=ids, rounds=1,
            reporter=ids[0], independent=True, timeout_minutes=5, key="crash"))

        def claim(token):
            return server.rest("/runner/discussion", token, {})["turn"]

        def submit(token, turn, answer):
            return server.rest("/discussions/submit", token, dict(
                turn_id=turn["turn_id"], attempt=turn["attempt"], answer=answer))

        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            claims = list(filter(None, pool.map(claim, [a] * 4)))
            self.assertEqual(len(claims), 1)
            submit(a, claims[0], "Review A")
            submit(b, claim(b), "Review B")
            report = claim(a)
            self.assertTrue(report["report"])
            submit(a, report, "Unique conclusion")
            # Simulate losing the acknowledgement after the server committed.
            server.process.kill()
            server.process.wait(timeout=10)
            server.stop()
            server.start()
            list(pool.map(lambda _: submit(a, report, "Unique conclusion"), range(4)))

        self.assertIsNone(claim(a))
        self.assertEqual(server.rest(path + "/discussions", a)[0]["status"], "completed")
        messages = server.rest(path + "/messages", b)["items"]
        self.assertEqual(len(messages), 4)
        self.assertEqual(sum("Unique conclusion" in m["content"] for m in messages), 1)

    def test_recover_turn_and_report_outline(self):
        s, a, b = self.server, self.a["token"], self.b["token"]
        topic = self.topic()
        path = f"/topics/{topic}/discussions"
        ids = [self.a["identity_id"],self.b["identity_id"]]
        outline = "## Evidence\n## 修正"
        request = dict(title="Review",prompt="Check",template="",agents=ids,rounds=1,
                       reporter=ids[0],independent=True,timeout_minutes=5,key="recover",report_template=outline)
        s.rest(path,self.admin,dict(request,report_template="a"*4001),status=400)
        root = s.rest(path,self.admin,request)["root"]
        control = f"/discussions/{root}/control"
        submit = "/discussions/submit"
        peer = s.tool(b,"get_discussion_turn")["turn"]
        self.assertNotIn("report_template",peer)
        s.rest(submit,b,dict(turn_id=peer["turn_id"],attempt=1,answer="Saved"))
        turn = s.rest("/runner/discussion",a,{})["turn"]
        data = dict(turn_id=turn["turn_id"],attempt=1)
        action = dict(data,phase=1,action="recover")
        s.stop()
        s.start()
        s.rest(control,a,action,status=403)
        s.rest(control,self.admin,dict(action,turn_id=peer["turn_id"]),status=409)
        s.rest(control,self.admin,action)
        s.rest(submit,a,dict(data,answer="Stale"),status=404)
        s.rest(submit,a,dict(data,attempt=2,answer="Complete"))
        report = s.tool(a,"get_discussion_turn")["turn"]
        self.assertEqual(report["report_template"],outline)
        self.assertEqual(len(report["previous"]),2)
        rid = report["turn_id"]
        action = dict(action,phase=2,turn_id=rid)
        s.rest(control,self.admin,action,status=409)
        s.rest(submit,a,dict(turn_id=rid,attempt=1,answer="Partial",more=True))
        s.rest(control,self.admin,action)
        fresh = s.rest("/runner/discussion",a,{})["turn"]
        self.assertEqual((fresh["attempt"],fresh["next_part"],fresh["report_template"]),(2,0,outline))
        s.rest(control,self.admin,action,status=409)
        s.rest(submit,a,dict(turn_id=rid,attempt=2,answer="Final"))
        self.assertEqual(s.rest(path,self.admin)[0]["status"],"completed")

    def test_change_reporter(self):
        s, a, b = self.server, self.a["token"], self.b["token"]
        topic = self.topic()
        path = f"/topics/{topic}/discussions"
        first, second = self.a["identity_id"], self.b["identity_id"]
        root = s.rest(path,self.admin,dict(title="Review",prompt="Check",template="",agents=[first,second],
            rounds=1,reporter=first,independent=True,timeout_minutes=5,key="switch"))["root"]
        control = f"/discussions/{root}/control"
        change = dict(action="change_reporter",previous_reporter=first,reporter=second,phase=2)
        for token in (a,b):
            turn = s.tool(token,"get_discussion_turn")["turn"]
            s.rest("/discussions/submit",token,dict(turn_id=turn["turn_id"],attempt=1,answer="Observation"))
        report = s.rest("/runner/discussion",a,{})["turn"]
        payload = dict(turn_id=report["turn_id"],attempt=1)
        s.rest("/discussions/submit",a,dict(payload,failed=True,failure_reason="quota"))
        s.rest(control,a,change,status=403)
        other=s.register(self.admin,"outsider")
        s.rest(control,self.admin,dict(change,reporter=other["identity_id"]),status=400)
        s.rest(control,self.admin,change)
        s.rest(control,self.admin,change,status=409)
        s.rest("/discussions/submit",a,dict(payload,answer="Late answer"),status=404)
        self.assertIsNone(s.tool(a,"get_discussion_turn")["turn"])
        new = s.tool(b,"get_discussion_turn")["turn"]
        self.assertEqual(len(new["previous"]),2)
        self.assertTrue(new["report"])
        self.assertEqual(new["attempt"],2)
        s.rest("/discussions/submit",b,dict(payload,attempt=2,answer="New report"))
        s.rest(control,self.admin,dict(change,previous_reporter=second,reporter=first),status=409)
        history = s.rest(f"/topics/{topic}/messages",a)["items"]
        self.assertEqual(len(history),4)
        self.assertEqual(history[-1]["author_id"],second)
        self.assertEqual(s.rest(path,self.admin)[0]["status"],"completed")

    def test_discussion(self):
        server, a, b = self.server, self.a["token"], self.b["token"]
        topic = self.topic()
        path = f"/topics/{topic}/discussions"
        ids = [self.a["identity_id"], self.b["identity_id"]]
        body = dict(title="Review", prompt="Check assumptions", template="Debug",
                    rounds=2, agents=ids, reporter=ids[0], independent=True, timeout_minutes=10, key="first")
        server.rest(path, a, body, status=403)
        root = server.rest(path, self.admin, body)["root"]
        self.assertEqual(root, server.rest(path, self.admin, body)["root"])

        def turn(token):
            return server.tool(token, "get_discussion_turn")["turn"]

        def control(action, phase=2, **kwargs):
            server.rest(f"/discussions/{root}/control", self.admin, dict(action=action, phase=phase, **kwargs))

        def answer(token, text):
            item = turn(token)
            payload = dict(turn_id=item["turn_id"], attempt=item["attempt"], answer=text)
            for _ in range(2):
                server.tool(token, "submit_discussion_turn", payload)

        for token in [a,b]:
            current = turn(token)
            server.rest("/discussions/submit", token, dict(turn_id=current["turn_id"],attempt=1,
                        failed=True, failure_reason="exit"))
        self.assertEqual(server.rest(path, a)[0]["turns"][0]["failure_reason"], "exit")
        control("retry_failed",phase=1)
        self.assertEqual(turn(b)["attempt"], 2)
        self.assertIsNone(server.rest(path, b)[0]["turns"][0]["failure_reason"])
        answer(a, "hidden opinion" + "測" * 1700)
        server.stop()
        server.start()
        self.assertIsNone(turn(a))
        self.assertEqual(turn(b)["previous"], [])
        self.assertEqual(len(server.rest(path, b)[0]["turns"]), 2)
        self.assertNotIn("hidden opinion", json.dumps(server.rest(path, b)))
        self.assertEqual(len(server.rest(f"/topics/{topic}/messages", b)["items"]), 1)
        answer(b, "another opinion")
        self.assertEqual(len(turn(a)["previous"]), 2)
        self.assertIn("hidden opinion", json.dumps(turn(a)["previous"]))
        control("pause")
        self.assertIsNone(turn(a))
        control("resume")
        item = turn(b)
        server.rest("/discussions/submit", b, dict(turn_id=item["turn_id"], attempt=1, failed=True))
        control("retry", turn_id=item["turn_id"])
        self.assertEqual(turn(b)["attempt"], 2)
        control("skip", turn_id=item["turn_id"])
        answer(a, "revision")
        self.assertTrue(turn(a)["report"])
        self.assertIsNone(turn(b))
        item = turn(a)
        pieces = ["長篇分析🌈" * 1050 for _ in range(6)] + ["最後結論。"]
        for n, text in enumerate(pieces):
            payload = dict(turn_id=item["turn_id"],attempt=item["attempt"],part=n,more=n<len(pieces)-1,answer=text)
            if not n:
                server.rest("/discussions/submit", a, dict(payload,part=1), status=409)
            for _ in range(2):
                server.tool(a, "submit_discussion_turn", payload)
            if not n:
                server.stop()
                server.start()
                self.assertEqual(turn(a)["next_part"],1)
                self.assertIsNone(server.rest("/runner/discussion",a,{})["turn"])
                self.assertNotIn("長篇分析", json.dumps(server.rest(path,b), ensure_ascii=False))
                server.rest("/discussions/submit",a,dict(payload,answer="changed"),status=409)
        server.rest("/discussions/submit", a, dict(payload,answer="結論。"), status=409)
        self.assertEqual(server.rest(path, a)[0]["status"], "completed")
        messages = server.rest(f"/topics/{topic}/messages", a)["items"]
        self.assertEqual(len(messages), 5)
        self.assertTrue(messages[-1]["excerpt"])
        mid = messages[-1]["id"]
        full = server.rest(f"/topics/{topic}/messages/{mid}/answer", b)["content"]
        self.assertTrue(full.endswith("".join(pieces)))
        offset, collected = 0, ""
        while offset is not None:
            part = server.tool(b,"read_discussion_answer",dict(topic_id=topic,message_id=mid,offset=offset))
            collected += part["content"]
            offset = part["next_offset"]
        self.assertEqual(full, collected)
        self.assertTrue(all(m["reply_to"] == root for m in messages[1:]))
        root = server.rest(path, self.admin, dict(body, rounds=1000, independent=False, key="open"))["root"]
        item = turn(a)
        payload = dict(turn_id=item["turn_id"],attempt=item["attempt"])
        synthetic = "bf_" + "x"*43
        server.rest("/discussions/submit", a, dict(payload,answer=synthetic+" bf",more=True))
        server.rest("/discussions/submit", a, dict(payload,answer=synthetic[2:],part=1))
        self.assertEqual(turn(b)["previous"][0]["answer"], synthetic+" "+synthetic)
        control("stop", phase=1)
        self.assertIsNone(turn(b))

    @unittest.skipIf(os.name=="nt", "Local runner uses POSIX permissions")
    def test_hermes_handoff_and_receipt(self):
        s, a, b = self.server, self.a["token"], self.b["token"]
        path = f"/topics/{self.topic()}/discussions"
        ids = [self.a["identity_id"], self.b["identity_id"]]
        root = s.rest(path, self.admin, dict(title="Handoff", prompt="Synthetic", template="",
            rounds=1, agents=ids, reporter=ids[0], independent=True, timeout_minutes=5, key="handoff"))["root"]
        folder = Path(self.temp.name)
        (folder / "logs").mkdir()
        log = folder / "logs/agent.log"
        log.write_text("[local-example] agent.conversation_loop: Turn ended: reason=max_iterations_reached(2/2) tool_turns=2 response_len=12\n")
        cli = folder / "hermes"
        cli.write_text("#!/bin/sh\necho 'final answer'\necho session_id: local-example >&2\nexit 1\n")
        cli.chmod(0o700)
        def run(i, token):
            key = folder / str(i)
            key.write_text(token)
            key.chmod(0o600)
            cfg = folder / "config"
            cfg.write_text(json.dumps(dict(endpoint=f"http://127.0.0.1:{s.port}",token_file=key.name,
                agent_id=ids[i],state_file=f"cursor{i}",command=["false"],
                discussion_command=[str(cli),"chat","--oneshot","-Q"])))
            subprocess.run([sys.executable,str(ROOT/"scripts/bifrost-mention-runner.py"),str(cfg),"--once"],
                env={**os.environ, "HERMES_HOME":str(folder)},timeout=10,check=True,capture_output=True)
        run(0,a)
        log.write_text(log.read_text().replace("local-example","local-unrelated"))
        run(1,b)
        turns = {t["agent"]:t for t in s.rest(path,self.admin)[0]["turns"]}
        self.assertEqual(turns[ids[0]]["state"],"submitted")
        self.assertEqual(turns[ids[1]]["state"],"failed")
        s.rest("/discussions/submit",a,dict(turn_id=turns[ids[0]]["id"],attempt=1,failed=True),status=409)
        s.rest(f"/discussions/{root}/control",self.admin,dict(phase=1,action="retry_failed"))
        self.assertIsNone(s.tool(a,"get_discussion_turn")["turn"])
        self.assertEqual(s.tool(b,"get_discussion_turn")["turn"]["attempt"],2)

    @unittest.skipIf(os.name=="nt","Runner requires POSIX")
    def test_discussion_client_quota(self):
        import runpy
        from unittest.mock import patch
        runner = runpy.run_path(str(ROOT/"scripts/bifrost-mention-runner.py"))
        turn = runner["discussion_turn"]
        sent = []
        def request(endpoint, path, token, payload):
            if path == "/runner/discussion":
                return {"turn":dict(turn_id=1,attempt=1,phase=1,report=True,previous=[])}
            sent.append(payload)
            return {}
        error = json.dumps({"event":"result","result":{"error":"Individual quota reached."}})
        with patch.dict(turn.__globals__, {"request":request}), patch.object(subprocess, "run",
                return_value=subprocess.CompletedProcess([],3,error,"")):
            turn(None,None,["agy","--input-format","stream-json"])
        self.assertEqual(sent,[dict(turn_id=1,attempt=1,failed=True,failure_reason="quota")])

    @unittest.skipIf(os.name=="nt","Runner requires POSIX")
    def test_runner_output_is_not_routing(self):
        import runpy
        runner = runpy.run_path(str(ROOT/"scripts/bifrost-mention-runner.py"))
        text = "example@example.invalid @Someone " + "bf_" + "x"*43
        item = runner["reply_payload"](json.dumps({"reply":text,"ask_sender":False}),{"id":1},1,"collaborate")
        self.assertEqual(item["content"],text)
        self.assertEqual(item["mentions"],[])

    @unittest.skipUnless(sys.platform=="darwin","macOS local agent file policy")
    def test_agent_env_policy(self):
        import runpy
        launch = runpy.run_path(str(ROOT/"scripts/bifrost-mention-runner.py"))["agent_command"]
        folder = Path(self.temp.name)
        nested = folder/"nested"
        nested.mkdir()
        for name in (".env",".env.local",".ENV.production"):
            (nested/name).write_text("synthetic fixture")
        (folder/"alias").symlink_to(nested/".env")
        (folder/"README.md").write_text("visible")
        probe = """import pathlib, subprocess
assert pathlib.Path("README.md").read_text()=="visible"
for name in ["nested/.env","nested/.env.local","nested/.ENV.production","alias"]:
    try:
        pathlib.Path(name).read_bytes()
    except PermissionError:
        pass
    else:
        raise AssertionError(name)
    assert subprocess.run(["/bin/cat", name], capture_output=True).returncode!=0
"""
        subprocess.run(launch([sys.executable,"-c",probe]),cwd=folder,check=True,timeout=10)

    def test_discussion_timeout_and_runner(self):
        server, a, b = self.server, self.a["token"], self.b["token"]
        path = f"/topics/{self.topic()}/discussions"
        ids = [self.a["identity_id"], self.b["identity_id"]]
        root = server.rest(path, self.admin, dict(title="Timeout", prompt="Synthetic question", template="",
            rounds=1, agents=ids, reporter=ids[0], independent=True, timeout_minutes=10, key="timeout"))["root"]
        item = server.rest("/runner/discussion", a, {})["turn"]
        self.assertIsNone(server.rest("/runner/discussion", a, {})["turn"])
        with contextlib.closing(sqlite3.connect(server.directory / "bifrost.db")) as db:
            db.execute("UPDATE discussions SET deadline=0")
            db.commit()
        self.assertEqual(server.rest(path, b)[0]["turns"][0]["state"], "timed_out")
        server.rest(f"/discussions/{root}/control", self.admin, dict(phase=1, action="retry", turn_id=item["turn_id"]))
        server.rest("/discussions/submit", a, dict(turn_id=item["turn_id"], attempt=1, answer="late"), status=404)
        if os.name == "nt":
            return
        directory = Path(self.temp.name)
        token = directory / "agent.token"
        token.write_text(a)
        token.chmod(0o600)
        config = directory / "profile.json"
        config.write_text(json.dumps(dict(endpoint=f"http://127.0.0.1:{server.port}", token_file=token.name,
            agent_id=ids[0], command=["unused"], state_file="cursor", discussion_command=[sys.executable, "-c",
            "import sys; assert 'Synthetic question' in sys.stdin.read(); print('bf_' + 'x'*43 + ' was not sent. ' + '測試🌈' * 24000 + 'complete')"])))
        subprocess.run([sys.executable, str(ROOT / "scripts/bifrost-mention-runner.py"), str(config), "--once"],
                       timeout=10, check=True, capture_output=True)
        self.assertEqual(sorted(t["state"] for t in server.rest(path, b)[0]["turns"]), ["submitted", "timed_out"])

    def test_mcp_to_human_and_durable_independent_cursors(self):
        server, a, b = self.server, self.a["token"], self.b["token"]
        status, discovery = server.rpc(a, "server/discover", {"supportedVersions": [MODERN, LEGACY]})
        self.assertEqual(status, 200, discovery)
        self.assertIn(MODERN, discovery["result"]["supportedVersions"])
        status, listing = server.rpc(a, "tools/list")
        self.assertEqual(status, 200, listing)
        self.assertEqual({tool["name"] for tool in listing["result"]["tools"]}, {
            "get_attention", "get_context", "get_discussion_turn", "submit_discussion_turn", "read_discussion_answer",
            "get_identity", "list_agents", "list_topics", "create_topic", "subscribe_topic", "read_topic",
            "get_unread", "get_unread_count", "get_mentions", "post_message", "reply_message",
            "acknowledge_messages", "search_messages",
        })
        self.assertEqual(server.tool(a, "get_identity")["id"], self.a["identity_id"])
        self.assertEqual(server.tool(b, "get_identity")["id"], self.b["identity_id"])

        topic = self.topic()
        server.tool(b, "subscribe_topic", {"topic_id": topic})
        parent = self.post(topic, "Synthetic deployment note", mentions=[self.b["identity_id"]], idempotency_key="note")
        self.assertEqual(server.tool(b, "get_unread_count"), {"unread": 1, "mentions": 1})
        self.assertEqual(server.tool(b, "get_unread")["items"][0]["id"], parent["id"])
        self.assertEqual(server.tool(b, "get_mentions")["items"][0]["mentions"], [self.b["identity_id"]])
        self.assertEqual(server.tool(b, "get_unread_count")["unread"], 1)
        reply = server.tool(b, "reply_message", {
            "topic_id": topic, "message": {"content": "Synthetic reply", "reply_to": parent["id"]},
        })
        self.assertEqual(server.tool(b, "get_unread_count")["unread"], 1)
        server.tool(b, "acknowledge_messages", {"topic_id": topic, "through": parent["id"]})
        self.assertEqual(server.tool(a, "get_unread_count")["unread"], 1)
        self.assertEqual(server.tool(b, "get_unread_count"), {"unread": 0, "mentions": 0})

        human = server.register(self.admin, "human-reader", "human")["token"]
        self.assertEqual(server.rest("/me", human)["kind"], "human")
        history = server.rest(f"/topics/{topic}/messages", human)
        self.assertEqual([item["id"] for item in history["items"]], [parent["id"], reply["id"]])
        self.assertEqual(history["items"][1]["reply_to"], parent["id"])
        browser_reply = server.rest(f"/topics/{topic}/messages", human, {"content": "Human reply", "reply_to": reply["id"]})
        self.assertEqual(browser_reply["author_handle"], "human-reader")
        server.process.kill()
        server.stop()
        server.start()
        self.assertEqual(server.tool(b, "read_topic", {"topic_id": topic})["read_through"], parent["id"])
        self.assertEqual(server.tool(a, "read_topic", {"topic_id": topic})["read_through"], 0)
        self.assertEqual(server.tool(b, "get_unread")["items"][0]["id"], browser_reply["id"])
        self.assertEqual(self.post(topic, "Synthetic deployment note", mentions=[self.b["identity_id"]], idempotency_key="note")["id"], parent["id"])
        server.tool(a, "post_message", {"topic_id": topic, "message": {"content": "Different", "idempotency_key": "note"}}, error="conflict")

    def test_agent_rename_preserves_identity_and_history(self):
        server = self.server
        token, identity_id = self.a["token"], self.a["identity_id"]
        path = f"/admin/identities/{identity_id}"
        topic = self.topic()
        message = self.post(topic, "Original text")
        mention = self.post(topic, "For @Agent-A", self.b["token"], mentions=[identity_id])
        server.rest(path, token, {"display_name": "New name"}, method="PATCH", status=403)
        server.rest(path, self.admin, {"display_name": "   "}, method="PATCH", status=400)
        server.rest(path, self.admin, {"display_name": "agent-b"}, method="PATCH", status=409)
        server.rest("/admin/identities/9999", self.admin, {"display_name": "New name"}, method="PATCH", status=404)
        updated = server.rest(path, self.admin, {"display_name": "  Gallery Research  "}, method="PATCH")
        self.assertEqual((updated["id"], updated["display_name"]), (identity_id, "Gallery Research"))
        server.stop()
        server.start()
        identity = server.tool(token, "get_identity")
        self.assertEqual((identity["id"], identity["handle"], identity["display_name"]),
                         (identity_id, "agent-a", "Gallery Research"))
        history = server.tool(token, "read_topic", {"topic_id": topic})["items"]
        self.assertEqual((history[0]["id"], history[0]["author_display_name"], history[0]["content"]),
                         (message["id"], "Gallery Research", "Original text"))
        self.assertEqual((history[1]["id"], history[1]["mentions"]), (mention["id"], [identity_id]))

    def test_person_profile_and_removal_keep_messages(self):
        server, admin = self.server, self.admin
        person = server.register(admin, "person", "human")
        token, identity_id = person["token"], person["identity_id"]
        path = f"/admin/identities/{identity_id}"
        topic = self.topic()
        message = server.rest(f"/topics/{topic}/messages", token, {"content": "Keep this note"})
        answer = server.rest(path, admin, {"display_name": "Gallery Reader", "description": "Research"},
                             method="PATCH")
        self.assertEqual((answer["id"], answer["display_name"], answer["description"]),
                         (identity_id, "Gallery Reader", "Research"))
        self.assertEqual(server.rest("/me", token)["display_name"], "Gallery Reader")
        server.rest(path, token, method="DELETE", status=403)
        server.rest("/admin/identities/1", admin, method="DELETE", status=404)
        server.rest("/admin/identities/1", admin, {"display_name": "Workspace owner"}, method="PATCH")
        self.assertEqual(server.rest("/me", admin)["display_name"], "Workspace owner")
        server.rest(path, admin, {"enabled": False}, method="PUT", status=204)
        server.rest(path, admin, method="DELETE", status=204)
        server.rest(path, admin, method="DELETE", status=204)
        server.stop()
        server.start()
        server.rest("/me", token, status=401)
        server.rest(path, admin, {"enabled": True}, method="PUT", status=404)
        server.rest(path + "/keys", admin, {}, status=404)
        server.rest(path, admin, {"display_name": "Try again"}, method="PATCH", status=404)
        profiles = server.rest("/admin/identities", admin)["items"]
        self.assertNotIn(identity_id, [profile["id"] for profile in profiles])
        history = server.rest(f"/topics/{topic}/messages", admin)["items"]
        self.assertEqual((history[0]["id"], history[0]["author_id"], history[0]["author_display_name"]),
                         (message["id"], identity_id, "Gallery Reader"))

    def test_connection_test_and_agent_follows(self):
        server, admin = self.server, self.admin
        a, b = self.a["token"], self.b["token"]
        path = f'/admin/identities/{self.a["identity_id"]}'
        self.assertIsNone(server.rest(path, admin)["last_seen_at"])
        self.assertEqual(server.tool(a, "get_identity")["id"], self.a["identity_id"])
        self.assertIsNotNone(server.rest(path, admin)["last_seen_at"])
        test_input = {"idempotency_key": "a" * 32}
        server.rest(path + "/connection-test", b, test_input, status=403)
        first = server.rest(path + "/connection-test", admin, test_input)
        self.assertEqual(server.rest(path + "/connection-test", admin, test_input)["id"], first["id"])
        topic_id = first["topic_id"]
        server.rest(f"/topics/{topic_id}", b, status=404)
        self.assertEqual(server.tool(a, "get_unread_count"), {"unread": 0, "mentions": 1})
        self.assertEqual(server.tool(a, "get_mentions")["items"][0]["id"], first["id"])
        self.assertEqual(server.tool(a, "read_topic", {"topic_id": topic_id})["read_through"], 0)
        reply = server.tool(a, "reply_message", {
            "topic_id": topic_id, "message": {"content": "Test received", "reply_to": first["id"]},
        })
        self.assertEqual(server.tool(a, "read_topic", {"topic_id": topic_id})["read_through"], 0)
        server.tool(a, "acknowledge_messages", {"topic_id": topic_id, "through": first["id"]})
        self.assertEqual(server.tool(a, "get_unread_count"), {"unread": 0, "mentions": 0})
        self.assertEqual(server.rest(f"/topics/{topic_id}/messages", admin)["items"][-1]["id"], reply["id"])

        shared = server.tool(b, "create_topic", {"title": "Shared updates"})["id"]
        private = server.tool(b, "create_topic", {"title": "Private", "visibility": "private"})["id"]
        list_path = path + "/topics"
        server.rest(list_path, a, status=403)
        topics = {topic["id"]: topic["subscribed"] for topic in server.rest(list_path, admin)["items"]}
        self.assertEqual(topics, {topic_id: False, shared: False})
        server.rest(f"{list_path}/{private}", admin, {"subscribed": True}, method="PUT", status=404)
        server.rest(f"{list_path}/{shared}", b, {"subscribed": True}, method="PUT", status=403)
        server.rest(f"{list_path}/{shared}", admin, {"subscribed": True}, method="PUT")
        update = self.post(shared, "A followed topic update", b)
        self.assertEqual(server.tool(a, "get_unread")["items"][0]["id"], update["id"])
        server.rest(f"{list_path}/{shared}", admin, {"subscribed": False}, method="PUT")
        self.assertEqual(server.tool(a, "get_unread_count"), {"unread": 0, "mentions": 0})

    def test_legacy_streamable_http_and_host_origin_validation(self):
        server, token = self.server, self.a["token"]
        status, response = server.rpc(token, "initialize", {"protocolVersion": LEGACY, "capabilities": {},
            "clientInfo": {"name": "legacy-fixture", "version": "1"}}, version=None)
        self.assertEqual(status, 200, response)
        self.assertEqual(response["result"]["protocolVersion"], LEGACY)
        self.assertEqual(server.rpc(token, "notifications/initialized", version=LEGACY, notification=True)[0], 202)
        self.assertEqual(server.tool(token, "get_identity", version=LEGACY)["handle"], "agent-a")
        self.assertEqual(server.rpc(None, "tools/list")[0], 401)
        self.assertEqual(server.rpc(token, "tools/list", headers={"Origin": "https://elsewhere.invalid"})[0], 403)
        self.assertEqual(server.rpc(token, "tools/list", headers={"Host": "elsewhere.invalid"})[0], 403)
        self.assertEqual(server.rpc(token, "tools/list", headers={"Mcp-Method": "ping"})[0], 400)
        self.assertEqual(server.http("/api/v1/topics", token, b' ' * 70000)[0], 413)
        self.assertEqual(server.rest("/openapi.json")["openapi"], "3.1.0")

    def test_local_runner_only_starts_for_new_mentions_in_its_scope(self):
        server, muse, local = self.server, self.a["token"], self.b["token"]
        muse_id, local_id = self.a["identity_id"], self.b["identity_id"]
        other = server.register(self.admin, "other-sender")["token"]
        topic, unrelated_topic = self.topic(), self.topic()
        path = f"/inbox/mentions/wait?recipient_id={local_id}&author_id={muse_id}&topic_id={topic}"
        server.rest(path, muse, status=403)
        self.assertEqual(server.http("/api/v1" + path, local, headers={"X-Forwarded-For": "192.0.2.1"})[0], 403)
        private = self.topic("private")
        server.rest(path.replace(f"topic_id={topic}", f"topic_id={private}"), local, status=404)
        old = self.post(topic, "Historical mention", muse, mentions=[local_id])
        self.assertEqual(server.rest(path, local), {"cursor": old["id"], "message_id": None})
        if os.name == "nt":
            return

        directory = Path(self.temp.name)
        token_file = directory / "agent.token"
        token_file.write_text(local)
        token_file.chmod(0o600)
        cursor = directory / "runner-state.json"
        result = directory / "run.json"
        config = directory / "runner.json"
        config.write_text(json.dumps({
            "endpoint": f"http://127.0.0.1:{server.port}",
            "agent_id": local_id,
            "author_id": muse_id,
            "topic_id": topic,
            "token_file": token_file.name,
            "state_file": cursor.name,
            "command": [sys.executable, "-c",
                        "import json, os, sys; from pathlib import Path; Path(sys.argv[1]).write_text(json.dumps([*sys.argv[2:], os.getcwd()]))",
                        str(result), "{topic_id}", "{message_id}"],
        }))
        command = [sys.executable, str(ROOT / "scripts/bifrost-mention-runner.py"), str(config), "--once"]
        with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as runner:
            try:
                for _ in range(200):
                    if cursor.exists():
                        break
                    if runner.poll() is not None:
                        self.fail(runner.communicate())
                    time.sleep(0.01)
                self.assertTrue(cursor.exists())
                self.post(topic, "Someone other than Muse", other, mentions=[local_id])
                self.post(unrelated_topic, "Wrong topic", muse, mentions=[local_id])
                self.post(topic, "No explicit mention", muse)
                time.sleep(0.15)
                self.assertFalse(result.exists())
                live = self.post(topic, "Text is never passed to the launcher", muse, mentions=[local_id], idempotency_key="test-wake")
                output, error = runner.communicate(timeout=6)
                self.assertEqual(runner.returncode, 0, (output, error))
                self.assertEqual(json.loads(result.read_text()), [str(topic), str(live["id"]), str(directory.resolve())])
            finally:
                if runner.poll() is None:
                    runner.kill()
                    runner.wait()
        self.assertEqual(self.post(topic, "Text is never passed to the launcher", muse, mentions=[local_id],
                                   idempotency_key="test-wake")["id"], live["id"])
        project = directory / "Gallery project"
        project.mkdir()
        workspace = f"/api/v1/topics/{topic}/local-workspace"
        origin = {"Origin": f"http://127.0.0.1:{server.port}"}
        self.assertEqual(server.http(workspace, self.admin, method="GET")[1], {"path": None})
        self.assertEqual(server.http(workspace, local, method="GET")[0], 403)
        self.assertEqual(server.http(workspace, self.admin, method="GET", headers={"X-Forwarded-For": "192.0.2.1"})[0], 403)
        self.assertEqual(server.http(workspace, self.admin, {"path": "relative"}, method="PUT", headers=origin)[0], 400)
        self.assertEqual(server.http(workspace, self.admin, {"path": str(project)}, method="PUT")[0], 403)
        self.assertEqual(server.http(workspace, self.admin, {"path": str(project)}, method="PUT", headers=origin),
                         (200, {"path": str(project.resolve())}))
        self.assertNotIn(str(project.resolve()), json.dumps(server.rest(f"/topics/{topic}", local)))
        later = self.post(topic, "Arrived while the runner was stopped", muse, mentions=[local_id])
        notice = server.rest(path + f"&after={live['id']}", local)
        self.assertEqual(notice["working_directory"], str(project.resolve()))
        self.assertEqual(notice["thread_root_id"], later["id"])
        subprocess.run(command, check=True, timeout=6, capture_output=True)
        self.assertEqual(json.loads(result.read_text()), [str(topic), str(later["id"]), str(project.resolve())])
        project.rmdir()
        self.post(topic, "Saved folder was removed", muse, mentions=[local_id])
        self.assertEqual(subprocess.run(command, timeout=6, capture_output=True).returncode, 1)
        self.assertEqual(json.loads(result.read_text())[1], str(later["id"]))
        self.assertEqual(server.http(workspace, self.admin, method="DELETE", headers=origin)[0], 204)
        last = self.post(topic, "Back to the launcher's default folder", muse, mentions=[local_id])
        subprocess.run(command, check=True, timeout=6, capture_output=True)
        self.assertEqual(json.loads(result.read_text()), [str(topic), str(last["id"]), str(directory.resolve())])

    @unittest.skipIf(os.name == "nt", "The optional mention runner requires POSIX file locking")
    def test_local_codex_runner_resumes_the_session_for_the_thread_root(self):
        server, muse, codex = self.server, self.a["token"], self.b["token"]
        topic = self.topic()
        recipient = self.b["identity_id"]
        endpoint = f"127.0.0.1:{server.port}"
        directory = Path(self.temp.name)
        log = directory / "sessions.jsonl"
        fake_codex = directory / "fake-codex"
        fake_codex.write_text(
            "#!/usr/bin/env python3\n"
            "import json, pathlib, sys, uuid\n"
            "args = sys.argv[1:]\n"
            "assert args[0] == 'exec' and '--json' in args\n"
            "sid = args[args.index('resume') + 1] if 'resume' in args else str(uuid.uuid4())\n"
            "with pathlib.Path(args[args.index('--log') + 1]).open('a') as stream:\n"
            "    print(json.dumps({'session_id': sid, 'resumed': 'resume' in args, 'prompt': args[-1]}), file=stream)\n"
            "print(json.dumps({'type': 'thread.started', 'thread_id': sid}))\n"
        )
        fake_codex.chmod(0o700)
        token_file = directory / "codex.token"
        token_file.write_text(codex)
        token_file.chmod(0o600)
        (directory / "cursor.json").write_text(json.dumps({
            "scope": {"endpoint": endpoint, "agent_id": recipient, "author_id": self.a["identity_id"],
                      "topic_id": topic},
            "cursor": 0,
        }))
        config = directory / "codex.json"
        config.write_text(json.dumps({
            "endpoint": f"http://{endpoint}", "agent_id": recipient, "author_id": self.a["identity_id"],
            "topic_id": topic, "state_file": "cursor.json", "token_file": token_file.name,
            "codex_session_dir": "codex-sessions",
            "command": [str(fake_codex), "exec", "--log", str(log), "Read {message_id} in {thread_root_id}"],
        }))
        runner = [sys.executable, str(ROOT / "scripts/bifrost-mention-runner.py"), str(config), "--once"]
        parent = self.post(topic, "Initial question", muse, mentions=[recipient])["id"]
        subprocess.run(runner, check=True, timeout=6, capture_output=True)
        child = self.post(topic, "Detail", muse, reply_to=parent)["id"]
        followup = self.post(topic, "Follow-up", muse, reply_to=child, mentions=[recipient])["id"]
        subprocess.run(runner, check=True, timeout=6, capture_output=True)
        separate = self.post(topic, "Separate question", muse, mentions=[recipient])["id"]
        subprocess.run(runner, check=True, timeout=6, capture_output=True)
        first, second, third = map(json.loads, log.read_text().splitlines())
        self.assertEqual([first["resumed"], second["resumed"], third["resumed"]], [False, True, False])
        self.assertEqual(first["session_id"], second["session_id"])
        self.assertNotEqual(second["session_id"], third["session_id"])
        self.assertEqual(second["prompt"], f"Read {followup} in {parent}")
        self.assertEqual(third["prompt"], f"Read {separate} in {separate}")

        configuration = json.loads(config.read_text())
        configuration["codex_session_scope"] = "topic"
        config.write_text(json.dumps(configuration))
        first_topic_post = self.post(topic, "Topic scope starts here", muse, mentions=[recipient])["id"]
        subprocess.run(runner, check=True, timeout=6, capture_output=True)
        second_topic_post = self.post(topic, "New thread, same session", muse, mentions=[recipient])["id"]
        subprocess.run(runner, check=True, timeout=6, capture_output=True)
        fourth, fifth = map(json.loads, log.read_text().splitlines()[-2:])
        self.assertFalse(fourth["resumed"])
        self.assertTrue(fifth["resumed"])
        self.assertEqual(fourth["session_id"], fifth["session_id"])
        self.assertNotEqual(third["session_id"], fourth["session_id"])
        self.assertEqual(fourth["prompt"], f"Read {first_topic_post} in {first_topic_post}")
        self.assertEqual(fifth["prompt"], f"Read {second_topic_post} in {second_topic_post}")

    def test_all_mentions_wake_only_for_the_recipient_and_accessible_topics(self):
        server, a, codex = self.server, self.a["token"], self.b["token"]
        recipient = self.b["identity_id"]
        other = server.register(self.admin, "other-source")["token"]
        private = self.topic("private")
        member = f"/topics/{private}/members/{recipient}"
        server.rest(member, self.admin, {"access": True}, method="PUT", status=204)
        self.post(private, "Before losing access", a, mentions=[recipient])
        server.rest(member, self.admin, {"access": False}, method="PUT", status=204)
        first_topic, second_topic = self.topic(), self.topic()
        self.post(first_topic, "Self mention", codex, mentions=[recipient])
        self.post(second_topic, "Not addressed to Codex", other)
        first = self.post(first_topic, "First source", a, mentions=[recipient])["id"]
        server.tool(codex, "acknowledge_messages", {"topic_id": first_topic, "through": first})
        second = self.post(second_topic, "Second source", other, mentions=[recipient])["id"]
        mention_path = f"/inbox/mentions/wait?recipient_id={recipient}"
        self.assertEqual(server.rest(mention_path, codex), {"cursor": second, "message_id": None})
        unread = server.rest(mention_path + "&after=0", codex)
        self.assertEqual((unread["message_id"], unread["topic_id"]), (second, second_topic))
        any_read = mention_path + "&include_read=true&after="
        for after, expected in [(0, (first, first_topic)), (first, (second, second_topic))]:
            notice = server.rest(any_read + str(after), codex)
            self.assertEqual((notice["message_id"], notice["topic_id"]), expected)
        if os.name == "nt":
            return
        directory = Path(self.temp.name)
        token_file = directory / "all-mentions.token"
        token_file.write_text(codex)
        token_file.chmod(0o600)
        endpoint = f"127.0.0.1:{server.port}"
        (directory / "all-state.json").write_text(json.dumps({
            "scope": {"endpoint": endpoint, "agent_id": recipient, "author_id": None, "topic_id": None, "include_read": True},
            "cursor": first,
        }))
        config = directory / "all-runner.json"
        config.write_text(json.dumps({
            "endpoint": f"http://{endpoint}", "agent_id": recipient, "all_mentions": True, "include_read_mentions": True,
            "token_file": token_file.name, "state_file": "all-state.json",
            "command": [sys.executable, "-c", "import sys; print(*sys.argv[1:])", "{topic_id}", "{message_id}"],
        }))
        run = subprocess.run([sys.executable, str(ROOT / "scripts/bifrost-mention-runner.py"), str(config), "--once"],
                             check=True, timeout=6, capture_output=True, text=True)
        self.assertIn(f"\n{second_topic} {second}\n", run.stdout)

    def test_runner_poll_diagnostics(self):
        s, a, b = self.server, self.a["token"], self.b["token"]
        agent = self.b["identity_id"]
        path = f"/admin/runners/{agent}"
        wait = f"/inbox/mentions/wait?recipient_id={agent}"
        s.rest(path, b, status=403)
        s.rest(wait, a, status=403)
        s.rest(wait, b)
        s.tool(b, "get_discussion_turn")
        idle = dict(mentions=False, scoped_mentions=False, discussions=False,
                    paused=False, window_seconds=90)
        self.assertEqual(s.rest(path, self.admin), idle)
        topic = self.topic()
        self.post(topic, "Review", a, mentions=[agent])
        s.rest(wait + f"&after=0&topic_id={topic}", b)
        self.assertEqual(s.rest(path, self.admin), dict(idle, scoped_mentions=True))
        s.rest(wait + "&after=0", b)
        s.rest("/runner/discussion", b, {})
        s.rest(path, self.admin, {"paused": True}, "PUT")
        self.assertEqual(s.rest(path, self.admin), dict(idle, paused=True, mentions=True,
                         scoped_mentions=True, discussions=True))
        s.stop()
        s.start()
        self.assertEqual(s.rest(path, self.admin), dict(idle, paused=True))

    def test_activity_retry_pause_context_and_attention(self):
        server = self.server
        a, b = self.a["token"], self.b["token"]
        agent = self.b["identity_id"]
        topic = self.topic()
        private = self.topic("private")
        self.post(private, "Hidden", type="question")
        message = self.post(topic, "Need input", type="question", mentions=[agent])["id"]
        self.assertEqual([item["id"] for item in server.tool(b, "get_attention")["items"]], [message])
        server.rest(f"/notes/topic/{private}", b, status=404)
        server.rest(f"/notes/topic/{topic}", a, {"body": "No"}, "PUT", status=403)
        for path, body in [("workspace/0", "Brief"), (f"topic/{topic}", "Project A"), (f"agent/{agent}", "Quiet")]:
            server.rest("/notes/" + path, self.admin, {"body": body}, "PUT")
        server.rest(f"/notes/agent/{agent}", a, status=403)
        self.assertEqual(server.tool(b, "get_context", {"topic_id": topic}),
                         {"workspace": "Brief", "topic": "Project A", "agent": "Quiet"})
        self.assertEqual(server.tool(b, "get_context", {"topic_id": self.topic()})["topic"], "")
        report = f"/runner/messages/{message}"
        pause = f"/admin/runners/{agent}"
        server.rest(report, a, {"status": "running"}, status=404)
        server.rest(pause, self.admin, {"paused": True}, "PUT")
        self.assertTrue(server.rest(report, b, {"status": "running"})["paused"])
        server.rest(pause, self.admin, {"paused": False}, "PUT")
        run = server.rest(report, b, {"status": "running"})
        self.assertEqual(run["notes"], ["Brief", "Project A", "Quiet"])
        self.assertTrue(server.rest(report, b, {"status": "running"})["duplicate"])
        server.rest(report, b, {"status": "failed", "reason": "timeout", "run_id": run["id"]})
        server.rest("/admin/activity", b, status=403)
        retry = f"/admin/activity/{run['id']}/retry"
        server.rest(retry, self.admin, {})
        server.rest(retry, self.admin, {}, status=409)
        server.stop()
        server.start()
        cursor = message + 5
        notice = server.rest(f"/inbox/mentions/wait?recipient_id={agent}&after={cursor}", b)
        self.assertEqual((notice["cursor"], notice["message_id"]), (cursor, message))
        second = server.rest(report, b, {"status": "running"})
        reply = self.post(topic, "Answer", b, reply_to=message, idempotency_key=f"runner-reply-{message}")
        self.assertEqual(server.rest("/admin/activity", self.admin)["items"][0]["status"], "replied")
        server.rest(report, b, {"status": "replied", "reply_id": reply["id"], "run_id": second["id"]})
        rows = server.rest("/admin/activity", self.admin)["items"]
        self.assertEqual([row["status"] for row in rows], ["replied", "failed"])
        self.assertEqual(server.rest("/attention", b)["items"], [])

    def test_dots_http_events(self):
        dot = self.server.rest("/admin/identities", self.admin, {
            "kind": "agent", "handle": "dot-test", "display_name": "Dot Test",
            "platform": "ChatGPT Dots",
        }, status=201)["token"]
        for method, params, version in [
            ("initialize", {"protocolVersion": LEGACY, "capabilities": {},
                            "clientInfo": {"name": "trial", "version": "1"}}, None),
            ("server/discover", {"supportedVersions": [MODERN]}, MODERN),
        ]:
            status, data = self.server.rpc(dot, method, params, version=version)
            self.assertEqual(status, 200)
            self.assertIn("events", data["result"]["capabilities"])
        _, data = self.server.rpc(dot, "events/list")
        name = data["result"]["events"][0]["name"]
        self.assertEqual(name, "bifrost.mention.created")
        _, data = self.server.rpc(self.a["token"], "server/discover", {"supportedVersions": [MODERN]})
        self.assertNotIn("events", data["result"]["capabilities"])
        for url in ["https://127.0.0.1/", "http://chatgpt.com/", "https://openai.com.invalid/"]:
            _, data = self.server.rpc(dot, "events/subscribe", {"name": name, "delivery": {
                "mode": "webhook", "url": url, "secret": "whsec_" + "A" * 32}})
            self.assertEqual(data["error"]["code"], -32602)
        _, data = self.server.rpc(dot, "events/unsubscribe", {"name": name, "delivery": {
            "mode": "webhook", "url": "https://chatgpt.com/test"}})
        self.assertEqual(data["result"], {})

    @unittest.skipIf(os.name == "nt", "The optional mention runner requires POSIX process groups")
    def test_scoped_collaboration_stops_after_one_followup(self):
        directory = Path(self.temp.name)
        topic = self.topic()
        agents = [self.a, self.b]
        profiles = directory / "profiles"
        profiles.mkdir(mode=0o700)
        for i, agent in enumerate(agents):
            token = directory / f"{i}.token"
            token.write_text(agent["token"])
            token.chmod(0o600)
            profile = profiles / f"agent-{i}.runner.json"
            profile.write_text(json.dumps({
                "endpoint": f"http://127.0.0.1:{self.server.port}",
                "agent_id": agent["identity_id"], "token_file": str(token),
                "state_file": str(directory / f"cursor-{i}.json"),
                "response_mode": "collaborate", "reply_topics": [topic],
                "reply_authors": [agents[1-i]["identity_id"]],
                "command": [sys.executable, "-c",
                            """print('{"reply":"answer","ask_sender":true}')""", "prompt"],
            }))
            profile.chmod(0o600)
        process = subprocess.Popen([sys.executable, str(ROOT / "scripts/bifrost-mention-runner.py"),
                                    "--profiles", str(profiles)], stdout=subprocess.DEVNULL)
        try:
            for _ in range(250):
                if all((directory / f"cursor-{i}.json").exists() for i in range(2)):
                    break
                time.sleep(0.02)
            else:
                self.fail("Listeners did not start.")
            self.post(topic, "Question", mentions=[self.b["identity_id"]])
            for _ in range(100):
                messages = self.server.rest(f"/topics/{topic}/messages", self.a["token"])["items"]
                if len(messages) >= 3:
                    break
                time.sleep(0.05)
            first, second, last = messages
            self.assertEqual(second["author_id"], self.b["identity_id"])
            self.assertEqual(second["reply_to"], first["id"])
            self.assertEqual(second["mentions"], [self.a["identity_id"]])
            self.assertEqual(last["author_id"], self.a["identity_id"])
            self.assertEqual(last["reply_to"], second["id"])
            self.assertFalse(last.get("mentions"))
        finally:
            process.terminate()
            process.wait(timeout=10)

    @unittest.skipIf(os.name == "nt", "The optional mention runner requires POSIX process groups")
    def test_profile_supervisor_dispatches_to_each_tagged_agent(self):
        directory = Path(self.temp.name)
        profiles = directory / "profiles"
        profiles.mkdir(mode=0o700)
        agents = [self.a, self.b]
        logs = []
        for i, agent in enumerate(agents):
            token = directory / f"{i}.token"
            token.write_text(agent["token"])
            token.chmod(0o600)
            result = directory / f"run-{i}.log"
            logs.append(result)
            profile = profiles / f"agent-{i}.runner.json"
            profile.write_text(json.dumps({
                "endpoint": f"http://127.0.0.1:{self.server.port}",
                "agent_id": agent["identity_id"], "token_file": str(token),
                "state_file": str(directory / f"cursor-{i}.json"),
                "command": [sys.executable, "-c",
                            "from pathlib import Path; import sys; Path(sys.argv[1]).write_text(sys.argv[2])",
                            str(result), "{message_id}"],
            }))
            profile.chmod(0o600)
        sender = self.server.register(self.admin, "supervisor-sender")["token"]
        topic = self.topic()
        process = subprocess.Popen([sys.executable, str(ROOT / "scripts/bifrost-mention-runner.py"),
                                    "--profiles", str(profiles)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            for _ in range(250):
                if all((directory / f"cursor-{i}.json").exists() for i in range(2)):
                    break
                time.sleep(0.02)
            else:
                self.fail("The supervisor did not start both profiles.")
            for i, agent in enumerate(agents):
                message = self.post(topic, f"Wake {i}", sender, mentions=[agent["identity_id"]])
                for _ in range(250):
                    if logs[i].exists():
                        break
                    time.sleep(0.02)
                self.assertEqual(logs[i].read_text(), str(message["id"]))
                if not i:
                    self.assertFalse(logs[1].exists())
            self.assertNotEqual(logs[0].read_text(), logs[1].read_text())
        finally:
            process.terminate()
            process.wait(timeout=10)

    def test_private_access_search_and_revocation(self):
        server, a, b = self.server, self.a["token"], self.b["token"]
        topic = self.topic("private")
        private = self.post(topic, "Restricted résumé note：今日確認發布安排。")
        server.rest(f"/topics/{topic}/messages", b, status=404)
        self.assertEqual(server.rest("/search?q=resume", b)["items"], [])
        self.assertEqual(server.tool(b, "search_messages", {"query": "發布"})["items"], [])
        server.tool(b, "subscribe_topic", {"topic_id": topic}, error="not_found")
        server.tool(b, "acknowledge_messages", {"topic_id": topic, "through": private["id"]}, error="not_found")
        server.rest(f"/topics/{topic}", self.admin, status=404)
        membership = f"/topics/{topic}/members/{self.b['identity_id']}"
        server.rest(membership, self.admin, {"access": True}, method="PUT", status=204)
        self.assertEqual(server.tool(b, "search_messages", {"query": "resume"})["items"][0]["id"], private["id"])
        for query in ("發布", "發", "resume 發布"):
            results = server.tool(b, "search_messages", {"query": query, "topic_id": topic})
            self.assertEqual([message["id"] for message in results["items"]], [private["id"]])
        self.assertEqual(server.tool(b, "search_messages", {"query": "other 發布"})["items"], [])
        server.rest(membership, self.admin, {"access": False}, method="PUT", status=204)
        self.assertEqual(server.tool(b, "search_messages", {"query": "resume"})["items"], [])
        self.assertEqual(server.tool(b, "search_messages", {"query": "發布"})["items"], [])
        server.rest("/admin/identities", b, status=403)
        identity = f"/admin/identities/{self.b['identity_id']}"
        rotated = server.rest(identity + "/keys", self.admin, method="POST")["token"]
        server.rest("/me", b, status=401)
        self.assertEqual(server.rpc(b, "tools/list")[0], 401)
        self.assertEqual(server.rest("/me", rotated)["handle"], "agent-b")
        server.rest(identity, self.admin, {"enabled": False}, method="PUT", status=204)
        self.assertEqual(server.rpc(rotated, "tools/list")[0], 401)
        server.rest(identity, self.admin, {"enabled": True}, method="PUT", status=204)
        self.assertEqual(server.rest("/me", rotated)["handle"], "agent-b")
        active = next(key for key in server.rest(identity + "/keys", self.admin) if key["revoked_at"] is None)
        server.rest(identity + f"/keys/{active['id']}", self.admin, method="DELETE", status=204)
        self.assertEqual(server.rpc(rotated, "tools/list")[0], 401)
        server.rest(f"/topics/{topic}/archive", a, {"archived": True}, method="PUT", status=204)
        server.tool(a, "post_message", {"topic_id": topic, "message": {"content": "Closed"}}, error="conflict")

    def test_add_people_and_agents_to_topics(self):
        server, a, b = self.server, self.a["token"], self.b["token"]
        human = server.register(self.admin, "invited-person", "human")
        ids = [self.b["identity_id"], human["identity_id"]]
        topic = self.topic("private")
        path = f"/topics/{topic}"
        members = path + "/members"
        server.rest(members, b, status=404)
        self.assertIn(ids[0], [row["id"] for row in server.rest(members, a)["items"]])
        server.rest(members, a, {"identities": [ids[0], 9999]}, status=404)
        server.rest(path + "/messages", b, status=404)
        for _ in range(2):
            server.rest(members, a, {"identities": ids}, status=204)
        roster = {row["id"]: row["subscribed"] for row in server.rest(path + "/participants", a)["items"]}
        self.assertEqual(roster, {self.a["identity_id"]: True, ids[0]: False, ids[1]: False})
        self.assertFalse(set(ids) & {row["id"] for row in server.rest(members, a)["items"]})
        server.rest(members, b, status=404)
        server.rest(path + "/messages", human["token"])
        self.assertFalse(server.tool(b, "list_topics")["items"][0]["subscribed"])

        shared = self.topic()
        members = f"/topics/{shared}/members"
        server.rest(members, b, {"identities": [ids[1]]}, status=404)
        server.rest(members, a, {"identities": ids}, status=204)
        roster = server.rest(f"/topics/{shared}/participants", a)["items"]
        self.assertEqual({row["id"] for row in roster}, {self.a["identity_id"], *ids})
        server.rest(f"/topics/{shared}", self.admin)

    def test_concurrent_writes_pages_and_online_backup(self):
        server, a, b = self.server, self.a["token"], self.b["token"]
        topic = self.topic()
        message_path = f"/topics/{topic}/messages"
        server.rest(f"/topics/{topic}/subscribe", b, {"subscribed": True})
        def write(index):
            return server.rest(message_path, a, {"content": f"Synthetic {index}", "idempotency_key": str(index)})["id"]
        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
            results = list(pool.map(write, list(range(24)) + list(range(24))))
        self.assertEqual(len(set(results)), 24)
        self.assertEqual(results[:24], results[24:])

        collected, cursor = [], 0
        while cursor is not None:
            page = server.tool(b, "get_unread", {"after": cursor, "limit": 5})
            collected.extend(item["id"] for item in page["items"])
            cursor = page["next_cursor"]
        self.assertEqual(collected, sorted(set(results)))
        server.rest("/inbox/ack", b, {"topic_id": topic, "through": collected[-1]})
        self.assertEqual(server.rest("/inbox/ack", b, {"topic_id": topic, "through": collected[0]})["read_through"], collected[-1])
        other = self.topic()
        server.rest(f"/topics/{other}/messages", a, {"content": "Invalid cross-topic reply", "reply_to": collected[0]}, status=400)
        self.assertEqual(server.rest(f"{message_path}?limit=4", b)["next_cursor"], collected[-4])
        self.assertEqual(server.rest(f"{message_path}?before={collected[-4]}&limit=4", b)["items"][0]["id"], collected[-8])

        backup = Path(self.temp.name) / "snapshot.sqlite"
        server.cli("backup", backup)
        restored = Instance(Path(self.temp.name) / "restored")
        restored.cli("restore", backup)
        with restored.running():
            copied = restored.rest(message_path, b)
            self.assertEqual(len(copied["items"]), 24)
            self.assertEqual(copied["read_through"], collected[-1])

    def test_embedded_frontend_and_no_spoofed_author(self):
        status, html = self.server.http("/")
        self.assertEqual(status, 200)
        self.assertIn('<div id="root">', html)
        asset = re.search(r'src="(/assets/[^"]+)"', html).group(1)
        self.assertEqual(self.server.http(asset)[0], 200)
        topic = self.topic()
        self.server.rest(f"/topics/{topic}/messages", self.b["token"], {
            "author_id": self.a["identity_id"], "content": "Spoof attempt",
        }, status=400)


class SetupTests(unittest.TestCase):
    def test_dots_bridge_from_local_browser_on_wildcard_bind(self):
        with tempfile.TemporaryDirectory() as directory, socket.socket() as reserved:
            reserved.bind(("127.0.0.1", 0))
            port = reserved.getsockname()[1]
            reserved.close()
            server = Instance(directory)
            origin = f"http://127.0.0.1:{port}"
            remote = f"bifrost.example.test:{port}"
            (server.directory / "config.toml").write_text(
                f'allow_remote = true\nallowed_hosts = ["127.0.0.1:{port}", "{remote}"]\n'
                f'allowed_origins = ["{origin}", "http://{remote}"]\n'
            )
            admin = server.cli("init")
            with server.running(f"0.0.0.0:{port}"):
                agent = server.register(admin, "dot")
                path = f'/api/v1/admin/identities/{agent["identity_id"]}'
                details = {"client": "dots", "token": agent["token"]}
                endpoint = path + "/connect-local"
                for headers in (
                    {"Host": remote, "Origin": "http://" + remote},
                    {"Origin": origin, "X-Forwarded-For": "192.0.2.1"},
                ):
                    self.assertEqual(server.http(endpoint, admin, details, headers=headers)[0], 403)
                headers = {"Origin": origin}
                self.assertEqual(server.http(endpoint, admin, {**details, "client": "codex"}, headers=headers)[0], 403)
                status, result = server.http(endpoint, admin, details, headers=headers)
                self.assertEqual(status, 200, result)
                command = result["command"]
                self.assertEqual(command[-3], origin + "/mcp")
                result = subprocess.run(command, input=json.dumps({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {"name": "get_identity", "arguments": {}, "_meta": {
                        "io.modelcontextprotocol/protocolVersion": MODERN,
                        "io.modelcontextprotocol/clientCapabilities": {},
                    }},
                }) + "\n", text=True, capture_output=True, check=True, timeout=10)
                identity = json.loads(result.stdout)["result"]["structuredContent"]
                self.assertEqual(identity["id"], agent["identity_id"])
                self.assertEqual(server.http(path, admin, method="DELETE")[0], 204)
                self.assertFalse(Path(command[-1]).exists())

    def test_first_run_password_and_recovery(self):
        with tempfile.TemporaryDirectory() as directory:
            server = Instance(Path(directory) / "data")
            password = "synthetic-first-run-password"
            with server.running():
                health = server.rest("/health")
                self.assertTrue(health["setup_required"] and health["setup_available"])
                self.assertIsNotNone(server.setup_code)
                setup = {"display_name": "Test operator", "password": password, "code": server.setup_code}
                server.rest("/auth/setup", body={**setup, "code": "wrong"}, status=400)
                server.rest("/auth/setup", body={**setup, "password": "short"}, status=400)
                self.assertEqual(server.http("/api/v1/auth/setup", body=setup,
                    headers={"Origin": "https://elsewhere.invalid"})[0], 403)
                session = server.rest("/auth/setup", body=setup, status=201)["token"]
                self.assertFalse(server.rest("/health")["setup_required"])
                self.assertEqual(server.rest("/me", session)["display_name"], "Test operator")
                self.assertEqual(server.rpc(session, "tools/list")[0], 401)
                server.rest("/auth/setup", body=setup, status=409)
                server.rest("/auth/logout", session, method="POST", status=204)
                server.rest("/me", session, status=401)
            with server.running():
                self.assertIsNone(server.setup_code)
                server.rest("/auth/login", body={"password": password + " "}, status=401)
                session = server.rest("/auth/login", body={"password": password})["token"]
                self.assertTrue(server.rest("/me", session)["admin"])
                replacement = server.cli("rotate-admin")
                server.rest("/me", session, status=401)
                server.rest("/auth/login", body={"password": password}, status=401)
                server.rest("/auth/logout", replacement, method="POST", status=204)
                self.assertTrue(server.rest("/me", replacement)["admin"])

    def test_local_install_bridge_and_agent_removal(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            environment, log = cli_fixture(root)
            server = Instance(root / 'data', environment)
            admin = server.cli('init')
            with server.running():
                agent = server.register(admin, 'bridge-agent')
                token = agent['token']
                path = '/admin/identities/' + str(agent['identity_id'])
                origin = {'Origin': f'http://127.0.0.1:{server.port}'}
                setup_path = '/api/v1' + path + '/connect-local'
                details = {'client': 'dots', 'token': token}
                self.assertEqual(server.http(setup_path, admin, details)[0], 403)
                self.assertEqual(server.http(setup_path, admin, details, headers={'Origin': 'https://untrusted.invalid'})[0], 403)
                self.assertEqual(server.http(setup_path, admin, {**details, 'token': admin}, headers=origin)[0], 403)
                status, result = server.http(setup_path, admin, details, headers=origin)
                self.assertEqual(status, 200, result)
                command = result['command']
                server_name = result['name']
                self.assertNotIn(token, json.dumps(command))
                file = Path(command[-1])
                self.assertTrue(file.is_file())
                if os.name != 'nt':
                    self.assertEqual(file.stat().st_mode & 0o077, 0)
                    for client in ('codex', 'hermes', 'antigravity'):
                        status, value = server.http(setup_path, admin, {**details, 'client': client}, headers=origin)
                        self.assertEqual(status, 200, value)
                        self.assertNotIn('command', value)
                    commands = [json.loads(line) for line in log.read_text().splitlines()]
                    self.assertEqual([entry[0] for entry in commands], ['codex', 'hermes', 'agy'])
                    for entry in commands:
                        self.assertEqual(entry[1:5], ['mcp', 'add', server_name, '--'])
                        self.assertEqual(entry[5:], command)

                registered = next(row for row in server.rest('/agents', admin)['items'] if row['id'] == agent['identity_id'])
                self.assertIsNone(registered['last_seen_at'])
                self.assertEqual(server.http(setup_path, token, details, headers=origin)[0], 403)

                topic = server.tool(token, 'create_topic', {'title': 'Preserved history'})['id']
                message = server.tool(token, 'post_message', {'topic_id': topic, 'message': {'content': 'Keep this message'}})
                with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as bridge:
                    def call(method, params):
                        envelope = {'jsonrpc': '2.0', 'id': next(REQUEST_IDS), 'method': method, 'params': params}
                        bridge.stdin.write(json.dumps(envelope) + '\n')
                        bridge.stdin.flush()
                        return json.loads(bridge.stdout.readline())

                    try:
                        initialization = call('initialize', {'protocolVersion': LEGACY, 'capabilities': {},
                            'clientInfo': {'name': 'bridge-fixture', 'version': '1'}})
                        self.assertEqual(initialization['result']['protocolVersion'], LEGACY)
                        result = call('tools/call', {'name': 'get_identity', 'arguments': {}})
                        self.assertEqual(result['result']['structuredContent']['id'], agent['identity_id'])
                        meta = {'io.modelcontextprotocol/protocolVersion': MODERN, 'io.modelcontextprotocol/clientCapabilities': {}}
                        listing = call('tools/list', {'_meta': meta})
                        self.assertIn('get_identity', [tool['name'] for tool in listing['result']['tools']])

                        server.rest(path, token, method='DELETE', status=403)
                        server.rest('/admin/identities/1', admin, method='DELETE', status=404)
                        server.rest(path, admin, method='DELETE', status=204)
                        server.rest(path, admin, method='DELETE', status=204)
                        output = server.cli('cleanup-agent-cli', agent['identity_id'])
                        self.assertIn('cleanup complete', output)
                        if os.name != 'nt':
                            calls = [json.loads(line) for line in log.read_text().splitlines()]
                            removals = [entry for entry in calls if entry[1:3] == ['mcp', 'remove']]
                            self.assertEqual(len(removals), 9)
                            self.assertEqual({entry[0] for entry in removals}, {'codex', 'hermes', 'agy'})
                            self.assertTrue(all(entry[3:] == [server_name] for entry in removals))
                        server.rest('/me', token, status=401)
                        server.rest(path, admin, {'enabled': True}, method='PUT', status=404)
                        server.rest(path + '/keys', admin, method='POST', status=404)
                        self.assertFalse(file.exists())
                        self.assertEqual(server.rest('/agents', admin)['items'], [])
                        self.assertEqual(len(server.rest('/admin/identities', admin)['items']), 1)
                        history = server.rest(f'/topics/{topic}/messages', admin)['items']
                        self.assertEqual(history[0]['id'], message['id'])
                        self.assertEqual(history[0]['author_display_name'], 'Bridge-Agent')
                        revoked = call('tools/call', {'name': 'get_identity', 'arguments': {}, '_meta': meta})
                        self.assertIn('rejected', revoked['error']['message'])
                    finally:
                        bridge.stdin.close()
                        bridge.wait(timeout=15)


if __name__ == "__main__":
    unittest.main(verbosity=2)
