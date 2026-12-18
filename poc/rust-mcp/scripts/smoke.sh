#!/usr/bin/env bash
# Manual smoke test against a running server on 127.0.0.1:8001.
# Start the server first (see README.md), with the same two tokens exported.
# Prints each step's HTTP status and the JSON-RPC result; never prints tokens.
set -euo pipefail

URL="http://127.0.0.1:8001/mcp"
: "${PERCON_TEST_TOKEN_A:?export PERCON_TEST_TOKEN_A}"
: "${PERCON_TEST_TOKEN_B:?export PERCON_TEST_TOKEN_B}"

# post TOKEN SESSION BODY -> prints "<status>" then the response body (SSE data lines only)
post() {
  local token="$1" session="$2" body="$3"
  local args=(-s -o /tmp/percon_body -D /tmp/percon_headers -w '%{http_code}' -X POST "$URL"
    -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream'
    --max-time 5 --data "$body")
  [[ -n "$token" ]] && args+=(-H "Authorization: Bearer $token")
  [[ -n "$session" ]] && args+=(-H "Mcp-Session-Id: $session")
  curl "${args[@]}" || true
}
result() { sed -n 's/^data: //p' /tmp/percon_body | grep -v '^$' | jq -c '.result // .error' 2>/dev/null || true; }
session_id() { tr -d '\r' </tmp/percon_headers | awk -F': ' 'tolower($1)=="mcp-session-id"{print $2}'; }

INIT='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"smoke","version":"0"}}}'
INITED='{"jsonrpc":"2.0","method":"notifications/initialized"}'
call() { printf '{"jsonrpc":"2.0","id":%s,"method":"tools/call","params":{"name":"%s","arguments":%s}}' "$1" "$2" "$3"; }

step() { printf '\n== %s\n' "$1"; }

step "1. no token -> expect 401"
echo "status $(post '' '' "$INIT")"

step "2. A initializes -> expect 200 and a session id"
echo "status $(post "$PERCON_TEST_TOKEN_A" '' "$INIT")"; SA=$(session_id); echo "session: ${SA:0:8}..."
echo "status $(post "$PERCON_TEST_TOKEN_A" "$SA" "$INITED") (initialized notification, expect 202)"

step "3. A lists tools -> expect create_memory, get_profile"
post "$PERCON_TEST_TOKEN_A" "$SA" '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' >/dev/null
sed -n 's/^data: //p' /tmp/percon_body | jq -c '[.result.tools[].name]'

step "4. A reads empty profile -> expect {\"records\":[]}"
post "$PERCON_TEST_TOKEN_A" "$SA" "$(call 3 get_profile '{}')" >/dev/null; result | jq -c '.structuredContent'

step "5. A creates a marker -> expect {\"id\":1}"
post "$PERCON_TEST_TOKEN_A" "$SA" "$(call 4 create_memory '{"content":"smoke-marker"}')" >/dev/null; result | jq -c '.structuredContent'

step "6. A sends a blank and an extra-field write -> expect JSON-RPC errors -32602"
post "$PERCON_TEST_TOKEN_A" "$SA" "$(call 5 create_memory '{"content":"   "}')" >/dev/null; result | jq -c '{code,message}'
post "$PERCON_TEST_TOKEN_A" "$SA" "$(call 6 create_memory '{"content":"x","author":"B"}')" >/dev/null; result | jq -c '{code,message}'

step "7. B reuses A's session -> expect 403"
echo "status $(post "$PERCON_TEST_TOKEN_B" "$SA" "$(call 7 get_profile '{}')")"

step "8. B initializes its own session and reads -> expect the A record only"
post "$PERCON_TEST_TOKEN_B" '' "$INIT" >/dev/null; SB=$(session_id)
post "$PERCON_TEST_TOKEN_B" "$SB" "$INITED" >/dev/null
post "$PERCON_TEST_TOKEN_B" "$SB" "$(call 8 get_profile '{}')" >/dev/null; result | jq -c '.structuredContent'

step "9. B tries to write -> expect a tool result with isError true"
post "$PERCON_TEST_TOKEN_B" "$SB" "$(call 9 create_memory '{"content":"from B"}')" >/dev/null; result | jq -c '{isError, text: .content[0].text}'

step "10. profile unchanged after the rejected writes"
post "$PERCON_TEST_TOKEN_B" "$SB" "$(call 10 get_profile '{}')" >/dev/null; result | jq -c '.structuredContent'
rm -f /tmp/percon_body /tmp/percon_headers
