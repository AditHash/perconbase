//! M3a evidence for the remote server: real HTTP against the real app, with a stand-in
//! sign-in service that issues tokens signed by a key made for the test. All data is made up.
//! `services/auth/test/e2e.test.ts` runs the same server against the real sign-in service.

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{Json, Router, routing::get};
use jsonwebtoken::{Algorithm, EncodingKey, Header, jwk::Jwk};
use perconbase::{
    http::{HttpConfig, app},
    status::{ClientStatus, StatusFuture},
    store::{DB_FILE, OAuthIdentity, Store},
};
use reqwest::{Client, Method, Response, StatusCode};
use rmcp::{
    ServiceExt,
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};
use tempfile::TempDir;

const ALICE: &str = "subject-alice";
const BOB: &str = "subject-bob";
const WRITER: &str = "https://writer.example.org/client.json";
const READER: &str = "https://reader.example.org/client.json";
const BOTH: &str = "memory:read memory:create offline_access";

struct Signer {
    key: EncodingKey,
    jwk: Value,
}

impl Signer {
    fn new(kid: &str) -> Self {
        // PKCS#8 wrapping for a raw Ed25519 seed (RFC 8410).
        let mut der = vec![
            0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22,
            0x04, 0x20,
        ];
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).unwrap();
        der.extend(seed);
        let key = EncodingKey::from_ed_der(&der);
        let mut jwk =
            serde_json::to_value(Jwk::from_encoding_key(&key, Algorithm::EdDSA).unwrap()).unwrap();
        jwk["kid"] = json!(kid);
        Self { key, jwk }
    }

    fn sign(&self, header: &Header, claims: &Value) -> String {
        jsonwebtoken::encode(header, claims, &self.key).unwrap()
    }
}

