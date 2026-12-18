//! M1 integration tests: everything goes through MCP over Streamable HTTP.
//! Requirement numbers refer to docs/PLAN.md, M1.

use std::{net::SocketAddr, time::Duration};

use rmcp::{
    RoleClient, ServiceExt,
    model::{CallToolRequestParams, CallToolResult, ErrorCode},
    service::{RunningService, ServiceError},
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use rust_mcp::{Credentials, serve};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::oneshot,
    task::JoinHandle,
};

// Synthetic test credentials, used only inside these tests.
const TOKEN_A: &str = "test-token-a-synthetic";
const TOKEN_B: &str = "test-token-b-synthetic";

struct Server {
    addr: SocketAddr,
    stop: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
}

impl Server {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let creds = Credentials::new(Some(TOKEN_A.into()), Some(TOKEN_B.into())).unwrap();
        let (stop, rx) = oneshot::channel();
        let task = tokio::spawn(serve(listener, creds, async {
            let _ = rx.await;
        }));
        Self { addr, stop, task }
    }

    fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    async fn stop(self) {
        let _ = self.stop.send(());
        tokio::time::timeout(Duration::from_secs(10), self.task)
            .await
            .expect("server did not stop")
            .unwrap()
            .unwrap();
    }
}

type Client = RunningService<RoleClient, ()>;

async fn connect(url: &str, token: &str) -> Result<Client, rmcp::service::ClientInitializeError> {
    let config = StreamableHttpClientTransportConfig::with_uri(url.to_owned()).auth_header(token);
    ().serve(StreamableHttpClientTransport::from_config(config))
        .await
}

async fn call(
    client: &Client,
    tool: &'static str,
    args: Value,
) -> Result<CallToolResult, ServiceError> {
    let mut params = CallToolRequestParams::new(tool);
    if let Value::Object(map) = args {
        params = params.with_arguments(map);
    }
    client.call_tool(params).await
}

async fn profile(client: &Client) -> Value {
    let res = call(client, "get_profile", json!({}))
        .await
        .expect("get_profile failed");
    assert_ne!(
        res.is_error,
        Some(true),
        "get_profile returned a tool error"
    );
    res.structured_content
        .expect("get_profile has no structured content")
}

struct RawResponse {
    status: u16,
    headers: Vec<(String, String)>,
    /// Read only for error responses; success responses may be open-ended SSE streams.
    body: String,
}

/// Raw HTTP/1.1 request with a literal `Authorization` value (or none).
async fn raw(
    method: &str,
    addr: SocketAddr,
    authorization: Option<&str>,
    session: Option<&str>,
    body: &str,
) -> RawResponse {
    let mut req = format!(
        "{method} /mcp HTTP/1.1\r\nHost: {addr}\r\nAccept: application/json, text/event-stream\r\nConnection: close\r\n"
    );
    if !body.is_empty() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    if let Some(a) = authorization {
        req.push_str(&format!("Authorization: {a}\r\n"));
    }
    if let Some(s) = session {
        req.push_str(&format!("Mcp-Session-Id: {s}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);

    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut chunk))
            .await
            .expect("timed out reading response headers")
            .unwrap();
        assert!(n > 0, "connection closed before headers");
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let mut rest = buf[head_end + 4..].to_vec();
    if status >= 400 {
        loop {
            match tokio::time::timeout(Duration::from_secs(10), stream.read(&mut chunk)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
                Ok(Ok(n)) => rest.extend_from_slice(&chunk[..n]),
            }
        }
    }
    RawResponse {
        status,
        headers,
        body: String::from_utf8_lossy(&rest).into_owned(),
    }
}

/// POST with `Authorization: Bearer <token>`; returns status code and headers.
async fn raw_post(
    addr: SocketAddr,
    token: Option<&str>,
    session: Option<&str>,
    body: &str,
) -> (u16, Vec<(String, String)>) {
    let auth = token.map(|t| format!("Bearer {t}"));
    let res = raw("POST", addr, auth.as_deref(), session, body).await;
    (res.status, res.headers)
}

fn session_id(headers: &[(String, String)]) -> String {
    headers
        .iter()
        .find(|(k, _)| k == "mcp-session-id")
        .map(|(_, v)| v.clone())
        .expect("no session id returned")
}

const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"raw-test","version":"0"}}}"#;
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

