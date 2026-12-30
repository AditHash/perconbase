//! MCP server exposing the two M1 tools over persistent storage, for stdio and HTTP.
//!
//! Each call looks its caller up in the database again, by the process credential on stdio or
//! by the request's verified OAuth identity over HTTP, so a revoked grant stops working on
//! its next call. Permission failures are MCP tool errors; malformed
//! arguments are JSON-RPC invalid-params errors, matching M1.

use std::sync::{Arc, Mutex};

use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    handler::server::{common::schema_for_type, wrapper::Parameters},
    model::{
        CallToolResult, ContentBlock, Implementation, JsonObject, ServerCapabilities, ServerConfig,
    },
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::{
    http::Verified,
    store::{Caller, Store},
};

/// Maximum `content` length, counted in Unicode scalar values before trimming (M1 rule).
pub const MAX_CONTENT_CHARS: usize = 500;
/// Most profile-visible memories an owner can have over HTTP, where get_profile is not paged.
pub const HTTP_VISIBLE_LIMIT: i64 = 100;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateMemoryArgs {
    /// Nonblank text, at most 500 characters.
    pub content: String,
    /// Include this memory in get_profile. Defaults to false: new memories are private.
    #[serde(default)]
    pub profile_visible: Option<bool>,
}

/// get_profile takes no arguments; this empty type gives it a schema that says so.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoArgs {}

/// M1 content rules: at most 500 scalar values before trimming, not whitespace-only.
pub fn validate_content(content: &str) -> Result<(), &'static str> {
    if content.chars().count() > MAX_CONTENT_CHARS {
        return Err("content must be at most 500 characters");
    }
    if content.trim().is_empty() {
        return Err("content must not be blank");
    }
    Ok(())
}

#[derive(Clone)]
pub struct MemoryServer {
    store: Arc<Mutex<Store>>,
    /// The stdio credential, or None when each HTTP request carries its own identity.
    token: Option<Arc<str>>,
}

/// How a call proves who it is from.
enum Identity {
    Stdio(Arc<str>),
    Http(Verified),
}

impl Identity {
    /// The active client behind this call, with no more than it may do right now.
    fn caller(&self, store: &Store) -> crate::store::Result<Option<Caller>> {
        match self {
            Self::Stdio(token) => store.authenticate(token),
            Self::Http(v) => Ok(store.authenticate_oauth(&v.identity)?.map(|mut c| {
                c.actions.retain(|a| v.actions.contains(a));
                c
            })),
        }
    }
}

fn denied(msg: &str) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(msg)])
}

fn storage_error<E: std::fmt::Display>(e: E) -> ErrorData {
    // The client gets a generic message. stderr gets the error itself for diagnosis: SQLite
    // errors here name a condition ("database is locked", a constraint), never bound values,
    // so no memory content or credential is written.
    eprintln!("perconbase: storage error: {e}");
    ErrorData::internal_error("storage error", None)
}

enum Access {
    Granted(Caller),
    Denied(CallToolResult),
}

impl MemoryServer {
    pub fn new(store: Store, token: String) -> Self {
        Self {
            store: Arc::new(Mutex::new(store)),
            token: Some(token.into()),
        }
    }

    /// A server whose requests are authenticated by the HTTP layer.
    pub fn for_http(store: Store) -> Self {
        Self {
            store: Arc::new(Mutex::new(store)),
            token: None,
        }
    }

    fn identity(&self, ctx: &RequestContext<RoleServer>) -> Result<Identity, ErrorData> {
        if let Some(token) = &self.token {
            return Ok(Identity::Stdio(token.clone()));
        }
        ctx.extensions
            .get::<axum::http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<Verified>().cloned())
            .map(Identity::Http)
            .ok_or_else(|| ErrorData::internal_error("unauthenticated request", None))
    }

    /// Run a blocking storage closure off the async runtime.
    async fn with_store<T: Send + 'static>(
        &self,
        ctx: &RequestContext<RoleServer>,
        f: impl FnOnce(&mut Store, &Identity) -> Result<T, ErrorData> + Send + 'static,
    ) -> Result<T, ErrorData> {
        let store = self.store.clone();
        let identity = self.identity(ctx)?;
        tokio::task::spawn_blocking(move || {
            let mut guard = store.lock().map_err(storage_error)?;
            f(&mut guard, &identity)
        })
        .await
        .map_err(storage_error)?
    }
}

