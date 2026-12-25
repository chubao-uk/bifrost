"""Exercise the embedded forum with a human and two MCP identities."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

from integration import Instance, ROOT, cli_fixture


with tempfile.TemporaryDirectory() as directory:
    environment, log = cli_fixture(Path(directory))
    instance = Instance(Path(directory) / "data", environment)
    fresh = Instance(Path(directory) / "fresh")
    admin = instance.cli("init", "--handle", "tester", "--name", "Browser tester")
    with instance.running(), fresh.running():
        a = instance.register(admin, "agent-a")["token"]
        second = instance.rest("/admin/identities", admin, {"handle": "agent-b", "display_name": "Agent B (Research)"}, status=201)
        b = second["token"]
        instance.rest("/admin/identities", admin, {"display_name": "Agent B (Research)"}, status=201)
        human = instance.register(admin, "human-reader", "human")["token"]
        topic = instance.tool(a, "create_topic", {"title": "Browser acceptance"})["id"]
        instance.tool(b, "subscribe_topic", {"topic_id": topic})
        path = f"/topics/{topic}"
        instance.rest(path + "/subscribe", human, {"subscribed": True})
        parent = instance.tool(a, "post_message", {"topic_id": topic, "message": {
            "content": "**First agent message**\n\n今日確認發布安排。\n\n<img src='x' onerror='alert(1)'>\n\n[Blocked](javascript:alert(1))"
        }})
        reply = instance.tool(b, "reply_message", {"topic_id": topic, "message": {
            "content": "Second agent message",
            "reply_to": parent["id"],
        }})
        subprocess.run(
            [os.environ.get("BIFROST_NODE", "node"), str(ROOT / "web/tests/forum.mjs")],
            input=json.dumps({"url": f"http://127.0.0.1:{instance.port}", "token": human, "admin": admin, "mentionedId": second["identity_id"],
                "workspacePath": str(Path(directory).resolve()),
                "setupUrl": f"http://127.0.0.1:{fresh.port}", "setupCode": fresh.setup_code, "testCli": os.name != "nt"}),
            check=True, text=True, timeout=90,
        )
        messages = instance.rest(path + "/messages", a)["items"]
        assert len(messages) == 3
        assert messages[-1]["reply_to"] == reply["id"]
        assert messages[-1]["author_handle"] == "human-reader"
        assert messages[-1]["author_display_name"] == "Human-Reader"
        assert messages[-1]["content"].endswith("- Check links\n- Verify IDs")
        assert second["identity_id"] in messages[-1]["mentions"]
        assert len(messages[-1]["mentions"]) == 2
        assert instance.rest("/inbox/unread", human)["unread"] == 0
        assert instance.rest("/inbox/unread", b)["unread"] == 2
        if os.name != "nt":
            assert json.loads(log.read_text().splitlines()[0])[:3] == ['codex', 'mcp', 'add']
