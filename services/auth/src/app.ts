import { verifyOAuthQueryParams } from "@better-auth/oauth-provider";
import { AUTH_PATH, type Auth, type AuthDeps, createAuth } from "./auth.ts";
import { type ApprovedClient, redirectAllowed } from "./clients.ts";
import { connectionsPage, consentPage, messagePage, page, signInPage } from "./pages.ts";
import { listConnections } from "./status.ts";

export type Handler = (req: Request) => Promise<Response>;

const oauthError = (error: string, description: string, status = 400) =>
  Response.json({ error, error_description: description }, { status });

/** A parameter's only value, or null if it is missing or repeated. */
const single = (p: URLSearchParams, name: string) => {
  const all = p.getAll(name);
  return all.length === 1 ? (all[0] ?? null) : null;
};

/**
 * Better Auth answers with JSON unless the browser says it is navigating, which older and
 * embedded browsers do not. Use this for addresses that are only ever opened by navigating.
 */
function navigation(req: Request): Request {
  const headers = new Headers(req.headers);
  headers.set("sec-fetch-mode", "navigate");
  return new Request(req.url, { headers });
}

/** The client a token request claims to be. Better Auth verifies the claim afterwards. */
function claimedClient(form: URLSearchParams): string | null {
  if (form.has("client_id")) return single(form, "client_id");
  try {
    const payload = single(form, "client_assertion")?.split(".")[1] ?? "";
    const sub = JSON.parse(Buffer.from(payload, "base64url").toString()).sub;
    return typeof sub === "string" ? sub : null;
  } catch {
    return null;
  }
}