// Req 3, 4: discovery shows exactly the two tools.
#[tokio::test]
async fn discovery_lists_exactly_two_tools() {
    let server = Server::start().await;
    let a = connect(&server.url(), TOKEN_A).await.unwrap();
    let tools = a.list_all_tools().await.unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    names.sort();
    assert_eq!(names, ["create_memory", "get_profile"]);
    let create = tools.iter().find(|t| t.name == "create_memory").unwrap();
    let schema = Value::Object((*create.input_schema).clone());
    assert_eq!(schema["required"], json!(["content"]));
    assert_eq!(schema["properties"]["content"]["type"], "string");
    assert_eq!(schema["additionalProperties"], false);
    a.cancel().await.unwrap();
    server.stop().await;
}

// Req 2, 3, 4: empty profile; A writes a unique marker; B reads it in a separate session.
#[tokio::test]
async fn a_writes_and_b_reads_in_separate_session() {
    let server = Server::start().await;
    let a = connect(&server.url(), TOKEN_A).await.unwrap();
    assert_eq!(profile(&a).await, json!({ "records": [] }));

    let marker = "m1-marker-7f3c2a";
    let res = call(&a, "create_memory", json!({ "content": marker }))
        .await
        .unwrap();
    assert_ne!(res.is_error, Some(true));
    assert_eq!(res.structured_content, Some(json!({ "id": 1 })));
    a.cancel().await.unwrap();

    let b = connect(&server.url(), TOKEN_B).await.unwrap();
    assert_eq!(
        profile(&b).await,
        json!({ "records": [{ "id": 1, "content": marker, "author": "A" }] })
    );
    b.cancel().await.unwrap();
    server.stop().await;
}

// Req 2, contract: B cannot write; the attempt is an MCP tool error and changes nothing.
#[tokio::test]
async fn b_cannot_write() {
    let server = Server::start().await;
    let b = connect(&server.url(), TOKEN_B).await.unwrap();
    let res = call(
        &b,
        "create_memory",
        json!({ "content": "should not be stored" }),
    )
    .await
    .unwrap();
    assert_eq!(
        res.is_error,
        Some(true),
        "expected a tool error, got {res:?}"
    );
    assert_eq!(profile(&b).await, json!({ "records": [] }));
    b.cancel().await.unwrap();
    server.stop().await;
}

// Req 2, contract: unauthenticated or invalid credentials get HTTP 401.
#[tokio::test]
async fn invalid_credentials_fail() {
    let server = Server::start().await;
    for token in [
        None,
        Some("wrong-token"),
        Some(""),
        Some("test-token-a-synthetiC"),
    ] {
        let (status, headers) = raw_post(server.addr, token, None, INITIALIZE).await;
        assert_eq!(status, 401, "token {token:?}");
        assert!(
            headers
                .iter()
                .any(|(k, v)| k == "www-authenticate" && v == "Bearer")
        );
    }
    assert!(
        connect(&server.url(), "wrong-token").await.is_err(),
        "rmcp client connected with a bad token"
    );
    server.stop().await;
}

// Req 2, contract: a session belongs to the client that created it; another client gets 403.
#[tokio::test]
async fn cross_client_session_reuse_fails() {
    let server = Server::start().await;
    let (status, headers) = raw_post(server.addr, Some(TOKEN_A), None, INITIALIZE).await;
    assert_eq!(status, 200);
    let session = headers
        .iter()
        .find(|(k, _)| k == "mcp-session-id")
        .map(|(_, v)| v.clone())
        .expect("no session id returned");

    let (status, _) = raw_post(server.addr, Some(TOKEN_B), Some(&session), INITIALIZED).await;
    assert_eq!(status, 403, "B reused A's session");

    // Control: the owner can still use its own session.
    let (status, _) = raw_post(server.addr, Some(TOKEN_A), Some(&session), INITIALIZED).await;
    assert_eq!(status, 202);
    server.stop().await;
}

