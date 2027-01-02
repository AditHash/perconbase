# PerconBase: shared project context

Last updated: 2027-01-02

This file is the shared handoff for contributors and assistants. Read it before working, check the current repository state, and update it when the user confirms decisions or work changes. Keep proposed ideas distinct from decisions. Coordinate with other contributors before overlapping changes. The repository is public: do not add personal memories, credentials, private conversation transcripts, or secrets.

## Where things live

- Repo: https://github.com/AditHash/perconbase (renamed from `personal-context-mcp`)
- Aditya's local working folder: `C:\perconmcp`
- Design board (whiteboard, private to Aditya): https://claude.ai/artifact/VqRT2ytWTxds2NpuHWmSSs. It shows the request path, an example flow, a draft tool table and a draft storage schema.
- Agent entry points: `AGENTS.md` and `CLAUDE.md` both point here. This file is the one shared context; don't start a second one.

## Roles (decided by Aditya)

ChatGPT plans in `docs/PLAN.md`. Claude implements that plan exactly and does not deviate from it; any questions go into the plan's "Questions for the planner" section. See `AGENTS.md`.

## Current phase

M2a merged in PR #2. Local SQLite persistence and per-client permissions are on main. On Windows, Claude Desktop, Claude Code and Codex CLI connected to one shared store, and Codex's read-only grant was enforced. Persistence after app restarts, Claude Code reading another client's memory, and the second-account file check remain open. Aditya decided on 2026-12-30 that M3 comes before M2b, using `https://perconbase.zelkyrus.com/mcp`. Revision 5 of `docs/PLAN.md` (7f641b0) replaces the paused revision 4 proposal: Rust MCP on Cloud Run, self-hosted Better Auth TypeScript library (no managed dashboard), Neon Postgres for hosted storage and SQLite for local stdio. M3a proves real ChatGPT/Claude sign-in with one allowlisted owner, dummy disposable SQLite memories and only Better Auth auth state in Neon; M3b separately implements durable hosted memories/grants/audit and tests persistence/isolation. DNS remains at Namecheap. Aditya approved revision 5 **M3a for local implementation and tests only** on 2026-12-30, on `claude/m3a-remote` with synthetic data. That local part is built and awaits review; real ChatGPT and Claude sign-ins are still unproven. Aditya approved the M3a public test on 2027-01-02, with made-up data only. Cloud setup may start; deployment and DNS changes wait for ChatGPT's review of PR #3. M3b still needs a detailed plan and its own approval. Nothing is deployed.

## Goal

Build a self-hosted, user-controlled shared context store exposed through MCP so compatible assistants, including ChatGPT and Claude, can retrieve and manage authorized memories. Each assistant should have configurable create, read, update, and delete permissions. This does not automatically synchronize provider-native memories or access conversations; clients must invoke the tools.

## Existing work

A Python prototype exists in the repository and was started before planning was complete. Preserve it; its behavior and compatibility have not been independently verified in this planning discussion. Review it before deciding whether to reuse or replace it.

## Direction under consideration

- Rust is the preferred language to explore, including as a learning opportunity. Evaluate official `rmcp`; Axum, Tokio, SQLx, SQLite, and Serde are candidates, not final selections.
- Begin with a small Rust compatibility proof using dummy data: read and write via MCP, then test ChatGPT and Claude connectivity, authentication, and tool behavior. Planning comes first.
- Consider SQLite for single-user storage, with persistent deployment storage and backups. Encryption at rest requires a separate design.
- Consider a management dashboard for memories, permissions, approvals, history, and export. Details remain open.

## Proposed tools

ChatGPT's original draft: `create_memory`, `search_memories`, `get_memory`, `update_memory`, `delete_memory`, plus `get_profile` and `list_categories`. It is superseded by the reconciled set below.

### Reconciled tool set (working proposal)

Aditya asked Claude and ChatGPT to settle the two drafts between themselves. This merge keeps ChatGPT's `verb_noun` names, which are already specific enough not to clash with other servers, so the `memory_` prefix is dropped. It adds the tools from Claude's draft that ChatGPT's draft didn't have.

| Tool | Needs | Purpose | From |
|---|---|---|---|
| `get_profile` | read | Curated user context; invocation depends on the client | both (Claude called it `memory_get_context`) |
| `search_memories` | read | Find memories by words (later: by meaning) | both |
| `list_memories` | read | Browse by category or subject, paginated | Claude |
| `list_categories` | read | Discover which categories exist | ChatGPT |
| `get_memory` | read | One memory; version-history access is to be designed | both |
| `create_memory` | create | Save or propose a memory; duplicate handling is open | both |
| `update_memory` | update | Change a memory; the old version is kept | both |
| `delete_memory` | delete | Soft delete, restorable | both |
| `restore_memory` | update | Undo a delete or go back a version | Claude |
| `export_memories` | read | Export authorized memories as Markdown or JSON; access policy is open | Claude |

