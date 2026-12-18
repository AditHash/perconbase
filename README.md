# Personal Context MCP

A proposed self-hosted memory server that helps people share selected personal context across AI assistants using the Model Context Protocol (MCP).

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

v1 is Python with the MCP SDK and SQLite; FastAPI may come later for a management UI. Original plan: Python with FastAPI and SQLite for a single-user deployment. Remote clients require a reachable HTTPS endpoint and suitable authentication. Compatibility with ChatGPT and Claude, including authentication, write actions, and when tools are invoked, needs hands-on verification.

## Privacy and security

Personal memories should remain under the user's control. Authentication, authorization, encryption, audit history, deletion semantics, and safe handling of untrusted content need to be designed before exposing the service publicly. Do not commit personal memories, credentials, or databases to this repository.

## Scope

This is a shared context store, not an automatic synchronization of providers' built-in memories or conversation histories. Assistants must explicitly use its tools, subject to their platform's permissions and capabilities.