// Review follow-up: the auth scheme name is case-insensitive (RFC 9110, section 11.1);
// other schemes and bad credentials are still rejected.
#[tokio::test]
async fn bearer_scheme_is_case_insensitive() {
    let server = Server::start().await;
    for scheme in ["Bearer", "bearer", "BEARER", "bEaReR"] {
        for token in [TOKEN_A, TOKEN_B] {
            let auth = format!("{scheme} {token}");
            let res = raw("POST", server.addr, Some(&auth), None, INITIALIZE).await;
            assert_eq!(res.status, 200, "{scheme} rejected");
            session_id(&res.headers);
        }
    }
    let rejected = [
        format!("Basic {TOKEN_A}"),
        format!("Token {TOKEN_A}"),
        format!("BearerX {TOKEN_A}"),
        format!("Bearer{TOKEN_A}"),
        format!("bearer {TOKEN_A}x"),
        format!("BEARER {}", TOKEN_A.to_uppercase()),
        TOKEN_A.to_owned(),
        "Bearer".to_owned(),
        "bearer ".to_owned(),
        "BEARER    ".to_owned(),
        "bearer wrong-token".to_owned(),
    ];
    for auth in &rejected {
        let res = raw("POST", server.addr, Some(auth), None, INITIALIZE).await;
        assert_eq!(res.status, 401, "accepted {auth:?}");
        assert!(res.headers.iter().all(|(k, _)| k != "mcp-session-id"));
    }
    server.stop().await;
}

// Review follow-up: every method on an existing session needs credentials, and only
// the owning client may use it. Denials disclose no data and change no state.
#[tokio::test]
async fn session_methods_require_owner_credentials() {
    let server = Server::start().await;
    let marker = "m1-session-marker-4d91";
    let a_auth = format!("Bearer {TOKEN_A}");
    let b_auth = format!("Bearer {TOKEN_B}");

    let init = raw("POST", server.addr, Some(&a_auth), None, INITIALIZE).await;
    assert_eq!(init.status, 200);
    let sa = session_id(&init.headers);
    let ready = raw("POST", server.addr, Some(&a_auth), Some(&sa), INITIALIZED).await;
    assert_eq!(ready.status, 202);
    let write = format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"create_memory","arguments":{{"content":"{marker}"}}}}}}"#
    );
    assert_eq!(
        raw("POST", server.addr, Some(&a_auth), Some(&sa), &write)
            .await
            .status,
        200
    );

    let read = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_profile","arguments":{}}}"#;
    let attempts: [(&str, &str); 3] = [("POST", read), ("GET", ""), ("DELETE", "")];
    for (method, body) in attempts {
        for auth in [None, Some("Bearer wrong-token")] {
            let res = raw(method, server.addr, auth, Some(&sa), body).await;
            assert_eq!(res.status, 401, "{method} with {auth:?}");
            assert!(!res.body.contains(marker), "{method} 401 disclosed data");
        }
        let res = raw(method, server.addr, Some(&b_auth), Some(&sa), body).await;
        assert_eq!(res.status, 403, "B {method} on A's session");
        assert!(!res.body.contains(marker), "{method} 403 disclosed data");
        assert!(res.headers.iter().all(|(k, _)| k != "mcp-session-id"));
    }

    // State unchanged: A's session survived the denied DELETEs and still has one record.
    let after = raw("POST", server.addr, Some(&a_auth), Some(&sa), read).await;
    assert_eq!(
        after.status, 200,
        "A's session was closed by a denied request"
    );
    let b = connect(&server.url(), TOKEN_B).await.unwrap();
    assert_eq!(
        profile(&b).await,
        json!({ "records": [{ "id": 1, "content": marker, "author": "A" }] })
    );
    b.cancel().await.unwrap();

    // Control: the owner's DELETE does end the session, so the denied ones were real attempts.
    let close = raw("DELETE", server.addr, Some(&a_auth), Some(&sa), "").await;
    assert!(
        (200..300).contains(&close.status),
        "owner DELETE got {}",
        close.status
    );
    let gone = raw("POST", server.addr, Some(&a_auth), Some(&sa), read).await;
    assert_eq!(gone.status, 404, "session still usable after owner DELETE");
    server.stop().await;
}

