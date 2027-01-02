//! Live connection status. Access tokens cannot be recalled once issued, and the HTTP
//! server's own database is recreated on every start, so each request asks the sign-in
//! service's database whether the client is still connected. Answers are never cached.

use std::{future::Future, pin::Pin, str::FromStr, time::Duration};

use sqlx::{
    Row,
    postgres::{PgConnectOptions, PgPool, PgPoolOptions, PgSslMode},
};

use crate::store::OAuthIdentity;

pub type StatusFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<Vec<String>>, String>> + Send + 'a>>;

/// Another OAuth provider can be supported by answering this question for it.
pub trait ClientStatus: Send + Sync {
    /// The scopes this connection has right now, or None if it is not connected.
    fn active_scopes<'a>(&'a self, identity: &'a OAuthIdentity) -> StatusFuture<'a>;
}

/// Reads the projection that `services/auth` maintains, through a role that sees nothing else.
pub struct PostgresStatus {
    pool: PgPool,
}

impl PostgresStatus {
    pub fn new(url: &str) -> Result<Self, String> {
        // sqlx errors can repeat parts of the URL, which holds a password.
        let options = PgConnectOptions::from_str(url)
            .map_err(|_| "the status database URL is not valid".to_owned())?;
        let local = matches!(options.get_host(), "localhost" | "127.0.0.1" | "::1");
        if !local && !matches!(options.get_ssl_mode(), PgSslMode::VerifyFull) {
            return Err("a remote status database URL needs sslmode=verify-full".into());
        }
        let pool = PgPoolOptions::new()
            .max_connections(4)
            // Long enough for a sleeping Neon database to wake.
            .acquire_timeout(Duration::from_secs(8))
            .connect_lazy_with(options.statement_cache_capacity(0));
        Ok(Self { pool })
    }
}

impl ClientStatus for PostgresStatus {
    fn active_scopes<'a>(&'a self, identity: &'a OAuthIdentity) -> StatusFuture<'a> {
        Box::pin(async move {
            let query = sqlx::query(
                "SELECT scopes FROM perconbase_status.active_clients
                 WHERE client_id = $1 AND subject = $2",
            )
            .bind(&identity.client_id)
            .bind(&identity.subject)
            .persistent(false)
            .fetch_all(&self.pool);
            let rows = tokio::time::timeout(Duration::from_secs(10), query)
                .await
                .map_err(|_| "timed out".to_owned())?
                .map_err(|e| e.to_string())?;
            match rows.as_slice() {
                [] => Ok(None),
                [row] => {
                    let scopes: String = row.try_get(0).map_err(|e| e.to_string())?;
                    serde_json::from_str(&scopes)
                        .map(Some)
                        .map_err(|_| "unexpected scope format".into())
                }
                _ => Err("more than one consent for a client".into()),
            }
        })
    }
}
