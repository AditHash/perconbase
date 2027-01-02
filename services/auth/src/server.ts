import { createServer, type IncomingMessage, type Server } from "node:http";
import type { Handler } from "./app.ts";

const MAX_BODY = 32 * 1024;
const MAX_CONCURRENT = 32;
const DEADLINE_MS = 15_000;

class TooLarge extends Error {}

async function readBody(req: IncomingMessage): Promise<Buffer> {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    size += chunk.length;
    if (size > MAX_BODY) throw new TooLarge();
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}

/**
 * The caller's address. Behind Cloud Run the last X-Forwarded-For entry is the one Google
 * added; earlier entries come from the caller and are ignored.
 */
function clientIp(req: IncomingMessage, trustProxy: boolean): string {
  const forwarded = String(req.headers["x-forwarded-for"] ?? "")
    .split(",")
    .at(-1)
    ?.trim();
  return (trustProxy && forwarded) || req.socket.remoteAddress || "unknown";
}

export function serve(handle: Handler, opts: { publicUrl: string; trustProxy: boolean }): Server {
  const origin = new URL(opts.publicUrl);
  let active = 0;
  const server = createServer(async (req, res) => {
    const plain = (status: number, text: string) =>
      res
        .writeHead(status, { "content-type": "text/plain", "cache-control": "no-store" })
        .end(text);
    // Cloud Run's own probes do not send the public host name.
    if (req.url !== "/healthz" && req.headers.host !== origin.host) return plain(421, "wrong host");
    if (active >= MAX_CONCURRENT) {
      res.setHeader("retry-after", "1");
      return plain(503, "busy");
    }
    active++;
    try {
      const headers = new Headers();
      for (const [k, v] of Object.entries(req.headers))
        if (typeof v === "string" && !k.startsWith("x-")) headers.set(k, v);
      headers.set("x-pcb-client-ip", clientIp(req, opts.trustProxy));
      const method = req.method ?? "GET";
      const body = method === "GET" || method === "HEAD" ? null : await readBody(req);
      const target = new URL(req.url ?? "/", origin);
      if (target.origin !== origin.origin) return plain(400, "bad request");
      const out = await Promise.race([
        handle(new Request(target, { method, headers, body: body && new Uint8Array(body) })),
        new Promise<null>((r) => setTimeout(r, DEADLINE_MS, null).unref()),
      ]);
      if (!out) return plain(504, "timed out");
      for (const [k, v] of out.headers) if (k !== "set-cookie") res.setHeader(k, v);
      const cookies = out.headers.getSetCookie();
      if (cookies.length) res.setHeader("set-cookie", cookies);
      res.writeHead(out.status).end(Buffer.from(await out.arrayBuffer()));
    } catch (e) {
      if (!res.headersSent) plain(e instanceof TooLarge ? 413 : 400, "bad request");
      req.destroy();
    } finally {
      active--;
    }
  });
  server.requestTimeout = 20_000;
  server.headersTimeout = 10_000;
  return server;
}
