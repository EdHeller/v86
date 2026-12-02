# unkernel against v86

Scripts behind `docs/unkernel-comparison.md`. unkernel ([pithings/unkernel](https://github.com/pithings/unkernel)) is
Linux compiled to WebAssembly with an aarch64 user-space emulator (kwemu); it has no x86 CPU and no PC, so TempleOS
runs on it only inside a full-system emulator that runs as a guest program (QEMU, or v86 itself under the guest's Node).

## Setup

    cd tools/unkernel-bench && npm install unkernel        # Node >= 24 (JSPI); the Alpine image is fetched on first boot
    npx unkernel --data uk-data.img --input '{3}poweroff\n'   # a persistent data disk (4 GiB sparse)

QEMU and Node in the guest (`--data` keeps them on the disk; behind a TLS-intercepting proxy, append its CA to the
guest's `/etc/ssl/certs/ca-certificates.crt` first):

    node uk.mjs --data uk-data.img -- \
        'echo https://dl-cdn.alpinelinux.org/alpine/v3.24/community >> /etc/apk/repositories; apk update' \
        'apk add qemu-system-x86_64 nodejs'

## TempleOS

`patch_bench.py` writes a TempleOS ISO whose `Once.HC` prints `BOOT OK` on COM1 when the desktop is up, then runs an
integer loop, an x87 loop (`Sqrt`, `Sin`) and a 1 MiB sieve, printing a marker after each and the checksums
(`R k=9187288947040582986 f=574.587541 primes=82025` at scale 1). `ts.mjs` stamps each line with the host's clock.

    TOS_ISO=TempleOS.ISO python3 patch_bench.py ../../tests/x64/manual/templeos TOS-bench.ISO [scale]

    # v86 (from the repository root)
    WASM=build/v86.wasm node tools/unkernel-bench/ts.mjs -- node tests/x64/manual/templeos.js TOS-bench.ISO 600
    # native QEMU (reference)
    node ts.mjs -- qemu-system-x86_64 -accel tcg -m 512 -cdrom TOS-bench.ISO -boot d -display none -serial stdio -monitor none
    # QEMU inside unkernel
    node ts.mjs --stop '#exit' --timeout 7000 -- node uk.mjs --data uk-data.img --snapshot --mount .:/mnt/tos:ro -- \
        'cp /mnt/tos/TOS-bench.ISO /tmp/ && echo QEMU START && qemu-system-x86_64 -accel tcg -m 512 -cdrom /tmp/TOS-bench.ISO -boot d -display none -serial stdio -monitor none -no-reboot | while IFS= read -r l; do echo "$l"; case "$l" in *"SELFTEST DONE"*) killall qemu-system-x86_64;; esac; done'
    # v86 under Node inside unkernel (the repository mounted read-only)
    node ts.mjs --stop '#exit' --timeout 7000 -- node uk.mjs --data uk-data.img --snapshot --mem 3072 --mount .:/mnt/tos:ro --mount ../..:/mnt/v86:ro -- \
        'cp /mnt/tos/TOS-bench.ISO /tmp/ && cd /mnt/v86 && echo V86 START && EXIT_ON_DONE=1 WASM=build/v86.wasm node tests/x64/manual/templeos.js /tmp/TOS-bench.ISO 6000'

## Linux (Alpine 3.24.4)

The same busybox workloads (`workloads.mjs`) on unkernel's Alpine aarch64 (`uk-alpine.mjs`, through `vm.spawn`) and on
v86's Alpine virt ISO, 32-bit and x86_64 (`v86-alpine.mjs`, typed on the serial console after a root login).
`run-linux.sh` alternates the three round by round; `summarize.mjs` prints medians.

    ALPINE=<dir> ROUNDS=3 ./run-linux.sh linux.jsonl && node summarize.mjs linux.jsonl

`<dir>` holds `alpine-virt-3.24.4-{x86,x86_64}.iso` and each ISO's `boot/vmlinuz-virt` and `boot/initramfs-virt` in
`x86/` and `x86_64/`. Needs `build/v86.wasm` and `build/v64.wasm` (`make build/v86.wasm build/v64.wasm`).
