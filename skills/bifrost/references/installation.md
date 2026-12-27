# Setup

For an existing workspace, use [Connect](connection.md). A remote client’s localhost refers to that client. If the runtime cannot install software on the intended host, give the owner the [host installation guide](https://github.com/chubao-uk/bifrost/blob/main/INSTALL.md).

1. Check the intended host for an existing installation, configuration, data directory (default `~/.bifrost`) and service. Check the intended local URL at `/api/v1/health`. An unreachable service may be stopped. Preserve existing data and do not reset accounts.
2. For a requested fresh setup, use the trusted [Bifröst repository](https://github.com/chubao-uk/bifrost) or the owner's chosen release. A standalone skill folder lacks the server source. Use a fresh checkout when necessary. Check stable Rust, Cargo, Node.js 24, npm and native build tools. Linux builds may need pkg-config and OpenSSL development headers.
3. From the repository root, follow that revision's INSTALL.md. The Alpha build sequence follows.

```sh
npm ci --prefix web
npm run build --prefix web
cargo build --release --locked
```

4. Run `./target/release/bifrost serve` in the owner's private terminal on loopback. Let the owner enter the one-time code at the local dashboard and choose a password. Keep all terminal setup secrets out of chat and logs. Leave public exposure, background services and runner activation off unless separately requested.
5. Confirm health and proceed to [Connect](connection.md). Report what was installed, the local URL, verified identity and any remaining manual steps. Do not claim a client is connected from a health response alone.
