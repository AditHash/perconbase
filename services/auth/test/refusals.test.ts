import assert from "node:assert/strict";
import { createSign, generateKeyPairSync, randomUUID } from "node:crypto";
import { after, before, test } from "node:test";
import { APPROVED_CLIENTS, redirectAllowed } from "../src/clients.ts";
import { parseConfig } from "../src/config.ts";
import { migrate } from "../src/schema.ts";
import {
  Browser,
  CLAUDE_CODE,
  documents,
  fetched,
  ISSUER,
  PUBLIC_URL,
  RESOURCE,
  SIGNED,
  startApp,
  TEST_CLIENTS,
} from "./support.ts";

let app: Awaited<ReturnType<typeof startApp>>;
const key = generateKeyPairSync("rsa", { modulusLength: 2048 });
const otherKey = generateKeyPairSync("rsa", { modulusLength: 2048 });
const SIGNED_REDIRECT = "https://signed.example.org/callback";

before(async () => {
  documents[SIGNED] = JSON.stringify({
    client_id: SIGNED,
    client_name: "Signed client",
    redirect_uris: [SIGNED_REDIRECT],
    grant_types: ["authorization_code", "refresh_token"],
    response_types: ["code"],
    token_endpoint_auth_method: "private_key_jwt",
    token_endpoint_auth_signing_alg: "RS256",
    jwks_uri: "https://signed.example.org/jwks.json",
  });
  documents["https://signed.example.org/jwks.json"] = JSON.stringify({
    keys: [{ ...key.publicKey.export({ format: "jwk" }), kid: "k1", alg: "RS256", use: "sig" }],
  });
  app = await startApp();
});
after(() => app.stop());
const browser = () => new Browser(app.handle);

test("unapproved apps are refused without fetching anything they name", async () => {
  const b = browser();
  const before = fetched.length;
  for (const clientId of [
    "https://evil.example.org/client.json",
    `${CLAUDE_CODE}?x=1`,
    "https://169.254.169.254/latest/meta-data",
    "not-a-url",
  ]) {
    const r = await b.authorize({ clientId });
    assert.ok(!r.done);
    assert.match(r.body, /not approved/);
    for (const grant_type of ["authorization_code", "refresh_token", "client_credentials"]) {
      const t = await b.token({ grant_type, client_id: clientId, code: "x", refresh_token: "x" });
      assert.equal(t.status, 401);
    }
  }
  assert.equal(fetched.length, before);
});

test("redirects outside the approved list never leave the site", async () => {
  for (const redirectUri of [
    "https://evil.example.org/callback",
    "http://localhost:3118/other",
    "http://localhost.evil.example.org/callback",
    "http://user@localhost:3118/callback",
    "https://localhost:3118/callback",
    "http://localhost:3118/callback?x=1",
  ]) {
    const r = await browser().authorize({ redirectUri });
    assert.ok(!r.done, redirectUri);
  }
  const [chatgpt] = APPROVED_CLIENTS;
  assert.ok(chatgpt && !redirectAllowed(chatgpt, "http://localhost:3118/callback"));
});

test("bad authorization requests go back with an error, not a code", async () => {
  const cases: [Parameters<Browser["authorize"]>[0], string][] = [
    [{ resource: "https://other.example.org/mcp" }, "invalid_target"],
    [{ scope: "memory:read memory:delete" }, "invalid_scope"],
    [{ scope: "openid memory:read" }, "invalid_scope"],
    [{ params: { code_challenge_method: "plain" } }, "invalid_request"],
    [{ params: { code_challenge: "" } }, "invalid_request"],
    [{ params: { response_type: "token" } }, "unsupported_response_type"],
  ];
  for (const [o, error] of cases) {
    const r = await browser().authorize(o);
    const label = JSON.stringify(o);
    assert.equal(r.code, "", label);
    if (r.done) {
      assert.equal(r.error, error, label);
      assert.equal(r.iss, ISSUER, label);
    } else assert.ok(r.status >= 400, label);
  }
});

test("repeated parameters are refused", async () => {
  const q = new URLSearchParams({
    client_id: CLAUDE_CODE,
    redirect_uri: "http://localhost/callback",
  });
  q.append("client_id", "https://evil.example.org/client.json");
  const res = await browser().send(`${PUBLIC_URL}/api/auth/oauth2/authorize?${q}`);
  assert.equal(res.status, 400);
});

test("changed or missing page state is refused", async () => {
  const b = browser();
  const page = await b.send(
    `${PUBLIC_URL}/consent?client_id=${encodeURIComponent(CLAUDE_CODE)}&sig=x`,
  );
  assert.equal(page.status, 400);
  const post = await b.send(
    `${PUBLIC_URL}/consent`,
    new URLSearchParams({
      oauth_query: "client_id=x&sig=y",
      decision: "allow",
      scope: "memory:read",
    }),
  );
  assert.equal(post.status, 400);
});

test("forms sent from other sites are refused", async () => {
  for (const path of ["/sign-in", "/consent", "/sign-out"])
    for (const origin of ["https://evil.example.org", "null"]) {
      const res = await browser().send(PUBLIC_URL + path, new URLSearchParams(), { origin });
      assert.equal(res.status, 403);
    }
});

