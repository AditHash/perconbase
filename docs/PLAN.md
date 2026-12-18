# PerconBase implementation plan

Revision 2 · 2026-12-18 · M1 merged. Aditya approved M2 implementation. ChatGPT plans and reviews. Claude implements.

## M1 — Rust MCP compatibility probe

**Claude's assignment.** Start from current main on `claude/m1-rust-mcp`. Check for existing work first and preserve local changes. Keep all implementation, tests, lockfile and run instructions under `poc/rust-mcp/`. Leave the Python prototype intact. Submit a draft PR against main and stop for review. Do not merge or push directly to main.

1. Use Rust, official `rmcp`, Tokio and Streamable HTTP on loopback at `/mcp`. Use Axum, Serde, serde_json and schemars for routing and schemas. Use the rmcp client with reqwest in integration tests. Commit Cargo.lock. Ask before adding other direct dependencies. Use synthetic data in memory only. Restart clears the records.
2. Configure two distinct test credentials via environment variables. Fail closed on missing or identical credentials. Authenticate each request, bind sessions to the authenticated client and derive authorship server-side. Client A can create and read. Client B can only read. Keep credentials and payloads out of logs and Git.
3. Expose exactly two tools. `create_memory({content})` accepts a nonblank string up to 500 characters and returns the assigned ID. Reject extra fields. `get_profile({})` returns the shared demo records with ID, content and author in insertion order. Only this synthetic fixture treats every record as profile-visible.
4. Test through MCP over HTTP. Verify tool discovery, empty profile, A writing a unique marker and B reading it in a separate session. Verify B cannot write, invalid credentials fail, cross-client session reuse fails, malformed writes leave state unchanged and restart clears data. Include reproducible commands, expected responses and actual results for formatting, Clippy and tests.
5. Document what each hosted client needs for authentication and HTTPS using official sources. Distinguish demonstrated results from assumptions. Local tests alone cannot establish hosted compatibility. No public deployment, tunnels, OAuth service, persistent storage, dashboard or extra tools in M1.

**Review and deviations.** ChatGPT checks the diff, tests and evidence against these numbered requirements. Follow AGENTS.md. If a requirement is blocked, report the problem, smallest proposed change and impact under Questions for the planner below. Stop implementation until ChatGPT revises this plan or Aditya directs otherwise. Claude may append a dated handoff entry in this file on the PR branch. Do not rewrite the plan or mark your own review complete.

## M2 — authenticated remote connector proof

Aditya approved M2 implementation on 2026-12-18. Start locally with synthetic data. Public exposure and billable hosting remain pending. M1 merged in PR #1.

### Goal and boundaries

Demonstrate that ChatGPT and Claude can connect to the same authenticated HTTPS MCP server, and that separate authorized connections receive independently configurable read and create permissions. Keep the existing Rust M1 loopback probe intact. No personal data, durable memories, full CRUD, production release, dashboard, or unauthenticated public tool calls are in scope.

### Design

1. Implement the M2 server in Rust using the official MCP SDK, Streamable HTTP, and a separate in-memory store. Preserve M1. Expose the same two tools, `get_profile` and `create_memory`. Advertise accurate read-only and write annotations. Reuse validation semantics from M1.
2. Use an established OAuth 2.1-compatible authorization server, not a custom OAuth implementation. The MCP resource server must publish RFC 9728 protected-resource metadata and direct clients to the authorization server discovery metadata. Support authorization code with PKCE and a client registration approach actually supported by both the chosen authorization server and the two clients. Confirm details before selecting the provider; record product, version, configuration and evidence in the existing M2 section of this plan. If no compatible self-hostable provider is established, stop and report the blocker.
3. Validate each access token at the resource server. Validate issuer, audience/resource, signature or introspection response, expiry, and scopes according to token type and provider documentation. Fail closed on missing, invalid, expired, wrong-audience or revoked credentials. Verify client identity and the user-granted connection using authenticated token claims or provider introspection. Do not trust a claimed client name or arbitrary request field. Bind stateful sessions to the authenticated connection. Document supported token revocation and propagation limitations.
4. Configure two separate authorization grants with explicit policies. Grant A can read and create, and grant B can read only. Enforce authorization server-side for every tool call, including direct calls that ignore tool annotations. Derive attribution from the validated identity. If the identity provider cannot distinguish the two grants securely, stop rather than silently sharing privileges.
5. Document a local TLS test setup and an HTTPS deployment on a single host with a reverse proxy, including Docker Compose, health checks and explicit bind addresses. The public endpoint must require authentication. Explain TLS termination, secret provisioning through environment or secret files outside Git, access log redaction, origin and host validation, teardown, token revocation and a kill switch. Do not deploy automatically. Treat a laptop plus tunnel as an alternative and document its uptime limitation. A VPS has recurring costs and requires an explicit host choice before creation.
6. Do not log access tokens, authorization codes, secrets, session identifiers or memory contents. Do not commit secrets, user data, databases or generated certificates. Avoid capturing secrets or personal chat contents in test transcripts.

