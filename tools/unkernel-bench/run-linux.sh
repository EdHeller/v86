#!/bin/bash
# The Linux comparison: alternate unkernel, v86 (32-bit) and v86 (x86_64) round by round, one JSON line per run.
#
#   ALPINE=<dir> ROUNDS=3 tools/unkernel-bench/run-linux.sh results.jsonl
#   node tools/unkernel-bench/summarize.mjs results.jsonl
#
# ALPINE: see v86-alpine.mjs. unkernel: npm install unkernel in this folder (or set UK_DIST).
set -e
here="$(cd "$(dirname "$0")" && pwd)"
out="${1:-linux.jsonl}"
: "${ALPINE:?set ALPINE to the folder with the Alpine ISOs (see v86-alpine.mjs)}"
for r in $(seq 1 "${ROUNDS:-3}"); do
    echo "== round $r" >&2
    node "$here/uk-alpine.mjs" --runs 1 >> "$out"
    node "$here/v86-alpine.mjs" --alpine "$ALPINE" --arch x86 --runs 1 >> "$out"
    node "$here/v86-alpine.mjs" --alpine "$ALPINE" --arch x86_64 --runs 1 >> "$out"
done
