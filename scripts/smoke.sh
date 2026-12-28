#!/bin/sh
# End-to-end smoke test: init, create, ready, claim, close, sync to a local
# bare remote and the rbd mcp handshake. POSIX sh, git and the rbd binary only.
# RBD_BIN selects the binary (default target/release/rbd, absolute before any cd).

set -eu

BIN="${RBD_BIN:-target/release/rbd}"
# Make the binary path absolute before changing directory. A POSIX absolute path
# starts with `/`; a Windows drive path (C:/ or C:\) is already absolute.
case "$BIN" in
  /*|?:[\\/]*) ;;
  *) BIN="$PWD/$BIN" ;;
esac

if [ ! -x "$BIN" ]; then
  echo "smoke: rbd binary not found or not executable at $BIN (build it with \`mise run build\` or set RBD_BIN)" >&2
  exit 1
fi

TMP="$(mktemp -d)"
cleanup() {
  rm -rf "$TMP"
}
trap cleanup EXIT
trap 'cleanup; exit 1' HUP INT TERM

fail() {
  echo "smoke: $1" >&2
  exit 1
}

export RBD_ACTOR=smoke

# A bare remote and a project whose origin points at it.
git init -q --bare "$TMP/remote.git"
mkdir "$TMP/project"
cd "$TMP/project"
git init -q
git remote add origin "$TMP/remote.git"

# Store and issue lifecycle.
"$BIN" init --prefix rbd
ISSUE="$("$BIN" create "Smoke test" -d "created by scripts/smoke.sh")"
case "$ISSUE" in
  rbd-*) ;;
  *) fail "unexpected issue id from create: $ISSUE" ;;
esac
"$BIN" ready | grep -q "$ISSUE" || fail "rbd ready does not mention $ISSUE"
"$BIN" claim "$ISSUE" >/dev/null
"$BIN" close "$ISSUE" --reason smoke >/dev/null

# Sync to the bare remote and check the pushed rbd-data branch holds the issue.
"$BIN" sync >/dev/null
git --git-dir="$TMP/remote.git" rev-parse --verify rbd-data >/dev/null 2>&1 \
  || fail "the remote has no rbd-data branch after rbd sync"
git --git-dir="$TMP/remote.git" grep -q "$ISSUE" rbd-data -- \
  || fail "the pushed rbd-data branch does not mention $ISSUE"

# rbd mcp handshake: initialize, initialized notification, tools/list and a
# ready tool call, as newline-delimited JSON on stdin.
cat > "$TMP/mcp.in" <<'EOF'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"0.1.0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ready","arguments":{}}}
EOF
"$BIN" --dir "$TMP/project/.rbd" mcp < "$TMP/mcp.in" > "$TMP/mcp.out" 2> "$TMP/mcp.err" \
  || fail "rbd mcp exited non-zero: $(cat "$TMP/mcp.err")"
grep -Eq '"name": *"ready"' "$TMP/mcp.out" \
  || fail "the mcp tools/list does not name ready"
grep -Eq '"name": *"discover_tools"' "$TMP/mcp.out" \
  || fail "the mcp tools/list does not name discover_tools"
grep -Eq '"isError": *false' "$TMP/mcp.out" \
  || fail "the mcp ready tool call did not succeed"

echo "smoke ok"
