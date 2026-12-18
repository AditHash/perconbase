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
- **Bearer scheme** is matched case-insensitively (`Bearer`, `bearer`, `BEARER` and so on), as RFC 9110 section 11.1 requires. The token itself must match exactly.

## Error behaviour

| Case | Response |
|---|---|
| No `Authorization` header, a scheme other than Bearer, a missing token, or an unknown token, on any method (POST, GET, DELETE), including requests inside an existing session | HTTP 401 with `WWW-Authenticate: Bearer` |
| A client using a session that another client created, on any method (POST, GET, DELETE) | HTTP 403; the session and its data are unaffected |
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
test tests::bearer_scheme_parsing ... ok
test tests::credentials_fail_closed ... ok
test tests::content_rules ... ok
test result: ok. 3 passed; 0 failed
test b_cannot_write ... ok
test a_writes_and_b_reads_in_separate_session ... ok
test bearer_scheme_is_case_insensitive ... ok
test binary_fails_closed ... ok
test cross_client_session_reuse_fails ... ok
test boundary_and_text_preserved ... ok
test invalid_credentials_fail ... ok
test discovery_lists_exactly_two_tools ... ok
test restart_clears_data ... ok
test malformed_writes_leave_state_unchanged ... ok
test session_methods_require_owner_credentials ... ok
test result: ok. 11 passed; 0 failed
```

All the checks the plan specifies were run, and none were skipped.

### Requirement by requirement

The integration tests in `tests/m1.rs` all go through MCP over HTTP. Most use the rmcp client with the reqwest transport. The 401, 403 and per-method session checks send raw HTTP/1.1 requests over a Tokio TCP stream, because asserting exact status codes, letter-case variants of the scheme and GET or DELETE on a session needs raw access.

| Plan item | Evidence |
|---|---|
| 1. Stack, loopback `/mcp`, in memory, restart clears | `cargo tree --depth 1` shows direct dependencies: axum, rmcp, schemars, serde, serde_json, tokio, plus rmcp's client and reqwest features as a dev-dependency. No others. `Cargo.lock` is committed. The test `restart_clears_data` and the restart step of the smoke run below show the profile empty after a restart. |
| 2. Two credentials, fail closed, per-request auth, session binding, server-side authorship, A creates and B reads | Fail closed: `credentials_fail_closed` (unit) and `binary_fails_closed` (runs the real binary with missing, empty and identical tokens, and checks that no value is echoed). Bad credentials: `invalid_credentials_fail`. Bearer scheme in any letter case accepted, other schemes and malformed values rejected: `bearer_scheme_is_case_insensitive` and the `bearer_scheme_parsing` unit test. Session binding: `cross_client_session_reuse_fails` (POST, 403 for B and 202 for the owner) and `session_methods_require_owner_credentials`. The second test covers POST, GET and DELETE on an existing session. Each request without a token or with a wrong token gets 401, and each request from B gets 403. No denied response contains the stored record, and A's session survives the denied DELETEs with its one record intact. As a control, A's own DELETE ends the session, and a later request gets 404. Permissions: `b_cannot_write`. Authorship: `a_writes_and_b_reads_in_separate_session`, where the stored author is `"A"`, and the malformed-write case where `"author":"B"` is rejected. |
| 3. Exactly two tools, argument rules, result shape | `discovery_lists_exactly_two_tools` (names, plus a schema with `required: ["content"]` and `additionalProperties: false`). `boundary_and_text_preserved` (500 × `é` accepted; padded text preserved). `malformed_writes_leave_state_unchanged` (nine invalid inputs, each `-32602`, profile unchanged). |
| 4. Tests over MCP/HTTP | All eleven integration tests above, plus the smoke transcript below. |
| 5. Hosted client needs | [Hosted clients](#hosted-clients-authentication-and-https-requirement-5), below. This is documentation only and was not demonstrated. |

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

## Hosted clients: authentication and HTTPS (requirement 5)

Research for M2. Nothing in this section was tested against a real hosted client. M1 ran only on loopback, and **local tests alone cannot establish hosted compatibility**.

Sources were read on 2026-12-18. The summaries below are paraphrased, and each one is labelled:
- **Documented:** an official source says so.
- **Demonstrated:** we ran it.
- **Assumption:** our inference, not yet checked.

### Claude (claude.ai, Desktop, mobile, Claude Code, Cowork)

Source: [Claude docs, Authentication for connectors](https://www.claude.com/docs/connectors/building/authentication), [Claude Help Center, custom connectors](https://support.claude.com/en/articles/11175166-about-claude-s-remote-mcp-integrations), [Claude docs, adding an unlisted connector](https://claude.com/docs/connectors/custom/add-unlisted).

| Topic | Finding | Status |
|---|---|---|
| Auth types | OAuth 2.0 with Dynamic Client Registration (DCR), OAuth 2.0 with a Client ID Metadata Document (CIMD), OAuth with a user-supplied or Anthropic-held client, or no authentication. | Documented |
| Static bearer token | Supported as "static headers": an organization Owner enters a fixed key or token once, and Claude sends it in a request header such as `authorization` on every call. It is a **beta limited to some organizations**. The credential belongs to the organization, so it cannot identify individual users. | Documented |
| Where calls come from | Anthropic's cloud, not the user's machine, even for Desktop and Cowork. Outbound traffic comes from `160.79.104.0/21`. | Documented |
| HTTPS and port | The connector URL is an HTTPS address. A URL with a non-default port (for example `:8443`) is not accepted. | Documented |
| OAuth redirect | Hosted apps use the fixed redirect `https://claude.ai/api/mcp/auth_callback`. Claude Code uses a loopback redirect on an ephemeral port. | Documented |
| Timeouts | Discovery, registration and token endpoints get 10 seconds; refresh gets 30 seconds. | Documented |
| Transport | Streamable HTTP (SSE also supported, possibly deprecated later). | Documented |

