import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { disconnect, reconnect } from "../src/status.ts";
import {
  Browser,
  CHATGPT,
  CLAUDE,
  CLAUDE_CODE,
  decode,
  github,
  ISSUER,
  OWNER_GITHUB_ID,
  OWNER_SUBJECT,
  PUBLIC_URL,
  RESOURCE,
  startApp,
} from "./support.ts";

let app: Awaited<ReturnType<typeof startApp>>;
before(async () => {
  app = await startApp();
});
after(() => app.stop());

const browser = () => new Browser(app.handle);
const statusRows = async (clientId: string) =>
  (
    await app.pool.query(
      "SELECT subject, scopes FROM perconbase_status.active_clients WHERE client_id = $1",
      [clientId],
    )
  ).rows;

test("discovery names the issuer and only what is supported", async () => {
  const res = await browser().send(`${PUBLIC_URL}/.well-known/oauth-authorization-server/api/auth`);
  const meta = await res.json();
  assert.equal(meta.issuer, ISSUER);
  assert.equal(meta.jwks_uri, `${ISSUER}/jwks`);
  assert.equal(meta.client_id_metadata_document_supported, true);
  assert.equal(meta.authorization_response_iss_parameter_supported, true);
  assert.deepEqual(meta.code_challenge_methods_supported, ["S256"]);
  assert.equal(meta.registration_endpoint, undefined);
  for (const m of ["none", "private_key_jwt"])
    assert.ok(meta.token_endpoint_auth_methods_supported.includes(m));
  assert.deepEqual([...meta.grant_types_supported].sort(), ["authorization_code", "refresh_token"]);
});

test("sign-in gives a short-lived token bound to this server, user and client", async () => {
  const b = browser();
  const g = await b.authorize();
  assert.ok(g.done && g.code);
  assert.equal(g.iss, ISSUER);
  assert.equal(g.state, "state-1");
  assert.deepEqual(g.pages, ["/sign-in", "/consent"]);
  const t = await b.exchange(g);
  assert.equal(t.status, 200);
  const head = decode(t.body.access_token, 0);
  const claims = decode(t.body.access_token, 1);
  assert.equal(head.typ, "at+jwt");
  assert.equal(head.alg, "EdDSA");
  assert.equal(claims.iss, ISSUER);
  assert.equal(claims.aud, RESOURCE);
  assert.equal(claims.sub, OWNER_SUBJECT);
  assert.equal(claims.client_id, CLAUDE_CODE);
  assert.equal(claims.azp, CLAUDE_CODE);
  assert.equal(claims.exp - claims.iat, 300);
  const user = (await app.pool.query(`SELECT * FROM "user"`)).rows;
  assert.equal(user.length, 1);
  assert.ok(!JSON.stringify(user).includes("real@example.org"), "the real email is not stored");
});

test("the real ChatGPT and Claude client files are accepted", async () => {
  const claude = browser();
  const g = await claude.authorize({
    clientId: CLAUDE,
    redirectUri: "https://claude.ai/api/mcp/auth_callback",
  });
  assert.ok(g.done && g.code);
  assert.equal((await claude.exchange(g, CLAUDE)).status, 200);

  const chatgpt = browser();
  const c = await chatgpt.authorize({
    clientId: CHATGPT,
    redirectUri: "https://chatgpt.com/connector_platform_oauth_redirect",
  });
  assert.ok(c.done && c.code);
  // Its document asks for signed logins, so an unsigned exchange must fail. The signed
  // exchange can only be proven by ChatGPT itself.
  const unsigned = await chatgpt.exchange(c, CHATGPT);
  assert.equal(unsigned.status, 400);
  assert.equal(unsigned.body.error, "invalid_client");
});

test("an app that is already approved only needs a sign-in", async () => {
  await browser().authorize();
  const again = await browser().authorize();
  assert.ok(again.done && again.code);
  assert.deepEqual(again.pages, ["/sign-in"]);
});