// Req 3, contract: malformed writes are MCP errors and leave state unchanged.
#[tokio::test]
async fn malformed_writes_leave_state_unchanged() {
    let server = Server::start().await;
    let a = connect(&server.url(), TOKEN_A).await.unwrap();
    call(&a, "create_memory", json!({ "content": "baseline" }))
        .await
        .unwrap();
    let before = profile(&a).await;

    let too_long = "x".repeat(501);
    let padded_too_long = format!("  {} ", "y".repeat(498)); // 501 scalars before trimming
    let bad_args = [
        json!({}),
        json!({ "content": "" }),
        json!({ "content": "   \n\t " }),
        json!({ "content": too_long }),
        json!({ "content": padded_too_long }),
        json!({ "content": 42 }),
        json!({ "content": null }),
        json!({ "content": "ok", "author": "B" }),
        json!({ "content": "ok", "extra": 1 }),
    ];
    for args in bad_args {
        match call(&a, "create_memory", args.clone()).await {
            Err(ServiceError::McpError(e)) => {
                assert_eq!(e.code, ErrorCode::INVALID_PARAMS, "wrong code for {args}")
            }
            other => panic!("expected an MCP error for {args}, got {other:?}"),
        }
    }
    assert_eq!(profile(&a).await, before);
    a.cancel().await.unwrap();
    server.stop().await;
}

// Contract: limit counts Unicode scalar values; accepted text is preserved as sent.
#[tokio::test]
async fn boundary_and_text_preserved() {
    let server = Server::start().await;
    let a = connect(&server.url(), TOKEN_A).await.unwrap();
    let five_hundred = "é".repeat(500); // 500 scalars, 1000 bytes
    let padded = "  spaced  \n".to_owned();
    for content in [&five_hundred, &padded] {
        let res = call(&a, "create_memory", json!({ "content": content }))
            .await
            .unwrap();
        assert_ne!(res.is_error, Some(true));
    }
    assert_eq!(
        profile(&a).await,
        json!({ "records": [
            { "id": 1, "content": five_hundred, "author": "A" },
            { "id": 2, "content": padded, "author": "A" },
        ] })
    );
    a.cancel().await.unwrap();
    server.stop().await;
}

// Req 1: records are in memory only; a restart clears them.
#[tokio::test]
async fn restart_clears_data() {
    let first = Server::start().await;
    let a = connect(&first.url(), TOKEN_A).await.unwrap();
    call(&a, "create_memory", json!({ "content": "before restart" }))
        .await
        .unwrap();
    assert_eq!(profile(&a).await["records"].as_array().unwrap().len(), 1);
    a.cancel().await.unwrap();
    first.stop().await;

    let second = Server::start().await;
    let a = connect(&second.url(), TOKEN_A).await.unwrap();
    assert_eq!(profile(&a).await, json!({ "records": [] }));
    a.cancel().await.unwrap();
    second.stop().await;
}

// Req 2: the binary fails closed on missing or identical credentials, without echoing them.
#[test]
fn binary_fails_closed() {
    let bin = env!("CARGO_BIN_EXE_rust-mcp");
    let cases: [&[(&str, &str)]; 4] = [
        &[],
        &[("PERCON_TEST_TOKEN_A", "only-a-secret")],
        &[
            ("PERCON_TEST_TOKEN_A", ""),
            ("PERCON_TEST_TOKEN_B", "b-secret"),
        ],
        &[
            ("PERCON_TEST_TOKEN_A", "same-secret"),
            ("PERCON_TEST_TOKEN_B", "same-secret"),
        ],
    ];
    for env in cases {
        let mut cmd = std::process::Command::new(bin);
        cmd.env_remove("PERCON_TEST_TOKEN_A")
            .env_remove("PERCON_TEST_TOKEN_B");
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        assert!(!out.status.success(), "started with {env:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("refusing to start"), "stderr: {stderr}");
        for (_, v) in env {
            if !v.is_empty() {
                assert!(!stderr.contains(v), "credential leaked to stderr");
            }
        }
    }
}
