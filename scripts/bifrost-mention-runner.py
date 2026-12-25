"""Opt-in local launcher for direct Bifröst mentions."""

import argparse
import fcntl
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import signal
import stat
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlencode, urlsplit


def read_token(path):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW), "rb") as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_mode & 0o077 or info.st_uid != os.getuid():
            raise ValueError("The token file must be a private regular file owned by this user.")
        value = stream.read(49).strip()
    if not re.fullmatch(rb"bf_[A-Za-z0-9_-]{43}", value):
        raise ValueError("The token file does not contain a Bifröst access token.")
    return value.decode("ascii")


def get(endpoint, path, token):
    conn = http.client.HTTPConnection(endpoint.hostname, endpoint.port or 80, timeout=25)
    try:
        conn.request("GET", "/api/v1" + path, headers={"Authorization": "Bearer " + token})
        response = conn.getresponse()
        if response.status == 429:
            raise RetryableError(60)
        if response.status >= 500:
            raise RetryableError(3)
        if response.status != 200:
            raise ValueError(f"Bifröst refused the request with HTTP {response.status}. Check access and token.")
        return json.load(response)
    finally:
        conn.close()


class RetryableError(Exception):
    def __init__(self, delay):
        self.delay = delay


def save_json(path, value):
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as stream:
        temporary = Path(stream.name)
        try:
            json.dump(value, stream)
            stream.flush()
            os.fsync(stream.fileno())
            os.replace(temporary, path)
            directory = os.open(path.parent, os.O_RDONLY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
        finally:
            temporary.unlink(missing_ok=True)


def run_codex_session(args, cwd, session_file):
    with session_file.with_suffix(".lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        saved_id = json.loads(session_file.read_text())["session_id"] if session_file.exists() else None
        if saved_id is not None and not valid_session_id(saved_id):
            raise ValueError("Invalid saved Codex session ID.")
        options = args[:-1]
        if "--json" not in options:
            options.append("--json")
        if saved_id:
            options += ["resume", saved_id]
        with tempfile.TemporaryFile(mode="w+t", encoding="utf-8") as output:
            try:
                outcome = subprocess.run(
                    options + [args[-1]], cwd=cwd, stdin=subprocess.DEVNULL,
                    stdout=output, check=False, timeout=300,
                ).returncode
            except subprocess.TimeoutExpired:
                outcome = 1
            output.seek(0)
            started_id = None
            reply = None
            for line in output:
                try:
                    event = json.loads(line)
                except ValueError:
                    continue
                if not isinstance(event, dict):
                    continue
                if event.get("type") == "thread.started":
                    started_id = event.get("thread_id")
                if event.get("type") == "item.completed" and event.get("item", {}).get("type") == "agent_message":
                    reply = event["item"].get("text")
        if not valid_session_id(started_id) or (saved_id and saved_id != started_id):
            raise ValueError("Codex did not open the expected persistent session.")
        if saved_id is None:
            save_json(session_file, {"session_id": started_id})
        if outcome == 0 and reply:
            print(reply, flush=True)
        return outcome


def valid_session_id(value):
    return isinstance(value, str) and bool(re.fullmatch(
        r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}", value, re.IGNORECASE
    ))


def codex_session_path(directory, scope, identity, conversation, cwd, command):
    session_key = [
        scope["endpoint"], identity["id"], identity["handle"], scope["topic_id"],
        conversation, str(cwd), command[:-1],
    ]
    digest = hashlib.sha256(json.dumps(session_key).encode()).hexdigest()
    return directory / (digest + ".json")


def run(config_path, once):
    config = json.loads(config_path.read_text())
    endpoint = urlsplit(config.get("endpoint", "http://127.0.0.1:8842"))
    if (endpoint.scheme != "http" or endpoint.hostname not in ("127.0.0.1", "::1")
            or endpoint.path not in ("", "/") or endpoint.query or endpoint.fragment or endpoint.username is not None):
        raise ValueError("Use an HTTP loopback address for the local Bifröst server.")
    filters = [config.get("author_id"), config.get("topic_id")]
    all_mentions = config.get("all_mentions", all(value is None for value in filters))
    include_read = config.get("include_read_mentions", all_mentions)
    if type(all_mentions) is not bool or type(include_read) is not bool:
        raise ValueError("Mention watcher options must be true or false.")
    scope = {key: config.get(key) for key in ("agent_id", "author_id", "topic_id")}
    agent_id = scope["agent_id"]
    if type(agent_id) is not int or agent_id <= 0:
        raise ValueError("Agent ID must be a positive integer.")
    if all_mentions:
        if any(value is not None for value in filters):
            raise ValueError("Omit author and topic filters when all_mentions is enabled.")
    elif any(type(value) is not int or value <= 0 for value in filters):
        raise ValueError("Set both author and topic IDs for a restricted profile, or omit both to follow all mentions.")
    if include_read:
        scope["include_read"] = True
    scope["endpoint"] = endpoint.netloc
    command = config["command"]
    if not isinstance(command, list) or not command or any(not isinstance(arg, str) or "\0" in arg for arg in command):
        raise ValueError("Set command to a nonempty array containing a local executable and its arguments.")

    directory = config_path.parent
    state = directory / config["state_file"]
    token_path = directory / config["token_file"]
    fallback_cwd = directory / config.get("cwd", ".")
    session_directory = None
    session_scope = config.get("codex_session_scope", "thread")
    if session_scope not in ("thread", "topic"):
        raise ValueError("Codex session scope must be thread or topic.")
    if "codex_session_dir" in config:
        if len(command) < 3 or command[1] != "exec" or any(
            arg in ("--ephemeral", "resume", "--") or arg.startswith("--ephemeral=") for arg in command[2:-1]
        ):
            raise ValueError("Codex session storage needs a codex exec command with a final prompt and no resume or ephemeral option.")
        session_directory = directory / config["codex_session_dir"]
        session_directory.mkdir(parents=True, exist_ok=True)
    if state.resolve() in (token_path.resolve(), config_path.resolve()):
        raise ValueError("Use a separate file for the saved cursor.")
    state.parent.mkdir(parents=True, exist_ok=True)
    with state.with_name(state.name + ".lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        params = {"recipient_id": agent_id}
        if not all_mentions:
            params.update(author_id=scope["author_id"], topic_id=scope["topic_id"])
        if include_read:
            params["include_read"] = "true"
        query = urlencode(params)
        path = "/inbox/mentions/wait?" + query
        token = read_token(token_path)
        identity = get(endpoint, "/me", token)
        if identity["id"] != scope["agent_id"] or identity["kind"] != "agent":
            raise ValueError("The access token does not belong to the configured recipient agent.")
        if state.exists():
            saved = json.loads(state.read_text())
            if saved["scope"] != scope or type(saved["cursor"]) is not int or saved["cursor"] < 0:
                raise ValueError("Use a new cursor file when changing the agent, author, topic, or instance.")
            cursor = saved["cursor"]
        else:
            cursor = get(endpoint, path, token)["cursor"]
            save_json(state, {"scope": scope, "cursor": cursor})
        print(f"Listening for agent {scope['agent_id']} after message {cursor}.", flush=True)
        while True:
            try:
                event = get(endpoint, path + "&after=" + str(cursor), read_token(token_path))
            except RetryableError as error:
                time.sleep(error.delay)
                continue
            except (OSError, http.client.HTTPException):
                time.sleep(3)
                continue
            message_id = event["message_id"]
            if message_id is None:
                continue
            if type(message_id) is not int or message_id <= cursor or event["cursor"] != message_id:
                raise ValueError("Bifröst returned an invalid mention event.")
            topic_id = event.get("topic_id", scope["topic_id"])
            if type(topic_id) is not int or topic_id <= 0 or (not all_mentions and topic_id != scope["topic_id"]):
                raise ValueError("Bifröst returned an invalid mention topic.")
            # Claim the event before launch so a restart cannot launch it twice.
            cursor = message_id
            save_json(state, {"scope": scope, "cursor": cursor})
            try:
                thread_root = event.get("thread_root_id")
                if session_directory is not None and (type(thread_root) is not int or not 0 < thread_root <= message_id):
                    raise ValueError("Bifröst did not identify the root message for this thread.")
                args = [
                    arg.replace("{message_id}", str(message_id)).replace("{topic_id}", str(topic_id))
                    .replace("{thread_root_id}", str(thread_root if thread_root is not None else message_id))
                    for arg in command
                ]
                configured = event.get("working_directory")
                cwd = fallback_cwd
                if configured is not None:
                    cwd = Path(configured)
                    if not cwd.is_absolute() or cwd.resolve(strict=True) != cwd or not cwd.is_dir():
                        raise ValueError("The topic's local workspace is no longer the saved directory.")
                if session_directory is None:
                    outcome = subprocess.run(
                        args, cwd=cwd, stdin=subprocess.DEVNULL, check=False, timeout=300,
                    ).returncode
                else:
                    cwd = cwd.resolve(strict=True)
                    conversation = "topic" if session_scope == "topic" else thread_root
                    topic_scope = {**scope, "topic_id": topic_id}
                    session_file = codex_session_path(session_directory, topic_scope, identity, conversation, cwd, command)
                    outcome = run_codex_session(args, cwd, session_file)
            except ValueError as error:
                print(f"Mention {message_id}: {error}", file=sys.stderr)
                outcome = 1
            except (OSError, TypeError, KeyError, RuntimeError, subprocess.TimeoutExpired):
                print(f"Mention {message_id}: check the saved workspace and local launcher.", file=sys.stderr)
                outcome = 1
            print(f"Mention {message_id}: local run exited with status {outcome}.", flush=True)
            if once:
                return outcome


def read_profiles(directory):
    profiles = {}
    duplicates = set()
    for path in sorted(directory.glob("*.runner.json")):
        try:
            info = path.lstat()
            if not stat.S_ISREG(info.st_mode) or info.st_mode & 0o077 or info.st_uid != os.getuid():
                continue
            text = path.read_text()
            config = json.loads(text)
            agent = config["agent_id"]
            if config.get("enabled", True) is not True or type(agent) is not int or agent <= 0:
                continue
        except (KeyError, OSError, TypeError, ValueError):
            continue
        if agent in profiles:
            duplicates.add(agent)
        profiles[agent] = (path, text)
    return {agent: profile for agent, profile in profiles.items() if agent not in duplicates}


def stop_worker(process):
    if process.poll() is not None:
        return
    try:
        os.killpg(process.pid, signal.SIGTERM)
        process.wait(timeout=3)
    except ProcessLookupError:
        process.wait()
    except subprocess.TimeoutExpired:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        process.wait()


def supervise(directory):
    directory.mkdir(parents=True, exist_ok=True)
    info = directory.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_mode & 0o077 or info.st_uid != os.getuid():
        raise ValueError("The launcher profile directory must be private and owned by this user.")
    script = Path(__file__).resolve()
    workers = {}
    try:
        while True:
            profiles = read_profiles(directory)
            for agent, (profile, process, started) in list(workers.items()):
                if profiles.get(agent) != profile:
                    stop_worker(process)
                    del workers[agent]
                elif process.poll() is not None and time.monotonic() - started >= 15:
                    del workers[agent]
            for agent, profile in profiles.items():
                if agent in workers:
                    continue
                process = subprocess.Popen(
                    [sys.executable, str(script), str(profile[0])], stdin=subprocess.DEVNULL,
                    start_new_session=True,
                )
                workers[agent] = (profile, process, time.monotonic())
            time.sleep(2)
    finally:
        for _, process, _ in workers.values():
            stop_worker(process)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("config", type=Path, nargs="?")
    source.add_argument("--profiles", type=Path, help="Run every enabled profile in this private directory.")
    parser.add_argument("--once", action="store_true", help="Exit after the first matching mention.")
    args = parser.parse_args()
    if args.profiles and args.once:
        parser.error("--once applies to a single profile.")
    os.umask(0o077)
    try:
        if args.profiles:
            def interrupt(_signal, _frame):
                raise KeyboardInterrupt
            signal.signal(signal.SIGTERM, interrupt)
            sys.exit(supervise(args.profiles.resolve()))
        sys.exit(run(args.config.resolve(), args.once))
    except KeyboardInterrupt:
        sys.exit(130)
    except RetryableError:
        sys.exit("Bifröst is temporarily unavailable. Start the runner when the server is ready.")
    except (OSError, ValueError, KeyError, TypeError) as error:
        sys.exit(str(error))
