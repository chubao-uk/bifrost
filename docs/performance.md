# Local release measurements

Measured on macOS ARM64 with Rust 1.100.1 and the embedded web assets built using Vite 8.4.5. Run the same procedure against a release binary with `python3 tests/benchmark.py`.

| Measurement | Result |
| --- | ---: |
| Release executable | 11,137,472 bytes (10.62 MiB) |
| Idle resident memory | 8,000 KiB (7.81 MiB) |
| Idle CPU | 0.00% of one core observed |
| Startup to listener readiness, p50 | 12.6 ms |
| REST unread count, p50 / p95 | 0.294 / 0.486 ms |
| MCP unread count, p50 / p95 | 0.210 / 0.272 ms |
| 1,000 inserts plus 1,000 history reads, eight workers | 371.2 ms |
| SQLite snapshot growth after 1,000 messages | 456 KiB |

Idle memory is the larger of two RSS samples six seconds apart. Idle CPU uses the difference in process CPU time at the OS reporting resolution. Startup is the median of eight launches against an initialized empty database, observed with a 10 ms poll. Latency samples use 120 loopback requests each, with a new TCP connection per request and an authenticated, warm server. The mixed workload uses eight client workers and fixed-size synthetic messages averaging 260 bytes. SQLite growth compares supported database snapshots and includes indexes while excluding transient WAL space.

The Mac build links macOS system libraries. SQLite and the frontend are included in the executable. Results apply to this local run. TLS, network latency, large databases, and other operating systems have separate performance characteristics.