test("the owner can allow reading only, or deny", async () => {
  const b = browser();
  const g = await b.authorize({
    clientId: CLAUDE,
    redirectUri: "https://claude.ai/api/mcp/auth_callback",
    grant: ["memory:read"],
    params: { prompt: "consent" },
  });
  assert.ok(g.done && g.code);
  const t = await b.exchange(g, CLAUDE);
  assert.deepEqual(decode(t.body.access_token, 1).scope.split(" ").sort(), [
    "memory:read",
    "offline_access",
  ]);
  const wider = await b.refresh(t.body.refresh_token, CLAUDE, {
    scope: "memory:read memory:create offline_access",
  });
  assert.equal(wider.status, 400, "a refresh cannot add a scope");

  const denied = await browser().authorize({ deny: true, params: { prompt: "consent" } });
  assert.ok(denied.done);
  assert.equal(denied.error, "access_denied");
  assert.equal(denied.code, "");
});

test("only the allowed GitHub account can sign in", async () => {
  github.id = "2000002";
  try {
    const r = await browser().authorize();
    assert.ok(!r.done);
    assert.match(r.body, /not allowed to use this server/);
    const { rows } = await app.pool.query(`SELECT "accountId" FROM "account"`);
    assert.ok(rows.every((x) => x.accountId === OWNER_GITHUB_ID));
  } finally {
    github.id = OWNER_GITHUB_ID;
  }
});

test("a code works once, even when used at the same moment", async () => {
  const b = browser();
  const g = await b.authorize();
  assert.ok(g.done);
  const results = await Promise.all([b.exchange(g), b.exchange(g), b.exchange(g)]);
  assert.ok(results.filter((r) => r.status === 200).length <= 1);
  assert.equal((await b.exchange(g)).status, 400);
});

test("a code needs its own verifier, redirect and client", async () => {
  const b = browser();
  const cases: Record<string, string>[] = [
    { code_verifier: "x".repeat(43) },
    { redirect_uri: "http://localhost:3119/callback" },
    { client_id: CLAUDE },
  ];
  for (const wrong of cases) {
    const g = await b.authorize();
    assert.ok(g.done && g.code);
    assert.ok((await b.exchange(g, CLAUDE_CODE, wrong)).status >= 400);
  }
});

test("a used refresh token is refused and ends the connection", async () => {
  const b = browser();
  const g = await b.authorize();
  assert.ok(g.done);
  const first = await b.exchange(g);
  const second = await b.refresh(first.body.refresh_token);
  assert.equal(second.status, 200);
  assert.notEqual(second.body.refresh_token, first.body.refresh_token);
  assert.equal((await b.refresh(first.body.refresh_token)).status, 400);
  assert.equal((await b.refresh(second.body.refresh_token)).status, 400);
});

test("disconnecting is immediate, survives a restart and needs new consent to undo", async () => {
  const b = browser();
  const g = await b.authorize({ params: { prompt: "consent" } });
  assert.ok(g.done);
  const t = await b.exchange(g);
  assert.equal((await statusRows(CLAUDE_CODE)).length, 1);

  assert.equal(await disconnect(app.pool, CLAUDE_CODE), true);
  assert.deepEqual(await statusRows(CLAUDE_CODE), []);
  assert.ok((await b.refresh(t.body.refresh_token)).status >= 400);

  // A second instance with the client's metadata due for a refresh must not revive it.
  await app.pool.query(
    `UPDATE "oauthClient" SET "updatedAt" = now() - interval '30 days' WHERE "clientId" = $1`,
    [CLAUDE_CODE],
  );
  const restarted = await startApp({ BETTER_AUTH_SECRET: app.config.secret }, { url: app.url });
  try {
    const again = await new Browser(restarted.handle).authorize();
    assert.ok(!again.done);
    assert.match(again.body, /was disconnected/);
    assert.deepEqual(await statusRows(CLAUDE_CODE), []);
  } finally {
    await restarted.stop();
  }

  assert.equal(await reconnect(app.pool, CLAUDE_CODE), true);
  assert.deepEqual(await statusRows(CLAUDE_CODE), [], "reconnecting alone grants nothing");
  const back = await browser().authorize();
  assert.ok(back.done && back.code);
  assert.deepEqual(back.pages, ["/sign-in", "/consent"]);
  assert.equal((await statusRows(CLAUDE_CODE)).length, 1);
  assert.equal(await disconnect(app.pool, "https://nobody.example.org/"), false);
});

test("the connections page needs the owner's session", async () => {
  const stranger = await browser().send(`${PUBLIC_URL}/connections`);
  assert.equal(stranger.status, 303);
  const b = browser();
  await b.authorize();
  const res = await b.send(`${PUBLIC_URL}/connections`);
  assert.equal(res.status, 200);
  assert.match(await res.text(), /Claude Code/);
});
