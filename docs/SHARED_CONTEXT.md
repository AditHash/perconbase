# PerconBase: shared project context

Last updated: 2026-12-18

This file is the shared handoff for contributors and assistants. Read it before working, check the current repository state, and update it when the user confirms decisions or work changes. Keep proposed ideas distinct from decisions. Coordinate with other contributors before overlapping changes. The repository is public: do not add personal memories, credentials, private conversation transcripts, or secrets.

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

## Open decisions

- Authentication and HTTPS deployment compatible with both clients.
- Default approval behavior and whether proposals require separate permissions.
- Per-assistant and per-category access controls and revocation.
- Memory schema, search approach, deduplication, and conflict/version handling.
- Audit retention, restoration, deletion across history and backups, encryption, and export.
- How to handle the existing Python prototype and whether or how to migrate.
- Dashboard scope, hosting, license, and actual client compatibility.

## Collaboration handoff

- 2026-12-18: Discussed shared memory, per-assistant CRUD, possible Rust stack, and SQLite. No production implementation was requested in this planning phase. Existing Python prototype is unverified; do not remove it. Next: discuss open decisions with Aditya and review the prototype when requested.
