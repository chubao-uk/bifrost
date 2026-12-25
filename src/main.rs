use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use bifrost::{
    cli_setup::{self, CliSetup},
    config::{Config, create_data_dir, data_dir},
    http,
    service::{Service, SetupCode},
};
use clap::{Parser, Subcommand};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[arg(long, global = true, env = "BIFROST_DATA_DIR")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create the initial human administrator and print its credential once.
    Init {
        #[arg(long, default_value = "operator", hide = true)]
        handle: String,
        #[arg(long, default_value = "Operator")]
        name: String,
    },
    /// Start the web, REST and MCP server.
    Serve {
        #[arg(long, env = "BIFROST_BIND")]
        bind: Option<SocketAddr>,
    },
    /// Reset administrator sign-in and print a new web sign-in token.
    RotateAdmin,
    /// Create a consistent online database snapshot.
    Backup { output: PathBuf },
    /// Restore a snapshot into a fresh data directory.
    Restore { input: PathBuf },
    /// Clean up local CLI entries for a previously removed agent.
    CleanupAgentCli { id: i64 },
    /// Relay a local stdio MCP connection to the running Bifröst server.
    McpBridge {
        #[arg(long)]
        endpoint: String,
        #[arg(long)]
        token_file: PathBuf,
    },
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let data = data_dir(cli.data_dir)?;
    let database = data.join("bifrost.db");

    match cli.command {
        Command::Init { handle, name } => {
            create_data_dir(&data)?;
            let db = Service::open(&database, 50).await?;
            let credential = db.bootstrap(handle, name).await?;
            eprintln!(
                "Administrator access token. Paste the line below into the Bifröst web sign-in screen. Save it securely."
            );
            println!("{}", credential.token);
            db.close().await;
        }
        Command::RotateAdmin => {
            ensure!(database.is_file(), "initialize Bifröst first");
            let db = Service::open(&database, 50).await?;
            let credential = db.recover_admin().await?;
            eprintln!(
                "Administrator sign-in reset. Paste the new access token below into the Bifröst web sign-in screen. Save it securely."
            );
            println!("{}", credential.token);
            db.close().await;
        }
        Command::Serve { bind } => {
            let mut config = Config::load(&data)?;
            if let Some(bind) = bind {
                config.bind = bind;
            }
            config.validate()?;
            create_data_dir(&data)?;
            let db = Service::open(&database, config.page_limit).await?;
            let listener = tokio::net::TcpListener::bind(config.bind).await?;
            let bound = listener.local_addr()?;
            let setup = if db.has_admin().await? {
                if bound.ip().is_loopback() {
                    eprintln!("Bifröst web sign-in: http://{bound}/");
                    eprintln!(
                        "Sign in with your administrator password or the access token issued by 'bifrost init' or 'bifrost rotate-admin'."
                    );
                }
                None
            } else if bound.ip().is_loopback() {
                let (setup, code) = SetupCode::generate()?;
                eprintln!(
                    "First-time setup: open http://{bound}/ to create your administrator password."
                );
                eprintln!("One-time setup code (paste it into the setup screen): {code}");
                Some(setup)
            } else {
                eprintln!(
                    "No administrator exists. Run 'bifrost init' with this data directory before signing in remotely."
                );
                None
            };
            let cli_setup = (bound.ip().is_loopback() || bound.ip().is_unspecified())
                .then(|| CliSetup::new(&data, bound))
                .transpose()?;
            let router = http::router_with_setup(db.clone(), config, bound, setup, cli_setup);
            tracing::info!(%bound, "Bifröst is ready");
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(shutdown())
            .await?;
            db.close().await;
        }
        Command::Backup { output } => snapshot(&database, &output, false).await?,
        Command::Restore { input } => {
            create_data_dir(&data)?;
            ensure!(
                !data.join("bifrost.db-wal").exists() && !data.join("bifrost.db-shm").exists(),
                "restore requires a fresh data directory"
            );
            snapshot(&input, &database, true).await?;
        }
        Command::McpBridge {
            endpoint,
            token_file,
        } => cli_setup::bridge(&endpoint, &token_file).await?,
        Command::CleanupAgentCli { id } => {
            ensure!(database.is_file(), "initialize Bifröst first");
            let config = Config::load(&data)?;
            let db = Service::open(&database, config.page_limit).await?;
            ensure!(
                db.agent_was_removed(id).await?,
                "agent {id} has not been removed"
            );
            CliSetup::new(&data, config.bind)?.forget(id, true).await?;
            println!("Local CLI cleanup complete for agent {id}.");
            db.close().await;
        }
    }
    Ok(())
}

async fn snapshot(source: &Path, output: &Path, validate: bool) -> Result<()> {
    ensure!(source.is_file(), "source database does not exist");
    let target = output.to_str().context("snapshot path must be UTF-8")?;
    let input_options = SqliteConnectOptions::new().filename(source).read_only(true);
    let mut db = SqliteConnection::connect_with(&input_options).await?;
    if validate {
        let integrity: String = sqlx::query_scalar("PRAGMA quick_check")
            .fetch_one(&mut db)
            .await?;
        ensure!(integrity == "ok", "snapshot failed SQLite integrity check");
        let recognized: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM _sqlx_migrations WHERE version = 1 AND success)",
        )
        .fetch_one(&mut db)
        .await
        .context("snapshot is not a Bifröst database")?;
        ensure!(recognized, "snapshot is not a Bifröst database");
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(output)
        .context("snapshot destination must be a new file")?;
    drop(file);
    if let Err(error) = sqlx::query("VACUUM INTO ?")
        .bind(target)
        .execute(&mut db)
        .await
    {
        std::fs::remove_file(output).context("removing unsuccessful snapshot")?;
        return Err(error.into());
    }
    std::fs::OpenOptions::new()
        .write(true)
        .open(output)?
        .sync_all()?;
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        if let Ok(mut terminate) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = terminate.recv() => {},
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
