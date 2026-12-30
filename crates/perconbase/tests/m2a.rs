//! M2a evidence: every test drives the real binary. MCP tests run `perconbase serve` as a
//! stdio child process per client, all against one SQLite file in a temporary data directory.
//! All data and credentials here are synthetic.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rmcp::{
    RoleClient, ServiceExt,
    model::{CallToolRequestParams, CallToolResult, ErrorCode},
    service::{RunningService, ServiceError},
    transport::TokioChildProcess,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_perconbase");
const TOKEN_ENV: &str = "PERCON_CLIENT_TOKEN";

struct Fixture {
    _tmp: TempDir,
    data: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let f = Self { _tmp: tmp, data };
        f.ok(&["init"]);
        f
    }

    fn cli(&self, args: &[&str]) -> Output {
        Command::new(BIN)
            .arg("--data-dir")
            .arg(&self.data)
            .args(args)
            .env_remove(TOKEN_ENV)
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.cli(args);
        assert!(
            out.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// Register a client and return its credential.
    fn add_client(&self, name: &str, allow: &str, owner: Option<&str>) -> String {
        let mut args = vec!["client", "add", name, "--allow", allow];
        if let Some(o) = owner {
            args.extend(["--owner", o]);
        }
        self.ok(&args).trim().to_owned()
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.data.join("perconbase.db")).unwrap()
    }

    fn memory_count(&self) -> i64 {
        self.db()
            .query_row("SELECT COUNT(*) FROM memories", [], |r| r.get(0))
            .unwrap()
    }
}

type Client = RunningService<RoleClient, ()>;

async fn connect(data: &Path, token: &str) -> Client {
    let mut cmd = tokio::process::Command::new(BIN);
    cmd.arg("--data-dir")
        .arg(data)
        .arg("serve")
        .env(TOKEN_ENV, token);
    ().serve(TokioChildProcess::new(cmd).unwrap())
        .await
        .unwrap()
}

async fn call(c: &Client, tool: &'static str, args: Value) -> Result<CallToolResult, ServiceError> {
    let mut params = CallToolRequestParams::new(tool);
    if let Value::Object(map) = args {
        params = params.with_arguments(map);
    }
    c.call_tool(params).await
}

async fn create(c: &Client, content: &str, visible: bool) -> i64 {
    let res = call(
        c,
        "create_memory",
        json!({ "content": content, "profile_visible": visible }),
    )
    .await
    .unwrap();
    assert_ne!(res.is_error, Some(true), "create failed: {res:?}");
    res.structured_content.unwrap()["id"].as_i64().unwrap()
}

async fn profile(c: &Client) -> Value {
    let res = call(c, "get_profile", json!({})).await.unwrap();
    assert_ne!(res.is_error, Some(true), "get_profile failed: {res:?}");
    res.structured_content.unwrap()
}

fn tool_text(res: &CallToolResult) -> String {
    serde_json::to_value(&res.content).unwrap().to_string()
}

#[tokio::test]
async fn discovery_lists_the_two_tools() {
    let f = Fixture::new();
    let a = connect(&f.data, &f.add_client("claude", "read,create", None)).await;
    let info = a.peer_info().unwrap();
    assert_eq!(info.server_info.as_ref().unwrap().name, "perconbase");
    let tools = a.list_all_tools().await.unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    names.sort();
    assert_eq!(names, ["create_memory", "get_profile"]);
    let create = tools.iter().find(|t| t.name == "create_memory").unwrap();
    let schema = Value::Object((*create.input_schema).clone());
    assert_eq!(schema["required"], json!(["content"]));
    assert_eq!(schema["additionalProperties"], false);
    assert!(
        schema["properties"]["profile_visible"]
            .to_string()
            .contains("boolean")
    );
    a.cancel().await.unwrap();
}

