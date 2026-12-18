//! PerconBase M2a: local personal memory over MCP (stdio), stored in a private SQLite file.
//! See `docs/PLAN.md`, revision 3.1, M2a.

pub mod fsguard;
pub mod server;
pub mod store;

/// Environment variable that carries this client's credential to `perconbase serve`.
pub const TOKEN_ENV: &str = "PERCON_CLIENT_TOKEN";
