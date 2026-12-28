#!/usr/bin/env bash
# Spike 1 scenarios. Throwaway harness; run through mise (`mise run spike-pull`).
#
#   scenarios.sh <a|b|c|d> [dir]
#
# `dir` is a scratch directory (default: a fresh mktemp dir). Scenario A needs a
# git remote URL in RBD_SPIKE1_REMOTE (a scratch repository, created and deleted
# by the mise task).
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
bin="${BIN:-$here/target/release/spike-pull-cost}"
scratch="${2:-$(mktemp -d "${TMPDIR:-/tmp}/rbd-spike1.XXXXXX")}"
mkdir -p "$scratch"

say() { printf '\n== %s\n' "$*"; }

# The data branch's .gitignore (spec section 3, per-label index included).
git_init() {
  git -C "$1" init -q -b main
  printf '%s\n' '.relate/' '.relate.lock' '.relate.writer' 'Wisp/' 'index.md' 'log.md' '**/index.md' > "$1/.gitignore"
  git -C "$1" add -A
  git -C "$1" -c user.name=spike -c user.email=spike@example.invalid commit -qm "vault"
}

# A vault of n issues in a git repo with a remote; returns when pushed.
make_vault() { # <dir> <n> <remote-url>
  local dir="$1" n="$2" remote="$3"
  say "build $n issues in $dir"
  "$bin" build "$dir" "$n"
  git_init "$dir"
  git -C "$dir" remote add origin "$remote"
  git -C "$dir" push -q --force -u origin main
}

# ---------------------------------------------------------------- scenario A
# Canonical pull: the clone edits K issues and pushes; the vault pulls, then
# opens and closes with relate.
scenario_a() {
  local n="$1"
  local remote="$2"
  local base="$scratch/a-$n"
  rm -rf "$base"
  mkdir -p "$base"
  make_vault "$base/vault" "$n" "$remote"

  git clone -q -b main "$remote" "$base/clone"
  for k in 10 100 1000; do
    [ "$k" -le "$n" ] || continue
    say "A n=$n k=$k: clone edits $k issues, pushes"
    "$bin" edit "$base/clone" "$k" "k=$k"
    git -C "$base/clone" add -A
    git -C "$base/clone" -c user.name=spike -c user.email=spike@example.invalid commit -qm "edit $k"
    git -C "$base/clone" push -q
    local before_head
    before_head="$(git -C "$base/vault" rev-parse HEAD)"
    git -C "$base/vault" pull -q --ff-only
    echo "notes changed by the pull: $(git -C "$base/vault" diff --name-only "$before_head" HEAD | wc -l | tr -d ' ')"
    "$bin" cycle "$base/vault"
    echo "git status after open+close:"
    git -C "$base/vault" status --porcelain | head -5
    echo "(dirty lines: $(git -C "$base/vault" status --porcelain | wc -l | tr -d ' '))"
  done
}

# ---------------------------------------------------------------- scenario B
# Fresh clone: no .relate/ sidecar, open and close.
scenario_b() {
  local n="$1"
  local remote="$2"
  local base="$scratch/b-$n"
  rm -rf "$base"
  mkdir -p "$base"
  make_vault "$base/vault" "$n" "$remote"
  git clone -q -b main "$remote" "$base/clone"
  say "B n=$n: fresh clone ($(ls -a "$base/clone" | tr '\n' ' '))"
  "$bin" cycle "$base/clone"
  echo "git status after open+close:"
  git -C "$base/clone" status --porcelain | head -5
  echo "(dirty lines: $(git -C "$base/clone" status --porcelain | wc -l | tr -d ' '))"
  say "B n=$n: second open+close of the same clone (sidecar now present)"
  "$bin" cycle "$base/clone"
}