**Implications for M2 (assumptions):**
- The M1 server on `127.0.0.1:8001` cannot be reached by Claude. It needs a public HTTPS endpoint on port 443, for example through a reverse proxy or tunnel.
- The M1 static-token scheme works with Claude only if Aditya's account has the static-headers beta. Otherwise the choice is OAuth or no auth.

### ChatGPT (developer mode)

Source: [OpenAI, ChatGPT developer mode guide](https://developers.openai.com/api/docs/guides/developer-mode), [OpenAI Help Center, developer mode and MCP apps](https://help.openai.com/en/articles/12584461).

| Topic | Finding | Status |
|---|---|---|
| Auth types | OAuth, no authentication, or mixed. In mixed mode, `initialize` and tool listing are unauthenticated, and each tool requires OAuth or no auth according to the security schemes in its metadata. For OAuth, ChatGPT can use static OAuth client credentials, CIMD or DCR. | Documented |
| Static bearer token | Not mentioned in the guide. | Documented absence |
| Transport | SSE and streaming HTTP. | Documented |
| URL | The guide names no HTTPS or port rule. It offers a "Secure MCP Tunnel" option as an alternative to a server URL. | Documented |
| Write confirmation | Write actions ask for confirmation by default. Only tools marked with the `readOnlyHint` annotation count as read-only. | Documented |
| Plans | The sources disagree or are silent. The help article describes full developer mode for Business, Enterprise and Edu workspaces, where an admin must enable it. Third-party pages mention Plus and Pro with limits. | Unverified, check in M2 |

**Implications for M2 (assumptions):**
- ChatGPT probably cannot use the M1 static bearer tokens. If that holds, M2 needs OAuth, or a no-auth mode limited to dummy data behind another control. That decision belongs to the planner.
- `get_profile` has no `readOnlyHint` in M1, because the plan did not ask for annotations. ChatGPT would therefore treat it as a write and ask for confirmation each time.

### What M1 demonstrated

**Demonstrated (loopback only):** the server speaks Streamable HTTP at `/mcp` and enforces the two-token permission model. The tests and `scripts/smoke.sh` show this with the rmcp client and with curl.

**Not demonstrated:**
- Any connection from Claude or ChatGPT
- OAuth
- HTTPS
- Behaviour under the `2026-07-28` protocol revision, which removes sessions

## Notes for the reviewer

These are not blockers. Each one is flagged because it touches a contract detail.

1. **Invalid arguments: plan vs. library default.** rmcp turns argument deserialization failures into tool results with `isError: true`. That follows the MCP spec's guidance that input validation errors should be visible to the model. The plan asks for an MCP error, so `create_memory` takes raw arguments and returns JSON-RPC `-32602` itself, while still advertising the schema generated from `CreateMemoryArgs`. The planner may want to choose one convention for later milestones.
2. **Sessions only exist before protocol `2026-07-28`.** Session binding applies to protocol versions that have sessions. rmcp's default client negotiates `2025-11-25`, and so do the tests. Under `2026-07-28` (SEP-2567) there are no sessions, so every request is authenticated on its own and there is nothing to bind.
3. **The session-owner map is never pruned.** Acceptable for an in-memory M1 probe.
4. **Token comparison** is constant-time within equal lengths, and both tokens are always compared, so the timing doesn't reveal which one matched. A length mismatch returns early.
5. **`get_profile` ignores unexpected arguments.** The plan only requires extra fields to be rejected for `create_memory`.
6. **Logging.** No tracing subscriber is installed, so rmcp's internal tracing (which could include payloads) is never emitted.