/// Re-check the credential and the needed action. Audits denials.
fn authorize(
    store: &Store,
    identity: &Identity,
    operation: &str,
    action: &str,
) -> Result<Access, ErrorData> {
    let Some(caller) = identity.caller(store).map_err(storage_error)? else {
        store
            .audit(operation, None, None, "unauthenticated", None)
            .map_err(storage_error)?;
        return Ok(Access::Denied(denied(
            "access denied: this client's credential is unknown or has been revoked",
        )));
    };
    if !caller.can(action) {
        store
            .audit(
                operation,
                Some(caller.owner_id),
                Some(caller.client_id),
                "denied",
                None,
            )
            .map_err(storage_error)?;
        return Ok(Access::Denied(denied(&format!(
            "permission denied: this client cannot {action} memories"
        ))));
    }
    Ok(Access::Granted(caller))
}

#[tool_router]
impl MemoryServer {
    // Arguments are parsed here, not by rmcp's typed extractor, so invalid arguments are a
    // JSON-RPC error as in M1. The advertised schema still comes from CreateMemoryArgs.
    #[tool(
        description = "Save a memory and return its id. Memories are private unless profile_visible is true. Needs create permission.",
        input_schema = schema_for_type::<CreateMemoryArgs>(),
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn create_memory(
        &self,
        Parameters(raw): Parameters<JsonObject>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.with_store(&ctx, move |store, identity| {
            let caller = match authorize(store, identity, "create_memory", "create")? {
                Access::Granted(c) => c,
                Access::Denied(res) => return Ok(res),
            };
            let invalid = |store: &Store, msg: String| -> Result<CallToolResult, ErrorData> {
                store
                    .audit(
                        "create_memory",
                        Some(caller.owner_id),
                        Some(caller.client_id),
                        "invalid",
                        None,
                    )
                    .map_err(storage_error)?;
                Err(ErrorData::invalid_params(msg, None))
            };
            let args: CreateMemoryArgs =
                match serde_json::from_value(serde_json::Value::Object(raw)) {
                    Ok(a) => a,
                    Err(e) => return invalid(store, format!("invalid arguments: {e}")),
                };
            if let Err(msg) = validate_content(&args.content) {
                return invalid(store, msg.to_owned());
            }
            let limit = matches!(identity, Identity::Http(_)).then_some(HTTP_VISIBLE_LIMIT);
            let saved = store
                .create_memory(
                    &caller,
                    &args.content,
                    args.profile_visible.unwrap_or(false),
                    limit,
                )
                .map_err(storage_error)?;
            let Some(id) = saved else {
                store
                    .audit(
                        "create_memory",
                        Some(caller.owner_id),
                        Some(caller.client_id),
                        "limit",
                        None,
                    )
                    .map_err(storage_error)?;
                return Ok(denied(&format!(
                    "not saved: the profile already has {HTTP_VISIBLE_LIMIT} memories"
                )));
            };
            Ok(CallToolResult::structured(json!({ "id": id })))
        })
        .await
    }

    // rmcp ignores arguments a tool does not declare, so take them raw and require none.
    // Omitted arguments arrive as an empty object.
    #[tool(
        description = "Return this owner's profile-visible memories with id, content and author, in insertion order. Takes no arguments. Needs read permission.",
        input_schema = schema_for_type::<NoArgs>(),
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_profile(
        &self,
        Parameters(raw): Parameters<JsonObject>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.with_store(&ctx, move |store, identity| {
            let caller = match authorize(store, identity, "get_profile", "read")? {
                Access::Granted(c) => c,
                Access::Denied(res) => return Ok(res),
            };
            if !raw.is_empty() {
                store
                    .audit(
                        "get_profile",
                        Some(caller.owner_id),
                        Some(caller.client_id),
                        "invalid",
                        None,
                    )
                    .map_err(storage_error)?;
                return Err(ErrorData::invalid_params(
                    "get_profile takes no arguments",
                    None,
                ));
            }
            let records = store.profile(caller.owner_id).map_err(storage_error)?;
            store
                .audit(
                    "get_profile",
                    Some(caller.owner_id),
                    Some(caller.client_id),
                    "ok",
                    None,
                )
                .map_err(storage_error)?;
            Ok(CallToolResult::structured(json!({ "records": records })))
        })
        .await
    }
}

#[tool_handler]
impl ServerHandler for MemoryServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("perconbase", env!("CARGO_PKG_VERSION")))
    }
}
