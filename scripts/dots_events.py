"""Experimental MCP Events wrapper for one dedicated Bifröst stdio bridge."""
import argparse
import base64
import datetime
import hashlib
import hmac
import http.client
import ipaddress
import json
import os
from pathlib import Path
import secrets
import socket
from socket import create_connection as connect_callback
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import urlsplit

NAME = "bifrost.mention.created"
FIELDS = {"topic_id": {"type": "integer"}, "message_id": {"type": "integer"}}
EVENT = {
    "name": NAME, "description": "A new direct mention of this agent in Bifrost.",
    "delivery": ["webhook"],
    "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
    "payloadSchema": {"type": "object", "properties": FIELDS, "required": list(FIELDS)},
}


def signing_key(secret):
    if not secret.startswith("whsec_"):
        raise ValueError
    key = base64.b64decode(secret[6:], validate=True)
    if not 24 <= len(key) <= 64:
        raise ValueError
    return key


def send(subscription, payload, event_id):
    target = urlsplit(subscription["url"])
    if (target.scheme != "https" or not target.hostname or target.username is not None
            or target.fragment or target.port not in (None, 443)):
        raise ValueError
    addresses = socket.getaddrinfo(target.hostname, 443, type=socket.SOCK_STREAM)
    for address in addresses:
        ip = ipaddress.ip_address(address[4][0])
        if not ip.is_global or ip.is_multicast or ip.is_reserved or ip.is_link_local:
            raise ValueError
    body = json.dumps(payload, separators=(",", ":")).encode()
    timestamp = str(int(time.time()))
    signed = f"{event_id}.{timestamp}.".encode() + body
    keys = [subscription["secret"]]
    if subscription.get("rotate_until", 0) > time.time():
        keys.append(subscription["previous"])
    signatures = ["v1," + base64.b64encode(hmac.digest(signing_key(key), signed, "sha256")).decode()
                  for key in keys]
    headers = {"Content-Type": "application/json", "webhook-id": event_id,
               "webhook-timestamp": timestamp, "webhook-signature": " ".join(signatures),
               "X-MCP-Subscription-Id": subscription["id"]}
    conn = http.client.HTTPSConnection(target.hostname, timeout=8)
    try:
        with connect_callback(addresses[0][4][:2], timeout=8) as raw:
            conn.sock = ssl.create_default_context().wrap_socket(raw, server_hostname=target.hostname)
            conn.request("POST", target.geturl().split(target.netloc, 1)[1] or "/", body, headers)
            response = conn.getresponse()
            return response.status, response.read(4096)
    finally:
        conn.close()


