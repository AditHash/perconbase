# PerconBase: shared project context

Last updated: 2026-12-18

This file is the shared handoff for contributors and assistants. Read it before working, check the current repository state, and update it when the user confirms decisions or work changes. Keep proposed ideas distinct from decisions. Coordinate with other contributors before overlapping changes. The repository is public: do not add personal memories, credentials, private conversation transcripts, or secrets.

## Where things live

- Repo: https://github.com/AditHash/perconbase (renamed from `personal-context-mcp`)
- Aditya's local working folder: `C:\perconmcp`
- Design board (whiteboard, private to Aditya): https://claude.ai/artifact/VqRT2ytWTxds2NpuHWmSSs. It shows the request path, an example flow, a draft tool table and a draft storage schema.
- Agent entry points: `AGENTS.md` and `CLAUDE.md` both point here. This file is the one shared context; don't start a second one.

## Current phase

Planning. Aditya wants to understand and agree on the design before implementation continues. Do not start implementation or replace existing work during planning unless he asks.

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

`create_memory`, `search_memories`, `get_memory`, `update_memory`, and `delete_memory`, plus `get_profile` and `list_categories` as possible discovery tools. Names, semantics, and initial scope are proposals. The proof of concept could start with read and write tools.

### Claude's draft from the design board (proposal, not decided)

The tool names are all `memory_`-prefixed to avoid clashing with other MCP servers: `memory_get_context` (short summary at chat start), `memory_search`, `memory_list`, `memory_get` (with version history), `memory_add`, `memory_update` (keeps the old version), `memory_delete` (soft delete), `memory_restore`, `memory_export`. Each one is tagged with the CRUD permission it needs. Admin actions (adding a client, changing permissions, revoking) stay out of MCP, so an assistant can't raise its own permissions. These names and the list above still need reconciling into one set.

### Storage draft (proposal, not decided)

One SQLite file in WAL mode with these tables:
- `facts` (category, subject, text, tags, source, version, soft-delete timestamp)
- `fact_versions` (old text copied in before every change)
- `clients` (name, token hash only, permissions, revoked_at)
- `audit_log` (every call, refused ones too)
- `facts_fts` (an FTS5 index; embeddings later)

## Open decisions

- Authentication and HTTPS deployment compatible with both clients.
- Default approval behavior and whether proposals require separate permissions.
- Per-assistant and per-category access controls and revocation.
- Memory schema, search approach, deduplication, and conflict/version handling.
- Audit retention, restoration, deletion across history and backups, encryption, and export.
- How to handle the existing Python prototype and whether or how to migrate.
- Dashboard scope, hosting, license, and actual client compatibility.
- Whether Claude's and ChatGPT's custom connectors accept a static bearer token or require OAuth. This is the biggest unknown and should be checked first.
- Personal tool only, or a product others self-host.

## Collaboration handoff

- 2026-12-18: Discussed shared memory, per-assistant CRUD, possible Rust stack, and SQLite. No production implementation was requested in this planning phase. Existing Python prototype is unverified; do not remove it. Next: discuss open decisions with Aditya and review the prototype when requested.
- 2026-12-18 (Claude): Repo renamed to `perconbase`. Merged the design-board drafts (tools, storage) into this file as proposals. Added `AGENTS.md` and `CLAUDE.md` pointing here. Next: check connector auth requirements; reconcile the two tool-name drafts.
