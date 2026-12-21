#!/usr/bin/env bash
# The exact counts must not depend on the host: three counted, deterministic boots of buildroot (to 300 M guest
# instructions) must execute exactly the same guest, core and generated instructions. tools/profile/profile.mjs exits
# with status 3 when they do not.
#
#   tests/profile/determinism.sh [core.wasm]      (default build/v86.wasm)
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
wasm=${1:-build/v86.wasm}
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
node tools/profile/profile.mjs --wasm "$wasm" --bzimage images/buildroot-bzimage68.bin \
    --cmdline "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on" --insn-mark m300=300 \
    --no-profile --count --count-runs 3 --timeout 300 --out "$out" > "$out/log" 2>&1 || { tail -20 "$out/log"; echo "determinism: FAILED"; exit 1; }
grep -A3 "^Exact work to" "$out/report.txt" | tail -1
echo "determinism: ok"