test("library routes that are not needed are not reachable", async () => {
  const b = browser();
  await b.authorize();
  for (const path of [
    "/sign-up/email",
    "/sign-in/email",
    "/sign-in/social",
    "/link-social",
    "/update-user",
    "/delete-user",
    "/oauth2/register",
    "/oauth2/create-client",
    "/oauth2/update-client",
    "/oauth2/delete-client",
    "/oauth2/consent",
    "/oauth2/introspect",
    "/admin/oauth2/create-client",
    "/admin/oauth2/resources",
  ])
    assert.equal((await b.send(`${ISSUER}${path}`, new URLSearchParams())).status, 404, path);
  for (const path of [
    "/token",
    "/get-session",
    "/oauth2/get-clients",
    "/list-accounts",
    "/account-info",
  ])
    assert.equal((await b.send(ISSUER + path)).status, 404, path);
});

const encode = (v: unknown) => Buffer.from(JSON.stringify(v)).toString("base64url");
function assertion(over: Record<string, unknown> = {}, signer = key, alg = "RS256") {
  const now = Math.floor(Date.now() / 1000);
  const input = `${encode({ alg, kid: "k1", typ: "JWT" })}.${encode({
    iss: SIGNED,
    sub: SIGNED,
    aud: `${ISSUER}/oauth2/token`,
    iat: now,
    exp: now + 60,
    jti: randomUUID(),
    ...over,
  })}`;
  if (alg === "none") return `${input}.`;
  return `${input}.${createSign("RSA-SHA256").update(input).sign(signer.privateKey, "base64url")}`;
}

test("signed logins work, and wrong or replayed ones do not", async () => {
  const b = browser();
  const signed = (client_assertion: string) => ({
    client_assertion_type: "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
    client_assertion,
  });
  const attempt = async (client_assertion: string) => {
    const g = await b.authorize({ clientId: SIGNED, redirectUri: SIGNED_REDIRECT });
    assert.ok(g.done && g.code);
    return b.exchange(g, SIGNED, signed(client_assertion));
  };
  const good = assertion();
  const ok = await attempt(good);
  assert.equal(ok.status, 200, JSON.stringify(ok.body.error));
  const past = Math.floor(Date.now() / 1000) - 600;
  const bad: Record<string, string> = {
    replayed: good,
    "wrong key": assertion({}, otherKey),
    unsigned: assertion({}, key, "none"),
    "wrong audience": assertion({ aud: "https://other.example.org/token" }),
    expired: assertion({ iat: past - 60, exp: past }),
    "wrong issuer": assertion({ iss: CLAUDE_CODE }),
    "another client": assertion({ iss: CLAUDE_CODE, sub: CLAUDE_CODE }),
    malformed: "a.b.c",
  };
  for (const [name, a] of Object.entries(bad)) {
    const r = await attempt(a);
    assert.ok(r.status === 400 || r.status === 401, `${name}: ${r.status}`);
    assert.equal(r.body.access_token, undefined, name);
  }
  const refreshed = await b.refresh(ok.body.refresh_token, SIGNED);
  assert.ok(refreshed.status >= 400, "a refresh needs a signature too");
  const again = await b.refresh(ok.body.refresh_token, SIGNED, signed(assertion()));
  assert.equal(again.status, 200);
});

test("pages cannot be framed and are never cached", async () => {
  const res = await browser().send(`${PUBLIC_URL}/sign-in`);
  assert.match(res.headers.get("content-security-policy") ?? "", /frame-ancestors 'none'/);
  assert.equal(res.headers.get("cache-control"), "no-store");
});

test("the status role can read the projection and nothing else", async () => {
  const role = `status_${randomUUID().slice(0, 8)}`;
  await app.pool.query(`CREATE ROLE ${role}`);
  const c = await app.pool.connect();
  try {
    await migrate({ config: app.config, pool: app.pool, clients: TEST_CLIENTS }, { status: role });
    await c.query(`SET ROLE ${role}`);
    await c.query("SELECT client_id, subject, scopes FROM perconbase_status.active_clients");
    for (const sql of [
      `SELECT * FROM "oauthClient"`,
      `SELECT * FROM "session"`,
      `SELECT * FROM "jwks"`,
      `SELECT * FROM "oauthRefreshToken"`,
      "DELETE FROM perconbase_status.active_clients",
      `UPDATE "oauthClient" SET "disabled" = false`,
    ])
      await assert.rejects(c.query(sql), /permission denied|cannot delete/, sql);
  } finally {
    await c.query("RESET ROLE");
    await c.query(`DROP OWNED BY ${role}`);
    await c.query(`DROP ROLE ${role}`);
    c.release();
  }
});

test("unsafe settings stop the service from starting", () => {
  const good = {
    AUTH_PUBLIC_URL: PUBLIC_URL,
    MCP_RESOURCE_URL: RESOURCE,
    DATABASE_URL: "postgres://u:p@db.example.org/auth?sslmode=verify-full",
    BETTER_AUTH_SECRET: "s".repeat(32),
    GITHUB_CLIENT_ID: "id",
    GITHUB_CLIENT_SECRET: "secret",
    OWNER_GITHUB_ID: "1",
    OWNER_SUBJECT: "subject-0123456789",
  };
  parseConfig(good);
  for (const [name, value] of [
    ["AUTH_PUBLIC_URL", "http://auth.example.org"],
    ["AUTH_PUBLIC_URL", "https://auth.example.org/x"],
    ["MCP_RESOURCE_URL", "https://memory.example.org/mcp?x=1"],
    ["DATABASE_URL", "postgres://u:p@db.example.org/auth"],
    ["DATABASE_URL", "postgres://u:p@db.example.org/auth?sslmode=require"],
    ["BETTER_AUTH_SECRET", "short"],
    ["OWNER_GITHUB_ID", "a-username"],
    ["GITHUB_CLIENT_SECRET", " "],
  ] as const)
    assert.throws(() => parseConfig({ ...good, [name]: value }), name);
});
