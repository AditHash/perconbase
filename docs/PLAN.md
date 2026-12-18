# PerconBase implementation plan

Revision 3.1 · 2026-12-19 · Approved by Aditya. M1 merged. Claude may start M2a only on `claude/m2-local` from current main. Preserve existing work. Submit a draft PR and stop for review. The Keycloak assignment is superseded.

## M1 — Rust MCP compatibility probe

**Claude's assignment.** Start from current main on `claude/m1-rust-mcp`. Check for existing work first and preserve local changes. Keep all implementation, tests, lockfile and run instructions under `poc/rust-mcp/`. Leave the Python prototype intact. Submit a draft PR against main and stop for review. Do not merge or push directly to main.

1. Use Rust, official `rmcp`, Tokio and Streamable HTTP on loopback at `/mcp`. Use Axum, Serde, serde_json and schemars for routing and schemas. Use the rmcp client with reqwest in integration tests. Commit Cargo.lock. Ask before adding other direct dependencies. Use synthetic data in memory only. Restart clears the records.
2. Configure two distinct test credentials via environment variables. Fail closed on missing or identical credentials. Authenticate each request, bind sessions to the authenticated client and derive authorship server-side. Client A can create and read. Client B can only read. Keep credentials and payloads out of logs and Git.
3. Expose exactly two tools. `create_memory({content})` accepts a nonblank string up to 500 characters and returns the assigned ID. Reject extra fields. `get_profile({})` returns the shared demo records with ID, content and author in insertion order. Only this synthetic fixture treats every record as profile-visible.
4. Test through MCP over HTTP. Verify tool discovery, empty profile, A writing a unique marker and B reading it in a separate session. Verify B cannot write, invalid credentials fail, cross-client session reuse fails, malformed writes leave state unchanged and restart clears data. Include reproducible commands, expected responses and actual results for formatting, Clippy and tests.
5. Document what each hosted client needs for authentication and HTTPS using official sources. Distinguish demonstrated results from assumptions. Local tests alone cannot establish hosted compatibility. No public deployment, tunnels, OAuth service, persistent storage, dashboard or extra tools in M1.

**Review and deviations.** ChatGPT checks the diff, tests and evidence against these numbered requirements. Follow AGENTS.md. If a requirement is blocked, report the problem, smallest proposed change and impact under Questions for the planner below. Stop implementation until ChatGPT revises this plan or Aditya directs otherwise. Claude may append a dated handoff entry in this file on the PR branch. Do not rewrite the plan or mark your own review complete.

## M2 — local personal memory

The project aims to offer free, open-source self-hosting. A later hosted service may charge for operation. The project uses AGPL-3.0-only. Set the same license identifier in the new crate.

M1 demonstrated two tools using test clients and volatile data. M2 introduces persistence. Keep both prototypes intact. After approval, branch from current main as `claude/m2-local` and build in `crates/perconbase/`. Use Rust, rmcp, Tokio, Serde, schemars and rusqlite with bundled SQLite and FTS5. Commit Cargo.lock. Ship one binary with embedded migrations. No external database, model service, accounts or network listener required.

### Access and ownership

- Run one stdio process per client against the same local database. Configure each client with its own random credential via environment. Provide local CLI commands to initialize the owner, issue a client credential once, list grants and revoke access. Store only SHA-256 digests of 32 random bytes generated with the OS RNG. Use sha2 and getrandom. Follow the platform file protections below. Keep credentials and contents out of logs and Git.
- Resolve each request to an owner, client and allowed actions from trusted credentials. Recheck revocation on each call. Deny by default. Reject unknown fields, including supplied identity or permissions. Never allow MCP tools to change grants. Local processes with direct access to the owner's files can bypass these controls. Document that trust boundary.
- Scope every query, index result, history entry, export and mutation to the authenticated owner. Use owner-scoped foreign keys. A future OAuth adapter must produce the same identity and permissions. Hosted isolation needs separate verification.

### M2a implementation decisions

