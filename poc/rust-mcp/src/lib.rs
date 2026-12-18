//! PerconBase M1: Rust MCP compatibility probe.
//!
//! Two-tool MCP server over Streamable HTTP on loopback, with two test bearer
//! tokens. Client A may create and read; client B may only read. Records live
//! in memory only and are cleared on restart. See `docs/PLAN.md` (M1).

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header, request::Parts},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    handler::server::{common::schema_for_type, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, JsonObject, ServerCapabilities, ServerConfig},
    service::RequestContext,
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Port and path fixed by the M1 contract.
pub const DEFAULT_PORT: u16 = 8001;
pub const MCP_PATH: &str = "/mcp";
pub const ENV_TOKEN_A: &str = "PERCON_TEST_TOKEN_A";
pub const ENV_TOKEN_B: &str = "PERCON_TEST_TOKEN_B";
/// Maximum `content` length, counted in Unicode scalar values before trimming.
pub const MAX_CONTENT_CHARS: usize = 500;

const SESSION_HEADER: &str = "mcp-session-id";

/// The two test clients. Authorship is derived from this, never from input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Client {
    A,
    B,
}

impl Client {
    fn can_create(self) -> bool {
        matches!(self, Client::A)
    }
}

/// The two configured test credentials.
#[derive(Clone)]
pub struct Credentials {
    token_a: Arc<str>,
    token_b: Arc<str>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credentials { .. }")
    }
}

/// Why the credentials were refused. Messages never include token values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialsError {
    Missing(&'static str),
    Empty(&'static str),
    Identical,
}

impl std::fmt::Display for CredentialsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(name) => write!(f, "{name} is not set"),
            Self::Empty(name) => write!(f, "{name} is empty"),
            Self::Identical => write!(f, "{ENV_TOKEN_A} and {ENV_TOKEN_B} must differ"),
        }
    }
}

impl std::error::Error for CredentialsError {}

impl Credentials {
    /// Validate two tokens. Fails closed on missing, empty or identical values.
    pub fn new(a: Option<String>, b: Option<String>) -> Result<Self, CredentialsError> {
        let a = a.ok_or(CredentialsError::Missing(ENV_TOKEN_A))?;
        let b = b.ok_or(CredentialsError::Missing(ENV_TOKEN_B))?;
        if a.is_empty() {
            return Err(CredentialsError::Empty(ENV_TOKEN_A));
        }
        if b.is_empty() {
            return Err(CredentialsError::Empty(ENV_TOKEN_B));
        }
        if a == b {
            return Err(CredentialsError::Identical);
        }
        Ok(Self {
            token_a: a.into(),
            token_b: b.into(),
        })
    }

    /// Read `PERCON_TEST_TOKEN_A` and `PERCON_TEST_TOKEN_B`.
    pub fn from_env() -> Result<Self, CredentialsError> {
        Self::new(
            std::env::var(ENV_TOKEN_A).ok(),
            std::env::var(ENV_TOKEN_B).ok(),
        )
    }

    fn authenticate(&self, token: &str) -> Option<Client> {
        // Compare against both tokens every time so timing does not reveal which matched.
        let is_a = constant_time_eq(token.as_bytes(), self.token_a.as_bytes());
        let is_b = constant_time_eq(token.as_bytes(), self.token_b.as_bytes());
        match (is_a, is_b) {
            (true, false) => Some(Client::A),
            (false, true) => Some(Client::B),
            _ => None,
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// One synthetic demo record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Record {
    pub id: u64,
    pub content: String,
    pub author: Client,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateMemoryArgs {
    /// Nonblank text, at most 500 characters.
    pub content: String,
}

#[derive(Clone, Default)]
struct Store {
    records: Arc<Mutex<Vec<Record>>>,
}

impl Store {
    fn append(&self, content: String, author: Client) -> u64 {
        let mut records = self.records.lock().expect("store lock poisoned");
        let id = records.len() as u64 + 1;
        records.push(Record {
            id,
            content,
            author,
        });
        id
    }

    fn snapshot(&self) -> Vec<Record> {
        self.records.lock().expect("store lock poisoned").clone()
    }
}

/// Checks `content` per the M1 contract. Accepted text is stored exactly as sent.
pub fn validate_content(content: &str) -> Result<(), &'static str> {
    if content.chars().count() > MAX_CONTENT_CHARS {
        return Err("content must be at most 500 characters");
    }
    if content.trim().is_empty() {
        return Err("content must not be blank");
    }
    Ok(())
}

fn caller(ctx: &RequestContext<RoleServer>) -> Result<Client, ErrorData> {
    ctx.extensions
        .get::<Parts>()
        .and_then(|parts| parts.extensions.get::<Client>().copied())
        .ok_or_else(|| ErrorData::internal_error("unauthenticated request reached a tool", None))
}

/// The MCP server: exactly two tools.
#[derive(Clone)]
pub struct ProbeServer {
    store: Store,
}

#[tool_router]
impl ProbeServer {
    fn new(store: Store) -> Self {
        Self { store }
    }

    // Arguments are parsed here rather than by rmcp's typed extractor: rmcp turns
    // deserialization failures into tool results with `isError`, while the M1
    // contract requires invalid arguments to be an MCP (JSON-RPC) error. The
    // advertised input schema is still generated from `CreateMemoryArgs`.
    #[tool(
        description = "Store a synthetic demo record and return its id. Needs create permission.",
        input_schema = schema_for_type::<CreateMemoryArgs>()
    )]
    async fn create_memory(
        &self,
        Parameters(raw): Parameters<JsonObject>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let client = caller(&ctx)?;
        if !client.can_create() {
            return Ok(CallToolResult::error(vec![ContentBlock::text(
                "permission denied: this client cannot create memories",
            )]));
        }
        let args: CreateMemoryArgs = serde_json::from_value(serde_json::Value::Object(raw))
            .map_err(|e| ErrorData::invalid_params(format!("invalid arguments: {e}"), None))?;
        validate_content(&args.content).map_err(|msg| ErrorData::invalid_params(msg, None))?;
        let id = self.store.append(args.content, client);
        Ok(CallToolResult::structured(json!({ "id": id })))
    }

