# Perconbase (Personal Context MCP)

A proposed self-hosted memory server that helps people share selected personal context across AI assistants using the Model Context Protocol (MCP).

Shared project context for assistants lives in [`docs/SHARED_CONTEXT.md`](docs/SHARED_CONTEXT.md).

## Vision

Keep preferences, goals, and project context in a user-controlled store that compatible assistants can search and update. A working v1 now exists (see Quick start); the rest below is still planned.

## Quick start (v1)

```bash
pip install -r requirements.txt
python server.py add-client claude  --perms crud   # prints the token once
python server.py add-client chatgpt --perms cru    # cannot delete
python server.py list-clients      # revoke with: revoke-client NAME
python server.py                   # serves http://127.0.0.1:8000/mcp
pip install -r requirements-dev.txt && pytest -q
```

Implemented: tools `remember` (c), `search` / `read_all` / `export_profile` (r), `update` (u), `forget` (d). Each assistant has its own bearer token, stored hashed in `clients.json` (git-ignored), with its own `crud` permission subset. Each fact records which assistant last wrote it, taken from the token rather than from the assistant's claim. Duplicate facts are merged. Auth is a static bearer header only; connectors that require OAuth are not supported yet.

## Planned capabilities

- Create, read, update, and delete memories through MCP tools.
- Configure permissions and memory visibility per assistant.
- Review proposed changes and configure approval requirements.
- Track changes, provenance, and restore previous versions.
- Export data in portable formats such as JSON and Markdown.
- Provide a simple interface for managing memories and permissions.

## Initial direction

The existing v1 uses Python and SQLite. We are exploring Rust for the next iteration, both as a learning opportunity and as a self-hosted backend. Candidate components are the official `rmcp` SDK, Tokio, Axum, SQLite, SQLx, and Serde; these choices remain subject to evaluation.

First, build a small Rust proof of concept with one read tool and one write tool using dummy data. Test remote connectivity, authentication, permissions, and actual tool invocation with both ChatGPT and Claude before deciding how to migrate the existing Python implementation. Remote clients require a reachable HTTPS endpoint and suitable authentication; do not expose real personal data during the experiment.

## Privacy and security

Personal memories should remain under the user's control. Authentication, authorization, encryption, audit history, deletion semantics, and safe handling of untrusted content need to be designed before exposing the service publicly. Do not commit personal memories, credentials, or databases to this repository.

## Scope

This is a shared context store, not an automatic synchronization of providers' built-in memories or conversation histories. Assistants must explicitly use its tools, subject to their platform's permissions and capabilities.

## License

PerconBase is licensed under the [GNU Affero General Public License, version 3 only](LICENSE) (`AGPL-3.0-only`).