export function createApp(deps: AuthDeps): { auth: Auth; handle: Handler } {
  const { config, pool, clients } = deps;
  const auth = createAuth(deps);
  const approved = new Map<string, ApprovedClient>(clients.map((c) => [c.id, c]));
  const url = (path: string) => `${config.publicUrl}${path}`;

  /** Call a Better Auth route that is not public, as the browser that sent `req`. */
  const internal = (req: Request, path: string, body: unknown) => {
    const headers = new Headers({ "content-type": "application/json", origin: config.publicUrl });
    for (const h of ["cookie", "x-pcb-client-ip"]) {
      const v = req.headers.get(h);
      if (v) headers.set(h, v);
    }
    return auth.handler(
      new Request(url(AUTH_PATH + path), { method: "POST", headers, body: JSON.stringify(body) }),
    );
  };

  /** Turn Better Auth's `{ url }` answer into a browser redirect, keeping its cookies. */
  const follow = async (res: Response) => {
    const target = res.ok ? (await res.json())?.url : null;
    if (typeof target !== "string")
      return messagePage(
        "Something went wrong",
        "This request is no longer valid. Go back to your assistant and connect again.",
        400,
      );
    const headers = new Headers({ location: target });
    for (const c of res.headers.getSetCookie()) headers.append("set-cookie", c);
    return new Response(null, { status: 303, headers });
  };

  /** The signed authorization request behind a page, or null if it was changed or expired. */
  const verifiedQuery = async (raw: string) => {
    const params = new URLSearchParams(raw);
    const signed = new Set(["sig", "ba_param", ...params.getAll("ba_param")]);
    const query = new URLSearchParams([...params].filter(([k]) => signed.has(k))).toString();
    const { secret } = await auth.$context;
    if (!(await verifyOAuthQueryParams(query, secret))) return null;
    const p = new URLSearchParams(query);
    const client = approved.get(single(p, "client_id") ?? "");
    const redirect = single(p, "redirect_uri");
    if (!client || !redirect || !redirectAllowed(client, redirect)) return null;
    const scopes = (single(p, "scope") ?? "")
      .split(" ")
      .filter((s) => client.maxScopes.includes(s));
    return { query, client, redirect: new URL(redirect), scopes };
  };

  const expired = () =>
    messagePage(
      "This link has expired",
      "Go back to your assistant and start connecting again.",
      400,
    );

  const signInFailed = (code: string) => {
    const message =
      code === "ACCOUNT_NOT_ALLOWED"
        ? "This GitHub account is not allowed to use this server."
        : code === "client_disabled"
          ? "This app was disconnected. The server's operator has to reconnect it first."
          : "The sign-in could not be completed. Go back to your assistant and try again.";
    return messagePage("Sign-in failed", message, 400);
  };

  const authorize: Handler = async (req) => {
    const p = new URL(req.url).searchParams;
    const client = approved.get(single(p, "client_id") ?? "");
    const redirect = single(p, "redirect_uri");
    if (!client || !redirect || !redirectAllowed(client, redirect))
      return messagePage("Unknown app", "This app is not approved for this server.", 400);
    const back = (error: string, description: string) => {
      const u = new URL(redirect);
      u.searchParams.set("error", error);
      u.searchParams.set("error_description", description);
      u.searchParams.set("iss", url(AUTH_PATH));
      const state = single(p, "state");
      if (state !== null) u.searchParams.set("state", state);
      return new Response(null, { status: 302, headers: { location: u.href } });
    };
    if (single(p, "resource") !== config.resource)
      return back("invalid_target", "unknown resource");
    const scopes = (single(p, "scope") ?? "").split(" ").filter(Boolean);
    if (!scopes.length || scopes.some((s) => !client.maxScopes.includes(s)))
      return back("invalid_scope", "unknown or missing scope");
    return auth.handler(navigation(req));
  };

  const token: Handler = async (req) => {
    if (req.headers.has("authorization"))
      return oauthError("invalid_client", "unsupported client authentication", 401);
    const body = await req.text();
    const form = new URLSearchParams(body);
    if (!approved.has(claimedClient(form) ?? ""))
      return oauthError("invalid_client", "unknown client", 401);
    if (form.has("resource") && single(form, "resource") !== config.resource)
      return oauthError("invalid_target", "unknown resource");
    return auth.handler(new Request(req.url, { method: "POST", headers: req.headers, body }));
  };

  /** Browser form posts must come from our own pages. */
  const form =
    (f: (req: Request, data: URLSearchParams) => Promise<Response>): Handler =>
    async (req) => {
      if (req.headers.get("origin") !== config.publicUrl)
        return messagePage("Request refused", "This form was sent from another site.", 403);
      return f(req, new URLSearchParams(await req.text()));
    };

  const rawQuery = (req: Request) => new URL(req.url).search.slice(1);

  const routes: Record<string, Handler> = {
    "GET /healthz": async () => new Response("ok"),
    [`GET /.well-known/oauth-authorization-server${AUTH_PATH}`]: auth.handler,
    [`GET ${AUTH_PATH}/.well-known/oauth-authorization-server`]: auth.handler,
    [`GET ${AUTH_PATH}/jwks`]: auth.handler,
    [`GET ${AUTH_PATH}/oauth2/authorize`]: authorize,
    [`POST ${AUTH_PATH}/oauth2/token`]: token,
    [`GET ${AUTH_PATH}/callback/github`]: async (req) => {
      const res = await auth.handler(navigation(req));
      if (res.status < 400) return res;
      const code = (await res.json().catch(() => null))?.code;
      return signInFailed(typeof code === "string" ? code : "");
    },

    "GET /sign-in": async (req) => {
      const raw = rawQuery(req);
      const verified = raw ? await verifiedQuery(raw) : undefined;
      if (verified === null) return expired();
      return signInPage(raw, verified?.redirect.origin);
    },
    "POST /sign-in": form(async (req, data) => {
      const raw = data.get("oauth_query") ?? "";
      const verified = raw ? await verifiedQuery(raw) : undefined;
      if (verified === null) return expired();
      return follow(
        await internal(req, "/sign-in/social", {
          provider: "github",
          callbackURL: url("/connections"),
          errorCallbackURL: url("/error"),
          ...(verified ? { oauth_query: verified.query } : {}),
        }),
      );
    }),
    "GET /consent": async (req) => {
      const v = await verifiedQuery(rawQuery(req));
      if (!v) return expired();
      return consentPage({
        oauthQuery: v.query,
        name: v.client.name,
        clientHost: new URL(v.client.id).host,
        redirectHost: v.redirect.host,
        redirectOrigin: v.redirect.origin,
        scopes: v.scopes,
      });
    },
    "POST /consent": form(async (req, data) => {
      const v = await verifiedQuery(data.get("oauth_query") ?? "");
      if (!v) return expired();
      const chosen = data.getAll("scope").filter((s) => v.scopes.includes(s));
      const accept = data.get("decision") === "allow" && chosen.length > 0;
      if (accept && v.scopes.includes("offline_access")) chosen.push("offline_access");
      return follow(
        await internal(req, "/oauth2/consent", {
          accept,
          ...(accept ? { scope: chosen.join(" ") } : {}),
          oauth_query: v.query,
        }),
      );
    }),
    "GET /connections": async (req) => {
      const session = await auth.api.getSession({ headers: req.headers });
      if (session?.user.id !== config.ownerSubject)
        return new Response(null, { status: 303, headers: { location: url("/sign-in") } });
      return connectionsPage(await listConnections(pool));
    },
    "POST /sign-out": form(async (req) => {
      const res = await internal(req, "/sign-out", {});
      const headers = new Headers({ location: url("/sign-in") });
      for (const c of res.headers.getSetCookie()) headers.append("set-cookie", c);
      return new Response(null, { status: 303, headers });
    }),
    "GET /error": async (req) => signInFailed(new URL(req.url).searchParams.get("error") ?? ""),
  };

  const handle: Handler = async (req) => {
    const { pathname } = new URL(req.url);
    const route = routes[`${req.method} ${pathname}`];
    let res: Response;
    try {
      res = route ? await route(req) : page("Not found", "", 404);
    } catch (e) {
      // Names only: messages can hold query parameters or personal data.
      console.error(
        `request failed: ${req.method} ${pathname} ${e instanceof Error ? e.name : ""}`,
      );
      res = oauthError("server_error", "internal error", 500);
    }
    const headers = new Headers(res.headers);
    headers.set("cache-control", "no-store");
    headers.set("referrer-policy", "no-referrer");
    headers.set("x-content-type-options", "nosniff");
    if (config.publicUrl.startsWith("https:"))
      headers.set("strict-transport-security", "max-age=31536000");
    return new Response(res.body, { status: res.status, headers });
  };
  return { auth, handle };
}
