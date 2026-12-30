import assert from "node:assert/strict";
import { request } from "node:http";
import type { AddressInfo } from "node:net";
import { after, before, test } from "node:test";
import { serve } from "../src/server.ts";

let port = 0;
const seen: Request[] = [];
const server = serve(
  async (req) => {
    seen.push(req);
    return new Response(await req.text(), { headers: { "set-cookie": "a=1" } });
  },
  { publicUrl: "https://auth.example.org", trustProxy: true },
);
before(async () => {
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  port = (server.address() as AddressInfo).port;
});
after(() => server.close());

const send = (path: string, headers: Record<string, string>, body = "") =>
  new Promise<number>((resolve, reject) => {
    const r = request(
      { port, host: "127.0.0.1", path, method: body ? "POST" : "GET", headers },
      (res) => res.resume().on("end", () => resolve(res.statusCode ?? 0)),
    );
    r.on("error", reject);
    r.end(body);
  });
const host = "auth.example.org";

test("requests are rebuilt from the configured address, not from headers", async () => {
  assert.equal(await send("/x", { host: "evil.example.org" }), 421);
  assert.equal(await send("//evil.example.org/x", { host }), 400);
  const status = await send("/x?y=1", {
    host,
    "x-forwarded-host": "evil.example.org",
    "x-forwarded-proto": "http",
    "x-pcb-client-ip": "6.6.6.6",
    "x-forwarded-for": "6.6.6.6, 203.0.113.9",
  });
  assert.equal(status, 200);
  const req = seen.at(-1);
  assert.equal(req?.url, "https://auth.example.org/x?y=1");
  assert.equal(req?.headers.get("x-pcb-client-ip"), "203.0.113.9");
  assert.equal(req?.headers.get("x-forwarded-host"), null);
});

test("oversized bodies are refused", async () => {
  assert.equal(await send("/x", { host }, "a".repeat(1000)), 200);
  assert.equal(await send("/x", { host }, "a".repeat(33 * 1024)), 413);
});
