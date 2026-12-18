"""Personal memory MCP server: one store, many assistants.

Each assistant gets its own token and its own CRUD permissions (c=create, r=read,
u=update, d=delete), stored hashed in clients.json.

  python server.py add-client claude  --perms crud   # prints the token once
  python server.py add-client chatgpt --perms cru    # cannot delete
  python server.py list-clients | revoke-client NAME
  python server.py                                   # serve /mcp on :8000
Tools: remember(c) search(r) read_all(r) export_profile(r) update(u) forget(d)
"""
import contextvars
import hashlib
import hmac
import json
import os
import secrets
import sys
import sqlite3
import time
import uuid
from contextlib import closing

from mcp.server.fastmcp import FastMCP
from mcp.server.transport_security import TransportSecuritySettings

DB_PATH = os.environ.get("MEMORY_DB", "memory.db")
CATEGORIES = {"profile", "project", "preference", "topic", "person", "other"}


def _db() -> sqlite3.Connection:
    con = sqlite3.connect(DB_PATH)
    con.row_factory = sqlite3.Row
    con.execute(
        """CREATE TABLE IF NOT EXISTS facts (
            id TEXT PRIMARY KEY, category TEXT NOT NULL, subject TEXT NOT NULL,
            fact TEXT NOT NULL, source TEXT NOT NULL, created REAL NOT NULL,
            updated REAL NOT NULL)"""
    )
    return con


def _norm(s: str) -> str:
    return " ".join(s.lower().split())


CLIENTS_FILE = os.environ.get("MEMORY_CLIENTS", "clients.json")
_caller: contextvars.ContextVar = contextvars.ContextVar("caller", default=None)


def _load_clients() -> dict:
    try:
        with open(CLIENTS_FILE) as f:
            return json.load(f)
    except FileNotFoundError:
        return {}