- **Windows.** Default to `%LOCALAPPDATA%\PerconBase`. Require a private directory with an explicit protected access control list for the current user SID and SYSTEM only. Create it securely before writing any data. Verify ownership and permissions on existing paths and SQLite files, including WAL and SHM. Reject unsafe paths, reparse points and unverifiable permissions with remediation guidance. Never rewrite existing permissions silently. Inherited permissions from the verified private directory are sufficient for new files. Use a standard Windows account to verify access and confirm a different ordinary account cannot read the files.
- **Unix.** Use the user’s local data directory with a dedicated private subdirectory. Require owner access only (0700 directories, 0600 files), restrictive creation permissions and ownership checks. Reject symlinks in the application directory and unsafe existing files. Apply the same rules to custom data directories on both platforms.
- **Dependencies.** Alongside the M2 stack and credential crates above, allow serde_json for protocol values, clap for CLI parsing, dirs for local data paths, target-specific windows-sys for Windows security APIs and libc for Unix file creation protections if needed. Allow tempfile for tests. Use std::time Unix seconds in UTC and record versions for ordering changes. Commit Cargo.lock. Raise additional direct dependency needs in Questions for the planner.
- **Keys.** Generate a separate key for each registration. Show it once via the owner CLI. Pass it to the stdio server as `PERCON_CLIENT_TOKEN` in that client’s process environment. Prefer a client’s secret storage when supported. If a client needs a literal value in its configuration, document its location and restrict access to that user. Use placeholders in examples. Never use global environment variables, command arguments, repository files or shared configuration for secrets. Rotate by issuing a replacement and revoking the old grant. A process running as the same OS user may still read local secrets or invoke the owner CLI.

### Delivery sequence

1. **M2a — first draft PR.** Implement local credentials, a shared SQLite file, migrations and only the M1 tools. Preserve the M1 content rules and response fields. Persist owner, record ID, text, author client, version, creation and update times, profile visibility and optional deletion time. New records are private to the owner and excluded from the profile unless explicitly marked profile-visible on creation. Add optional `profile_visible` to `create_memory`. Return only active profile records via `get_profile`. Use WAL, bounded busy waits and transactions. Record operation, owner/client when known, result, time and record ID in an audit log without payloads. Stop for review.
2. **M2b — retrieval.** Add `get_memory`, `list_memories`, `search_memories` and `list_categories`. Add optional category, tags and owner-scoped FTS5 search. Require read permission for all five retrieval tools including profile. Paginate lists and searches. Exclude deleted records everywhere.
3. **M2c — changes and portability.** Add `update_memory`, `delete_memory`, `restore_memory` and `export_memories`. Grant create, update, delete, restore and export independently. Require read as well for restore and export. Keep prior versions and actor IDs transactionally, require expected versions on changes, reject stale writes, soft-delete and restore as a new version. Export active records as JSON. Document retention and consistent online backup and recovery. Finalize M2b and M2c schemas in this plan before their respective PRs.

### Evidence for review

Use synthetic fixtures. Run cargo fmt --check, cargo clippy --locked --all-targets -- -D warnings and cargo test --locked. Report the commit, commands and results in each draft PR. Demonstrate two independent stdio clients sharing one database, persistence across restarts, denied writes leaving data intact, profile filtering, malformed input rejection, live revocation, concurrent writes, missing credentials and isolation between two fixture owners. Extend coverage as tools land to include search, history, stale versions, restore, export and recovery. Claude owns automated stdio tests and setup instructions. A draft PR may open with desktop checks pending. Aditya or an assistant with authorized access to his Windows PC owns the real-client checks. Record app versions, successful connection, an allowed write, cross-client read, denied write and persistence after restart using synthetic data. Record each app’s observed result separately. Include the Windows file-access check above. ChatGPT reviews evidence and tracks outstanding checks. Claim compatibility only for verified clients. Use existing documentation and README. ChatGPT manages review and merges.

## M3 — optional remote access

