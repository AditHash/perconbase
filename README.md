# Personal Context MCP

A proposed self-hosted memory server that helps people share selected personal context across AI assistants using the Model Context Protocol (MCP).

## Vision

Keep preferences, goals, and project context in a user-controlled store that compatible assistants can search and update. The project is in the planning stage; no server is implemented yet.

## Planned capabilities

- Create, read, update, and delete memories through MCP tools.
- Configure permissions and memory visibility per assistant.
- Review proposed changes and configure approval requirements.
- Track changes, provenance, and restore previous versions.
- Export data in portable formats such as JSON and Markdown.
- Provide a simple interface for managing memories and permissions.

## Initial direction

Explore a Python implementation with FastAPI and SQLite for a single-user deployment. Remote clients require a reachable HTTPS endpoint and suitable authentication. Compatibility with ChatGPT and Claude, including authentication, write actions, and when tools are invoked, needs hands-on verification.

## Privacy and security

Personal memories should remain under the user's control. Authentication, authorization, encryption, audit history, deletion semantics, and safe handling of untrusted content need to be designed before exposing the service publicly. Do not commit personal memories, credentials, or databases to this repository.

## Scope

This is a shared context store, not an automatic synchronization of providers' built-in memories or conversation histories. Assistants must explicitly use its tools, subject to their platform's permissions and capabilities.