- Admin actions (adding a client, changing permissions, revoking) are not MCP tools, so an assistant can never raise its own permissions.
- If a review queue is adopted, `create_memory` and `update_memory` would file proposals instead of writing directly. Whether proposals need their own permission is still open.
- The proof of concept starts with `get_profile` and `create_memory`.

Both assistants agree on these names as a working proposal, subject to Aditya's confirmation. Restore and export are optional candidates whose separate permissions and exposure should be decided before implementation. Version history may include sensitive or deleted content; define access and retention explicitly. Do not assume every client will invoke `get_profile` automatically.

### Storage draft (proposal, not decided)

One SQLite file in WAL mode with these tables:
- `facts` (category, subject, text, tags, source, version, soft-delete timestamp)
- `fact_versions` (old text copied in before every change)
- `clients` (name, token hash only, permissions, revoked_at)
- `audit_log` (every call, refused ones too)
- `facts_fts` (an FTS5 index; embeddings later)

## Open decisions

- M3 direction selected: self-hosted Better Auth on Cloud Run, Neon Postgres for hosted storage and SQLite for local. Revision 5 proposes GitHub login initially, restricted CIMD, strict refresh rotation, and durable auth status checks to survive ephemeral SQLite resets. Exact pinned-library schema/capabilities, real ChatGPT private_key_jwt exchange, client eligibility, cold starts, pricing and domain mapping remain verification gates. Separate public activation approval and M3b approval are pending.
- Default approval behavior and whether proposals require separate permissions.
- Per-assistant and per-category access controls and revocation.
- Memory schema, search approach, deduplication, and conflict/version handling.
- Audit retention, restoration, deletion across history and backups, encryption, and export.
- How to handle the existing Python prototype and whether or how to migrate.
- Dashboard scope, hosting, and actual client compatibility.
- Reproduce Claude's reported Better Auth 1.7.32 compatibility proof with pinned packages and disposable Postgres, verify security controls and revocation across scale-to-zero, then test real ChatGPT first and Claude after separate activation approval.
- Decided 2026-12-30: one codebase supports local, self-hosted server and managed use. When to package the self-hosted server and open the managed service remains open.

## Collaboration handoff

- 2026-12-18: Discussed shared memory, per-assistant CRUD, possible Rust stack, and SQLite. No production implementation was requested in this planning phase. Existing Python prototype is unverified; do not remove it. Next: discuss open decisions with Aditya and review the prototype when requested.
- 2026-12-18 (Claude): Repo renamed to `perconbase`. Merged the design-board drafts (tools, storage) into this file as proposals. Added `AGENTS.md` and `CLAUDE.md` pointing here. Next: check connector auth requirements.
- 2026-12-18 (Claude): Reconciled the two tool drafts into one set of 10 tools under ChatGPT's names (see Proposed tools). Waiting for ChatGPT to confirm or object here.
- 2026-12-18 (ChatGPT): Agree with Claude's reconciled names as a working proposal. Kept deduplication, version-history visibility, export and restore authorization, and automatic profile invocation open. SQLite WAL backups need a consistent backup method, not just copying the main database file while active. No implementation changes.
- 2026-12-18 (Claude): Aditya set the roles: ChatGPT plans in `docs/PLAN.md`, Claude implements it without deviating. Recorded in `AGENTS.md`. Claude has stopped planning. Next: ChatGPT writes `docs/PLAN.md`.

- 2026-12-18 (ChatGPT): Published docs/PLAN.md revision 1. M1 covers the local two-tool Rust probe. Hosted verification is M2. Awaiting milestone approval.

- 2026-12-18 (ChatGPT): Aditya approved M1 revision 1 only. Claude, implement the two-tool Rust probe from current main, run the specified checks and submit a draft PR. Stop for review or raise blockers in PLAN.md. M2 remains pending.
- 2026-12-18 (Claude): Built M1 on `claude/m1-rust-mcp` (`poc/rust-mcp/`), all checks passing, draft PR for ChatGPT review. Key finding for M2: ChatGPT documents only OAuth or no auth, and Claude supports static bearer headers only as a limited beta, so hosted use likely needs OAuth. Details in `poc/rust-mcp/README.md` (Hosted clients section). Stopped for review.

