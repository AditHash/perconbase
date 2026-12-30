import { createHash, randomBytes, randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import { Pool } from "pg";
import { createApp, type Handler } from "../src/app.ts";
import { ALL_SCOPES, APPROVED_CLIENTS, type ApprovedClient } from "../src/clients.ts";
import { type Config, parseConfig } from "../src/config.ts";
import { migrate } from "../src/schema.ts";

export const PUBLIC_URL = "https://auth.example.org";
export const RESOURCE = "https://memory.example.org/mcp";
export const ISSUER = `${PUBLIC_URL}/api/auth`;
export const OWNER_GITHUB_ID = "1000001";
export const OWNER_SUBJECT = "test-owner-subject-0001";
export const CLAUDE_CODE = "https://claude.ai/oauth/claude-code-client-metadata";
export const CHATGPT = "https://chatgpt.com/oauth/client.json";
export const CLAUDE = "https://claude.ai/oauth/mcp-oauth-client-metadata";
/** A made-up confidential client, so signed logins can be tested without anyone's real key. */
export const SIGNED = "https://signed.example.org/client.json";

const fixture = (name: string) =>
  readFileSync(new URL(`fixtures/${name}.json`, import.meta.url), "utf8");

/** Metadata documents by URL: snapshots of the real public files, plus the made-up client. */
export const documents: Record<string, string> = {
  [CHATGPT]: fixture("chatgpt"),
  [CLAUDE]: fixture("claude"),
  [CLAUDE_CODE]: fixture("claude-code"),
};
export const fetched: string[] = [];

export const TEST_CLIENTS: ApprovedClient[] = [
  ...APPROVED_CLIENTS,
  {
    id: SIGNED,
    name: "Signed client",
    redirectUris: ["https://signed.example.org/callback"],
    maxScopes: ALL_SCOPES,
  },
];

/** Stands in for GitHub: whoever `github.id` says is signed in there. */
export const github = { id: OWNER_GITHUB_ID };
const realFetch = globalThis.fetch;
globalThis.fetch = async (input, init) => {
  const url = new URL(input instanceof Request ? input.url : input);
  if (url.host === "github.com")
    return Response.json({ access_token: "gh-test", token_type: "bearer", scope: "" });
  if (url.host === "api.github.com")
    return url.pathname === "/user"
      ? Response.json({ id: Number(github.id), login: "someone", email: "real@example.org" })
      : Response.json({ message: "forbidden" }, { status: 403 });
  return realFetch(input, init);
};

export async function freshDatabase(): Promise<{ pool: Pool; url: string; drop(): Promise<void> }> {
  const admin = process.env.TEST_DATABASE_URL;
  if (!admin) throw new Error("set TEST_DATABASE_URL to a disposable Postgres server");
  const name = `pcb_test_${randomUUID().replaceAll("-", "")}`;
  const root = new Pool({ connectionString: admin, max: 1 });
  await root.query(`CREATE DATABASE ${name}`);
  const u = new URL(admin);
  u.pathname = `/${name}`;
  const pool = new Pool({ connectionString: u.href, max: 8 });
  // Dropping the database cuts connections that are still closing. That is not a failure.
  pool.on("error", () => {});
  pool.on("connect", (c) => c.on("error", () => {}));
  return {
    pool,
    url: u.href,
    async drop() {
      await pool.end();
      await root.query(`DROP DATABASE ${name} WITH (FORCE)`);
      await root.end();
    },
  };
}

export function testConfig(databaseUrl: string, over: Record<string, string> = {}): Config {
  return parseConfig({
    AUTH_PUBLIC_URL: PUBLIC_URL,
    MCP_RESOURCE_URL: RESOURCE,
    DATABASE_URL: databaseUrl,
    BETTER_AUTH_SECRET: randomBytes(32).toString("hex"),
    GITHUB_CLIENT_ID: "test-client",
    GITHUB_CLIENT_SECRET: "test-secret",
    OWNER_GITHUB_ID,
    OWNER_SUBJECT,
    ...over,
  });
}

export async function startApp(over: Record<string, string> = {}, reuse?: { url: string }) {
  const db = reuse ? null : await freshDatabase();
  const url = reuse?.url ?? db?.url ?? "";
  const pool = db?.pool ?? new Pool({ connectionString: url, max: 8 });
  const deps = {
    config: testConfig(url, over),
    pool,
    clients: TEST_CLIENTS,
    fetchMetadata: async (input: string | URL | Request) => {
      const target = String(input instanceof Request ? input.url : input);
      fetched.push(target);
      const doc = documents[target];
      return doc === undefined
        ? new Response("", { status: 404 })
        : new Response(doc, { headers: { "content-type": "application/json" } });
    },
  };
  if (db) await migrate(deps);
  return {
    ...createApp(deps),
    pool,
    url,
    config: deps.config,
    /** The same service again, on another database connection. */
    restart: (pool: Pool) => createApp({ ...deps, pool }),
    stop: db?.drop ?? (() => pool.end()),
  };
}

export interface AuthorizeOptions {
  clientId?: string;
  redirectUri?: string;
  scope?: string;
  resource?: string;
  /** Scopes ticked on the consent page. */
  grant?: string[];
  deny?: boolean;
  params?: Record<string, string>;
}

/** A browser with a cookie jar, driving the pages the way a person would. */
export class Browser {
  cookies = new Map<string, string>();
  handle: Handler;
  origin: string;
  ip: string;
  constructor(handle: Handler, origin = PUBLIC_URL) {
    this.handle = handle;
    this.origin = origin;
    // Separate addresses keep one test's requests out of another's rate limit.
    this.ip = `10.${[...randomBytes(3)].join(".")}`;
  }

  async send(url: string, form?: URLSearchParams, headers: Record<string, string> = {}) {
    const res = await this.handle(
      new Request(url, {
        method: form ? "POST" : "GET",
        redirect: "manual",
        headers: {
          cookie: [...this.cookies].map(([k, v]) => `${k}=${v}`).join("; "),
          "sec-fetch-mode": "navigate",
          accept: "text/html",
          "x-pcb-client-ip": this.ip,
          ...(form
            ? { "content-type": "application/x-www-form-urlencoded", origin: this.origin }
            : {}),
          ...headers,
        },
        body: form ? form.toString() : null,
      }),
    );
    for (const c of res.headers.getSetCookie()) {
      const [pair = ""] = c.split(";");
      const at = pair.indexOf("=");
      if (/max-age=0/i.test(c)) this.cookies.delete(pair.slice(0, at));
      else this.cookies.set(pair.slice(0, at), pair.slice(at + 1));
    }
    return res;
  }

  /** Start at the authorize endpoint and follow pages until the client gets its answer. */
  async authorize(o: AuthorizeOptions = {}) {
    const verifier = randomBytes(32).toString("base64url");
    const redirectUri = o.redirectUri ?? "http://localhost:3118/callback";
    const q = new URLSearchParams({
      response_type: "code",
      client_id: o.clientId ?? CLAUDE_CODE,
      redirect_uri: redirectUri,
      scope: o.scope ?? "memory:read memory:create offline_access",
      state: "state-1",
      code_challenge: createHash("sha256").update(verifier).digest("base64url"),
      code_challenge_method: "S256",
      resource: o.resource ?? RESOURCE,
      ...o.params,
    });
    const pages: string[] = [];
    /** Sites the last submitted page allowed its form to lead to. */
    let allowed: string | null = null;
    let url = `${this.origin}/api/auth/oauth2/authorize?${q}`;
    let res = await this.send(url);
    for (let i = 0; i < 12; i++) {
      const location = res.headers.get("location");
      if (location) {
        const next = new URL(location, url);
        // Browsers apply the submitting page's form-action to every redirect that follows.
        if (allowed && next.origin !== this.origin && !allowed.includes(` ${next.origin}`))
          throw new Error(`a browser would block the redirect to ${next.origin}`);
        if (next.host === "github.com") {
          url = `${this.origin}/api/auth/callback/github?code=gh&state=${encodeURIComponent(next.searchParams.get("state") ?? "")}`;
        } else if (next.origin !== this.origin) {
          // Implicit-flow errors come back in the fragment.
          const p = new URLSearchParams(`${next.search.slice(1)}&${next.hash.slice(1)}`);
          return {
            done: true as const,
            code: p.get("code") ?? "",
            error: p.get("error"),
            iss: p.get("iss"),
            state: p.get("state"),
            verifier,
            redirectUri,
            pages,
          };
        } else url = next.href;
        res = await this.send(url);
        continue;
      }
      const { pathname, search } = new URL(url);
      pages.push(pathname);
      const oauth_query = search.slice(1);
      allowed =
        /form-action[^;]*/.exec(res.headers.get("content-security-policy") ?? "")?.[0] ?? null;
      if (res.status !== 200) break;
      if (pathname === "/sign-in") {
        res = await this.send(`${this.origin}/sign-in`, new URLSearchParams({ oauth_query }));
      } else if (pathname === "/consent") {
        const form = new URLSearchParams({ oauth_query, decision: o.deny ? "deny" : "allow" });
        for (const s of o.grant ?? ["memory:read", "memory:create"]) form.append("scope", s);
        res = await this.send(`${this.origin}/consent`, form);
      } else break;
    }
    return {
      done: false as const,
      code: "",
      error: null,
      status: res.status,
      body: await res.text(),
      pages,
      verifier,
      redirectUri,
    };
  }

  async token(body: Record<string, string>) {
    const res = await this.send(`${this.origin}/api/auth/oauth2/token`, new URLSearchParams(body));
    return { status: res.status, body: await res.json() };
  }

  exchange(
    grant: { code: string; verifier: string; redirectUri: string },
    clientId = CLAUDE_CODE,
    extra: Record<string, string> = {},
  ) {
    return this.token({
      grant_type: "authorization_code",
      code: grant.code,
      redirect_uri: grant.redirectUri,
      code_verifier: grant.verifier,
      client_id: clientId,
      resource: RESOURCE,
      ...extra,
    });
  }

  refresh(refreshToken: string, clientId = CLAUDE_CODE, extra: Record<string, string> = {}) {
    return this.token({
      grant_type: "refresh_token",
      refresh_token: refreshToken,
      client_id: clientId,
      resource: RESOURCE,
      ...extra,
    });
  }
}

export const decode = (jwt: string, part: 0 | 1) =>
  JSON.parse(Buffer.from(jwt.split(".")[part] ?? "", "base64url").toString());
