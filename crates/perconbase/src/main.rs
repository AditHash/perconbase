use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use perconbase::{
    HTTP_CONFIG_ENV, STATUS_DB_ENV, TOKEN_ENV, fsguard,
    http::{self, HttpConfig},
    server::MemoryServer,
    status::PostgresStatus,
    store::Store,
};
use rmcp::ServiceExt;

#[derive(Parser)]
#[command(
    name = "perconbase",
    version,
    about = "Local shared memory for your AI assistants, over MCP"
)]
struct Cli {
    /// Data directory. Defaults to %LOCALAPPDATA%\PerconBase on Windows, or the user's local data directory elsewhere.
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create the private data directory and database, and initialize an owner.
    Init {
        /// Owner name.
        #[arg(long, default_value = "default")]
        owner: String,
    },
    /// Manage client credentials.
    #[command(subcommand)]
    Client(ClientCommand),
    /// Run the MCP server on stdio. Reads the client credential from PERCON_CLIENT_TOKEN.
    Serve,
    /// Run the remote MCP server pilot over HTTP, behind an OAuth sign-in service. Reads its
    /// configuration from PERCON_HTTP_CONFIG and PERCON_STATUS_DATABASE_URL. Needs --data-dir
    /// with no database in it yet: memories are temporary, so use made-up data only.
    ServeHttp {
        /// Address to listen on.
        #[arg(long, default_value = "127.0.0.1:8789")]
        bind: SocketAddr,
    },
}

#[derive(Subcommand)]
enum ClientCommand {
    /// Register a client and print its credential once.
    Add {
        name: String,
        /// Comma-separated actions: read, create.
        #[arg(long, value_delimiter = ',', required = true)]
        allow: Vec<String>,
        #[arg(long)]
        owner: Option<String>,
    },
    /// List clients and their grants. Credentials are never shown.
    List {
        #[arg(long)]
        owner: Option<String>,
    },
    /// Revoke a client immediately, including running servers.
    Revoke {
        name: String,
        #[arg(long)]
        owner: Option<String>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("perconbase: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    if let Command::ServeHttp { bind } = cli.command {
        let dir = cli
            .data_dir
            .ok_or("serve-http needs --data-dir, separate from your local memories")?;
        return serve_http(&dir, bind);
    }
    let dir = match cli.data_dir {
        Some(d) => d,
        None => fsguard::default_data_dir().map_err(|e| e.to_string())?,
    };
    match cli.command {
        Command::Init { owner } => {
            let mut store = Store::init(&dir).map_err(|e| e.to_string())?;
            let (_, created) = store.ensure_owner(&owner).map_err(|e| e.to_string())?;
            let what = if created {
                "initialized"
            } else {
                "already exists"
            };
            println!("owner {owner:?} {what} in {}", dir.display());
            Ok(())
        }
        Command::Client(cmd) => client(&dir, cmd),
        Command::Serve => serve(&dir),
        Command::ServeHttp { .. } => unreachable!("handled above"),
    }
}

fn client(dir: &std::path::Path, cmd: ClientCommand) -> Result<(), String> {
    let mut store = Store::open(dir).map_err(|e| e.to_string())?;
    match cmd {
        ClientCommand::Add { name, allow, owner } => {
            let (owner_id, owner) = store
                .resolve_owner(owner.as_deref())
                .map_err(|e| e.to_string())?;
            let token = store
                .add_client(owner_id, &name, &allow)
                .map_err(|e| e.to_string())?;
            eprintln!(
                "client {name:?} for owner {owner:?} can: {}. Store this credential now; it is shown only once.\n\
                 Give it to this client only, as {TOKEN_ENV} in its MCP server settings.",
                allow.join(", ")
            );
            println!("{token}");
            Ok(())
        }
        ClientCommand::List { owner } => {
            let (owner_id, owner) = store
                .resolve_owner(owner.as_deref())
                .map_err(|e| e.to_string())?;
            println!("owner {owner:?}");
            for c in store.list_clients(owner_id).map_err(|e| e.to_string())? {
                let status = match c.revoked_at {
                    Some(t) => format!("revoked at {t}"),
                    None => "active".to_owned(),
                };
                println!(
                    "{}\t{}\tcreated {}\t{status}",
                    c.name, c.actions, c.created_at
                );
            }
            Ok(())
        }
        ClientCommand::Revoke { name, owner } => {
            let (owner_id, _) = store
                .resolve_owner(owner.as_deref())
                .map_err(|e| e.to_string())?;
            if store
                .revoke_client(owner_id, &name)
                .map_err(|e| e.to_string())?
            {
                println!("revoked {name:?}");
                Ok(())
            } else {
                Err(format!("no active client named {name:?}"))
            }
        }
    }
}

fn serve(dir: &std::path::Path) -> Result<(), String> {
    let token = std::env::var(TOKEN_ENV)
        .ok()
        .filter(|t| !t.is_empty())
        .ok_or_else(|| format!("refusing to start: {TOKEN_ENV} is not set"))?;
    let store = Store::open(dir).map_err(|e| e.to_string())?;
    // Fail closed at startup; each tool call checks again so revocation applies live.
    if store
        .authenticate(&token)
        .map_err(|e| e.to_string())?
        .is_none()
    {
        return Err(format!(
            "refusing to start: the credential in {TOKEN_ENV} is unknown, malformed or revoked"
        ));
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async move {
        let service = MemoryServer::new(store, token)
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|e| format!("MCP startup failed: {e}"))?;
        service
            .waiting()
            .await
            .map_err(|e| format!("MCP server stopped: {e}"))?;
        Ok(())
    })
}

fn serve_http(dir: &std::path::Path, bind: SocketAddr) -> Result<(), String> {
    let need = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("refusing to start: {name} is not set"))
    };
    let config = HttpConfig::parse(&need(HTTP_CONFIG_ENV)?)?;
    let status_url = need(STATUS_DB_ENV)?;
    let store = config.create_store(dir)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async move {
        let app = http::app(&config, store, Box::new(PostgresStatus::new(&status_url)?))?;
        let listener = tokio::net::TcpListener::bind(bind)
            .await
            .map_err(|e| format!("cannot listen on {bind}: {e}"))?;
        eprintln!("perconbase: serving {} on {bind}", config.resource);
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(stop_signal())
        .await
        .map_err(|e| format!("HTTP server stopped: {e}"))
    })
}

/// Cloud Run stops containers with SIGTERM.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
