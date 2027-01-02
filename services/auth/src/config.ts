import { isLoopback } from "./clients.ts";

export interface Config {
  /** Public origin of this service, such as https://auth.example.com. */
  publicUrl: string;
  /** The MCP server URL that tokens are issued for. */
  resource: string;
  databaseUrl: string;
  secret: string;
  githubClientId: string;
  githubClientSecret: string;
  /** Immutable numeric GitHub account id of the only person who can sign in. */
  ownerGithubId: string;
  /** The `sub` of that person's tokens. PerconBase maps it to an owner. */
  ownerSubject: string;
}

function httpsUrl(name: string, value: string): URL {
  if (!URL.canParse(value)) throw new Error(`${name} must be a URL`);
  const u = new URL(value);
  const secure = u.protocol === "https:" || (u.protocol === "http:" && isLoopback(u.hostname));
  if (!secure || u.search || u.hash || u.username || u.password)
    throw new Error(`${name} must be a plain https URL (http is allowed on loopback only)`);
  return u;
}

export function parseConfig(env: Record<string, string | undefined>): Config {
  const need = (name: string) => {
    const v = env[name]?.trim();
    if (!v) throw new Error(`${name} is not set`);
    return v;
  };
  const publicUrl = httpsUrl("AUTH_PUBLIC_URL", need("AUTH_PUBLIC_URL"));
  if (publicUrl.pathname !== "/") throw new Error("AUTH_PUBLIC_URL must not have a path");
  const resource = need("MCP_RESOURCE_URL");
  httpsUrl("MCP_RESOURCE_URL", resource);
  const secret = need("BETTER_AUTH_SECRET");
  if (secret.length < 32) throw new Error("BETTER_AUTH_SECRET must be at least 32 characters");
  const ownerGithubId = need("OWNER_GITHUB_ID");
  if (!/^\d+$/.test(ownerGithubId))
    throw new Error("OWNER_GITHUB_ID must be the numeric account id, not a username");
  const ownerSubject = need("OWNER_SUBJECT");
  if (!/^[A-Za-z0-9_-]{16,64}$/.test(ownerSubject))
    throw new Error("OWNER_SUBJECT must be 16-64 letters, digits, '-' or '_'");
  return {
    publicUrl: publicUrl.origin,
    resource,
    databaseUrl: checkDatabaseUrl(need("DATABASE_URL")),
    secret,
    githubClientId: need("GITHUB_CLIENT_ID"),
    githubClientSecret: need("GITHUB_CLIENT_SECRET"),
    ownerGithubId,
    ownerSubject,
  };
}

/** Remote databases must use TLS with certificate verification. */
export function checkDatabaseUrl(value: string): string {
  if (!URL.canParse(value)) throw new Error("the database URL is not valid");
  const u = new URL(value);
  if (!isLoopback(u.hostname) && u.searchParams.get("sslmode") !== "verify-full")
    throw new Error("a remote database URL needs sslmode=verify-full");
  return value;
}
