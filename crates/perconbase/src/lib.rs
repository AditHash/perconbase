//! PerconBase: personal memory over MCP. Runs locally on stdio with a private SQLite file
//! (M2a), or as a remote HTTP server behind an OAuth sign-in service (M3a, a pilot whose
//! memories are temporary). See `docs/PLAN.md`.

pub mod fsguard;
pub mod http;
pub mod limits;
pub mod oauth;
pub mod server;
pub mod status;
pub mod store;

/// Environment variable that carries this client's credential to `perconbase serve`.
pub const TOKEN_ENV: &str = "PERCON_CLIENT_TOKEN";
/// Environment variable with the JSON configuration for `perconbase serve-http`.
pub const HTTP_CONFIG_ENV: &str = "PERCON_HTTP_CONFIG";
/// Environment variable with the database URL that `perconbase serve-http` checks connections in.
pub const STATUS_DB_ENV: &str = "PERCON_STATUS_DATABASE_URL";