# ---------------------------------------------------------------- scenario C
# Non-canonical notes: valid YAML and markdown, not relate's exact output.
scenario_c() {
  local base="$scratch/c"
  say "C: build a 2,000-issue vault to rewrite notes in"
  rm -rf "$base"
  "$bin" build "$base" 2000
  "$bin" dump "$base" > "$scratch/c-data-before.txt"
  python3 "$here/noncanonical.py" "$base" 1000
  say "C k=1000: notes rewritten by hand (1000 notes), now open and close (nothing changed)"
  "$bin" cycle "$base"
  say "C k=1000: open, edit ONE issue, close (a checkpoint that really writes)"
  "$bin" touch "$base"
  "$bin" dump "$base" > "$scratch/c-data-after.txt"
  if cmp -s "$scratch/c-data-before.txt" "$scratch/c-data-after.txt"; then
    echo "data: identical before and after"
  else
    echo "data: DIFFERS (see $scratch/c-data-*.txt)"
    diff "$scratch/c-data-before.txt" "$scratch/c-data-after.txt" | head -20 || true
  fi
  say "C: six notes of the 1000, on disk after the write"
  python3 - "$base" <<'PY'
import pathlib, sys
base = pathlib.Path(sys.argv[1])
for i in range(6):
    b = (base / f"Issue/rbd-b{i:06d}.md").read_bytes()
    print(i, "crlf" if b"\r\n" in b else "lf", "ends_nl" if b.endswith(b"\n") else "no_nl", repr(b[:90]))
PY
  say "C: second touch (everything is canonical now)"
  "$bin" touch "$base"
}