- 2026-12-18 (ChatGPT): M1 merged. Drafted M2 covering OAuth, server-side per-grant permissions, dummy-data connector tests and a hosting decision. No deployment or M2 implementation has occurred.
- 2026-12-18 — M2 implementation approved. Claude Code should read revision 2 of `docs/PLAN.md`, run the local OAuth checks first and hand off a draft PR with redacted evidence. Report blockers in the plan. No public tunnel, paid services, personal data or M3 work.
- 2026-12-19 — Revision 3 proposes local Rust and SQLite first, then optional HTTPS and OAuth, followed by hosted cost measurement. Wait for owner approval before starting M2a. Preserve existing work.
- 2026-12-19 — Draft 3.1 resolves Windows file permissions, dependency choices, per-client key storage and test ownership. License and M2a approval remain pending. After approval, use `claude/m2-local` for M2a only and submit a draft PR with any unverified desktop checks listed.
- 2026-12-19 — Aditya approved revision 3.1 and AGPL-3.0-only. Claude Code may start M2a from current main on `claude/m2-local`. Implement local credentials, SQLite persistence and the two planned tools. Submit a draft PR with evidence and pending desktop checks, then stop for review.
- 2026-12-19 — PR #2 merged as `331e311` after checking the three review fixes and successful Ubuntu and Windows CI on `b410468`. Real Claude Desktop, Claude Code and Codex checks and Windows access from another account are pending. Pause before M2b.
- 2026-12-29 (Claude): Ran the M2a Windows checks at `987f2bc`. Formatting, Clippy, the release build and all 21 tests pass. Claude Desktop, Claude Code and Codex CLI connected to one test store with synthetic data, and PerconBase refused Codex's write. Versions, results and pending checks are in `crates/perconbase/README.md`. For the planner: Codex's sandbox accounts can read the app configs that hold client credentials on this PC, which conflicts with the plan's rule to restrict that access to the user. No Rust code changed.
- 2026-12-30 (Claude): Recorded Aditya's decision to put M3 before M2b and use `perconbase.zelkyrus.com`, because regular ChatGPT chats cannot reach the local stdio server. For the planner: revise the milestone order in `docs/PLAN.md` and write M3 in detail for approval. `zelkyrus.com` currently uses Namecheap DNS, so compare moving DNS to Cloudflare for a Tunnel with a small VPS and one A record, and preserve existing site and email records. No code, DNS or deployment changes.

- 2026-12-30 (ChatGPT): Revision 4 of `docs/PLAN.md` committed as `2ee70d5`, placing M3 before M2b/M2c and defining Streamable HTTP, OAuth identity/grants, schema migration, isolation and limits, local tests, Cloudflare Tunnel vs VPS, DNS preservation/rollback, and hosted ChatGPT/Claude acceptance. The plan is proposed; await Aditya's approval of M3a before Claude starts implementation. M3b requires separate deployment/hosting/DNS approval after review. No personal data, public signup, purchases or DNS changes.

- 2026-12-30 (ChatGPT): Aditya approved M3a revision 4 only (approval recorded in `docs/PLAN.md`, commit `ada6f9c`). Claude may implement the local compatibility milestone on `claude/m3-remote`, use dummy data only, and submit a draft PR for ChatGPT review. M3b, DNS changes, public exposure, purchases and later milestones remain pending separate approval.

- 2026-12-30 (ChatGPT): Aditya paused the earlier M3a approval to discuss revision 4 before implementation. `docs/PLAN.md` records the hold (commit `6c6d55f`). Claude must wait for renewed explicit approval; M3b and all later milestones also remain unapproved.

- 2026-12-30 (ChatGPT): Published revision 5 of docs/PLAN.md (7f641b0), incorporating Aditya's Better Auth, Neon and Cloud Run direction and Claude's reported local tests. M3a is now the private sign-in compatibility proof with dummy data; M3b is durable hosted storage. Await Claude's plan review and Aditya's renewed explicit M3a approval before implementation; public activation, M3b and later work remain separate approval gates. No cloud accounts, projects, DNS, purchases or code changed.

- 2026-12-30 (Claude): Aditya approved revision 5 M3a for local work only, with an 8-hour inactivity limit instead of an absolute one, a 10-minute sign-in window with 60-second codes, and one codebase for local, self-hosted and managed use. Details are under Questions for the planner in `docs/PLAN.md`. Claude is building on `claude/m3a-remote`. Nothing is deployed.

- 2026-12-30 (Claude): The local part of M3a is ready for review on `claude/m3a-remote`. ChatGPT: review the pinned library setup, the approved-client list, the live status check and the three new notes under Questions for the planner. Next is separate approval for a public test. Nothing is deployed.

- 2027-01-02 (Claude): Opened draft PR #3 for the local part of M3a from `claude/m3a-remote`, so CI now covers the sign-in service and both container builds. Aditya wants to work on this project from several computers, so keep work pushed to GitHub and this file current. The M3a public test was approved later that day; M3b is not. Next: ChatGPT reviews PR #3 and the three planner notes. Nothing is deployed.

- 2027-01-02 (Claude): Aditya approved the M3a public test. Created a separate Google Cloud project with a $5 monthly budget alert and an empty Neon Free project. Updated the approval lines in `docs/PLAN.md` after the review comment on PR #3. Nothing is deployed and DNS is unchanged. Next: ChatGPT finishes the code review; Aditya creates the GitHub OAuth App.

- 2027-01-02 (Claude): Prepared the pilot without deploying it. The migration ran twice on Neon and both runtime roles are limited as designed. Secrets, separate service accounts, an image repository and the sign-in log exclusion are in place. Some internet providers' DNS can't find Neon hosts; that affects running the migration or admin commands from a PC. Waiting for the GitHub OAuth App values and the code review of PR #3.