#[tokio::test]
async fn two_stdio_clients_share_one_database() {
    let f = Fixture::new();
    let a = connect(&f.data, &f.add_client("claude", "read,create", None)).await;
    let b = connect(&f.data, &f.add_client("codex", "read", None)).await;
    assert_eq!(profile(&b).await, json!({ "records": [] }));
    let marker = "m2a-shared-marker-91c4";
    assert_eq!(create(&a, marker, true).await, 1);
    assert_eq!(
        profile(&b).await,
        json!({ "records": [{ "id": 1, "content": marker, "author": "claude" }] })
    );
    a.cancel().await.unwrap();
    b.cancel().await.unwrap();
}

#[tokio::test]
async fn memories_persist_across_restarts() {
    let f = Fixture::new();
    let token = f.add_client("claude", "read,create", None);
    let a = connect(&f.data, &token).await;
    create(&a, "survives restart", true).await;
    a.cancel().await.unwrap();

    let a = connect(&f.data, &token).await;
    assert_eq!(
        profile(&a).await,
        json!({ "records": [{ "id": 1, "content": "survives restart", "author": "claude" }] })
    );
    assert_eq!(create(&a, "second", true).await, 2);
    a.cancel().await.unwrap();
}

#[tokio::test]
async fn denied_write_leaves_data_intact() {
    let f = Fixture::new();
    let a = connect(&f.data, &f.add_client("claude", "read,create", None)).await;
    let b = connect(&f.data, &f.add_client("codex", "read", None)).await;
    create(&a, "baseline", true).await;
    let before = profile(&b).await;

    let res = call(
        &b,
        "create_memory",
        json!({ "content": "from a read-only client" }),
    )
    .await
    .unwrap();
    assert_eq!(res.is_error, Some(true));
    assert!(tool_text(&res).contains("permission denied"));
    assert_eq!(profile(&b).await, before);
    assert_eq!(f.memory_count(), 1);

    // A client with create but without read cannot read the profile.
    let w = connect(&f.data, &f.add_client("writer", "create", None)).await;
    let res = call(&w, "get_profile", json!({})).await.unwrap();
    assert_eq!(res.is_error, Some(true));
    assert!(!tool_text(&res).contains("baseline"));
    for c in [a, b, w] {
        c.cancel().await.unwrap();
    }
}

#[tokio::test]
async fn profile_shows_only_explicitly_visible_memories() {
    let f = Fixture::new();
    let a = connect(&f.data, &f.add_client("claude", "read,create", None)).await;
    let res = call(
        &a,
        "create_memory",
        json!({ "content": "private by default" }),
    )
    .await
    .unwrap();
    assert_eq!(res.structured_content, Some(json!({ "id": 1 })));
    create(&a, "explicitly private", false).await;
    create(&a, "on the profile", true).await;
    assert_eq!(
        profile(&a).await,
        json!({ "records": [{ "id": 3, "content": "on the profile", "author": "claude" }] })
    );
    assert_eq!(
        f.memory_count(),
        3,
        "private memories are stored, just not on the profile"
    );
    a.cancel().await.unwrap();
}

#[tokio::test]
async fn malformed_input_is_rejected_without_changes() {
    let f = Fixture::new();
    let a = connect(&f.data, &f.add_client("claude", "read,create", None)).await;
    create(&a, "baseline", true).await;
    let before = profile(&a).await;

    let bad = [
        json!({}),
        json!({ "content": "" }),
        json!({ "content": " \n\t " }),
        json!({ "content": "x".repeat(501) }),
        json!({ "content": format!("  {} ", "y".repeat(498)) }),
        json!({ "content": 7 }),
        json!({ "content": null }),
        json!({ "content": "ok", "profile_visible": "yes" }),
        json!({ "content": "ok", "author": "codex" }),
        json!({ "content": "ok", "owner": "someone-else" }),
        json!({ "content": "ok", "permissions": ["delete"] }),
    ];
    for args in bad {
        match call(&a, "create_memory", args.clone()).await {
            Err(ServiceError::McpError(e)) => {
                assert_eq!(e.code, ErrorCode::INVALID_PARAMS, "{args}")
            }
            other => panic!("expected invalid params for {args}, got {other:?}"),
        }
    }
    assert_eq!(profile(&a).await, before);
    assert_eq!(f.memory_count(), 1);

    // Boundary: 500 scalar values is accepted, and text is kept exactly as sent.
    let five_hundred = "é".repeat(500);
    create(&a, &five_hundred, true).await;
    create(&a, "  spaced  \n", true).await;
    let records = profile(&a).await["records"].as_array().unwrap().clone();
    assert_eq!(records[1]["content"], five_hundred);
    assert_eq!(records[2]["content"], "  spaced  \n");
    a.cancel().await.unwrap();
}

