# M1: Rust MCP compatibility probe

The M1 implementation of [`docs/PLAN.md`](../../docs/PLAN.md). It is a two-tool MCP server over Streamable HTTP on `127.0.0.1:8001/mcp`, using official `rmcp` 3.16, Tokio and Axum. Records are synthetic, in memory only, and cleared on restart.

## Run

The commands need Rust 1.85 or later (edition 2024; built and tested with 1.97). Run them from this directory.

```bash
export PERCON_TEST_TOKEN_A="$(openssl rand -hex 16)"   # client A: create + read
export PERCON_TEST_TOKEN_B="$(openssl rand -hex 16)"   # client B: read only
cargo run --locked                                    # prints: listening on http://127.0.0.1:8001/mcp
```

The server refuses to start, with exit code 1, if either variable is missing or empty, or if the two are identical. Its message names the variable and never prints a value.

### Checks (the commands the plan specifies)

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

### Manual smoke test

Run this with the server running and the same two tokens exported. It needs `curl` and `jq`.

```bash
./scripts/smoke.sh
```

## Tools

| Tool | Arguments | Result | Who |
|---|---|---|---|
| `create_memory` | `{"content": string}`: nonblank, at most 500 Unicode scalar values counted before trimming, no other fields | `{"id": n}`, ids start at 1 | A only |
| `get_profile` | `{}` | `{"records": [{"id", "content", "author"}]}` in insertion order | A and B |

- **Authorship** comes from the authenticated token, never from the arguments. A field such as `"author": "B"` is rejected as unknown.
- **Accepted text** is stored exactly as sent, including surrounding whitespace.

## Error behaviour

| Case | Response |
|---|---|
| No `Authorization` header, a non-Bearer scheme, or an unknown token | HTTP 401 with `WWW-Authenticate: Bearer` |
| A client using a session that another client created | HTTP 403 |
| B calls `create_memory` | A tool result with `isError: true` ("permission denied"), state unchanged |
| Invalid arguments (missing, blank, too long, wrong type, extra field) | JSON-RPC error `-32602` (invalid params), state unchanged |

## Evidence

Results from 2026-12-18 on Linux, rustc 1.97.0.

### Checks

```text
$ cargo fmt --check
(no output, exit 0)

$ cargo clippy --locked --all-targets -- -D warnings
    Finished `dev` profile [unoptimized + debuginfo] target(s)

$ cargo test --locked
test tests::content_rules ... ok
test tests::credentials_fail_closed ... ok
test result: ok. 2 passed; 0 failed
test b_cannot_write ... ok
test a_writes_and_b_reads_in_separate_session ... ok
test binary_fails_closed ... ok
test cross_client_session_reuse_fails ... ok
test discovery_lists_exactly_two_tools ... ok
test boundary_and_text_preserved ... ok
test invalid_credentials_fail ... ok
test restart_clears_data ... ok
test malformed_writes_leave_state_unchanged ... ok
test result: ok. 9 passed; 0 failed
```

All the checks the plan specifies were run, and none were skipped.

### Requirement by requirement

The integration tests in `tests/m1.rs` all go through MCP over HTTP. Most use the rmcp client with the reqwest transport. The 401 and 403 status checks send raw HTTP/1.1 requests over a Tokio TCP stream, because asserting exact status codes needs raw access.

| Plan item | Evidence |
|---|---|
| 1. Stack, loopback `/mcp`, in memory, restart clears | `cargo tree --depth 1` shows direct dependencies: axum, rmcp, schemars, serde, serde_json, tokio, plus rmcp's client and reqwest features as a dev-dependency. No others. `Cargo.lock` is committed. The test `restart_clears_data` and the restart step of the smoke run below show the profile empty after a restart. |
| 2. Two credentials, fail closed, per-request auth, session binding, server-side authorship, A creates and B reads | Fail closed: `credentials_fail_closed` (unit) and `binary_fails_closed` (runs the real binary with missing, empty and identical tokens, and checks that no value is echoed). Bad credentials: `invalid_credentials_fail`. Session binding: `cross_client_session_reuse_fails`, which shows 403 for B and 202 for the owner. Permissions: `b_cannot_write`. Authorship: `a_writes_and_b_reads_in_separate_session`, where the stored author is `"A"`, and the malformed-write case where `"author":"B"` is rejected. |
| 3. Exactly two tools, argument rules, result shape | `discovery_lists_exactly_two_tools` (names, plus a schema with `required: ["content"]` and `additionalProperties: false`). `boundary_and_text_preserved` (500 × `é` accepted; padded text preserved). `malformed_writes_leave_state_unchanged` (nine invalid inputs, each `-32602`, profile unchanged). |
| 4. Tests over MCP/HTTP | All nine integration tests above, plus the smoke transcript below. |
| 5. Hosted client needs | [`HOSTED_CLIENTS.md`](HOSTED_CLIENTS.md). This is documentation only and was not demonstrated. |

### Smoke run against the real binary on port 8001

The two tokens were random, used only for this run. Session ids are truncated.

```text
== 1. no token -> expect 401
status 401
== 2. A initializes -> expect 200 and a session id
status 200
session: ed924d3e...
status 202 (initialized notification, expect 202)
== 3. A lists tools -> expect create_memory, get_profile
["create_memory","get_profile"]
== 4. A reads empty profile -> expect {"records":[]}
{"records":[]}
== 5. A creates a marker -> expect {"id":1}
{"id":1}
== 6. A sends a blank and an extra-field write -> expect JSON-RPC errors -32602
{"code":-32602,"message":"content must not be blank"}
{"code":-32602,"message":"invalid arguments: unknown field `author`, expected `content`"}
== 7. B reuses A's session -> expect 403
status 403
== 8. B initializes its own session and reads -> expect the A record only
{"records":[{"author":"A","content":"smoke-marker","id":1}]}
== 9. B tries to write -> expect a tool result with isError true
{"isError":true,"text":"permission denied: this client cannot create memories"}
== 10. profile unchanged after the rejected writes
{"records":[{"author":"A","content":"smoke-marker","id":1}]}
```

The server's output for the whole run was the single line `listening on http://127.0.0.1:8001/mcp`. It contained no tokens and no record content. After a restart, `get_profile` returned `{"records":[]}`. Starting with identical tokens printed `refusing to start: PERCON_TEST_TOKEN_A and PERCON_TEST_TOKEN_B must differ` and exited with code 1.

## Notes for the reviewer

These are not blockers. Each one is flagged because it touches a contract detail.

1. **Invalid arguments: plan vs. library default.** rmcp turns argument deserialization failures into tool results with `isError: true`. That follows the MCP spec's guidance that input validation errors should be visible to the model. The plan asks for an MCP error, so `create_memory` takes raw arguments and returns JSON-RPC `-32602` itself, while still advertising the schema generated from `CreateMemoryArgs`. The planner may want to choose one convention for later milestones.
2. **Sessions only exist before protocol `2026-07-28`.** Session binding applies to protocol versions that have sessions. rmcp's default client negotiates `2025-11-25`, and so do the tests. Under `2026-07-28` (SEP-2567) there are no sessions, so every request is authenticated on its own and there is nothing to bind.
3. **The session-owner map is never pruned.** Acceptable for an in-memory M1 probe.
4. **Token comparison** is constant-time within equal lengths, and both tokens are always compared, so the timing doesn't reveal which one matched. A length mismatch returns early.
5. **`get_profile` ignores unexpected arguments.** The plan only requires extra fields to be rejected for `create_memory`.
6. **Logging.** No tracing subscriber is installed, so rmcp's internal tracing (which could include payloads) is never emitted.
