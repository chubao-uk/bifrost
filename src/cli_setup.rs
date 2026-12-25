use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::Mutex,
    time::timeout,
};

use crate::{
    config::create_data_dir,
    service::{BODY_LIMIT, Error, Service},
};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Client {
    Codex,
    Hermes,
    Antigravity,
    Dots,
}

impl Client {
    pub(crate) fn prepares_bridge_only(self) -> bool {
        matches!(self, Self::Dots)
    }

    fn executable(self) -> Option<&'static str> {
        match self {
            Self::Codex => Some("codex"),
            Self::Hermes => Some("hermes"),
            Self::Antigravity => Some("agy"),
            Self::Dots => None,
        }
    }
}

#[derive(Clone)]
pub struct CliSetup {
    directory: PathBuf,
    executable: PathBuf,
    endpoint: String,
    instance_id: String,
    lock: Arc<Mutex<()>>,
}

#[derive(Serialize)]
pub struct Connection {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
}

impl CliSetup {
    fn server_name(&self, id: i64) -> String {
        format!("bifrost-{}-{id}", self.instance_id)
    }

    pub fn new(data: &Path, bound: SocketAddr) -> io::Result<Self> {
        let data = data.canonicalize()?;
        let instance_id = Sha256::digest(data.as_os_str().as_encoded_bytes())[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let bridge_address = match bound.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => {
                SocketAddr::new(Ipv4Addr::LOCALHOST.into(), bound.port())
            }
            IpAddr::V6(ip) if ip.is_unspecified() => {
                SocketAddr::new(Ipv6Addr::LOCALHOST.into(), bound.port())
            }
            _ => bound,
        };
        Ok(Self {
            directory: data.join("cli-access"),
            executable: std::env::current_exe()?,
            endpoint: format!("http://{bridge_address}/mcp"),
            instance_id,
            lock: Arc::new(Mutex::new(())),
        })
    }

    pub async fn connect(
        &self,
        db: &Service,
        client: Client,
        id: i64,
        token: &str,
    ) -> Result<Connection, Error> {
        let _guard = self.lock.lock().await;
        let key_id = db.verify_agent_key(id, token).await?;

        let directory = self.directory.join(id.to_string());
        create_data_dir(&directory).map_err(|_| Error::Internal)?;
        let file = directory.join(format!("{key_id}.token"));
        save_token(&file, token).map_err(|_| Error::Internal)?;

        let name = self.server_name(id);
        let command = vec![
            self.executable.to_string_lossy().into_owned(),
            "mcp-bridge".into(),
            "--endpoint".into(),
            self.endpoint.clone(),
            "--token-file".into(),
            file.to_string_lossy().into_owned(),
        ];
        let Some(executable) = client.executable() else {
            return Ok(Connection {
                name,
                command: Some(command),
            });
        };

        let mut child = Command::new(executable);
        child
            .args(["mcp", "add", &name, "--"])
            .args(&command)
            .current_dir(&self.directory)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = child.spawn().map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Error::Invalid("The selected CLI is not on Bifröst’s PATH. Start Bifröst from a terminal that can run the CLI, or use manual setup.")
            } else {
                Error::Invalid("Bifröst could not start the selected CLI. Try manual setup.")
            }
        })?;
        let status = timeout(Duration::from_secs(15), child.wait())
            .await
            .map_err(|_| {
                Error::Invalid("The CLI took too long to configure. Try again or use manual setup.")
            })?
            .map_err(|_| Error::Internal)?;
        if !status.success() {
            return Err(Error::Invalid(
                "The CLI could not add Bifröst. Check its installation and profile, or use manual setup.",
            ));
        }
        Ok(Connection {
            name,
            command: None,
        })
    }

    pub async fn forget(&self, id: i64, remove_cli_entries: bool) -> Result<(), Error> {
        let _guard = self.lock.lock().await;
        let name = self.server_name(id);
        let cwd = self.directory.parent().ok_or(Error::Internal)?;
        let cli_entries_removed = if remove_cli_entries {
            let (codex, hermes, agy) = tokio::join!(
                remove_client_entry("codex", cwd, &name),
                remove_client_entry("hermes", cwd, &name),
                remove_client_entry("agy", cwd, &name),
            );
            codex && hermes && agy
        } else {
            true
        };
        let files_removed = match fs::remove_dir_all(self.directory.join(id.to_string())) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => true,
            Err(error) => {
                tracing::warn!(kind = ?error.kind(), "could not remove local bridge credentials");
                false
            }
        };
        if !cli_entries_removed || !files_removed {
            return Err(Error::Conflict(
                "Agent access was revoked, but local cleanup is incomplete. Retry Remove or run bifrost cleanup-agent-cli with the agent ID.",
            ));
        }
        Ok(())
    }
}

