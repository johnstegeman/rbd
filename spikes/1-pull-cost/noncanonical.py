#!/usr/bin/env python3
"""Rewrite the first K issue notes of a vault into formats that are valid but
not relate's canonical output (Spike 1, scenario C).

    noncanonical.py <vault-dir> <k>

Variants, dealt round-robin over the K notes:
  0. keys in a different order (title first)
  1. values double-quoted where relate leaves them bare
  2. extra blank line before the body, and a trailing blank line
  3. CRLF line endings
  4. no trailing newline
  5. extra whitespace after the colon and a trailing space in the body
"""

import pathlib
import sys


def variant(text: str, v: int) -> str:
    head, sep, body = text.partition("\n---\n")
    assert sep, "expected frontmatter"
    lines = head.split("\n")  # lines[0] == "---"
    key_lines = lines[1:]
    if v == 0:
        # reorder: put title first, keep the rest in order
        titled = [l for l in key_lines if l.startswith("title:")]
        rest = [l for l in key_lines if not l.startswith("title:")]
        key_lines = titled + rest
    if v == 1:
        out = []
        for l in key_lines:
            key, _, value = l.partition(": ")
            if value and not value.startswith('"') and key in ("name", "status"):
                value = '"%s"' % value
            out.append(f"{key}: {value}" if value else l)
        key_lines = out
    if v == 5:
        key_lines = [l.replace(": ", ":  ", 1) if l.startswith("status:") else l for l in key_lines]
    new_head = "\n".join([lines[0]] + key_lines)
    new = new_head + sep + body
    if v == 2:
        new = new.replace("\n---\n", "\n---\n\n", 1).rstrip("\n") + "\n\n"
    if v == 3:
        new = new.replace("\n", "\r\n")
    if v == 4:
        new = new.rstrip("\n")
    if v == 5:

        new = new.replace("\n\n", "\n\n ", 1)  # one leading space in the body
    return new


def main() -> int:
    vault = pathlib.Path(sys.argv[1])
    k = int(sys.argv[2])
    notes = sorted((vault / "Issue").glob("rbd-b*.md"))[:k]
    for i, note in enumerate(notes):
        text = note.read_text()
        note.write_bytes(variant(text, i % 6).encode())
    print(f"rewrote {len(notes)} notes in {vault} into 6 non-canonical variants")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
