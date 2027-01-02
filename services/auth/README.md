# PerconBase sign-in service (M3a pilot)

A small OAuth server, built on the [Better Auth](https://better-auth.com) library, that lets ChatGPT and Claude connect to a remote PerconBase server. It signs in one person with GitHub, asks what an assistant may do, and issues five-minute access tokens. It never sees memories. Local use over stdio doesn't need it.

**Status:** built and tested locally with made-up data. Nothing is deployed, and no real assistant has signed in through it yet. Use made-up data only: the pilot's memories live inside the container and disappear when it stops.

| Part            | Where                                                                               | Stores                                              |
| --------------- | ----------------------------------------------------------------------------------- | --------------------------------------------------- |
| Sign-in service | here                                                                                | Logins, connections and signing keys, in Postgres   |
| MCP server      | `perconbase serve-http` in [`crates/perconbase`](../../crates/perconbase/README.md) | Temporary memories, grants and audit log, in SQLite |

## What decides whether a call is allowed

A call needs all three to agree, and they are checked again on every request:

1. **The token.** It must be signed by this service (EdDSA), be an access token, be meant for this exact MCP URL, name one client, and not be expired.
2. **The live connection.** The MCP server reads `perconbase_status.active_clients`, a view with only client, user and scopes. No row means no access. If the database can't be read, nobody gets in.
3. **The server's own grants.** For example, a client set to `["read"]` can't save, even with a token that says it may.

Only the clients listed in [`src/clients.ts`](src/clients.ts) can connect. Other client ids are refused before anything they name is fetched. Only the GitHub account in `OWNER_GITHUB_ID` can sign in. GitHub is asked for no permissions, and the account's email isn't stored.

| Lifetime                   | Value                                             |
| -------------------------- | ------------------------------------------------- |
| Time to sign in and choose | 10 minutes                                        |
| Authorization code         | 60 seconds, one use                               |
| Access token               | 5 minutes                                         |
| Staying connected          | 8 hours since the last refresh, with no fixed end |
| Refresh token              | One use. Using an old one ends the connection     |

## Settings

| Variable                                   | Meaning                                                                                                                         |
| ------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------- |
| `AUTH_PUBLIC_URL`                          | Public origin, such as `https://auth.example.com`. The issuer is this plus `/api/auth`. Changing it breaks existing connections |
| `MCP_RESOURCE_URL`                         | The MCP URL, ending in `/mcp`                                                                                                   |
| `DATABASE_URL`                             | Postgres. A remote one must use `sslmode=verify-full`                                                                           |
| `BETTER_AUTH_SECRET`                       | At least 32 random characters                                                                                                   |
| `GITHUB_CLIENT_ID`, `GITHUB_CLIENT_SECRET` | A GitHub OAuth App whose callback is `<AUTH_PUBLIC_URL>/api/auth/callback/github`                                               |
| `OWNER_GITHUB_ID`                          | The numeric account id, not the username                                                                                        |
| `OWNER_SUBJECT`                            | A random id you choose (16 to 64 characters). The MCP server's `subject` must match                                             |
| `PORT`, `AUTH_BIND`, `TRUST_PROXY`         | Listening address. Defaults: `8788`, `127.0.0.1`, off. Turn `TRUST_PROXY` on only behind Cloud Run                              |

The MCP server reads `PERCON_STATUS_DATABASE_URL` (the status role) and `PERCON_HTTP_CONFIG`:

```json
{
  "resource": "https://memory.example.com/mcp",
  "issuer": "https://auth.example.com/api/auth",
  "trust_proxy": true,
  "owners": [
    {
      "name": "owner",
      "subject": "<OWNER_SUBJECT>",
      "clients": [
        {
          "name": "chatgpt",
          "oauth_client_id": "https://chatgpt.com/oauth/client.json",
          "allow": ["read", "create"]
        },
        {
          "name": "claude",
          "oauth_client_id": "https://claude.ai/oauth/mcp-oauth-client-metadata",
          "allow": ["read"]
        }
      ]
    }
  ]
}
```

Claude on the web, desktop and mobile share one client id, so they can't have different permissions. Claude Code has its own.

## Database roles

`npm run migrate` creates the tables and the view. Run it with an administrator's `DATABASE_URL`, and set `AUTH_DB_ROLE` and `STATUS_DB_ROLE` to two existing login roles. The first gets read and write on the sign-in tables. The second can read the view and nothing else.

## Operator commands

These need only `DATABASE_URL`:

```bash
npm run admin -- list
npm run admin -- disconnect <client id>   # stops its tokens on the next request
npm run admin -- reconnect <client id>    # it may ask again; the owner must still approve
```

A client that has never connected can't be disconnected yet. To keep one out, remove it from `src/clients.ts` and from the MCP server's configuration.

## Checks

```bash
npm ci --ignore-scripts
npm run lint && npm run typecheck
npm test
```

`npm test` needs `TEST_DATABASE_URL`, an administrator URL for a **disposable** Postgres server: it creates and drops databases and roles. The end-to-end tests also need `PERCONBASE_BIN`, the path of a built `perconbase`, and are skipped without it. GitHub is simulated, and `test/fixtures` holds copies of the public client files of ChatGPT and Claude, taken on 2026-12-30.

| Requirement                                                                                                                                 | Test                                                                                               |
| ------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------- |
| Discovery, token contents and lifetimes                                                                                                     | `flow.test.ts`                                                                                     |
| Real ChatGPT and Claude client files                                                                                                        | `flow.test.ts`. ChatGPT is only proven up to its code: the last step needs ChatGPT's own signature |
| One allowed account, consent, denial, read-only                                                                                             | `flow.test.ts`                                                                                     |
| Single-use codes, also when raced; strict refresh rotation                                                                                  | `flow.test.ts`                                                                                     |
| Lasting disconnect across restarts and metadata refreshes                                                                                   | `flow.test.ts`, `e2e.test.ts`                                                                      |
| Unapproved clients, redirects, resources and scopes; forged or replayed signed logins; hidden library routes; cross-site forms; role limits | `refusals.test.ts`                                                                                 |
| Host, proxy address and size handling                                                                                                       | `server.test.ts`                                                                                   |
| Both services with real HTTP, Postgres and restricted roles                                                                                 | `e2e.test.ts`                                                                                      |

**Not tested yet:** real ChatGPT and Claude sign-ins, real GitHub, Neon, Cloud Run, cold-start times, and how the real apps cope when a refresh response is lost.

## Deploying the pilot (needs separate approval)

Templates are in [`deploy/pilot`](../../deploy/pilot). They keep each service at zero to one instance. Order:

1. Create the Neon database and its two roles, then run the migration.
2. Put every secret in Secret Manager, readable only by the service that needs it.
3. **Before the first sign-in,** exclude the sign-in service's `run.googleapis.com/requests` log from Cloud Logging. Those entries include full URLs, and the GitHub callback URL carries a one-time code.
4. Deploy by image digest, map the two domains, and check TLS and the metadata URLs.
5. Set a budget alert. An alert warns; it doesn't stop charges.

To take it down: disconnect every client, delete both services and domain mappings, remove only the DNS records added for the pilot, delete the GitHub OAuth App, secrets and images, then delete the Neon project.

## Updating Better Auth

All versions are pinned. CI fails when a runtime dependency has a known vulnerability. Watch the [Better Auth advisories](https://github.com/better-auth/better-auth/security/advisories), update all `better-auth` packages together, and rerun every check before deploying.
