const ESCAPES: Record<string, string> = {
  "&": "&amp;",
  "<": "&lt;",
  ">": "&gt;",
  '"': "&quot;",
  "'": "&#39;",
};
export const esc = (s: string) => s.replace(/[&<>"']/g, (c) => ESCAPES[c] ?? c);

const STYLE = `
:root{color-scheme:light dark}
body{font:16px/1.5 system-ui,sans-serif;max-width:30rem;margin:12vh auto;padding:0 1.25rem}
h1{font-size:1.4rem}
button{font:inherit;padding:.6rem 1.1rem;border-radius:.5rem;border:1px solid currentColor;cursor:pointer}
button.primary{background:#1f6feb;border-color:#1f6feb;color:#fff}
label{display:block;margin:.5rem 0}
.note{opacity:.75;font-size:.9rem}
table{border-collapse:collapse;width:100%}td,th{text-align:left;padding:.4rem .5rem .4rem 0}
`;

/** `formTargets` are the sites a submitted form may lead to, including through redirects. */
export function page(title: string, body: string, status = 200, formTargets: string[] = []) {
  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${esc(title)} · PerconBase</title><style>${STYLE}</style></head><body><h1>${esc(title)}</h1>${body}</body></html>`;
  return new Response(html, {
    status,
    headers: {
      "content-type": "text/html; charset=utf-8",
      "content-security-policy": `default-src 'none'; style-src 'unsafe-inline'; form-action ${["'self'", ...formTargets].join(" ")}; frame-ancestors 'none'; base-uri 'none'`,
    },
  });
}

const LABELS: Record<string, string> = {
  "memory:read": "Read your profile memories",
  "memory:create": "Save new memories",
};

export const PILOT_NOTE = `<p class="note">This is a test server. Use made-up data only: memories saved here can disappear at any time.</p>`;

/**
 * If GitHub and the owner already approved everything, one submit leads straight through
 * GitHub to the app, so the browser must be told to allow the app's address here too.
 */
export const signInPage = (oauthQuery: string, appOrigin?: string) =>
  page(
    "Sign in",
    `<p>Sign in to connect an assistant to PerconBase.</p>
<form method="post" action="/sign-in"><input type="hidden" name="oauth_query" value="${esc(oauthQuery)}"><button class="primary">Continue with GitHub</button></form>${PILOT_NOTE}`,
    200,
    ["https://github.com", ...(appOrigin ? [appOrigin] : [])],
  );

export function consentPage(o: {
  oauthQuery: string;
  name: string;
  clientHost: string;
  redirectHost: string;
  redirectOrigin: string;
  scopes: string[];
}) {
  const boxes = o.scopes
    .filter((s) => LABELS[s])
    .map(
      (s) =>
        `<label><input type="checkbox" name="scope" value="${esc(s)}" checked> ${esc(LABELS[s] ?? s)}</label>`,
    )
    .join("");
  const stay = o.scopes.includes("offline_access")
    ? `<p class="note">It stays connected until it is unused for 8 hours or you disconnect it.</p>`
    : "";
  return page(
    `Connect ${o.name}?`,
    `<p><strong>${esc(o.name)}</strong> (${esc(o.clientHost)}) wants access to PerconBase. You will return to <strong>${esc(o.redirectHost)}</strong>.</p>
<form method="post" action="/consent"><input type="hidden" name="oauth_query" value="${esc(o.oauthQuery)}">${boxes}${stay}
<p><button class="primary" name="decision" value="allow">Allow</button> <button name="decision" value="deny">Deny</button></p></form>${PILOT_NOTE}`,
    200,
    [o.redirectOrigin],
  );
}

export interface Connection {
  name: string;
  host: string;
  scopes: string[];
  active: boolean;
}

export function connectionsPage(connections: Connection[]) {
  const rows = connections
    .map(
      (c) =>
        `<tr><td>${esc(c.name)}<br><span class="note">${esc(c.host)}</span></td><td>${esc(c.scopes.map((s) => LABELS[s]).join(", ") || "None")}</td><td>${c.active ? "Connected" : "Disconnected"}</td></tr>`,
    )
    .join("");
  const table = rows
    ? `<table><tr><th>App</th><th>Access</th><th>Status</th></tr>${rows}</table>`
    : "<p>No assistants are connected yet.</p>";
  return page(
    "Connected assistants",
    `${table}<form method="post" action="/sign-out"><p><button>Sign out</button></p></form>`,
  );
}

export const messagePage = (title: string, message: string, status: number) =>
  page(title, `<p>${esc(message)}</p>`, status);
