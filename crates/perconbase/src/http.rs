//! Remote MCP over Streamable HTTP. Every request brings its own access token, and is served
//! without sessions so any instance can answer it.
//!
//! What a caller may do is the overlap of three things: the token's scopes, the connection's
//! live status at the sign-in service, and the grants in this server's own database.

use std::{path::Path, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{ConnectInfo, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};
use serde::Deserialize;
use serde_json::json;

use crate::{
    limits::{Concurrency, RateLimiter},
    oauth::{TokenError, TokenVerifier},
    server::MemoryServer,
    status::ClientStatus,
    store::{OAuthIdentity, Store},
};

pub const MCP_PATH: &str = "/mcp";
const METADATA_PATH: &str = "/.well-known/oauth-protected-resource";
const MAX_BODY_BYTES: usize = 32 * 1024;
const DEADLINE: Duration = Duration::from_secs(45);
/// OAuth scopes and the grant each one maps to.
const SCOPES: [(&str, &str); 2] = [("memory:read", "read"), ("memory:create", "create")];

/// Set on a request once its token and connection have been checked.
#[derive(Debug, Clone)]
pub struct Verified {
    pub identity: OAuthIdentity,
    /// Actions allowed by both the token and the connection. Local grants still apply.
    pub actions: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpConfig {
    /// The public MCP URL, which tokens must be issued for.
    pub resource: String,
    /// The only OAuth issuer to trust.
    pub issuer: String,
    /// Browser origins that may call this server. Requests without an Origin are not affected.
    #[serde(default)]
    pub allowed_origins: Vec<String>,
    /// Take the caller's address from the last X-Forwarded-For entry, as set by Cloud Run.
    #[serde(default)]
    pub trust_proxy: bool,
    pub owners: Vec<OwnerConfig>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerConfig {
    pub name: String,
    /// The `sub` claim of this owner's tokens.
    pub subject: String,
    pub clients: Vec<ClientConfig>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig {
    /// Shown as the author of what this client saves.
    pub name: String,
    pub oauth_client_id: String,
    pub allow: Vec<String>,
}

impl HttpConfig {
    pub fn parse(text: &str) -> Result<Self, String> {
        let c: Self = serde_json::from_str(text).map_err(|e| format!("HTTP config: {e}"))?;
        let resource = public_url("resource", &c.resource)?;
        if resource.path() != MCP_PATH {
            return Err(format!("HTTP config: resource must end in {MCP_PATH}"));
        }
        public_url("issuer", &c.issuer)?;
        if c.owners.is_empty() || c.owners.iter().any(|o| o.subject.is_empty()) {
            return Err("HTTP config: at least one owner with a subject is needed".into());
        }
        Ok(c)
    }

    /// Create the temporary database with the configured owners and grants, and no memories.
    pub fn create_store(&self, dir: &Path) -> Result<Store, String> {
        if dir.join(crate::store::DB_FILE).exists() {
            return Err(format!(
                "{} already holds a PerconBase database; HTTP mode only starts with a new one",
                dir.display()
            ));
        }
        let fill = || -> crate::store::Result<Store> {
            let mut store = Store::init(dir)?;
            for o in &self.owners {
                let (owner_id, _) = store.ensure_owner(&o.name)?;
                store.bind_identity(owner_id, &self.issuer, &o.subject)?;
                for c in &o.clients {
                    let identity = OAuthIdentity {
                        issuer: self.issuer.clone(),
                        subject: o.subject.clone(),
                        client_id: c.oauth_client_id.clone(),
                    };
                    store.add_oauth_client(owner_id, &c.name, &c.allow, &identity)?;
                }
            }
            Ok(store)
        };
        fill().map_err(|e| e.to_string())
    }
}

fn public_url(name: &str, value: &str) -> Result<reqwest::Url, String> {
    let bad = |why: &str| format!("HTTP config: {name} {why}");
    let u = reqwest::Url::parse(value).map_err(|_| bad("is not a URL"))?;
    let loopback = matches!(u.host_str(), Some("localhost" | "127.0.0.1"));
    if u.scheme() != "https" && !(u.scheme() == "http" && loopback) {
        return Err(bad("must use https (http is allowed on loopback only)"));
    }
    if u.query().is_some() || u.fragment().is_some() || !u.username().is_empty() {
        return Err(bad("must not have a query, fragment or user"));
    }
    Ok(u)
}

struct Gate {
    verifier: TokenVerifier,
    status: Box<dyn ClientStatus>,
    metadata_url: String,
    trust_proxy: bool,
    total: RateLimiter<()>,
    anonymous: RateLimiter<String>,
    per_owner: RateLimiter<String>,
    per_client: RateLimiter<OAuthIdentity>,
    running: Concurrency<OAuthIdentity>,
}

/// Build the HTTP app. Serve it with `into_make_service_with_connect_info::<SocketAddr>()`.
pub fn app(
    config: &HttpConfig,
    store: Store,
    status: Box<dyn ClientStatus>,
) -> Result<Router, String> {
    let resource = public_url("resource", &config.resource)?;
    let origin = resource.origin().ascii_serialization();
    let host = match (resource.host_str(), resource.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_owned(),
        _ => return Err("HTTP config: resource has no host".into()),
    };
    let gate = Arc::new(Gate {
        verifier: TokenVerifier::new(config.issuer.clone(), config.resource.clone())?,
        status,
        metadata_url: format!("{origin}{METADATA_PATH}{MCP_PATH}"),
        trust_proxy: config.trust_proxy,
        total: RateLimiter::new(600, 60, 1),
        anonymous: RateLimiter::new(30, 5, 10_000),
        per_owner: RateLimiter::new(120, 20, 1_000),
        per_client: RateLimiter::new(60, 10, 1_000),
        running: Concurrency::new(16, 4),
    });

    let server = MemoryServer::for_http(store);
    let mcp = StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(NeverSessionManager::default()),
        StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_sse_keep_alive(None)
            .with_max_request_body_bytes(MAX_BODY_BYTES)
            .with_allowed_hosts([host])
            .with_allowed_origins(config.allowed_origins.clone())
            .enforce_origin_validation(),
    );

    let metadata = json!({
        "resource": config.resource,
        "resource_name": "PerconBase",
        "authorization_servers": [config.issuer],
        "bearer_methods_supported": ["header"],
        "scopes_supported": SCOPES.map(|(scope, _)| scope),
    });
    let describe = get(move || std::future::ready(Json(metadata.clone())));
    Ok(Router::new()
        .route_service(MCP_PATH, mcp)
        .layer(middleware::from_fn_with_state(gate, authenticate))
        .route(METADATA_PATH, describe.clone())
        .route(&format!("{METADATA_PATH}{MCP_PATH}"), describe)
        .route("/healthz", get(|| std::future::ready("ok")))
        .layer(middleware::map_response(no_store)))
}

async fn no_store(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res
}

fn refuse(status: StatusCode, retry_after: &'static str) -> Response {
    (status, [(header::RETRY_AFTER, retry_after)]).into_response()
}

/// Tell the client how to sign in, as MCP and RFC 9728 describe.
fn challenge(gate: &Gate, status: StatusCode, error: Option<&str>) -> Response {
    let scopes = SCOPES.map(|(scope, _)| scope).join(" ");
    let error = error.map_or(String::new(), |e| format!("error=\"{e}\", "));
    let value = format!(
        "Bearer {error}resource_metadata=\"{}\", scope=\"{scopes}\"",
        gate.metadata_url
    );
    (status, [(header::WWW_AUTHENTICATE, value)]).into_response()
}

/// The token in `Authorization: Bearer <token>`. The scheme is case-insensitive (RFC 9110).
fn bearer(req: &Request) -> Option<&str> {
    let mut values = req.headers().get_all(header::AUTHORIZATION).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return None;
    };
    let (scheme, token) = value.to_str().ok()?.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() && token.len() <= 8 * 1024)
        .then_some(token)
}

fn client_address(gate: &Gate, req: &Request) -> String {
    let forwarded = || {
        let last = req
            .headers()
            .get_all("x-forwarded-for")
            .iter()
            .next_back()?;
        let ip = last.to_str().ok()?.rsplit(',').next()?.trim();
        ip.parse::<std::net::IpAddr>().ok().map(|ip| ip.to_string())
    };
    let peer = || {
        req.extensions()
            .get::<ConnectInfo<std::net::SocketAddr>>()
            .map_or_else(|| "unknown".to_owned(), |c| c.0.ip().to_string())
    };
    if gate.trust_proxy {
        forwarded().unwrap_or_else(peer)
    } else {
        peer()
    }
}

async fn authenticate(State(gate): State<Arc<Gate>>, mut req: Request, next: Next) -> Response {
    if !gate.total.allow(&()) {
        return refuse(StatusCode::TOO_MANY_REQUESTS, "1");
    }
    // Failed sign-ins count against the caller's address, successful ones against the client.
    let address = client_address(&gate, &req);
    let anonymous = |status, error| {
        if gate.anonymous.allow(&address) {
            challenge(&gate, status, error)
        } else {
            refuse(StatusCode::TOO_MANY_REQUESTS, "2")
        }
    };
    let Some(token) = bearer(&req).map(str::to_owned) else {
        return anonymous(StatusCode::UNAUTHORIZED, None);
    };
    let claims = match gate.verifier.verify(&token).await {
        Ok(c) => c,
        Err(TokenError::Invalid) => {
            return anonymous(StatusCode::UNAUTHORIZED, Some("invalid_token"));
        }
        Err(TokenError::Unavailable) => return refuse(StatusCode::SERVICE_UNAVAILABLE, "5"),
    };
    let identity = claims.identity;
    if !gate.per_client.allow(&identity) || !gate.per_owner.allow(&identity.subject) {
        return refuse(StatusCode::TOO_MANY_REQUESTS, "2");
    }
    let Some(_permit) = gate.running.try_enter(&identity) else {
        return refuse(StatusCode::TOO_MANY_REQUESTS, "1");
    };
    let connected = match gate.status.active_scopes(&identity).await {
        Ok(Some(scopes)) => scopes,
        Ok(None) => {
            return challenge(&gate, StatusCode::UNAUTHORIZED, Some("invalid_token"));
        }
        Err(e) => {
            eprintln!("perconbase: could not check a connection: {e}");
            return refuse(StatusCode::SERVICE_UNAVAILABLE, "5");
        }
    };
    let actions: Vec<String> = SCOPES
        .iter()
        .filter(|(scope, _)| {
            claims.scopes.iter().any(|s| s == scope) && connected.iter().any(|s| s == scope)
        })
        .map(|(_, action)| (*action).to_owned())
        .collect();
    if actions.is_empty() {
        return challenge(&gate, StatusCode::FORBIDDEN, Some("insufficient_scope"));
    }
    // The token has done its job; nothing further in needs to see it.
    req.headers_mut().remove(header::AUTHORIZATION);
    req.extensions_mut().insert(Verified { identity, actions });
    tokio::time::timeout(DEADLINE, next.run(req))
        .await
        .unwrap_or_else(|_| refuse(StatusCode::GATEWAY_TIMEOUT, "5"))
}
