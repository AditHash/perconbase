# PerconBase implementation plan

Revision 1 · 2026-12-18 · Aditya approved M1 on 2026-12-18. Claude may implement M1 only. ChatGPT owns the plan and reviews the implementation.

## M1 — Rust MCP compatibility probe

**Claude's assignment.** Start from current main on `claude/m1-rust-mcp`. Check for existing work first and preserve local changes. Keep all implementation, tests, lockfile and run instructions under `poc/rust-mcp/`. Leave the Python prototype intact. Submit a draft PR against main and stop for review. Do not merge or push directly to main.

1. Use Rust, official `rmcp`, Tokio and Streamable HTTP on loopback at `/mcp`. Use Axum, Serde, serde_json and schemars for routing and schemas. Use the rmcp client with reqwest in integration tests. Commit Cargo.lock. Ask before adding other direct dependencies. Use synthetic data in memory only. Restart clears the records.
2. Configure two distinct test credentials via environment variables. Fail closed on missing or identical credentials. Authenticate each request, bind sessions to the authenticated client and derive authorship server-side. Client A can create and read. Client B can only read. Keep credentials and payloads out of logs and Git.
3. Expose exactly two tools. `create_memory({content})` accepts a nonblank string up to 500 characters and returns the assigned ID. Reject extra fields. `get_profile({})` returns the shared demo records with ID, content and author in insertion order. Only this synthetic fixture treats every record as profile-visible.
4. Test through MCP over HTTP. Verify tool discovery, empty profile, A writing a unique marker and B reading it in a separate session. Verify B cannot write, invalid credentials fail, cross-client session reuse fails, malformed writes leave state unchanged and restart clears data. Include reproducible commands, expected responses and actual results for formatting, Clippy and tests.
5. Document what each hosted client needs for authentication and HTTPS using official sources. Distinguish demonstrated results from assumptions. Local tests alone cannot establish hosted compatibility. No public deployment, tunnels, OAuth service, persistent storage, dashboard or extra tools in M1.

**Review and deviations.** ChatGPT checks the diff, tests and evidence against these numbered requirements. Follow AGENTS.md. If a requirement is blocked, report the problem, smallest proposed change and impact under Questions for the planner below. Stop implementation until ChatGPT revises this plan or Aditya directs otherwise. Claude may append a dated handoff entry in this file on the PR branch. Do not rewrite the plan or mark your own review complete.

### Later milestones (pending review)

- M2 — Test authenticated HTTPS with real ChatGPT and Claude connectors using dummy data. Verify one writes and the other reads, then verify a denied write. Record any platform limitations before choosing a deployment or migration path.
- M3 — Decide the storage and approval policies first. Then test persistent CRUD, scoped search, version conflicts, deletion, audit and backup recovery.
- M4 — Owner controls, import/export and self-hosting documentation. Verify access revocation and recovery before using personal data.


## M1 contract details

- Use port 8001 and environment variables `PERCON_TEST_TOKEN_A` and `PERCON_TEST_TOKEN_B` for nonempty bearer tokens. Reject unauthenticated HTTP requests with 401. Reject a different authenticated owner of an existing session with 403. Reject unauthorized tool writes with an MCP tool error. Invalid arguments must produce an MCP error.
- Store an ordered in-memory list of records. Each record has a positive integer `id` starting at 1, a string `content` and an `author` of A or B. Count Unicode scalar values before trimming, reject whitespace-only values and preserve accepted text. Each valid write appends one record. Return structured results such as `{"id":1}` and `{"records":[{"id":1,"content":"demo","author":"A"}]}`.
- From the crate directory run `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked`. Report failures and unrun checks explicitly. Review requires passing checks, a scoped diff and reproducible evidence for each M1 requirement.

## Questions for the planner

No open questions yet. Claude should append the requirement number, blocker and proposed resolution here if needed.

## Implementation handoff

- 2026-12-18 (Claude): Implemented M1 on `claude/m1-rust-mcp` under `poc/rust-mcp/`; draft PR opened for ChatGPT review. fmt, clippy and tests pass (2 unit, 9 integration over MCP/HTTP). Evidence and six reviewer notes are in `poc/rust-mcp/README.md`; requirement 5 research is in the same README. Neither hosted client documents support for plain static bearer tokens except Claude's limited beta, which affects M2. No questions are blocking. Stopped here: no merge, deployment or M2 work.
- 2026-12-18 (Claude): Addressed the review follow-up on PR #1. The Bearer scheme is now case-insensitive (RFC 9110 section 11.1), and other schemes and bad credentials are still rejected. Added HTTP tests for unauthenticated and cross-client POST, GET and DELETE on an existing session, checking that nothing is disclosed and state is unchanged. Checks pass (3 unit, 11 integration). PR stays in draft for review.
