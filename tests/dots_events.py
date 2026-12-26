"""Run with python3 -B tests/dots_events.py after building the release binary."""
import base64
import hashlib
import hmac
import json
import secrets
import sys
import unittest
from unittest.mock import patch
import integration

sys.path.insert(0, str(integration.ROOT / "scripts"))
import dots_events as events


class EventsTrial(unittest.TestCase):
    setUp = integration.AcceptanceTests.setUp
    topic = integration.AcceptanceTests.topic
    post = integration.AcceptanceTests.post

    def test_direct_mention(self):
        token = integration.Path(self.temp.name) / "test.token"
        token.write_text(self.b["token"])
        token.chmod(0o600)
        key = secrets.token_bytes(32)
        params = {"name": events.NAME, "delivery": {
            "mode": "webhook", "url": "https://example.com/test",
            "secret": "whsec_" + base64.b64encode(key).decode()}}
        handler = events.Events(token, self.server.port)
        with patch.dict(params["delivery"], url="https://127.0.0.1/test"):
            with self.assertRaises(ValueError):
                handler.call("events/subscribe", params)
        sent = []

        def receive(method, path, body, headers):
            self.assertEqual((method, path), ("POST", "/test"))
            prefix = headers["webhook-id"] + "." + headers["webhook-timestamp"] + "."
            digest = hmac.new(key, prefix.encode() + body, hashlib.sha256).digest()
            self.assertEqual(headers["webhook-signature"], "v1," + base64.b64encode(digest).decode())
            payload = json.loads(body)
            if "challenge" in payload:
                response.read.return_value = json.dumps({"challenge": payload["challenge"]}).encode()
            else:
                sent.append(payload)

        with patch.dict(params["delivery"], url="https://1.1.1.1/test"), \
                patch("dots_events.connect_callback"), patch("dots_events.ssl.create_default_context"), \
                patch("dots_events.http.client.HTTPSConnection") as https:
            receiver = https.return_value
            receiver.request.side_effect = receive
            response = receiver.getresponse.return_value
            response.status = 200
            sid = handler.call("events/subscribe", params)["id"]
            self.assertEqual(sid, handler.call("events/subscribe", params)["id"])
            handler = events.Events(token, self.server.port)
            record = handler.records[sid]
            topic = self.topic()
            self.post(topic, "ordinary message")
            mention = self.post(topic, "synthetic", mentions=[self.b["identity_id"]])
            event = handler.wait(record["cursor"])
            handler.dispatch(record, event)
            handler.dispatch(record, event)
            self.assertEqual(len(sent), 1)
            self.assertEqual(sent[0]["data"], {"message_id": mention["id"], "topic_id": topic})
            del params["delivery"]["secret"]
            handler.call("events/unsubscribe", params)
            self.assertFalse(events.Events(token, self.server.port).records)


if __name__ == "__main__":
    unittest.main()
