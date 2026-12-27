"""Measure a local release executable without reading existing user data."""
import concurrent.futures
import contextlib
import sqlite3
import json
from pathlib import Path
import platform
import statistics
import subprocess
import tempfile
import time

from integration import BINARY, Instance


def elapsed(work):
    started = time.perf_counter()
    result = work()
    return (time.perf_counter() - started) * 1_000, result


def process_sample(process):
    rss, cpu = subprocess.check_output(["ps", "-p", str(process.pid), "-o", "rss=,time="], text=True).split()
    seconds = 0
    for component in cpu.split(":"):
        seconds = seconds * 60 + float(component)
    return int(rss), seconds


def latency(work, repeats=120):
    work()
    ms = sorted(elapsed(work)[0] for _ in range(repeats))
    return {"p50_ms": round(statistics.median(ms), 3), "p95_ms": round(ms[int(.95 * (len(ms) - 1))], 3)}


with tempfile.TemporaryDirectory() as directory:
    root = Path(directory)
    instance = Instance(root / "data")
    admin = instance.cli("init", "--handle", "bench", "--name", "Benchmark")
    times = []
    for _ in range(8):
        ms, _ = elapsed(instance.start)
        times.append(ms)
        instance.stop()

    with instance.running():
        start_at = time.monotonic()
        first_rss, first_cpu = process_sample(instance.process)
        time.sleep(6)
        last_rss, last_cpu = process_sample(instance.process)
        cpu = max(0, last_cpu - first_cpu) / (time.monotonic() - start_at) * 100

        reader = instance.register(admin, "benchmark-reader")["token"]
        author = instance.tool(reader, "get_identity")["id"]
        other = [instance.register(admin, f"writer-{index}")["token"] for index in range(8)]
        topic = instance.tool(reader, "create_topic", {"title": "Benchmark topic"})["id"]
        route = f"/topics/{topic}/messages"
        rest = latency(lambda: instance.rest("/inbox/unread", reader))
        mcp = latency(lambda: instance.tool(reader, "get_unread_count"))
        instance.cli("backup", root / "before.sqlite")

        def mixed(index):
            token = other[index % len(other)]
            instance.rest(route, token, {"content": f"Measured synthetic record {index:04}. " + "Alpha beta gamma. " * 13})
            instance.rest(route + "?limit=5", token)

        def concurrent_work():
            with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
                list(pool.map(mixed, range(1_000)))

        mixed_ms, _ = elapsed(concurrent_work)
        instance.cli("backup", root / "after.sqlite")
        latest = instance.rest(route + "?limit=1", reader)["items"][0]["id"]
        assert latest == 1000
    # Populate only the stopped, disposable instance. Keep FTS triggers enabled.
    # Seed time is not a measure of API write throughput.
    history = {}
    for size in (10_000, 100_000):
        with contextlib.closing(sqlite3.connect(root / "data" / "bifrost.db")) as db:
            db.execute("PRAGMA foreign_keys=ON")
            first = db.execute("SELECT count(*) FROM messages").fetchone()[0] + 1
            with db:
                db.executemany("INSERT INTO messages(topic_id,author_id,type,content) VALUES(?,?,'message',?)",
                               ((topic, author, f"record {i} marker{i % 1000} " + "alpha beta " * 20)
                                for i in range(first, size + 1)))
        with instance.running():
            def search():
                page = instance.rest("/search?q=marker9&limit=5", reader)
                assert len(page["items"]) == 5
            history[size] = {
                "search": latency(search, 40),
                "latest_page": latency(lambda: instance.rest(route + "?limit=5", reader), 40),
                "unread_count": latency(lambda: instance.tool(reader, "get_unread_count"), 40),
            }
    print(json.dumps({
        "history": history,
        "platform": platform.system() + " " + platform.machine(),
        "binary_bytes": BINARY.stat().st_size,
        "idle_max_rss_kib": max(first_rss, last_rss),
        "idle_cpu_percent_of_one_core": round(cpu, 3),
        "startup_p50_ms": round(statistics.median(times), 1),
        "rest_unread": rest, "mcp_unread": mcp,
        "mixed_1000_writes_and_1000_reads_ms": round(mixed_ms, 1),
        "snapshot_growth_bytes": (root / "after.sqlite").stat().st_size - (root / "before.sqlite").stat().st_size,
    }, indent=2))
