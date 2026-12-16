#!/bin/bash
# builds the 32-bit core with several WebAssembly feature sets: build/variants/v86-<name>.wasm
# (each in its own target dir, build/vt-<name>; build/softfloat.o and build/zstddeclib.o first: make build/v86.wasm)
# Compare them: node tools/profile/profile.mjs --wasm simd=build/variants/v86-simd.wasm --wasm mvp=build/variants/v86-mvp.wasm ...
set -u
cd "$(dirname "$0")/.."
mkdir -p build/variants
base='-C linker=tools/rust-lld-wrapper -C link-args=--import-table -C link-args=--global-base=4096 -C link-args=build/softfloat.o -C link-args=build/zstddeclib.o'
declare -A V=(
  [mvp]="-C target-cpu=mvp"
  [generic]=""
  [simd]="-C target-feature=+bulk-memory -C target-feature=+multivalue -C target-feature=+simd128"
  [simd-tail]="-C target-feature=+simd128 -C target-feature=+tail-call"
  [simd-relaxed]="-C target-feature=+simd128 -C target-feature=+relaxed-simd"
  [bleeding]="-C target-cpu=bleeding-edge"
)
for n in mvp generic simd simd-tail simd-relaxed bleeding; do
  echo "== $n: ${V[$n]}"
  CARGO_TARGET_DIR=build/vt-$n cargo rustc --release --target wasm32-unknown-unknown -- $base ${V[$n]} 2>&1 | grep -E "^error" -A6
  cp build/vt-$n/wasm32-unknown-unknown/release/v86.wasm build/variants/v86-$n.wasm && ls -la build/variants/v86-$n.wasm
done
