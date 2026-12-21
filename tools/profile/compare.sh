#!/usr/bin/env bash
# The working tree's core against another revision's, in one command: builds the revision in a worktree
# (build/compare/<commit>, kept for the next time), then runs tools/profile/profile.mjs on both with the exact counts
# (--count, immune to the host's jitter) and timing rounds with verdicts.
#
#   tools/profile/compare.sh [revision] [profile.mjs options...]
#
# revision: default HEAD (the last commit against uncommitted changes). The options default to a buildroot boot to
# the shell with 5 timing rounds; any given replace them (keep the guest and the marks). Add --fail-above P to exit
# with status 2 when the working tree does more than P % more work: a regression check.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"

rev=HEAD
if [ $# -gt 0 ] && [ "${1#--}" = "$1" ]; then rev=$1; shift; fi
commit=$(git rev-parse --verify "$rev^{commit}")
dir=build/compare/$commit

if [ ! -f "$dir/build/v86.wasm" ]; then
    if [ ! -d "$dir" ]; then
        git worktree add --detach "$dir" "$commit" >/dev/null
    fi
    echo "building $rev ($commit) in $dir" >&2
    make -C "$dir" build/v86.wasm >&2
fi
echo "building the working tree" >&2
make build/v86.wasm >&2

if [ $# -eq 0 ]; then
    set -- --bzimage images/buildroot-bzimage68.bin --cmdline "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on" \
        --mark shell="~%" --runs 5 --timeout 300
fi
exec node tools/profile/profile.mjs --wasm "base=$dir/build/v86.wasm" --wasm "new=build/v86.wasm" --count --no-profile "$@"