// Review follow-up: get_profile takes no arguments. Identity, permission or other keys are
// invalid params and return no profile data; omitted arguments and {} both work.
#[tokio::test]
async fn get_profile_rejects_any_arguments() {
    let f = Fixture::new();
    let a = connect(&f.data, &f.add_client("claude", "read,create", None)).await;
    let marker = "m2a-profile-args-marker";
    create(&a, marker, true).await;

    let omitted = a
        .call_tool(CallToolRequestParams::new("get_profile"))
        .await
        .unwrap();
    assert_ne!(omitted.is_error, Some(true));
    assert!(
        omitted
            .structured_content
            .unwrap()
            .to_string()
            .contains(marker)
    );
    assert!(
        profile(&a).await.to_string().contains(marker),
        "{{}} must work"
    );

    let bad = [
        json!({ "owner": "someone-else" }),
        json!({ "owner_id": 2 }),
        json!({ "permissions": ["read", "create", "delete"] }),
        json!({ "client": "codex" }),
        json!({ "anything": true }),
        json!({ "limit": 10, "nested": { "x": 1 } }),
    ];
    for args in bad {
        match call(&a, "get_profile", args.clone()).await {
            Err(ServiceError::McpError(e)) => {
                assert_eq!(e.code, ErrorCode::INVALID_PARAMS, "{args}");
                assert!(
                    !format!("{e:?}").contains(marker),
                    "error for {args} disclosed data"
                );
            }
            other => panic!("expected invalid params for {args}, got {other:?}"),
        }
    }
    let tools = a.list_all_tools().await.unwrap();
    let schema = &tools
        .iter()
        .find(|t| t.name == "get_profile")
        .unwrap()
        .input_schema;
    assert_eq!(
        Value::Object((**schema).clone())["additionalProperties"],
        false
    );
    a.cancel().await.unwrap();
}

// Review follow-up: absent WAL and SHM sidecars are fine (a closed database has none).
#[test]
fn missing_sidecars_are_allowed() {
    let f = Fixture::new();
    for name in ["perconbase.db-wal", "perconbase.db-shm"] {
        assert!(
            !f.data.join(name).exists(),
            "{name} should not exist while closed"
        );
    }
    assert!(f.cli(&["client", "list"]).status.success());
}

#[tokio::test]
async fn revocation_applies_to_a_running_server() {
    let f = Fixture::new();
    let a = connect(&f.data, &f.add_client("claude", "read,create", None)).await;
    create(&a, "before revocation", true).await;

    f.ok(&["client", "revoke", "claude"]);

    let res = call(&a, "get_profile", json!({})).await.unwrap();
    assert_eq!(res.is_error, Some(true));
    assert!(tool_text(&res).contains("revoked"));
    assert!(!tool_text(&res).contains("before revocation"));
    let res = call(
        &a,
        "create_memory",
        json!({ "content": "after revocation" }),
    )
    .await
    .unwrap();
    assert_eq!(res.is_error, Some(true));
    assert_eq!(f.memory_count(), 1);
    a.cancel().await.unwrap();

    let list = f.ok(&["client", "list"]);
    assert!(list.contains("claude") && list.contains("revoked at"));
}

/// Write `n` memories from one client, one request at a time on its stdio connection.
async fn write_many(client: &Client, tag: &str, n: usize) -> Vec<i64> {
    let mut ids = Vec::with_capacity(n);
    for i in 0..n {
        ids.push(create(client, &format!("{tag}-{i}"), true).await);
    }
    ids
}