async fn remove_client_entry(executable: &str, cwd: &Path, name: &str) -> bool {
    let command = || {
        let mut command = Command::new(executable);
        command
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command
    };
    let mut removal = command();
    removal.args(["mcp", "remove", name]).stdout(Stdio::null());
    match timeout(Duration::from_secs(15), removal.status()).await {
        Ok(Ok(status)) if status.success() => return true,
        Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => return true,
        _ => {}
    }

    // Some clients return a failure when the entry is already absent.
    let mut listing = command();
    listing.args(["mcp", "list"]);
    if let Ok(Ok(output)) = timeout(Duration::from_secs(5), listing.output()).await
        && output.status.success()
        && !String::from_utf8_lossy(&output.stdout)
            .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_')
            .any(|entry| entry == name)
    {
        return true;
    }
    tracing::warn!(client = executable, "could not remove local MCP entry");
    false
}

fn save_token(path: &Path, token: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(mut file) => {
            if let Err(error) = file
                .write_all(token.as_bytes())
                .and_then(|_| file.sync_all())
            {
                let _ = fs::remove_file(path);
                return Err(error);
            }
            Ok(())
        }
        Err(error)
            if error.kind() == io::ErrorKind::AlreadyExists && read_token(path)? == token =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn read_token(path: &Path) -> io::Result<String> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() != 46 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid bridge credential file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "bridge credential is accessible to other users",
            ));
        }
    }
    let mut token = String::new();
    fs::File::open(path)?.take(47).read_to_string(&mut token)?;
    if token.len() != 46
        || !token.starts_with("bf_")
        || !token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid bridge credential",
        ));
    }
    Ok(token)
}

pub async fn bridge(endpoint: &str, credentials: &Path) -> anyhow::Result<()> {
    let endpoint = reqwest::Url::parse(endpoint).context("invalid Bifröst address")?;
    let loopback = endpoint
        .host_str()
        .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
        .is_some_and(|ip| ip.is_loopback());
    ensure!(
        loopback
            && endpoint.scheme() == "http"
            && endpoint.path() == "/mcp"
            && endpoint.username().is_empty()
            && endpoint.password().is_none()
            && endpoint.query().is_none()
            && endpoint.fragment().is_none(),
        "the bridge requires a local Bifröst MCP address"
    );
    let token = read_token(credentials).context("could not read the local Bifröst access token")?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(60))
        .build()?;
    let mut input = BufReader::new(tokio::io::stdin());
    let mut output = tokio::io::stdout();
    let mut legacy_version = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut input)
            .take((BODY_LIMIT + 1) as u64)
            .read_until(b'\n', &mut line)
            .await?
            == 0
        {
            return Ok(());
        }
        ensure!(
            line.len() <= BODY_LIMIT,
            "MCP message exceeds the bridge request limit"
        );
        let request: Value =
            serde_json::from_slice(&line).context("invalid MCP message on stdin")?;
        let Some(method) = request.get("method").and_then(Value::as_str) else {
            continue;
        };

        let modern_version = request
            .pointer("/params/_meta/io.modelcontextprotocol~1protocolVersion")
            .and_then(Value::as_str);
        let mut outgoing = client
            .post(endpoint.clone())
            .bearer_auth(&token)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(line.clone());
        if let Some(version) = modern_version {
            outgoing = outgoing
                .header("mcp-protocol-version", version)
                .header("mcp-method", method);
            if method == "tools/call"
                && let Some(name) = request.pointer("/params/name").and_then(Value::as_str)
            {
                outgoing = outgoing.header("mcp-name", name);
            }
        } else if method != "initialize"
            && let Some(version) = &legacy_version
        {
            outgoing = outgoing.header("mcp-protocol-version", version);
        }

        let id = request.get("id");
        let result = forward(outgoing).await;
        let response = match (result, id) {
            (Ok(Some(response)), _) => response,
            (Ok(None), _) | (Err(_), None) => continue,
            (Err(reason), Some(id)) => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":reason}})
            }
        };
        if method == "initialize" {
            legacy_version = response
                .pointer("/result/protocolVersion")
                .and_then(Value::as_str)
                .map(String::from);
        }
        let mut payload = serde_json::to_vec(&response)?;
        payload.push(b'\n');
        output.write_all(&payload).await?;
        output.flush().await?;
    }
}

async fn forward(request: reqwest::RequestBuilder) -> Result<Option<Value>, &'static str> {
    let response = request
        .send()
        .await
        .map_err(|_| "Could not reach Bifröst. Check that the server is running.")?;
    if matches!(response.status().as_u16(), 401 | 403) {
        return Err("Bifröst rejected the connection credentials.");
    }
    if response.status().as_u16() == 202 {
        return Ok(None);
    }
    let events = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"));
    let body = response
        .bytes()
        .await
        .map_err(|_| "Could not read the Bifröst response.")?;
    if events {
        let text = std::str::from_utf8(&body).map_err(|_| "Invalid event stream from Bifröst.")?;
        for line in text.lines() {
            if let Some(data) = line.strip_prefix("data:")
                && let Ok(value) = serde_json::from_str(data.trim_start())
            {
                return Ok(Some(value));
            }
        }
        return Err("Bifröst did not send an MCP result.");
    }
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|_| "Bifröst did not send an MCP result.")
}
