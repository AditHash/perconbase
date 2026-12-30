# perconbase

Local shared memory for your AI assistants. One small Rust binary runs as a stdio MCP server for each assistant, and every assistant uses the same private SQLite file. Each assistant gets its own credential and its own permissions. This is M2a of [`docs/PLAN.md`](../../docs/PLAN.md) (revision 3.1): persistence and access control, with only the two M1 tools.

Local use has no network listener, account, cloud service or model API. A separate [remote server pilot](#remote-server-pilot-m3a) is off unless you start it.

## Build

The commands need Rust 1.85 or later. Run them from this directory.

```bash
cargo build --release --locked      # binary: target/release/perconbase (perconbase.exe on Windows)
```

## Set up

```bash
perconbase init                                  # creates the private data directory, database and owner "default"
perconbase client add claude-desktop --allow read,create
perconbase client add codex --allow read         # read-only
perconbase client list                           # names, grants, status; never credentials
perconbase client revoke codex                   # takes effect on that client's next call, even mid-session
```

`client add` prints the client's credential once on stdout. Give it to that one client as `PERCON_CLIENT_TOKEN`, and don't reuse it for another client. To rotate a credential, add a new client and revoke the old one.

The data lives in `%LOCALAPPDATA%\PerconBase` on Windows, or in your local data directory plus `perconbase` elsewhere (for example `~/.local/share/perconbase`). Pass `--data-dir PATH` to any command to use another directory. The same rules apply to it.

## Connect an assistant

Each assistant starts its own `perconbase serve` process. In the examples below, `<path to perconbase>` is the binary you built, and `<credential>` is the value `client add` printed for that assistant. Keep these config files private to your user account. Never put a credential in a repository, a project-shared config, a global environment variable or a command argument.

**Claude Desktop.** Edit `claude_desktop_config.json`. The location on Windows depends on the app version. It was `%LOCALAPPDATA%\Claude-Data\claude_pzs8sxrjxfjjc\claude_desktop_config.json` for version 20.3155.2.0. Other versions may use `%APPDATA%\Claude\claude_desktop_config.json`. The app's developer settings can open the right file.

```json
{
  "mcpServers": {
    "perconbase": {
      "command": "<path to perconbase>",
      "args": ["serve"],
      "env": { "PERCON_CLIENT_TOKEN": "<credential>" }
    }
  }
}
```

**Claude Code.** Use user scope: edit `~/.claude.json` (`%USERPROFILE%\.claude.json` on Windows) and add the same `perconbase` entry under the top-level `mcpServers` key. Don't use `claude mcp add --env`, because that puts the credential on a command line. Don't use project scope (`.mcp.json`) either, because that file is meant to be shared.

**Codex.** Edit `~/.codex/config.toml`. The Codex CLI, the IDE extension and the ChatGPT desktop app share this file.

```toml
[mcp_servers.perconbase]
command = "<path to perconbase>"
args = ["serve"]

[mcp_servers.perconbase.env]
PERCON_CLIENT_TOKEN = "<credential>"
```

If your Codex config sets `approval_policy = "never"`, Codex blocks these tool calls itself and they never reach the server. Start it with `codex -a on-request` to be asked instead.

Real-client status: all three connect to one shared store on Windows. Some checks, including persistence after an app restart, are still pending (see [Windows checks](#windows-checks-2026-12-29)).

## Upgrading from M2a

The first time this version opens an M2a database, it upgrades it and leaves a private copy next to it, named `perconbase.db.v1-<time>-<random>.bak`. Close your assistants before you replace the binary, because an M2a process can't use an upgraded database. To go back, close them again, delete `perconbase.db`, `perconbase.db-wal` and `perconbase.db-shm`, rename the copy to `perconbase.db`, and use the old binary. Memories saved after the upgrade are not in the copy.

## Remote server pilot (M3a)

`perconbase serve-http` serves the same two tools over Streamable HTTP, for assistants that can't start a local program. Sign-in is handled by [`services/auth`](../../services/auth/README.md), which also explains the settings. Any OAuth server that issues RFC 9068 access tokens signed with EdDSA can take its place, given a matching live status check (`ClientStatus` in `src/status.rs`).

It is a test of the connection, not a place to keep memories. It needs its own `--data-dir`, only starts with a new database, and refuses a folder that already holds one, such as your local memories.

- Every request needs a valid token, a live connection and a grant in this server's own database.
- Requests are independent: there are no sessions, and `GET` and `DELETE` return 405.
- Limits per process: 32 KiB bodies, 60 requests a minute per client, 120 per owner, 600 in total, 16 at once (4 per client), and 30 failed sign-ins a minute per address.
- An owner can have 100 profile-visible memories over HTTP. The next one is refused, not dropped silently.

## Tools

| Tool | Needs | Arguments | Result |
|---|---|---|---|
| `create_memory` | create | `{"content": string, "profile_visible"?: bool}`. Content is nonblank, at most 500 Unicode scalar values counted before trimming, stored exactly as sent. No other fields. | `{"id": n}`. Ids are per owner and start at 1. |
| `get_profile` | read | `{}` or no arguments. Any key is rejected. | `{"records": [{"id", "content", "author"}]}`: only active memories created with `profile_visible: true`, in insertion order. `author` is the client name. |

New memories are private by default. They're stored, but they don't appear on the profile.

| Case | Response |
|---|---|
| Credential unknown, malformed or revoked at startup | `serve` refuses to start (exit 1). The credential is never echoed. |
| Credential revoked while running | MCP tool error ("unknown or has been revoked"). No data is returned. |
| Client lacks the needed action | MCP tool error ("permission denied"). Nothing changes. |
| Invalid arguments: missing, blank, too long, wrong type, unknown field such as `author`, `owner` or `permissions`, or any argument to `get_profile` | JSON-RPC error `-32602`. Nothing changes and no data is returned. |

## How it is protected

- **Credentials.** Each is 32 bytes from the OS random generator, shown as `pcb_` plus 64 hex digits. Only their SHA-256 digests are stored. Every tool call looks the credential up again, so revocation and grant changes apply immediately. Unknown credentials can do nothing.
- **Identity comes only from the credential.** Owner, author and permissions are never taken from tool arguments, and no MCP tool can change grants.
- **Owner scoping.** Every memory belongs to an owner, and queries, ids and authorship are scoped to that owner. A composite foreign key ties each memory's author to a client of the same owner.
- **Storage.** SQLite runs in WAL mode with a 30-second busy timeout. That is long enough for several assistants to queue writes on a slow disk; 5 seconds proved too short. Writes use immediate transactions, so several assistants can write at once without id clashes. Migrations are embedded in the binary.
- **Audit log.** It records the operation, owner, client, result (`ok`, `denied`, `invalid`, `unauthenticated`), time and record id. It never records content or credentials.
- **Files on Unix.** The data directory must be `0700`, and the database, WAL and SHM files must be `0600`, all owned by you. The process creates files with umask `077`.
- **Files on Windows.** The data directory is created owned by your account, with a protected ACL that grants only your account and SYSTEM, and files inside inherit it. An existing directory must be owned by you, grant no one else, and give new files your access through inheritance. This is checked before anything is created in it, so SQLite's WAL and SHM files can't end up with a default ACL. Files must be owned by you, or by the Administrators group when you are a member of it (Windows makes that group the owner of files an elevated administrator creates), and must grant you access and no one else. Only a confirmed "not found" counts as a missing file. Any other error, such as access denied, stops the program.
- **Unsafe paths are rejected, never fixed.** That covers wrong permissions, another owner, symlinks and Windows reparse points. The error explains how to fix it.

**Trust boundary.** These controls separate assistants from each other. They don't protect you from programs running as your own OS user, which can read the client config files, read the database directly or run `perconbase client` commands.

## Evidence

The remote server's tests are in `tests/http.rs` (forged tokens, permissions, two owners, disconnecting, limits), and database upgrades are tested in `src/store.rs`. The end-to-end tests with the real sign-in service are in `services/auth/test/e2e.test.ts`.

The local server's tests live in `tests/m2a.rs`. Each MCP test runs the real binary as a separate stdio process per client, against one database in a temporary directory, using synthetic data only.

| Plan item | Test |
|---|---|
| Two independent stdio clients share one database | `two_stdio_clients_share_one_database` |
| Persistence across restarts | `memories_persist_across_restarts` |
| Denied writes leave data intact (and create-only clients can't read) | `denied_write_leaves_data_intact` |
| Profile filtering | `profile_shows_only_explicitly_visible_memories` |
| Malformed input rejected, state unchanged | `malformed_input_is_rejected_without_changes` (11 cases, plus the 500-character boundary and exact text preservation). `get_profile_rejects_any_arguments` (6 cases, including `owner` and `permissions`, return `-32602` with no profile data; omitted arguments and `{}` work) |
| Live revocation | `revocation_applies_to_a_running_server` |
| Concurrent writes | `concurrent_writers_get_unique_ordered_ids` (3 processes × 20 writes → ids 1–60, no gaps) |
| Missing credentials | `serve_fails_closed_on_missing_or_bad_credentials` (missing, empty, malformed, unknown, revoked) |
| Isolation between two owners | `owners_are_isolated` |
| Audit log without payloads | `audit_log_records_operations_without_payloads` |
| Credentials shown once, only digests stored, schema version | `cli_shows_credentials_only_once_and_validates_input` |
| Tool discovery and schema | `discovery_lists_the_two_tools` |
| Unix file protection | `unix_files::data_dir_and_database_files_are_owner_only`, `unix_files::unsafe_paths_are_rejected_not_fixed` |
| Missing sidecars | `missing_sidecars_are_allowed` |
| Windows file protection | `windows_files::*`: a protected directory is created and verified; an inherited-permission directory is rejected; a directory without file inheritance is rejected before any file is created; an inaccessible sidecar is rejected. The unit test `fsguard::windows_tests` checks that only not-found errors count as missing. These run only on Windows: in CI on `windows-latest`, and on Aditya's PC. |

The checks the plan specifies, run from this directory:

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

`.github/workflows/perconbase.yml` runs the same three checks on Linux and Windows.

### Windows checks (2026-12-29)

Run on Aditya's PC (Windows 11 Pro, build 26300) at commit `987f2bc`, with rustc 1.100.1. Formatting, Clippy, the release build and all 21 tests pass (3 unit, 18 integration), including the Windows-only ones.

The real-client checks used a separate test store and synthetic data. The results below were matched against the audit log.

| Check | Claude Desktop 20.3155.2.0 | Claude Code 2.1.358 (terminal) | Codex CLI 0.180.0 |
|---|---|---|---|
| Grant | read, create | read, create | read |
| Connects | Pass | Pass | Pass |
| Allowed write | Pass (id 4) | Pass (ids 1 to 3) | Not applicable |
| Reads other clients' memories | Pass (ids 1 to 3) | Pending | Pass (ids 1 to 4) |
| Denied write | Not tested (has create) | Not tested (has create) | Pass: `permission denied: this client cannot create memories`, nothing saved |
| Persistence after an app restart | Pending | Pending | Pending |

Codex's first run doesn't count: its `never` approval policy blocked both calls before they reached the server. The results above are from a second run with `-a on-request`. The Codex desktop app and IDE extension weren't tested.

The test store's directory and database files grant access only to the user's account and SYSTEM. The app config files are less private: on this PC, Codex's sandbox accounts can read both the Codex and Claude Desktop configs, including the credentials in them. The store's own permissions give those accounts no access.

**Still pending, owned by Aditya** (or an assistant with authorized access to his Windows PC):
- **Real clients:** the cells marked pending above.
- **Windows file access:** confirm that a different ordinary Windows account can't read the data directory or database.