# ---------------------------------------------------------------- scenario D
# Bad notes: conflict markers, invalid YAML, a missing link target, a deleted
# note and an added note.
scenario_d() {
  local seed="$scratch/d-seed" case_dir
  say "D: build a 200-issue seed vault"
  rm -rf "$seed" "$scratch"/d-markers "$scratch"/d-yaml "$scratch"/d-link "$scratch"/d-delete "$scratch"/d-add
  "$bin" build "$seed" 200

  copy() { case_dir="$scratch/d-$1"; rm -rf "$case_dir"; cp -a "$seed" "$case_dir"; echo "$case_dir"; }

  say "D1 conflict markers in Issue/rbd-b000010.md"
  case_dir="$(copy markers)"
  python3 - "$case_dir/Issue/rbd-b000010.md" <<'PY'
import sys, pathlib
p = pathlib.Path(sys.argv[1])
t = p.read_text()
t = t.replace("status: open", "<<<<<<< HEAD\nstatus: open\n=======\nstatus: closed\n>>>>>>> branch", 1)
p.write_text(t)
PY
  "$bin" open "$case_dir" || true
  echo "-- open+close:"
  "$bin" cycle "$case_dir" || true
  echo "-- note as left on disk:"; sed -n '1,14p' "$case_dir/Issue/rbd-b000010.md"

  say "D2 invalid YAML frontmatter (unquoted colon) in Issue/rbd-b000011.md"
  case_dir="$(copy yaml)"
  python3 - "$case_dir/Issue/rbd-b000011.md" <<'PY'
import sys, pathlib
p = pathlib.Path(sys.argv[1])
t = p.read_text()
t = t.replace("title: Issue number 11", "title: Broken: title", 1)
p.write_text(t)
PY
  "$bin" open "$case_dir" || true
  echo "-- fix the note (no .relate/ deletion) and open again:"
  python3 - "$case_dir/Issue/rbd-b000011.md" <<'PY'
import sys, pathlib
p = pathlib.Path(sys.argv[1])
p.write_text(p.read_text().replace("title: Broken: title", "title: Issue number 11", 1))
PY
  "$bin" open "$case_dir" || true

  say "D3 link to a note that does not exist: Issue/rbd-b000199.md -> [[Issue/rbd-missing]]"
  case_dir="$(copy link)"
  # add the edge into the frontmatter of a note that has no BLOCKS entry yet
  python3 - "$case_dir/Issue/rbd-b000199.md" <<'PY'
import sys, pathlib
p = pathlib.Path(sys.argv[1])
t = p.read_text()
head, body = t.split("\n---\n", 1)
head += '\nBLOCKS:\n  - target: "[[Issue/rbd-missing]]"'
p.write_text(head + "\n---\n" + body)
PY
  "$bin" open "$case_dir" || true
  echo "-- open+close:"
  "$bin" cycle "$case_dir" || true
  echo "-- count after: $("$bin" open "$case_dir" || true)"
  echo "-- note:"; sed -n '1,16p' "$case_dir/Issue/rbd-b000199.md"
  echo "-- does the stub note exist on disk?"; ls "$case_dir/Issue" | grep -c missing || echo "no missing note"

  say "D4 a note deleted outside relate: rm Issue/rbd-b000013.md"
  case_dir="$(copy delete)"
  rm "$case_dir/Issue/rbd-b000013.md"
  "$bin" open "$case_dir" || true
  echo "-- open+close:"
  "$bin" cycle "$case_dir" || true
  echo "-- count after: $("$bin" open "$case_dir" || true)"
  echo "-- note back on disk?"; ls "$case_dir/Issue/rbd-b000013.md" 2>&1 || true
  echo "-- is the node still in the graph?"; "$bin" open "$case_dir" || true
  echo "-- note count vs files: $("$bin" open "$case_dir" | tr -d 'OK issues=') nodes, $(ls "$case_dir"/Issue/rbd-*.md | wc -l | tr -d ' ') note files"

  say "D4b a note deleted that nothing links to: rm Issue/rbd-b000000.md (no incoming BLOCKS)"
  case_dir="$(copy delete-nolink)"
  rm "$case_dir/Issue/rbd-b000000.md"
  "$bin" open "$case_dir" || true
  "$bin" cycle "$case_dir" || true
  echo "-- nodes vs note files: $("$bin" open "$case_dir" | tr -d 'OK issues=') nodes, $(ls "$case_dir"/Issue/rbd-*.md | wc -l | tr -d ' ') note files"
  echo "-- is rbd-b000000 still in the graph?"; "$bin" dump "$case_dir" | grep -c "rbd-b000000" || echo "gone"

  say "D4c deleted note AND the link to it (Issue/rbd-b000013.md removed, rbd-b000012.md BLOCKS entry removed)"
  case_dir="$(copy delete-both)"
  rm "$case_dir/Issue/rbd-b000013.md"
  python3 - "$case_dir/Issue/rbd-b000012.md" <<'PYX'
import sys, pathlib
p = pathlib.Path(sys.argv[1])
lines = p.read_text().split("\n")
out, skip = [], 0
for line in lines:
    if line.startswith("BLOCKS:"):
        skip = 1
        continue
    if skip and line.startswith("  -"):
        skip = 0
        continue
    skip = 0
    out.append(line)
p.write_text("\n".join(out))
PYX
  sed -n '1,10p' "$case_dir/Issue/rbd-b000012.md"
  "$bin" open "$case_dir" || true
  "$bin" cycle "$case_dir" || true
  echo "-- nodes vs note files: $("$bin" open "$case_dir" | tr -d 'OK issues=') nodes, $(ls "$case_dir"/Issue/rbd-*.md | wc -l | tr -d ' ') note files"
  echo "-- is rbd-b000013 still in the graph?"; "$bin" dump "$case_dir" | grep -c "rbd-b000013" || echo "gone"

  say "D5 a note added outside relate: Issue/rbd-new001.md"
  case_dir="$(copy add)"
  printf -- '---\ntype: Issue\nname: rbd-new001\nstatus: open\ntitle: Added outside relate\n---\n\nAdded by hand.\n' > "$case_dir/Issue/rbd-new001.md"
  "$bin" open "$case_dir" || true
  echo "-- open+close:"
  "$bin" cycle "$case_dir" || true
  echo "-- count after: $("$bin" open "$case_dir" || true)"
  echo "-- added note as left on disk:"; sed -n '1,12p' "$case_dir/Issue/rbd-new001.md"
}

ensure_remote() {
  if [ -z "${RBD_SPIKE1_REMOTE:-}" ]; then
    git init -q --bare --initial-branch=main "$scratch/remote.git"
    RBD_SPIKE1_REMOTE="$scratch/remote.git"
  fi
}

finish() {
  local rc=$?
  if [ "$rc" -eq 0 ] && [ -z "${KEEP:-}" ] && [ -z "${2:-}" ]; then
    rm -rf "$scratch"
  fi
  return "$rc"
}

case "${1:-all}" in
  a) ensure_remote; scenario_a "${RBD_SPIKE1_N:-2000}" "$RBD_SPIKE1_REMOTE"; finish "$@";;
  b) ensure_remote; scenario_b "${RBD_SPIKE1_N:-2000}" "$RBD_SPIKE1_REMOTE"; finish "$@";;
  c) scenario_c; finish "$@";;
  d) scenario_d; finish "$@";;
  all) echo "run a, b, c and d separately via the mise tasks"; exit 2;;
  *) echo "unknown scenario: $1"; exit 2;;
esac