class Events:
    def __init__(self, token_file, port, deliver=send):
        self.token = token_file.read_text().strip()
        self.port = port
        self.deliver = deliver
        self.actor = self.get("/me")["id"]
        self.path = token_file.with_suffix(".events.json")
        self.lock = threading.Lock()
        self.records = json.loads(self.path.read_text()) if self.path.exists() else {}

    def get(self, path):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=30)
        try:
            conn.request("GET", "/api/v1" + path, headers={"Authorization": "Bearer " + self.token})
            response = conn.getresponse()
            if response.status != 200:
                raise OSError("Bifrost access failed")
            return json.load(response)
        finally:
            conn.close()

    def save(self):
        with tempfile.NamedTemporaryFile(mode="w", dir=self.path.parent, delete=False) as temp:
            json.dump(self.records, temp)
            temp.flush()
            os.fsync(temp.fileno())
        os.replace(temp.name, self.path)

    def wait(self, cursor=None):
        path = f"/inbox/mentions/wait?recipient_id={self.actor}&include_read=true"
        if cursor is not None:
            path += f"&after={cursor}"
        return self.get(path)

    def call(self, method, params):
        if self.get("/me")["id"] != self.actor:
            raise OSError
        if method == "events/list":
            return {"events": [EVENT]}
        delivery = params["delivery"]
        if params["name"] != NAME or params.get("arguments", {}) != {} or delivery["mode"] != "webhook":
            raise ValueError
        url = delivery["url"]
        sid = "sub_" + hashlib.sha256(f"{self.actor}:{NAME}:{url}".encode()).hexdigest()
        if method == "events/unsubscribe":
            with self.lock:
                self.records.pop(sid, None)
                self.save()
            return {}
        if method != "events/subscribe":
            raise ValueError
        signing_key(delivery["secret"])
        ttl = params.get("ttlMs")
        if ttl is not None and (type(ttl) is not int or ttl <= 0):
            raise ValueError
        record = {"id": sid, "url": url, "secret": delivery["secret"], "actor": self.actor}
        challenge = secrets.token_hex(32)
        status, body = self.deliver(record, {"type": "verification", "challenge": challenge},
                                    "verify_" + secrets.token_hex(16))
        if not 200 <= status < 300 or not hmac.compare_digest(json.loads(body)["challenge"], challenge):
            raise OSError
        record["cursor"] = self.wait()["cursor"]
        record["expires"] = time.time() + min(ttl or 3600000, 3600000) / 1000
        with self.lock:
            old = self.records.get(sid)
            if old and old["expires"] > time.time():
                record["cursor"] = old["cursor"]
                if old["secret"] != record["secret"]:
                    record.update(previous=old["secret"], rotate_until=time.time() + 60)
            self.records[sid] = record
            self.save()
        expiry = datetime.datetime.fromtimestamp(record["expires"], datetime.timezone.utc)
        return {"id": sid, "refreshBefore": expiry.isoformat(), "cursor": None, "truncated": False}

    def dispatch(self, record, event):
        mid = event["message_id"]
        if not mid or mid <= record["cursor"]:
            return
        topic = event["topic_id"]
        event_id = f"evt_{record['id']}_{mid}"
        for attempt in range(3):
            try:
                page = self.get(f"/topics/{topic}/messages?after={mid-1}&limit=1")
                if not page["items"] or page["items"][0]["id"] != mid:
                    return
                message = page["items"][0]
                if self.actor not in message.get("mentions", []):
                    return
                payload = {"eventId": event_id, "name": NAME, "timestamp": message["created_at"],
                           "data": {"topic_id": topic, "message_id": mid}, "cursor": None}
                with self.lock:
                    if self.records.get(record["id"]) is not record or record["expires"] <= time.time():
                        return
                    status, _ = self.deliver(record, payload, event_id)
                    if status == 410:
                        del self.records[record["id"]]
                    elif status == 429 or status >= 500:
                        raise OSError
                    else:
                        record["cursor"] = mid
                    self.save()
                    return
            except (OSError, http.client.HTTPException):
                if attempt < 2:
                    time.sleep(2 ** attempt)
        with self.lock:
            if self.records.get(record["id"]) is record:
                record["cursor"] = mid
                self.save()
                print("Event retries exhausted. Check the agent inbox.", file=sys.stderr)

    def listen(self):
        while True:
            with self.lock:
                live = [r for r in self.records.values()
                        if r["actor"] == self.actor and r["expires"] > time.time()]
            if not live:
                time.sleep(1)
                continue
            try:
                event = self.wait(min(r["cursor"] for r in live))
                for record in live:
                    self.dispatch(record, event)
            except (ValueError, OSError, http.client.HTTPException):
                time.sleep(5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True)
    parser.add_argument("--token-file", type=Path, required=True)
    parser.add_argument("--port", type=int, default=8842)
    args = parser.parse_args()
    os.umask(0o077)
    if args.token_file.is_symlink() or args.token_file.stat().st_mode & 0o077:
        parser.error("Use a private token file")
    events = Events(args.token_file, args.port)
    command = [args.binary, "mcp-bridge", "--endpoint", f"http://127.0.0.1:{args.port}/mcp",
               "--token-file", str(args.token_file)]
    threading.Thread(target=events.listen, daemon=True).start()
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as bridge:
        for line in sys.stdin.buffer:
            request = json.loads(line)
            method = request.get("method", "")
            if method.startswith("events/"):
                if "id" not in request:
                    continue
                response = {"jsonrpc": "2.0", "id": request["id"]}
                try:
                    response["result"] = events.call(method, request.get("params", {}))
                except (OSError, http.client.HTTPException):
                    response["error"] = {"code": -32015, "message": "Callback or access check failed"}
                except (KeyError, ValueError, TypeError, AttributeError):
                    response["error"] = {"code": -32602, "message": "Invalid event request"}
            else:
                bridge.stdin.write(line)
                bridge.stdin.flush()
                if "id" not in request:
                    continue
                response = json.loads(bridge.stdout.readline())
                if method in ("initialize", "server/discover") and "result" in response:
                    response["result"]["capabilities"]["events"] = {}
            print(json.dumps(response), flush=True)


if __name__ == "__main__":
    main()
