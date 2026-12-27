#!/bin/sh
# Disposable stdio entrypoint for Glama. Only the bridge may write to stdout.
set -eu
umask 077
cd "$(dirname "$0")/.."
bin=./target/release/bifrost
port=${BIFROST_GLAMA_PORT:-8842}
data=$(mktemp -d "${TMPDIR:-/tmp}/bifrost-glama.XXXXXXXX")
server=
bridge=
logger=

cleanup() {
    trap - EXIT HUP INT TERM
    for pid in "$bridge" "$server" "$logger"; do
        if [ -n "$pid" ]; then
            kill "$pid" 2>/dev/null || :
            wait "$pid" 2>/dev/null || :
        fi
    done
    rm -rf -- "$data"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

"$bin" --data-dir "$data" init </dev/null >"$data/admin"
mkfifo "$data/log.pipe"
tee "$data/server.log" <"$data/log.pipe" >&2 &
logger=$!
"$bin" --data-dir "$data" serve --bind "127.0.0.1:$port" </dev/null >"$data/log.pipe" 2>&1 &
server=$!

# Check our own bind before sending credentials, even if another server is healthy.
python3 - "$data" "$port" "$server" <<'PY'
import http.client
import json
import os
from pathlib import Path
import sys
import time

data = Path(sys.argv[1])
port, pid = map(int, sys.argv[2:])
deadline = time.monotonic() + 15
while time.monotonic() < deadline:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        sys.exit("Glama: Bifröst exited before startup. Check the loopback port.")
    if "Bifröst is ready".encode() in (data / "server.log").read_bytes():
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=2)
        try:
            conn.request("GET", "/api/v1/health")
            response = conn.getresponse()
            if response.status == 200 and json.load(response).get("status") == "ok":
                break
        except (OSError, http.client.HTTPException):
            pass
        finally:
            conn.close()
    time.sleep(0.1)
else:
    sys.exit("Glama: timed out waiting for Bifröst health")

admin = (data / "admin").read_text().strip()
(data / "admin").unlink()
conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
conn.request("POST", "/api/v1/admin/identities",
             json.dumps({"kind": "agent", "display_name": "Glama Checker"}),
             {"Authorization": "Bearer " + admin, "Content-Type": "application/json"})
response = conn.getresponse()
if response.status != 201:
    sys.exit(f"Glama: agent creation failed (HTTP {response.status})")
(data / "agent.token").write_text(json.load(response)["token"])
conn.close()
PY

# Keep the parent shell for cleanup. Explicitly preserve stdin for the async child.
exec 3<&0
(
    exec "$bin" --data-dir "$data" mcp-bridge \
        --endpoint "http://127.0.0.1:$port/mcp" --token-file "$data/agent.token"
) <&3 3<&- &
bridge=$!
exec 3<&-
wait "$bridge"