    #[tool(
        description = "Return all synthetic demo records with id, content and author, in insertion order."
    )]
    async fn get_profile(
        &self,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        caller(&ctx)?;
        Ok(CallToolResult::structured(
            json!({ "records": self.store.snapshot() }),
        ))
    }
}

#[tool_handler]
impl ServerHandler for ProbeServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

#[derive(Clone)]
struct AuthState {
    credentials: Credentials,
    sessions: Arc<Mutex<HashMap<String, Client>>>,
}

fn status(code: StatusCode, body: &'static str) -> Response {
    let mut res = (code, body).into_response();
    if code == StatusCode::UNAUTHORIZED {
        res.headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    res
}

/// Extracts the credential from an `Authorization: Bearer <token>` value.
/// The scheme name is case-insensitive (RFC 9110, section 11.1); any other
/// scheme, or a missing token, yields `None`.
pub fn bearer_token(value: &str) -> Option<&str> {
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim_start_matches(' ');
    (!token.is_empty()).then_some(token)
}

/// Authenticates every request, binds sessions to the client that created them.
async fn authenticate(State(state): State<AuthState>, mut req: Request, next: Next) -> Response {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(bearer_token);
    let Some(client) = token.and_then(|t| state.credentials.authenticate(t)) else {
        return status(StatusCode::UNAUTHORIZED, "unauthorized");
    };

    let requested_session = req
        .headers()
        .get(SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if let Some(session) = &requested_session {
        let owner = state
            .sessions
            .lock()
            .expect("session lock poisoned")
            .get(session)
            .copied();
        if owner.is_some_and(|owner| owner != client) {
            return status(StatusCode::FORBIDDEN, "forbidden");
        }
    }

    req.extensions_mut().insert(client);
    let res = next.run(req).await;

    if requested_session.is_none()
        && let Some(new_session) = res
            .headers()
            .get(SESSION_HEADER)
            .and_then(|v| v.to_str().ok())
    {
        state
            .sessions
            .lock()
            .expect("session lock poisoned")
            .entry(new_session.to_owned())
            .or_insert(client);
    }
    res
}

/// Build the HTTP app with a fresh, empty store.
pub fn app(credentials: Credentials) -> Router {
    let store = Store::default();
    let mcp = StreamableHttpService::new(
        move || Ok(ProbeServer::new(store.clone())),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    );
    let auth = AuthState {
        credentials,
        sessions: Arc::default(),
    };
    Router::new()
        .nest_service(MCP_PATH, mcp)
        .layer(middleware::from_fn_with_state(auth, authenticate))
}

/// Serve on `listener` until `shutdown` resolves.
pub async fn serve(
    listener: tokio::net::TcpListener,
    credentials: Credentials,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, app(credentials))
        .with_graceful_shutdown(shutdown)
        .await
}

/// The loopback address from the M1 contract.
pub fn default_addr() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_fail_closed() {
        let s = |v: &str| Some(v.to_owned());
        assert_eq!(
            Credentials::new(None, s("b")).unwrap_err(),
            CredentialsError::Missing(ENV_TOKEN_A)
        );
        assert_eq!(
            Credentials::new(s("a"), None).unwrap_err(),
            CredentialsError::Missing(ENV_TOKEN_B)
        );
        assert_eq!(
            Credentials::new(s(""), s("b")).unwrap_err(),
            CredentialsError::Empty(ENV_TOKEN_A)
        );
        assert_eq!(
            Credentials::new(s("a"), s("")).unwrap_err(),
            CredentialsError::Empty(ENV_TOKEN_B)
        );
        assert_eq!(
            Credentials::new(s("same"), s("same")).unwrap_err(),
            CredentialsError::Identical
        );
        let creds = Credentials::new(s("a-token"), s("b-token")).unwrap();
        assert_eq!(creds.authenticate("a-token"), Some(Client::A));
        assert_eq!(creds.authenticate("b-token"), Some(Client::B));
        assert_eq!(creds.authenticate("a-toke"), None);
        assert_eq!(creds.authenticate(""), None);
        assert!(!format!("{creds:?}").contains("token"));
    }

    #[test]
    fn bearer_scheme_parsing() {
        for v in ["Bearer t", "bearer t", "BEARER t", "bEaReR t", "Bearer   t"] {
            assert_eq!(bearer_token(v), Some("t"), "{v:?}");
        }
        for v in [
            "Basic t",
            "Bearert",
            "Bearer",
            "Bearer ",
            "bearer   ",
            "t",
            "",
            "BearerX t",
        ] {
            assert_eq!(bearer_token(v), None, "{v:?}");
        }
    }

    #[test]
    fn content_rules() {
        assert!(validate_content("x").is_ok());
        assert!(validate_content(&"é".repeat(500)).is_ok());
        assert!(validate_content(&"é".repeat(501)).is_err());
        assert!(validate_content(&format!(" {} ", "x".repeat(499))).is_err());
        assert!(validate_content("").is_err());
        assert!(validate_content(" \n\t ").is_err());
    }
}