// Three server processes write at the same time; SQLite WAL, busy waits and immediate
// transactions must give every write a unique id with no gaps.
#[tokio::test]
async fn concurrent_writers_get_unique_ordered_ids() {
    let f = Fixture::new();
    let a = connect(&f.data, &f.add_client("claude", "read,create", None)).await;
    let b = connect(&f.data, &f.add_client("codex", "read,create", None)).await;
    let c = connect(&f.data, &f.add_client("desktop", "read,create", None)).await;
    let (ia, ib, ic) = tokio::join!(
        write_many(&a, "a", 20),
        write_many(&b, "b", 20),
        write_many(&c, "c", 20)
    );
    let mut ids: Vec<i64> = ia.into_iter().chain(ib).chain(ic).collect();
    ids.sort();
    assert_eq!(ids, (1..=60).collect::<Vec<_>>());
    assert_eq!(profile(&a).await["records"].as_array().unwrap().len(), 60);
    for client in [a, b, c] {
        client.cancel().await.unwrap();
    }
}

#[test]
fn serve_fails_closed_on_missing_or_bad_credentials() {
    let f = Fixture::new();
    let revoked = f.add_client("old", "read", None);
    f.ok(&["client", "revoke", "old"]);
    let cases: [Option<&str>; 5] = [
        None,
        Some(""),
        Some("not-a-credential"),
        Some("pcb_0000000000000000000000000000000000000000000000000000000000000000"),
        Some(revoked.as_str()),
    ];
    for token in cases {
        let mut cmd = Command::new(BIN);
        cmd.arg("--data-dir")
            .arg(&f.data)
            .arg("serve")
            .env_remove(TOKEN_ENV);
        if let Some(t) = token {
            cmd.env(TOKEN_ENV, t);
        }
        let out = cmd.stdin(std::process::Stdio::null()).output().unwrap();
        assert!(!out.status.success(), "started with {token:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("refusing to start"), "{stderr}");
        if let Some(t) = token.filter(|t| !t.is_empty()) {
            assert!(!stderr.contains(t), "credential echoed to stderr");
        }
        assert!(out.stdout.is_empty());
    }
}

#[tokio::test]
async fn owners_are_isolated() {
    let f = Fixture::new();
    f.ok(&["init", "--owner", "alice"]);
    f.ok(&["init", "--owner", "bob"]);
    let alice = connect(
        &f.data,
        &f.add_client("claude", "read,create", Some("alice")),
    )
    .await;
    let bob = connect(&f.data, &f.add_client("claude", "read,create", Some("bob"))).await;

    assert_eq!(create(&alice, "alice-only-marker", true).await, 1);
    assert_eq!(profile(&bob).await, json!({ "records": [] }));
    assert_eq!(
        create(&bob, "bob-only-marker", true).await,
        1,
        "ids are per owner"
    );
    assert_eq!(
        profile(&alice).await,
        json!({ "records": [{ "id": 1, "content": "alice-only-marker", "author": "claude" }] })
    );
    // Without --owner, commands refuse to guess when several owners exist.
    assert!(!f.cli(&["client", "list"]).status.success());
    alice.cancel().await.unwrap();
    bob.cancel().await.unwrap();
}

#[tokio::test]
async fn audit_log_records_operations_without_payloads() {
    let f = Fixture::new();
    let a = connect(&f.data, &f.add_client("claude", "read,create", None)).await;
    let b = connect(&f.data, &f.add_client("codex", "read", None)).await;
    let marker = "m2a-audit-secret-content";
    create(&a, marker, true).await;
    profile(&b).await;
    call(&b, "create_memory", json!({ "content": marker }))
        .await
        .unwrap();
    let _ = call(&a, "create_memory", json!({ "content": "" })).await;
    a.cancel().await.unwrap();
    b.cancel().await.unwrap();

    let db = f.db();
    let mut stmt = db
        .prepare(
            "SELECT operation, result, record_id, client_id IS NOT NULL FROM audit_log ORDER BY id",
        )
        .unwrap();
    let rows: Vec<(String, String, Option<i64>, bool)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            ("create_memory".into(), "ok".into(), Some(1), true),
            ("get_profile".into(), "ok".into(), None, true),
            ("create_memory".into(), "denied".into(), None, true),
            ("create_memory".into(), "invalid".into(), None, true),
        ]
    );
    let dump: String = db
        .query_row(
            "SELECT group_concat(operation || result || COALESCE(record_id, ''), '|') FROM audit_log",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!dump.contains(marker));
}

