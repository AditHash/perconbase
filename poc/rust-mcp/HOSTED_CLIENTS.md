# Hosted clients: authentication and HTTPS needs (M1 requirement 5)

Research for M2. Nothing in this file was tested against a real hosted client. M1 ran only on loopback, and **local tests alone cannot establish hosted compatibility**.

Sources were read on 2026-12-18. The summaries below are paraphrased, and each one is labelled:
- **Documented:** an official source says so.
- **Demonstrated:** we ran it.
- **Assumption:** our inference, not yet checked.

## Claude (claude.ai, Desktop, mobile, Claude Code, Cowork)

Source: [Claude docs, Authentication for connectors](https://www.claude.com/docs/connectors/building/authentication), [Claude Help Center, custom connectors](https://support.claude.com/en/articles/11175166-about-claude-s-remote-mcp-integrations), [Claude docs, adding an unlisted connector](https://claude.com/docs/connectors/custom/add-unlisted).

| Topic | Finding | Status |
|---|---|---|
| Auth types | OAuth 2.0 with Dynamic Client Registration (DCR), OAuth 2.0 with a Client ID Metadata Document (CIMD), OAuth with a user-supplied or Anthropic-held client, or no authentication. | Documented |
| Static bearer token | Supported as "static headers": an organization Owner enters a fixed key or token once, and Claude sends it in a request header such as `authorization` on every call. It is a **beta limited to some organizations**. The credential belongs to the organization, so it cannot identify individual users. | Documented |
| Where calls come from | Anthropic's cloud, not the user's machine, even for Desktop and Cowork. Outbound traffic comes from `160.79.104.0/21`. | Documented |
| HTTPS and port | The connector URL is an HTTPS address. A URL with a non-default port (for example `:8443`) is not accepted. | Documented |
| OAuth redirect | Hosted apps use the fixed redirect `https://claude.ai/api/mcp/auth_callback`. Claude Code uses a loopback redirect on an ephemeral port. | Documented |
| Timeouts | Discovery, registration and token endpoints get 10 seconds; refresh gets 30 seconds. | Documented |
| Transport | Streamable HTTP (SSE also supported, possibly deprecated later). | Documented |

**Implications for M2 (assumptions):**
- The M1 server on `127.0.0.1:8001` cannot be reached by Claude. It needs a public HTTPS endpoint on port 443, for example through a reverse proxy or tunnel.
- The M1 static-token scheme works with Claude only if Aditya's account has the static-headers beta. Otherwise the choice is OAuth or no auth.

## ChatGPT (developer mode)

Source: [OpenAI, ChatGPT developer mode guide](https://developers.openai.com/api/docs/guides/developer-mode), [OpenAI Help Center, developer mode and MCP apps](https://help.openai.com/en/articles/12584461).

| Topic | Finding | Status |
|---|---|---|
| Auth types | OAuth, no authentication, or mixed. In mixed mode, `initialize` and tool listing are unauthenticated, and each tool requires OAuth or no auth according to the security schemes in its metadata. For OAuth, ChatGPT can use static OAuth client credentials, CIMD or DCR. | Documented |
| Static bearer token | Not mentioned in the guide. | Documented absence |
| Transport | SSE and streaming HTTP. | Documented |
| URL | The guide names no HTTPS or port rule. It offers a "Secure MCP Tunnel" option as an alternative to a server URL. | Documented |
| Write confirmation | Write actions ask for confirmation by default. Only tools marked with the `readOnlyHint` annotation count as read-only. | Documented |
| Plans | The sources disagree or are silent. The help article describes full developer mode for Business, Enterprise and Edu workspaces, where an admin must enable it. Third-party pages mention Plus and Pro with limits. | Unverified, check in M2 |

**Implications for M2 (assumptions):**
- ChatGPT probably cannot use the M1 static bearer tokens. If that holds, M2 needs OAuth, or a no-auth mode limited to dummy data behind another control. That decision belongs to the planner.
- `get_profile` has no `readOnlyHint` in M1, because the plan did not ask for annotations. ChatGPT would therefore treat it as a write and ask for confirmation each time.

## What M1 demonstrated

**Demonstrated (loopback only):** the server speaks Streamable HTTP at `/mcp` and enforces the two-token permission model. The tests and `scripts/smoke.sh` show this with the rmcp client and with curl.

**Not demonstrated:**
- Any connection from Claude or ChatGPT
- OAuth
- HTTPS
- Behaviour under the `2026-07-28` protocol revision, which removes sessions