fn header(typ: Option<&str>, kid: &str) -> Header {
    let mut h = Header::new(Algorithm::EdDSA);
    h.typ = typ.map(str::to_owned);
    h.kid = Some(kid.to_owned());
    h
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// Connections by (client, subject). `None` stands for a database that cannot be reached.
type Connections = Arc<Mutex<Option<HashMap<(String, String), Vec<String>>>>>;

struct FakeStatus(Connections);

impl ClientStatus for FakeStatus {
    fn active_scopes<'a>(&'a self, id: &'a OAuthIdentity) -> StatusFuture<'a> {
        let answer = match &*self.0.lock().unwrap() {
            None => Err("down".to_owned()),
            Some(m) => Ok(m.get(&(id.client_id.clone(), id.subject.clone())).cloned()),
        };
        Box::pin(std::future::ready(answer))
    }
}

async fn listen(router: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            l,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    url
}

struct World {
    tmp: TempDir,
    signer: Signer,
    config: HttpConfig,
    connections: Connections,
    url: String,
    http: Client,
}

impl World {
    async fn new() -> Self {
        Self::with(|_, _| {}).await
    }

    /// `prepare` can fill the store before it is served.
    async fn with(prepare: impl FnOnce(&HttpConfig, &mut Store)) -> Self {
        let signer = Signer::new("k1");
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let issuer = format!("{base}/api/auth");
        let meta = json!({ "issuer": issuer, "jwks_uri": format!("{issuer}/jwks") });
        let keys = json!({ "keys": [signer.jwk] });
        let idp = Router::new()
            .route(
                "/.well-known/oauth-authorization-server/api/auth",
                get(move || std::future::ready(Json(meta.clone()))),
            )
            .route(
                "/api/auth/jwks",
                get(move || std::future::ready(Json(keys.clone()))),
            );
        tokio::spawn(async move { axum::serve(l, idp).await.unwrap() });

        let all = |c: &str, s: &str| {
            let scopes = BOTH.split(' ').map(str::to_owned).collect::<Vec<_>>();
            ((c.to_owned(), s.to_owned()), scopes)
        };
        let connections: Connections = Arc::new(Mutex::new(Some(HashMap::from([
            all(WRITER, ALICE),
            all(READER, ALICE),
            all(WRITER, BOB),
            all(WRITER, "subject-stranger"),
        ]))));
        let client = |name: &str, id: &str, allow: &[&str]| json!({ "name": name, "oauth_client_id": id, "allow": allow });
        let config = HttpConfig::parse(
            &json!({
                "resource": "http://127.0.0.1:1/mcp",
                "issuer": issuer,
                "allowed_origins": ["https://app.example.org:443"],
                "owners": [
                    { "name": "alice", "subject": ALICE, "clients": [
                        client("writer", WRITER, &["read", "create"]),
                        client("reader", READER, &["read"]),
                    ]},
                    { "name": "bob", "subject": BOB, "clients": [
                        client("writer", WRITER, &["read", "create"]),
                    ]},
                ],
            })
            .to_string(),
        )
        .unwrap();
        let mut w = Self {
            tmp: tempfile::tempdir().unwrap(),
            signer,
            config,
            connections,
            url: String::new(),
            http: Client::new(),
        };
        w.start("first", prepare).await;
        w
    }

    /// Start an instance with its own new database, as a fresh container would.
    async fn start(&mut self, dir: &str, prepare: impl FnOnce(&HttpConfig, &mut Store)) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        l.set_nonblocking(true).unwrap();
        self.config.resource = format!("http://{addr}/mcp");
        let mut store = self.config.create_store(&self.dir(dir)).unwrap();
        prepare(&self.config, &mut store);
        let status = Box::new(FakeStatus(self.connections.clone()));
        let router = app(&self.config, store, status).unwrap();
        let l = tokio::net::TcpListener::from_std(l).unwrap();
        tokio::spawn(async move {
            axum::serve(
                l,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        self.url = self.config.resource.clone();
    }

    fn dir(&self, name: &str) -> std::path::PathBuf {
        self.tmp.path().join(name)
    }

    fn claims(&self, subject: &str, client: &str, scope: &str) -> Value {
        json!({
            "iss": self.config.issuer, "aud": self.config.resource, "sub": subject,
            "client_id": client, "azp": client, "scope": scope,
            "iat": unix_now(), "exp": unix_now() + 300,
        })
    }

    fn token(&self, subject: &str, client: &str, scope: &str) -> String {
        let claims = self.claims(subject, client, scope);
        self.signer.sign(&header(Some("at+jwt"), "k1"), &claims)
    }

    async fn post(&self, token: Option<&str>, body: String) -> Response {
        self.send(Method::POST, token, body, &[]).await
    }

    async fn send(
        &self,
        method: Method,
        token: Option<&str>,
        body: String,
        headers: &[(&str, &str)],
    ) -> Response {
        let mut r = self
            .http
            .request(method, &self.url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-11-25")
            .body(body);
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        if let Some(t) = token {
            r = r.bearer_auth(t);
        }
        r.send().await.unwrap()
    }

    async fn call(&self, token: &str, tool: &str, args: Value) -> Value {
        let res = self.post(Some(token), rpc(tool, args)).await;
        assert_eq!(res.status(), StatusCode::OK);
        res.json().await.unwrap()
    }

    fn count(&self, dir: &str, sql: &str) -> i64 {
        rusqlite::Connection::open(self.dir(dir).join(DB_FILE))
            .unwrap()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }
}

fn rpc(tool: &str, args: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": tool, "arguments": args } })
    .to_string()
}

fn text(v: &Value) -> String {
    assert_eq!(v["result"]["isError"], true, "expected a refusal: {v}");
    v["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn records(v: &Value) -> &Value {
    &v["result"]["structuredContent"]["records"]
}

const MEMORIES: &str = "SELECT COUNT(*) FROM memories";

#[tokio::test]
async fn a_standard_mcp_client_can_connect_and_use_both_tools() {
    let w = World::new().await;
    let config = StreamableHttpClientTransportConfig::with_uri(w.url.clone())
        .auth_header(w.token(ALICE, WRITER, BOTH));
    let client = ().serve(StreamableHttpClientTransport::from_config(config)).await.unwrap();
    let tools = client.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 2);
    for t in &tools {
        let read_only = t.annotations.as_ref().unwrap().read_only_hint;
        assert_eq!(read_only, Some(t.name == "get_profile"));
    }
    client.cancel().await.unwrap();
}

#[tokio::test]
async fn sign_in_details_are_public_and_everything_else_needs_a_token() {
    let w = World::new().await;
    let base = w.url.trim_end_matches("/mcp").to_owned();
    let meta_url = format!("{base}/.well-known/oauth-protected-resource/mcp");
    let meta: Value = w
        .http
        .get(&meta_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(meta["resource"], w.config.resource.as_str());
    assert_eq!(meta["authorization_servers"], json!([w.config.issuer]));
    assert_eq!(
        meta["scopes_supported"],
        json!(["memory:read", "memory:create"])
    );

    let initialize = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": { "name": "t", "version": "1" } } });
    for (method, body) in [
        (Method::POST, initialize.to_string()),
        (Method::POST, rpc("get_profile", json!({}))),
        (Method::GET, String::new()),
        (Method::DELETE, String::new()),
    ] {
        let res = w.send(method, None, body, &[]).await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let challenge = res.headers()["www-authenticate"]
            .to_str()
            .unwrap()
            .to_owned();
        assert!(challenge.contains(&format!("resource_metadata=\"{meta_url}\"")));
        assert!(challenge.contains("scope=\"memory:read memory:create\""));
        assert_eq!(res.headers()["cache-control"], "no-store");
    }
    // With a token, the session-only methods are simply not offered.
    let t = w.token(ALICE, READER, BOTH);
    for method in [Method::GET, Method::DELETE] {
        let res = w.send(method, Some(&t), String::new(), &[]).await;
        assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
    }
}

#[tokio::test]
async fn forged_or_misdirected_tokens_are_refused() {
    let w = World::new().await;
    let base = w.claims(ALICE, WRITER, BOTH);
    let with = |k: &str, v: Value| {
        let mut c = base.clone();
        c[k] = v;
        c
    };
    let without = |k: &str| {
        let mut c = base.clone();
        c.as_object_mut().unwrap().remove(k);
        c
    };
    let at = header(Some("at+jwt"), "k1");
    let sign = |c: &Value| w.signer.sign(&at, c);
    let other = Signer::new("k1");
    let us = w.config.resource.as_str();
    let now = unix_now();

    let mut hs = Header::new(Algorithm::HS256);
    hs.typ = Some("at+jwt".into());
    hs.kid = Some("k1".into());
    let public = w.signer.jwk["x"].as_str().unwrap();
    let confused = jsonwebtoken::encode(
        &hs,
        &base,
        &EncodingKey::from_secret(public.as_bytes()).unwrap(),
    )
    .unwrap();

    // A header that points at the attacker's own key.
    let evil = Router::new().route("/jwks", {
        let keys = json!({ "keys": [other.jwk] });
        get(move || std::future::ready(Json(keys.clone())))
    });
    let mut pointed = header(Some("at+jwt"), "k1");
    pointed.jku = Some(format!("{}/jwks", listen(evil).await));
    pointed.jwk = Some(serde_json::from_value(other.jwk.clone()).unwrap());

    let good = sign(&base);
    let parts: Vec<&str> = good.split('.').collect();
    let cases = [
        ("another key", other.sign(&at, &base)),
        ("attacker's jku and jwk", other.sign(&pointed, &base)),
        ("public key as HMAC secret", confused),
        ("no signature", format!("{}.{}.", parts[0], parts[1])),
        (
            "unknown key id",
            w.signer.sign(&header(Some("at+jwt"), "k2"), &base),
        ),
        (
            "ID or session token type",
            w.signer.sign(&header(Some("JWT"), "k1"), &base),
        ),
        ("no type", w.signer.sign(&header(None, "k1"), &base)),
        (
            "another issuer",
            sign(&with("iss", json!("https://other.example.org"))),
        ),
        (
            "another audience",
            sign(&with("aud", json!("https://other.example.org/mcp"))),
        ),
        (
            "an extra audience",
            sign(&with("aud", json!([us, "https://other.example.org"]))),
        ),
        ("no audience", sign(&without("aud"))),
        ("expired", sign(&with("exp", json!(now - 60)))),
        ("no expiry", sign(&without("exp"))),
        ("not valid yet", sign(&with("nbf", json!(now + 120)))),
        ("no subject", sign(&without("sub"))),
        ("empty subject", sign(&with("sub", json!("")))),
        ("no client", sign(&without("client_id"))),
        ("two different clients", sign(&with("azp", json!(READER)))),
        ("not a token", "abc".into()),
    ];
    for (name, token) in cases {
        // Each instance allows a burst of failures per address, so check without the network.
        let w2 = perconbase::oauth::TokenVerifier::new(w.config.issuer.clone(), us.to_owned());
        assert!(
            w2.unwrap().verify(&token).await.is_err(),
            "{name} was accepted"
        );
    }
    let res = w
        .post(Some(&other.sign(&at, &base)), rpc("get_profile", json!({})))
        .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let challenge = res.headers()["www-authenticate"].to_str().unwrap();
    assert!(challenge.contains("error=\"invalid_token\""));
    assert!(records(&w.call(&good, "get_profile", json!({})).await).is_array());
}

#[tokio::test]
async fn a_write_needs_the_token_the_connection_and_the_grant_to_agree() {
    let w = World::new().await;
    let save = json!({ "content": "made up", "profile_visible": true });
    let refused = "permission denied: this client cannot create memories";

    // The token may create, but this server only granted reading.
    let t = w.token(ALICE, READER, BOTH);
    assert_eq!(
        text(&w.call(&t, "create_memory", save.clone()).await),
        refused
    );
    // The grant allows it, but the token does not.
    let t = w.token(ALICE, WRITER, "memory:read");
    assert_eq!(
        text(&w.call(&t, "create_memory", save.clone()).await),
        refused
    );
    // Both allow it, but the owner has since narrowed the connection.
    let t = w.token(ALICE, WRITER, BOTH);
    let key = (WRITER.to_owned(), ALICE.to_owned());
    let narrowed = vec!["memory:read".to_owned()];
    let before = w
        .connections
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .insert(key.clone(), narrowed);
    assert_eq!(
        text(&w.call(&t, "create_memory", save.clone()).await),
        refused
    );
    assert_eq!(w.count("first", MEMORIES), 0);

    w.connections
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .insert(key, before.unwrap());
    let saved = w.call(&t, "create_memory", save).await;
    assert_eq!(saved["result"]["structuredContent"]["id"], 1);

    let none = w.token(ALICE, WRITER, "offline_access");
    let res = w.post(Some(&none), rpc("get_profile", json!({}))).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let challenge = res.headers()["www-authenticate"].to_str().unwrap();
    assert!(challenge.contains("insufficient_scope"));
}

#[tokio::test]
async fn owners_only_see_their_own_memories() {
    let w = World::new().await;
    let (alice, bob) = (w.token(ALICE, WRITER, BOTH), w.token(BOB, WRITER, BOTH));
    let save = |text: &str| json!({ "content": text, "profile_visible": true });
    // Interleaved, through the same OAuth client, ending up with the same record ids.
    let (a, b) = tokio::join!(
        w.call(&alice, "create_memory", save("alice marker")),
        w.call(&bob, "create_memory", save("bob marker")),
    );
    assert_eq!(a["result"]["structuredContent"]["id"], 1);
    assert_eq!(b["result"]["structuredContent"]["id"], 1);
    w.call(
        &alice,
        "create_memory",
        json!({ "content": "alice private" }),
    )
    .await;

    let seen = w
        .call(&w.token(ALICE, READER, BOTH), "get_profile", json!({}))
        .await;
    assert_eq!(
        *records(&seen),
        json!([{ "id": 1, "content": "alice marker", "author": "writer" }])
    );
    let seen = w.call(&bob, "get_profile", json!({})).await;
    assert_eq!(records(&seen)[0]["content"], "bob marker");
    assert_eq!(records(&seen).as_array().unwrap().len(), 1);

    // Bob cannot name another owner or author, and unknown people get nothing.
    let spoof = json!({ "content": "x", "owner": "alice", "author": "reader" });
    let v = w.call(&bob, "create_memory", spoof).await;
    assert_eq!(v["error"]["code"], -32602);
    let stranger = w.token("subject-stranger", WRITER, BOTH);
    assert!(text(&w.call(&stranger, "get_profile", json!({})).await).contains("access denied"));
    let wrong_client = w.token(BOB, READER, BOTH);
    let res = w
        .post(Some(&wrong_client), rpc("get_profile", json!({})))
        .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(w.count("first", MEMORIES), 3);
}

#[tokio::test]
async fn disconnecting_works_at_once_on_every_instance_and_after_a_restart() {
    let mut w = World::new().await;
    let get = || rpc("get_profile", json!({}));
    let key = (WRITER.to_owned(), ALICE.to_owned());
    let t = w.token(ALICE, WRITER, BOTH);
    assert_eq!(w.post(Some(&t), get()).await.status(), StatusCode::OK);

    w.connections.lock().unwrap().as_mut().unwrap().remove(&key);
    assert_eq!(
        w.post(Some(&t), get()).await.status(),
        StatusCode::UNAUTHORIZED
    );
    // Other connections are unaffected.
    let other = w.token(ALICE, READER, BOTH);
    assert_eq!(w.post(Some(&other), get()).await.status(), StatusCode::OK);

    // A new container recreates the grant from configuration, but still refuses the client.
    w.start("second", |_, _| {}).await;
    let t = w.token(ALICE, WRITER, BOTH);
    assert_eq!(w.count("second", "SELECT COUNT(*) FROM oauth_bindings"), 3);
    assert_eq!(
        w.post(Some(&t), get()).await.status(),
        StatusCode::UNAUTHORIZED
    );

    // If the status cannot be read, nobody gets in.
    *w.connections.lock().unwrap() = None;
    let other = w.token(ALICE, READER, BOTH);
    let res = w.post(Some(&other), get()).await;
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn an_unreachable_or_dishonest_issuer_fails_closed() {
    let w = World::new().await;
    let t = w.token(ALICE, WRITER, BOTH);
    let evil_keys = json!({ "issuer": "ISSUER", "jwks_uri": "https://other.example.org/jwks" });
    let wrong_name = json!({ "issuer": "https://other.example.org", "jwks_uri": "ISSUER/jwks" });
    for doc in [evil_keys, wrong_name, json!({})] {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", l.local_addr().unwrap());
        let doc: Value = serde_json::from_str(&doc.to_string().replace("ISSUER", &issuer)).unwrap();
        let idp = Router::new().route(
            "/.well-known/oauth-authorization-server",
            get(move || std::future::ready(Json(doc.clone()))),
        );
        tokio::spawn(async move { axum::serve(l, idp).await.unwrap() });
        let v = perconbase::oauth::TokenVerifier::new(issuer, w.config.resource.clone()).unwrap();
        let err = v.verify(&t).await.unwrap_err();
        assert_eq!(err, perconbase::oauth::TokenError::Unavailable);
    }
}

#[tokio::test]
async fn hosts_origins_and_sizes_are_checked() {
    let w = World::new().await;
    let t = w.token(ALICE, READER, BOTH);
    let get = || rpc("get_profile", json!({}));
    let send = |headers: &'static [(&'static str, &'static str)]| {
        w.send(Method::POST, Some(&t), get(), headers)
    };
    assert_eq!(
        send(&[("origin", "https://app.example.org")])
            .await
            .status(),
        StatusCode::OK
    );
    let evil = send(&[("origin", "https://evil.example.org")]).await;
    assert_eq!(evil.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        send(&[("origin", "null")]).await.status(),
        StatusCode::FORBIDDEN
    );
    let rebound = send(&[("host", "evil.example.org")]).await;
    assert!(rebound.status().is_client_error());

    let big = json!({ "content": "x".repeat(40 * 1024) });
    let res = w.post(Some(&t), rpc("create_memory", big)).await;
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn bursts_are_limited_separately_for_each_client() {
    let w = World::new().await;
    let get = || rpc("get_profile", json!({}));
    let t = w.token(ALICE, READER, BOTH);
    let mut limited = 0;
    for _ in 0..14 {
        let res = w.post(Some(&t), get()).await;
        if res.status() == StatusCode::TOO_MANY_REQUESTS {
            assert!(res.headers().contains_key("retry-after"));
            limited += 1;
        }
    }
    assert!((2..=4).contains(&limited), "{limited} of 14 were limited");
    let bob = w.token(BOB, WRITER, BOTH);
    assert_eq!(w.post(Some(&bob), get()).await.status(), StatusCode::OK);

    let mut seen = Vec::new();
    for _ in 0..8 {
        seen.push(w.post(None, get()).await.status());
    }
    assert_eq!(seen[0], StatusCode::UNAUTHORIZED);
    assert_eq!(seen[7], StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn the_profile_has_a_size_limit_over_http() {
    let w = World::with(|config, store| {
        let id = OAuthIdentity {
            issuer: config.issuer.clone(),
            subject: ALICE.into(),
            client_id: WRITER.into(),
        };
        let caller = store.authenticate_oauth(&id).unwrap().unwrap();
        for i in 0..99 {
            store
                .create_memory(&caller, &format!("m{i}"), true, None)
                .unwrap();
        }
    })
    .await;
    let t = w.token(ALICE, WRITER, BOTH);
    let visible = json!({ "content": "x", "profile_visible": true });
    let v = w.call(&t, "create_memory", visible.clone()).await;
    assert_eq!(v["result"]["structuredContent"]["id"], 100);
    let v = w.call(&t, "create_memory", visible).await;
    assert!(text(&v).starts_with("not saved"));
    let v = w
        .call(&t, "create_memory", json!({ "content": "private" }))
        .await;
    assert_eq!(v["result"]["structuredContent"]["id"], 101);
    assert_eq!(w.count("first", MEMORIES), 101);
}

#[tokio::test]
async fn the_audit_log_names_actions_but_never_contents_or_tokens() {
    let w = World::new().await;
    let t = w.token(ALICE, WRITER, BOTH);
    w.call(&t, "create_memory", json!({ "content": "secret marker" }))
        .await;
    w.call(
        &w.token(ALICE, READER, BOTH),
        "create_memory",
        json!({ "content": "x" }),
    )
    .await;
    let db = rusqlite::Connection::open(w.dir("first").join(DB_FILE)).unwrap();
    let mut q = db
        .prepare("SELECT operation || ':' || result || ':' || client_id FROM audit_log ORDER BY id")
        .unwrap();
    let log: Vec<String> = q
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(log, ["create_memory:ok:1", "create_memory:denied:2"]);
}

#[test]
fn unsafe_settings_are_refused() {
    let base = json!({
        "resource": "https://memory.example.org/mcp",
        "issuer": "https://auth.example.org/api/auth",
        "owners": [{ "name": "a", "subject": "s", "clients": [] }],
    });
    let config = HttpConfig::parse(&base.to_string()).unwrap();
    for (key, value) in [
        ("resource", json!("http://memory.example.org/mcp")),
        ("resource", json!("https://memory.example.org/")),
        ("resource", json!("https://memory.example.org/mcp?x=1")),
        ("issuer", json!("http://auth.example.org")),
        ("owners", json!([])),
        ("typo", json!(1)),
    ] {
        let mut c = base.clone();
        c[key] = value;
        assert!(HttpConfig::parse(&c.to_string()).is_err(), "{key}");
    }
    for url in [
        "postgres://u:p@db.example.org/x",
        "postgres://u:p@db.example.org/x?sslmode=require",
    ] {
        let e = perconbase::status::PostgresStatus::new(url).err().unwrap();
        assert!(e.contains("verify-full") && !e.contains("u:p"));
    }

    // It never takes over an existing database, such as someone's local memories.
    let tmp = tempfile::tempdir().unwrap();
    let dir: &Path = &tmp.path().join("data");
    drop(Store::init(dir).unwrap());
    assert!(
        config
            .create_store(dir)
            .err()
            .unwrap()
            .contains("already holds")
    );
}