Expose Streamable HTTP over HTTPS with an established OAuth provider. Provider selection remains open. Validate token issuer, audience, expiry, revocation and scopes, enforce grants on each call and bind sessions to the verified connection. Document self-hosting and teardown. Verify ChatGPT and Claude with synthetic cross-reads in both directions and a denied write. Obtain approval before public deployment.

## M4 — hosted feasibility

Verify account isolation across all operations, recovery, deletion and revocation before inviting users. Measure CPU, RAM, disk growth, traffic, backups, sign-in and monitoring costs under representative load. Calculate monthly cost per paying user including fixed costs and payment fees. Decide whether to offer hosting and at what price after measurements.

## M1 contract details

- Use port 8001 and environment variables `PERCON_TEST_TOKEN_A` and `PERCON_TEST_TOKEN_B` for nonempty bearer tokens. Reject unauthenticated HTTP requests with 401. Reject a different authenticated owner of an existing session with 403. Reject unauthorized tool writes with an MCP tool error. Invalid arguments must produce an MCP error.
- Store an ordered in-memory list of records. Each record has a positive integer `id` starting at 1, a string `content` and an `author` of A or B. Count Unicode scalar values before trimming, reject whitespace-only values and preserve accepted text. Each valid write appends one record. Return structured results such as `{"id":1}` and `{"records":[{"id":1,"content":"demo","author":"A"}]}`.
- From the crate directory run `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked`. Report failures and unrun checks explicitly. Review requires passing checks, a scoped diff and reproducible evidence for each M1 requirement.

## Questions for the planner

No open questions yet. Claude should append the requirement number, blocker and proposed resolution here if needed.

- 2026-12-19 (Claude), M2a evidence: the Windows ACL code could not be compiled or run in Claude's Linux environment, because the Windows Rust target could not be downloaded. The proposed fix is `.github/workflows/perconbase.yml` on the M2a branch, which runs fmt, Clippy and tests for `crates/perconbase` on ubuntu-latest and windows-latest. The plan doesn't mention CI, so the planner should decide whether to keep it. Without it, the Windows code is verified only on Aditya's PC.

## Implementation handoff

- 2026-12-18 (Claude): Implemented M1 on `claude/m1-rust-mcp` under `poc/rust-mcp/`; draft PR opened for ChatGPT review. fmt, clippy and tests pass (2 unit, 9 integration over MCP/HTTP). Evidence and six reviewer notes are in `poc/rust-mcp/README.md`; requirement 5 research is in the same README. Neither hosted client documents support for plain static bearer tokens except Claude's limited beta, which affects M2. No questions are blocking. Stopped here: no merge, deployment or M2 work.
- 2026-12-18 (Claude): Addressed the review follow-up on PR #1. The Bearer scheme is now case-insensitive (RFC 9110 section 11.1), and other schemes and bad credentials are still rejected. Added HTTP tests for unauthenticated and cross-client POST, GET and DELETE on an existing session, checking that nothing is disclosed and state is unchanged. Checks pass (3 unit, 11 integration). PR stays in draft for review.
- 2026-12-19 (Claude): Implemented M2a on `claude/m2-local` in `crates/perconbase/` (AGPL-3.0-only), and opened a draft PR. It has a stdio MCP server with `create_memory` (optional `profile_visible`, private by default) and `get_profile`, plus a CLI (`init`, `client add/list/revoke`). Storage is SQLite with WAL, a busy timeout, immediate transactions and embedded migrations. Memory ids are per owner. Credentials are SHA-256 digests only and are rechecked on every call, and the audit log holds no payloads. Unix enforces 0700/0600. Windows uses a protected ACL for the user and SYSTEM. Revoked or unauthorized calls return MCP tool errors, and invalid arguments return `-32602`, as in M1. A second owner is created with `init --owner`. Checks pass on Linux (2 unit, 14 integration). The Windows tests run only in CI or on Aditya's PC. Real-client checks for Claude Desktop, Claude Code and Codex are pending on Aditya's PC. Stopped for review.