def _save_clients(c: dict) -> None:
    fd = os.open(CLIENTS_FILE, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        json.dump(c, f, indent=2)


def _hash(token: str) -> str:
    return hashlib.sha256(token.encode()).hexdigest()


def _authenticate(token: str):
    """Return (name, perms) for a valid token, else None. Constant-time per entry."""
    found = None
    h = _hash(token)
    for name, c in _load_clients().items():
        if hmac.compare_digest(h, c["hash"]):
            found = (name, c["perms"])
    return found


def _need(perm: str) -> str:
    """Return caller name if it holds perm, else raise PermissionError."""
    caller = _caller.get()
    if not caller or perm not in caller[1]:
        who = caller[0] if caller else "unknown"
        raise PermissionError(f"client '{who}' lacks '{perm}' permission")
    return caller[0]


mcp = FastMCP(
    "personal-memory",
    stateless_http=True,
    transport_security=TransportSecuritySettings(enable_dns_rebinding_protection=False),
)


@mcp.tool()
def remember(fact: str, category: str = "other", subject: str = "user") -> str:
    """Save one durable fact the user stated about themselves, a project or a person.
    category: profile|project|preference|topic|person|other. subject: e.g. 'user', 'loltube'.
    Skips exact duplicates. Needs 'c' permission."""
    source = _need("c")
    fact = fact.strip()
    if not fact:
        return "error: empty fact"
    if category not in CATEGORIES:
        category = "other"
    now = time.time()
    with closing(_db()) as con:
        for r in con.execute("SELECT id, fact FROM facts WHERE subject=?", (subject,)):
            if _norm(r["fact"]) == _norm(fact):
                con.execute("UPDATE facts SET updated=? WHERE id=?", (now, r["id"]))
                con.commit()
                return f"duplicate of {r['id']}; refreshed"
        fid = uuid.uuid4().hex[:8]
        con.execute(
            "INSERT INTO facts VALUES (?,?,?,?,?,?,?)",
            (fid, category, subject, fact, source, now, now),
        )
        con.commit()
    return f"saved {fid}"


@mcp.tool()
def search(query: str, limit: int = 10) -> list[dict]:
    """Find saved facts whose text, subject or category match any word in the query. Needs 'r'."""
    _need("r")
    words = [w for w in _norm(query).split() if len(w) > 1]
    if not words:
        return []
    with closing(_db()) as con:
        rows = con.execute("SELECT * FROM facts").fetchall()
    scored = []
    for r in rows:
        hay = _norm(f"{r['subject']} {r['category']} {r['fact']}")
        score = sum(w in hay for w in words)
        if score:
            scored.append((score, r["updated"], dict(r)))
    scored.sort(key=lambda t: (-t[0], -t[1]))
    return [d for _, _, d in scored[: max(1, min(limit, 50))]]


@mcp.tool()
def read_all(category: str = "") -> list[dict]:
    """List every saved fact, optionally only one category. Call at conversation start. Needs 'r'."""
    _need("r")
    with closing(_db()) as con:
        if category:
            rows = con.execute("SELECT * FROM facts WHERE category=? ORDER BY subject, created", (category,))
        else:
            rows = con.execute("SELECT * FROM facts ORDER BY category, subject, created")
        return [dict(r) for r in rows]


@mcp.tool()
def update(fact_id: str, fact: str) -> str:
    """Replace the text of an existing fact by id, e.g. when the user's situation changed. Needs 'u'."""
    who = _need("u")
    fact = fact.strip()
    if not fact:
        return "error: empty fact"
    with closing(_db()) as con:
        n = con.execute("UPDATE facts SET fact=?, source=?, updated=? WHERE id=?",
                        (fact, who, time.time(), fact_id)).rowcount
        con.commit()
    return "updated" if n else "not found"


@mcp.tool()
def forget(fact_id: str) -> str:
    """Delete one fact by id (use search/read_all to find ids). Only when the user asks. Needs 'd'."""
    _need("d")
    with closing(_db()) as con:
        n = con.execute("DELETE FROM facts WHERE id=?", (fact_id,)).rowcount
        con.commit()
    return "deleted" if n else "not found"


@mcp.tool()
def export_profile() -> str:
    """Return all facts as portable markdown, grouped by category and subject. Needs 'r'."""
    out = ["# About me (exported from personal-memory)"]
    cur = None
    for f in read_all():
        if f["category"] != cur:
            cur = f["category"]
            out.append(f"\n## {cur}")
        out.append(f"- [{f['subject']}] {f['fact']}")
    return "\n".join(out)


class BearerAuth:
    """ASGI wrapper: needs 'Authorization: Bearer <client token>'; records who is calling."""

    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope["type"] == "http":
            got = dict(scope["headers"]).get(b"authorization", b"").decode()
            who = _authenticate(got[7:]) if got.startswith("Bearer ") else None
            if not who:
                await send({"type": "http.response.start", "status": 401,
                            "headers": [(b"content-type", b"text/plain")]})
                await send({"type": "http.response.body", "body": b"unauthorized"})
                return
            _caller.set(who)
        await self.app(scope, receive, send)


def build_app():
    if not _load_clients():
        raise SystemExit("No clients yet. Run: python server.py add-client claude --perms crud")
    return BearerAuth(mcp.streamable_http_app())


def cli(argv: list[str]) -> bool:
    if not argv:
        return False
    cmd, clients = argv[0], _load_clients()
    if cmd == "add-client":
        name = argv[1]
        perms = argv[argv.index("--perms") + 1] if "--perms" in argv else "r"
        if not perms or set(perms) - set("crud"):
            raise SystemExit("--perms must be letters from 'crud'")
        token = secrets.token_urlsafe(32)
        clients[name] = {"hash": _hash(token), "perms": "".join(sorted(set(perms), key="crud".index))}
        _save_clients(clients)
        print(f"client {name} perms={clients[name]['perms']}\ntoken (shown once): {token}")
    elif cmd == "list-clients":
        for n, c in clients.items():
            print(f"{n}\t{c['perms']}")
    elif cmd == "revoke-client":
        print("revoked" if clients.pop(argv[1], None) else "no such client")
        _save_clients(clients)
    else:
        return False
    return True


if __name__ == "__main__":
    if not cli(sys.argv[1:]):
        import uvicorn

        uvicorn.run(build_app(), host=os.environ.get("HOST", "127.0.0.1"), port=int(os.environ.get("PORT", "8000")))
