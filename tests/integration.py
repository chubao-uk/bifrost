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

    def test_mcp_to_human_and_durable_independent_cursors(self):
        server, a, b = self.server, self.a["token"], self.b["token"]
        status, discovery = server.rpc(a, "server/discover", {"supportedVersions": [MODERN, LEGACY]})
        self.assertEqual(status, 200, discovery)
        self.assertIn(MODERN, discovery["result"]["supportedVersions"])
        status, listing = server.rpc(a, "tools/list")
        self.assertEqual(status, 200, listing)
        self.assertEqual({tool["name"] for tool in listing["result"]["tools"]}, {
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
