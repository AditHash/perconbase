/**
 * Both real services together: the perconbase binary, this sign-in service over HTTP and
 * Postgres with the restricted roles. Set PERCONBASE_BIN to the binary to run it.
 */
import assert from "node:assert/strict";
import { type ChildProcess, spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { Pool } from "pg";
import type { Handler } from "../src/app.ts";
import { migrate } from "../src/schema.ts";
import { serve } from "../src/server.ts";
import { disconnect } from "../src/status.ts";
import { Browser, CLAUDE, CLAUDE_CODE, OWNER_SUBJECT, startApp, TEST_CLIENTS } from "./support.ts";

const bin = process.env.PERCONBASE_BIN;
const skip = bin ? false : "PERCONBASE_BIN is not set";
const CLAUDE_REDIRECT = "https://claude.ai/api/mcp/auth_callback";

const freePort = () =>
  new Promise<number>((resolve) => {
    const s = createServer().listen(0, "127.0.0.1", () => {
      const { port } = s.address() as AddressInfo;
      s.close(() => resolve(port));
    });
  });

const tmp = mkdtempSync(join(tmpdir(), "pcb-e2e-"));
const children: ChildProcess[] = [];
const roles = {
  auth: `e2e_auth_${randomUUID().slice(0, 8)}`,
  status: `e2e_status_${randomUUID().slice(0, 8)}`,
};
let app: Awaited<ReturnType<typeof startApp>>;
let runtimePool: Pool;
let authServer: Server;
let authUrl = "";
let resource = "";

const roleUrl = (role: string) => {
  const u = new URL(app.url);
  u.username = role;
  u.password = "e2e-only";
  return u.href;
};

/** Start the binary with an empty database, as a new container would. */
async function startPerconbase(name: string, port: number) {
  const log: string[] = [];
  const child = spawn(
    bin ?? "",
    ["--data-dir", join(tmp, name), "serve-http", "--bind", `127.0.0.1:${port}`],
    {
      env: {
        ...process.env,
        PERCON_STATUS_DATABASE_URL: roleUrl(roles.status),
        PERCON_HTTP_CONFIG: JSON.stringify({
          resource,
          issuer: `${authUrl}/api/auth`,
          owners: [
            {
              name: "owner",
              subject: OWNER_SUBJECT,
              clients: [
                { name: "claude-code", oauth_client_id: CLAUDE_CODE, allow: ["read", "create"] },
                { name: "claude", oauth_client_id: CLAUDE, allow: ["read"] },
              ],
            },
          ],
        }),
      },
    },
  );
  child.stderr.on("data", (d) => log.push(String(d)));
  children.push(child);
  const base = `http://127.0.0.1:${port}`;
  for (let i = 0; i < 100; i++) {
    if (child.exitCode !== null) throw new Error(`perconbase stopped: ${log.join("")}`);
    if (
      await fetch(`${base}/healthz`).then(
        (r) => r.ok,
        () => false,
      )
    )
      return { child, log };
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`perconbase did not start: ${log.join("")}`);
}

const stop = (child: ChildProcess) =>
  new Promise<void>((resolve) => {
    if (child.exitCode !== null || child.signalCode) return resolve();
    child.once("exit", () => resolve());
    child.kill();
  });

const overHttp: Handler = async (req) => fetch(req);

/** Sign in through real HTTP and return the tokens a client would hold. */
async function connect(clientId: string, redirectUri: string) {
  const b = new Browser(overHttp, authUrl);
  const g = await b.authorize({ clientId, redirectUri, resource });
  assert.ok(g.done && g.code, JSON.stringify(g));
  const t = await b.exchange(g, clientId, { resource });
  assert.equal(t.status, 200, JSON.stringify(t.body));
  return { b, access: t.body.access_token as string, refresh: t.body.refresh_token as string };
}

async function call(token: string, tool: string, args: object = {}, url = resource) {
  const res = await fetch(url, {
    method: "POST",
    headers: {
      authorization: `Bearer ${token}`,
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
      "mcp-protocol-version": "2025-11-25",
    },
    body: JSON.stringify({
      jsonrpc: "2.0",
      id: 1,
      method: "tools/call",
      params: { name: tool, arguments: args },
    }),
  });
  return { status: res.status, body: res.status === 200 ? await res.json() : null };
}

let port = 0;
let first: Awaited<ReturnType<typeof startPerconbase>>;

before(async () => {
  if (skip) return;
  const authPort = await freePort();
  port = await freePort();
  authUrl = `http://localhost:${authPort}`;
  resource = `http://127.0.0.1:${port}/mcp`;
  app = await startApp({ AUTH_PUBLIC_URL: authUrl, MCP_RESOURCE_URL: resource });
  for (const r of [roles.auth, roles.status])
    await app.pool.query(`CREATE ROLE ${r} LOGIN PASSWORD 'e2e-only'`);
  await migrate({ config: app.config, pool: app.pool, clients: TEST_CLIENTS }, roles);
  // From here on the sign-in service only has its runtime role.
  runtimePool = new Pool({ connectionString: roleUrl(roles.auth), max: 5 });
  const runtime = app.restart(runtimePool);
  authServer = serve(runtime.handle, { publicUrl: authUrl, trustProxy: false });
  await new Promise<void>((r) => authServer.listen(authPort, "localhost", r));
  first = await startPerconbase("first", port);
});

after(async () => {
  if (skip) return;
  await Promise.all(children.map(stop));
  authServer?.closeAllConnections();
  authServer?.close();
  await runtimePool?.end();
  for (const r of [roles.auth, roles.status])
    await app.pool.query(`DROP OWNED BY ${r}; DROP ROLE ${r}`);
  await app.stop();
  rmSync(tmp, { recursive: true, force: true });
});

test("two assistants share memories, and disconnecting one is immediate and lasting", {
  skip,
}, async () => {
  // A client starts with no token and is told where to sign in.
  const anonymous = await fetch(resource, { method: "POST", body: "{}" });
  assert.equal(anonymous.status, 401);
  const hint = /resource_metadata="([^"]+)"/.exec(anonymous.headers.get("www-authenticate") ?? "");
  const described = await (await fetch(hint?.[1] ?? "")).json();
  assert.equal(described.resource, resource);
  assert.deepEqual(described.authorization_servers, [`${authUrl}/api/auth`]);

  const code = await connect(CLAUDE_CODE, "http://localhost:3118/callback");
  const claude = await connect(CLAUDE, CLAUDE_REDIRECT);

  const saved = await call(code.access, "create_memory", {
    content: "made-up marker",
    profile_visible: true,
  });
  assert.equal(saved.body.result.structuredContent.id, 1);
  await call(code.access, "create_memory", { content: "made-up private marker" });
  const seen = await call(claude.access, "get_profile");
  assert.deepEqual(seen.body.result.structuredContent.records, [
    { id: 1, content: "made-up marker", author: "claude-code" },
  ]);

  // Its token has the create scope, but this server only granted it reading.
  const denied = await call(claude.access, "create_memory", { content: "x" });
  assert.equal(denied.body.result.isError, true);
  assert.match(denied.body.result.content[0].text, /permission denied/);

  // Same token before and after, well inside its five minutes.
  assert.equal((await call(code.access, "get_profile")).status, 200);
  assert.equal(await disconnect(runtimePool, CLAUDE_CODE), true);
  assert.equal((await call(code.access, "get_profile")).status, 401);
  assert.ok((await code.b.refresh(code.refresh, CLAUDE_CODE, { resource })).status >= 400);
  assert.equal((await call(claude.access, "get_profile")).status, 200);

  // A new container recreates its grants from configuration, and still refuses the token.
  await stop(first.child);
  const second = await startPerconbase("second", port);
  assert.equal((await call(code.access, "get_profile")).status, 401);
  const reset = await call(claude.access, "get_profile");
  assert.deepEqual(reset.body.result.structuredContent.records, [], "pilot memories are temporary");

  const refreshed = await claude.b.refresh(claude.refresh, CLAUDE, { resource });
  assert.equal(refreshed.status, 200);
  assert.equal((await call(refreshed.body.access_token, "get_profile")).status, 200);

  const logs = [...first.log, ...second.log].join("");
  for (const secret of [code.access, claude.access, "marker", "e2e-only", OWNER_SUBJECT])
    assert.ok(!logs.includes(secret), "logs must not hold tokens, memories or identities");
});

test("losing the status database locks everyone out", { skip }, async () => {
  const { access } = await connect(CLAUDE, CLAUDE_REDIRECT);
  assert.equal((await call(access, "get_profile")).status, 200);
  await app.pool.query(`REVOKE SELECT ON perconbase_status.active_clients FROM ${roles.status}`);
  try {
    assert.equal((await call(access, "get_profile")).status, 503);
  } finally {
    await app.pool.query(`GRANT SELECT ON perconbase_status.active_clients TO ${roles.status}`);
  }
  assert.equal((await call(access, "get_profile")).status, 200);
});