#[test]
fn cli_shows_credentials_only_once_and_validates_input() {
    let f = Fixture::new();
    let token = f.add_client("claude", "read,create", None);
    assert!(token.starts_with("pcb_") && token.len() == 68);
    let list = f.ok(&["client", "list"]);
    assert!(list.contains("claude\tcreate,read"));
    assert!(!list.contains(&token[4..]), "list printed a credential");

    let dup = f.cli(&["client", "add", "claude", "--allow", "read"]);
    assert!(!dup.status.success());
    let bad = f.cli(&["client", "add", "x", "--allow", "delete"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("unknown action"));

    let stored: Vec<u8> = f
        .db()
        .query_row(
            "SELECT s.token_hash FROM stdio_credentials s JOIN clients c ON c.id = s.client_id WHERE c.name = 'claude'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored.len(), 32, "only a SHA-256 digest is stored");
    let version: i64 = f
        .db()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 2);
    f.ok(&["init"]); // re-running init is safe
}

#[cfg(unix)]
mod unix_files {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn data_dir_and_database_files_are_owner_only() {
        let f = Fixture::new();
        let a = connect(&f.data, &f.add_client("claude", "read,create", None)).await;
        create(&a, "while running", true).await;
        assert_eq!(mode(&f.data), 0o700);
        for name in ["perconbase.db", "perconbase.db-wal", "perconbase.db-shm"] {
            let p = f.data.join(name);
            assert!(p.exists(), "{name} missing while server runs");
            assert_eq!(mode(&p), 0o600, "{name}");
        }
        a.cancel().await.unwrap();
    }

    #[test]
    fn unsafe_paths_are_rejected_not_fixed() {
        // Existing directory readable by others.
        let tmp = tempfile::tempdir().unwrap();
        let open_dir = tmp.path().join("open");
        std::fs::create_dir(&open_dir).unwrap();
        std::fs::set_permissions(&open_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out = Command::new(BIN)
            .arg("--data-dir")
            .arg(&open_dir)
            .arg("init")
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("chmod 700"));
        assert_eq!(mode(&open_dir), 0o755, "permissions were silently changed");

        // Symlinked data directory.
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let out = Command::new(BIN)
            .arg("--data-dir")
            .arg(&link)
            .arg("init")
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("symbolic link"));

        // Database file readable by others, inside a private directory.
        let f = Fixture::new();
        let db = f.data.join("perconbase.db");
        std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o644)).unwrap();
        let out = f.cli(&["client", "list"]);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("chmod 600"));
        assert_eq!(mode(&db), 0o644);

        // Missing data directory: commands other than init do not create it.
        let missing = tmp.path().join("missing");
        let out = Command::new(BIN)
            .arg("--data-dir")
            .arg(&missing)
            .args(["client", "list"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("perconbase init"));
        assert!(!missing.exists());
    }
}

#[cfg(windows)]
mod windows_files {
    use super::*;

