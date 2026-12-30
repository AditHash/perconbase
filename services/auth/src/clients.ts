/** Scopes this server can issue. `offline_access` only allows refresh tokens. */
export const MEMORY_SCOPES = ["memory:read", "memory:create"] as const;
export const ALL_SCOPES = ["offline_access", ...MEMORY_SCOPES];

/** An OAuth client the operator has reviewed. Everything else is refused before any lookup. */
export interface ApprovedClient {
  /** Exact Client ID Metadata Document URL. */
  id: string;
  name: string;
  /** Exact redirect URIs. Loopback entries match any port, as RFC 8252 section 7.3 requires. */
  redirectUris: string[];
  /** The most this client can ever be granted. */
  maxScopes: string[];
}

/** Public client metadata, reviewed on 2026-12-30. */
export const APPROVED_CLIENTS: ApprovedClient[] = [
  {
    id: "https://chatgpt.com/oauth/client.json",
    name: "ChatGPT",
    redirectUris: ["https://chatgpt.com/connector_platform_oauth_redirect"],
    maxScopes: ALL_SCOPES,
  },
  {
    id: "https://claude.ai/oauth/mcp-oauth-client-metadata",
    name: "Claude (web, desktop, mobile)",
    redirectUris: ["https://claude.ai/api/mcp/auth_callback"],
    maxScopes: ALL_SCOPES,
  },
  {
    id: "https://claude.ai/oauth/claude-code-client-metadata",
    name: "Claude Code",
    redirectUris: ["http://localhost/callback", "http://127.0.0.1/callback"],
    maxScopes: ALL_SCOPES,
  },
];

export const isLoopback = (host: string) => host === "localhost" || host === "127.0.0.1";

export function redirectAllowed(client: ApprovedClient, uri: string): boolean {
  if (client.redirectUris.includes(uri)) return true;
  if (!URL.canParse(uri)) return false;
  const u = new URL(uri);
  if (u.protocol !== "http:" || !isLoopback(u.hostname) || u.username || u.password) return false;
  u.port = "";
  return client.redirectUris.includes(u.href);
}