### First task for Claude Code

Start from current main on `claude/m2-oauth` after checking for existing work. Preserve local changes. Keep the new crate, lockfile, tests and local Compose setup in `poc/rust-mcp-oauth/`. Use the M1 Rust stack with reqwest for provider requests. Keep M1 and Python unchanged.

1. Test Keycloak 26.8.3 locally in an isolated realm with `--features=resource-indicators`. This feature is experimental. Verify availability and discovery before continuing. Pin the tested image digest in Compose. Use local TLS, exact redirect URIs and authorization code with S256 PKCE. Disable implicit and password grants. Keep admin access on loopback.
2. Use predefined clients. OpenAI documents predefined OAuth clients and Claude offers “Your own OAuth client”. Use separate local test registrations with loopback callbacks for the first test. For hosted verification use the exact callbacks shown by each product. Never use wildcards. Configure the Keycloak audience mapper and request the canonical MCP URL as resource at authorization and token exchange.
3. First prove with a synthetic account that authenticated introspection returns active status, the expected audience, subject, client ID, expiry and scopes. Use a fixed trusted issuer and its verified discovery metadata. Verify revocation, wrong resource rejection and PKCE failure. If any required identity or authorization check cannot be established, report evidence under Questions for the planner before building on that assumption.
4. Introspect on every request without caching. Deny access on provider failure. Bind sessions to verified issuer, subject and client ID, with one active grant per registration and subject for this probe. Intersect granted scopes with a server allowlist keyed by that identity. Require `memory.read` for reads and `memory.create` for creates. Unknown identities have no permissions.
5. Test A (read/create) and B (read only) locally. For the two hosted write directions, assign separate read/create registrations to ChatGPT and Claude and a third read-only registration for the denial test. Never elevate B to make a test pass. Report observed results separately from expected behavior.

### Acceptance checks

- Automated tests cover OAuth discovery and invalid or absent, expired, wrong-issuer, wrong-audience and insufficient-scope tokens. Test PKCE and token verification using the chosen provider's supported flow and fixtures. Include an authenticated cross-client session reuse denial and tests confirming that bearer tokens cannot raise permissions.
- Run formatting, Clippy and the full test suite for both M1 and M2. Document exact commands, dependency versions, pass/fail output, and the commit tested. Add integration tests for permitted A write and read, B read and denied B write against one shared store. Demonstrate a clean restart clears dummy data.
- Verify TLS and authentication from an external client against the chosen endpoint before connecting assistants. Test a rejected unauthenticated request. Record only redacted evidence.
- Connect ChatGPT and Claude using separate grants. Record exact product surface, plan, available settings, OAuth registration mechanism, and supported negotiated MCP protocol. Invoke each tool deliberately and record whether human confirmations appear.
- Demonstrate ChatGPT creates a unique dummy marker and Claude reads it, then Claude creates a second marker and ChatGPT reads it. Use a separate read-only connection to demonstrate a create denial. If the UI prevents configuring or invoking a read-only connection, record it as a blocker and verify denial with a protocol client; do not claim the hosted permission test passed.
- A successful M2 requires the two real-client cross-read tests and hosted permission test. Record blockers explicitly and distinguish documented behavior from observed results. Tear down the test endpoint and revoke test credentials after verification unless the owner chooses otherwise.

### Hosting decision before deployment

Default proposal is a temporary laptop-hosted test with an HTTPS tunnel and a supported OAuth provider, provided no new charge or persistent external service is needed. This is a proposal, not a deployment authorization. A chosen tunnel/provider, cost, reachable hostname, and consent/interaction requirements must be identified before starting. A VPS remains an alternative if continuous availability is desired.

### Delivery

Submit a draft PR with local evidence and mark hosted checks pending. ChatGPT manages the PR and review. Stop before opening any public endpoint or provisioning paid resources. Keep code and necessary documentation together. Report unmet acceptance checks and blockers, and do not mark M2 complete without real connector results. Record questions in the existing Questions for the planner section.

### Sources checked 2026-12-18

- https://www.keycloak.org/securing-apps/mcp-authz-server
- https://www.keycloak.org/getting-started/getting-started-docker

- https://developers.openai.com/plugins/build/auth
- https://developers.openai.com/api/docs/guides/custom-mcp-server
- https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp
- https://support.claude.com/en/articles/11176164-use-connectors-to-extend-claude-s-capabilities

### Later milestones (pending review)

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