    // `init` creates the data directory with a protected ACL (current user and SYSTEM only),
    // and the database inside inherits it. This exercises the ACL creation and verification code.
    #[tokio::test]
    async fn init_creates_a_protected_directory_that_verifies() {
        let f = Fixture::new();
        let a = connect(&f.data, &f.add_client("claude", "read,create", None)).await;
        create(&a, "while running", true).await;
        // Reopening verifies the directory, database, WAL and SHM ACLs.
        assert!(f.cli(&["client", "list"]).status.success());
        a.cancel().await.unwrap();
    }

    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_NORMAL,
    };

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    /// The current user's SID string, from `whoami /user`.
    fn user_sid() -> String {
        let out = Command::new("whoami")
            .args(["/user", "/fo", "csv", "/nh"])
            .output()
            .unwrap();
        let line = String::from_utf8(out.stdout).unwrap();
        line.trim()
            .rsplit(',')
            .next()
            .unwrap()
            .trim_matches('"')
            .to_owned()
    }

    /// `icacls` listing, for failure messages.
    fn acl(p: &Path) -> String {
        let out = Command::new("icacls").arg(p).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Run `f` with security attributes built from an exact SDDL string.
    fn with_sddl<T>(sddl: &str, f: impl FnOnce(*const SECURITY_ATTRIBUTES) -> T) -> T {
        let w: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: valid SDDL string; sd freed below.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        };
        assert_ne!(ok, 0, "bad SDDL {sddl}");
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let out = f(&sa);
        // SAFETY: allocated above.
        unsafe { LocalFree(sd.cast()) };
        out
    }

    fn create_dir_with(path: &Path, sddl: &str) {
        let w = wide(path);
        // SAFETY: valid path and security attributes.
        let ok = with_sddl(sddl, |sa| unsafe { CreateDirectoryW(w.as_ptr(), sa) });
        assert_ne!(
            ok,
            0,
            "CreateDirectoryW: {}",
            std::io::Error::last_os_error()
        );
    }

    fn create_file_with(path: &Path, sddl: &str) {
        let w = wide(path);
        // SAFETY: valid path and security attributes; the handle is closed below.
        let h = with_sddl(sddl, |sa| unsafe {
            CreateFileW(
                w.as_ptr(),
                GENERIC_WRITE,
                0,
                sa,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        });
        assert_ne!(
            h,
            INVALID_HANDLE_VALUE,
            "CreateFileW: {}",
            std::io::Error::last_os_error()
        );
        // SAFETY: valid handle from CreateFileW.
        unsafe { CloseHandle(h) };
    }

    // Review follow-up: a protected directory owned by this user and granting only this user,
    // but with no entry that new files inherit, would let SQLite's WAL and SHM files get a
    // default ACL. It must be rejected before anything is created in it.
    #[test]
    fn existing_directory_without_file_inheritance_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("no-inherit");
        let sid = user_sid();
        create_dir_with(&dir, &format!("O:{sid}D:P(A;;FA;;;{sid})"));
        let out = Command::new(BIN)
            .arg("--data-dir")
            .arg(&dir)
            .arg("init")
            .output()
            .unwrap();
        assert!(!out.status.success(), "accepted: {}", acl(&dir));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("would not inherit"),
            "{stderr}\n{}",
            acl(&dir)
        );
        assert!(
            !dir.join("perconbase.db").exists(),
            "database created in an unsafe directory"
        );
    }

    // Review follow-up: an existing sidecar that this user cannot access is an error, not
    // "missing". (A missing sidecar is fine: see `missing_sidecars_are_allowed`.)
    #[test]
    fn inaccessible_sidecar_is_rejected() {
        let f = Fixture::new();
        let wal = f.data.join("perconbase.db-wal");
        create_file_with(&wal, "D:P"); // protected, empty DACL: nobody is granted access
        let out = f.cli(&["client", "list"]);
        assert!(
            !out.status.success(),
            "opened with an inaccessible WAL file: {}",
            acl(&wal)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("unsafe path") && stderr.contains("perconbase.db-wal"),
            "{stderr}"
        );
    }

    // A directory created normally inherits its parent's permissions, which are not private.
    #[test]
    fn existing_directory_with_inherited_permissions_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let out = Command::new(BIN)
            .arg("--data-dir")
            .arg(&plain)
            .arg("init")
            .output()
            .unwrap();
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("unsafe path"), "{stderr}");
        assert!(!plain.join("perconbase.db").exists());
    }
}
