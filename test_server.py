import asyncio
import os
import re
import subprocess
import sys
import time

import httpx
import pytest
from mcp import ClientSession
from mcp.client.streamable_http import streamablehttp_client

HERE = os.path.dirname(os.path.abspath(__file__))
PORT = 8765
URL = f"http://127.0.0.1:{PORT}/mcp"


def run_cli(env, *args):
    out = subprocess.run([sys.executable, os.path.join(HERE, "server.py"), *args],
                         env=env, capture_output=True, text=True, check=True).stdout
    m = re.search(r"token \(shown once\): (\S+)", out)
    return m.group(1) if m else out


@pytest.fixture(scope="module")
def srv(tmp_path_factory):
    d = tmp_path_factory.mktemp("d")
    env = {**os.environ, "MEMORY_DB": str(d / "m.db"), "MEMORY_CLIENTS": str(d / "c.json"), "PORT": str(PORT)}
    tokens = {
        "claude": run_cli(env, "add-client", "claude", "--perms", "crud"),
        "chatgpt": run_cli(env, "add-client", "chatgpt", "--perms", "cru"),
        "viewer": run_cli(env, "add-client", "viewer", "--perms", "r"),
    }
    p = subprocess.Popen([sys.executable, os.path.join(HERE, "server.py")], env=env)
    for _ in range(50):
        try:
            httpx.get(f"http://127.0.0.1:{PORT}/", timeout=0.5)
            break
        except Exception:
            time.sleep(0.2)
    yield tokens, env
    p.terminate()


def call(token, tool, args):
    async def go():
        async with streamablehttp_client(URL, headers={"Authorization": f"Bearer {token}"}) as (r, w, _):
            async with ClientSession(r, w) as s:
                await s.initialize()
                res = await s.call_tool(tool, args)
                return res.isError, res.content[0].text if res.content else ""
    return asyncio.run(go())


def test_bad_token_rejected(srv):
    assert httpx.post(URL, json={}).status_code == 401
    assert httpx.post(URL, json={}, headers={"Authorization": "Bearer nope"}).status_code == 401


def test_crud_and_permissions(srv):
    t, _ = srv
    err, txt = call(t["claude"], "remember", {"fact": "Backend dev in Kolkata", "category": "profile"})
    assert not err and txt.startswith("saved")
    fid = txt.split()[1]

    # chatgpt: duplicate detected across assistants; source is the authenticated caller
    err, txt = call(t["chatgpt"], "remember", {"fact": "backend  DEV in kolkata", "category": "profile"})
    assert not err and "duplicate" in txt

    err, txt = call(t["chatgpt"], "update", {"fact_id": fid, "fact": "Backend dev in Bengaluru"})
    assert not err and txt == "updated"
    err, txt = call(t["viewer"], "search", {"query": "bengaluru"})
    assert not err and "chatgpt" in txt  # source recorded as the updater

    # permission denials
    for who, tool, args in [
        ("chatgpt", "forget", {"fact_id": fid}),
        ("viewer", "remember", {"fact": "x"}),
        ("viewer", "update", {"fact_id": fid, "fact": "x"}),
        ("viewer", "forget", {"fact_id": fid}),
    ]:
        err, txt = call(t[who], tool, args)
        assert err and "lacks" in txt, (who, tool, txt)

    err, txt = call(t["viewer"], "export_profile", {})
    assert not err and "Bengaluru" in txt

    err, txt = call(t["claude"], "forget", {"fact_id": fid})
    assert not err and txt == "deleted"


def test_revoke(srv):
    t, env = srv
    run_cli(env, "revoke-client", "viewer")
    assert httpx.post(URL, json={}, headers={"Authorization": f"Bearer {t['viewer']}"}).status_code == 401
