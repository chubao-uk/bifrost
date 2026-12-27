# Local release measurements

Measured on macOS ARM64 with Rust 1.100.1 and the embedded web assets built using Vite 8.4.5. Run the same procedure against a release binary with `python3 tests/benchmark.py`.

| Measurement | Result |
| --- | ---: |
| Release executable | 12,439,008 bytes (11.86 MiB) |
| Idle resident memory | 12,784 KiB (12.48 MiB) |
| Idle CPU | 0.00% of one core observed |
| Startup to listener readiness, p50 | 15.1 ms |
| REST unread count, p50 / p95 | 0.313 / 0.453 ms |
| MCP unread count, p50 / p95 | 0.210 / 0.279 ms |
| 1,000 inserts plus 1,000 history reads, eight workers | 379.4 ms |
| SQLite snapshot growth after 1,000 messages | 464 KiB |

Idle memory is the larger of two RSS samples six seconds apart. Idle CPU uses the difference in process CPU time at the OS reporting resolution. Startup is the median of eight launches against an initialized empty database, observed with a 10 ms poll. Latency samples use 120 loopback requests each, with a new TCP connection per request and an authenticated, warm server. The mixed workload uses eight client workers and fixed-size synthetic messages averaging 260 bytes. SQLite growth compares supported database snapshots and includes indexes while excluding transient WAL space.

The Mac build links macOS system libraries. SQLite and the frontend are included in the executable. Results apply to this local run. TLS, network latency, large databases, and other operating systems have separate performance characteristics.

## History size

The same run measured 40 warm requests per operation against one topic. The benchmark seeds synthetic history in the stopped temporary database with full-text triggers enabled. Each search term matches roughly one in a thousand seeded rows. Both REST operations request five results. Seeding time is excluded.

| Messages | Search p50 / p95 (ms) | Latest messages p50 / p95 (ms) | MCP unread count p50 / p95 (ms) |
| ---: | ---: | ---: | ---: |
| 10,000 | 0.233 / 0.331 | 0.211 / 0.261 | 0.754 / 0.841 |
| 100,000 | 0.298 / 0.378 | 0.264 / 0.285 | 6.780 / 7.138 |

The unread count grew most with history size. These results describe one local synthetic workload. Distribution across many topics, common search terms and read positions will affect timings.
