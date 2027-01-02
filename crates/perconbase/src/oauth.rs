//! Access token checks. PerconBase trusts exactly one configured issuer and never signs in
//! users itself: any OAuth server that issues RFC 9068 access tokens signed with EdDSA works.

use std::time::{Duration, Instant};

use jsonwebtoken::{Algorithm, DecodingKey, Validation, jwk::JwkSet};
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::store::OAuthIdentity;

const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_DOCUMENT_BYTES: usize = 64 * 1024;
/// How long keys are used before they are fetched again.
const KEY_TTL: Duration = Duration::from_secs(10 * 60);
/// Tokens with unknown key ids cannot trigger fetches more often than this.
const MIN_REFETCH: Duration = Duration::from_secs(30);
const CLOCK_SKEW_SECS: u64 = 5;

/// Why a token was not accepted.
#[derive(Debug, PartialEq, Eq)]
pub enum TokenError {
    /// The token is not valid here. The client should sign in again.
    Invalid,
    /// The issuer could not be reached, so nothing can be said about the token.
    Unavailable,
}

/// What a verified token says. Scopes still have to pass the live checks.
#[derive(Debug, Clone)]
pub struct TokenClaims {
    pub identity: OAuthIdentity,
    pub scopes: Vec<String>,
}

#[derive(Deserialize)]
struct RawClaims {
    /// Read as plain JSON so a token that is also meant for another server is noticed.
    aud: serde_json::Value,
    sub: String,
    client_id: Option<String>,
    azp: Option<String>,
    #[serde(default)]
    scope: String,
}

#[derive(Deserialize)]
struct IssuerMetadata {
    issuer: String,
    jwks_uri: String,
}

#[derive(Default)]
struct KeyCache {
    keys: Option<(JwkSet, Instant)>,
    last_attempt: Option<Instant>,
}

pub struct TokenVerifier {
    issuer: String,
    resource: String,
    http: reqwest::Client,
    cache: Mutex<KeyCache>,
}

impl TokenVerifier {
    /// `issuer` and `resource` must already be checked as https (or loopback) URLs.
    pub fn new(issuer: String, resource: String) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(FETCH_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|e| format!("HTTP client: {e}"))?;
        Ok(Self {
            issuer,
            resource,
            http,
            cache: Mutex::default(),
        })
    }

    pub async fn verify(&self, token: &str) -> Result<TokenClaims, TokenError> {
        let header = jsonwebtoken::decode_header(token).map_err(|_| TokenError::Invalid)?;
        // The type separates access tokens from ID and session tokens signed with the same key.
        let is_access_token = header.typ.as_deref().is_some_and(|t| {
            t.eq_ignore_ascii_case("at+jwt") || t.eq_ignore_ascii_case("application/at+jwt")
        });
        if !is_access_token || header.alg != Algorithm::EdDSA || header.crit.is_some() {
            return Err(TokenError::Invalid);
        }
        // Keys only ever come from the issuer: jku, jwk and x5u in the header are ignored.
        let kid = header.kid.ok_or(TokenError::Invalid)?;
        let key = self.key(&kid).await?;

        let mut v = Validation::new(Algorithm::EdDSA);
        v.leeway = CLOCK_SKEW_SECS;
        v.validate_nbf = true;
        v.set_issuer(&[&self.issuer]);
        v.set_audience(&[&self.resource]);
        v.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        let claims = jsonwebtoken::decode::<RawClaims>(token, &key, &v)
            .map_err(|_| TokenError::Invalid)?
            .claims;

        let only_us = match &claims.aud {
            serde_json::Value::String(a) => *a == self.resource,
            serde_json::Value::Array(all) => {
                all.len() == 1 && all[0].as_str() == Some(self.resource.as_str())
            }
            _ => false,
        };
        // RFC 9068 requires client_id. Refuse a token whose azp names someone else.
        let client_id = claims
            .client_id
            .filter(|c| !c.is_empty())
            .ok_or(TokenError::Invalid)?;
        let ambiguous = claims.azp.is_some_and(|azp| azp != client_id);
        if !only_us || ambiguous || claims.sub.is_empty() {
            return Err(TokenError::Invalid);
        }
        Ok(TokenClaims {
            identity: OAuthIdentity {
                issuer: self.issuer.clone(),
                subject: claims.sub,
                client_id,
            },
            scopes: claims
                .scope
                .split_ascii_whitespace()
                .map(str::to_owned)
                .collect(),
        })
    }

    async fn key(&self, kid: &str) -> Result<DecodingKey, TokenError> {
        let mut cache = self.cache.lock().await;
        let fresh = cache.keys.as_ref().filter(|(_, at)| at.elapsed() < KEY_TTL);
        let known = fresh.is_some_and(|(set, _)| set.find(kid).is_some());
        let have_keys = fresh.is_some();
        if !known {
            let recent = cache
                .last_attempt
                .is_some_and(|at| at.elapsed() < MIN_REFETCH);
            if have_keys && recent {
                return Err(TokenError::Invalid);
            }
            if !have_keys {
                cache.keys = None;
            }
            // Without usable keys, always try: a cold issuer must not lock clients out.
            cache.last_attempt = Some(Instant::now());
            match self.fetch_keys().await {
                Ok(set) => cache.keys = Some((set, Instant::now())),
                Err(e) => {
                    eprintln!("perconbase: could not load the issuer's keys: {e}");
                    return Err(TokenError::Unavailable);
                }
            }
        }
        let jwk = cache
            .keys
            .as_ref()
            .and_then(|(set, _)| set.find(kid))
            .ok_or(TokenError::Invalid)?;
        DecodingKey::from_jwk(jwk).map_err(|_| TokenError::Invalid)
    }

    async fn fetch_keys(&self) -> Result<JwkSet, String> {
        let meta: IssuerMetadata = self.get_json(&metadata_url(&self.issuer)?).await?;
        if meta.issuer != self.issuer {
            return Err("its metadata names a different issuer".into());
        }
        let origin = |u: &str| reqwest::Url::parse(u).map(|u| u.origin()).ok();
        if origin(&meta.jwks_uri).is_none() || origin(&meta.jwks_uri) != origin(&self.issuer) {
            return Err("its keys are on another site".into());
        }
        self.get_json(&meta.jwks_uri).await
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T, String> {
        let safe = |e: reqwest::Error| e.without_url().to_string();
        let mut res = self.http.get(url).send().await.map_err(safe)?;
        if res.status() != reqwest::StatusCode::OK {
            return Err(format!("status {}", res.status()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(safe)? {
            if body.len() + chunk.len() > MAX_DOCUMENT_BYTES {
                return Err("its answer is too large".into());
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|_| "its answer is not valid JSON".into())
    }
}

/// RFC 8414 puts the well-known part between the host and the issuer's path.
fn metadata_url(issuer: &str) -> Result<String, String> {
    let u = reqwest::Url::parse(issuer).map_err(|_| "the issuer is not a URL")?;
    let path = u.path().trim_end_matches('/');
    Ok(format!(
        "{}/.well-known/oauth-authorization-server{path}",
        u.origin().ascii_serialization()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_location() {
        let at = |i| metadata_url(i).unwrap();
        assert_eq!(
            at("https://a.example.org/api/auth"),
            "https://a.example.org/.well-known/oauth-authorization-server/api/auth"
        );
        assert_eq!(
            at("https://a.example.org"),
            "https://a.example.org/.well-known/oauth-authorization-server"
        );
    }
}
