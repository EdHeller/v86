# unkernel against v86 (2026-12-02)

[unkernel](https://github.com/pithings/unkernel) (npm `unkernel` 0.3.0-261130-3ef745b; repository head dd108fa) against
this branch (`Vibe-Claude-rust` at be2d357, `make build/v86.wasm build/v64.wasm`, no wasm-opt). Scripts and commands:
`tools/unkernel-bench/README.md`. Host: a 4-vCPU Xeon @ 2.1 GHz cloud VM without KVM, Node 24.23.0, one benchmark at a
time, wall-clock seconds on the host.

## What unkernel is

Linux 7.3 compiled to one wasm module (`arch/wasm`, with an MMU), plus kwemu, an aarch64 **user-space** CPU (an
interpreter, a decoded-op tier and a wasm JIT) linked into the kernel. Syscalls, page faults and drivers run as native
wasm; only user programs are emulated. There is no x86 CPU, no BIOS and no PC hardware: x86 binaries run only through
box64 or qemu-user inside the guest.

## Can it run TempleOS?

Not by itself. TempleOS is a bare-metal x86_64 OS (its own kernel, ring 0, VGA, ATA, PIT), so it needs a whole-PC
emulator, which unkernel is not. It does run TempleOS one level down, inside a full-system emulator running as a guest
program. Both ways work, and both print the same checksums as v86 and native QEMU:

1. **QEMU in the guest**: Alpine's `qemu-system-x86_64` 11.0.5 (community repo) under kwemu: x86 code goes through
   QEMU's TCG to aarch64, then through kwemu to wasm.
2. **v86 in the guest**: Alpine's Node 24.22.3 running this branch's `tests/x64/manual/templeos.js`: x86 to wasm (v86),
   wasm to aarch64 (V8 in the guest), aarch64 to wasm (kwemu).

The stock CD (`TempleOS.ISO`, sha256 5d0fc944...) patched by `patch_bench.py`: `BOOT OK` when the desktop is up, then
an integer loop (20 M iterations), an x87 loop (500 k `Sqrt`·`Sin`) and a sieve over 1 MiB four times.

| TempleOS (seconds) | native QEMU 8.2 TCG | **v86** | unkernel + QEMU 11.0.5 | unkernel + v86 |
|---|---:|---:|---:|---:|
| start to desktop (`BOOT OK`) | 6.1 | **6.7** | 890-936 (130-140x v86) | 739 (110x) |
| integer loop | 0.074 | **0.24** | 1.65-1.84 (7-8x) | 6.8 (29x) |
| x87 `Sqrt`/`Sin` loop | 0.13 | **0.39** | 10.0-13.8 (26-35x) | 11.9 (31x) |
| sieve 4 x 1 MiB | 0.060 | **0.048** | 5.4-6.2 (113-129x) | 0.94 (20x) |
| checksums | match | match | match | match |

v86 and native QEMU: medians of 7 boots, the loops from three runs of the 5x workload divided by 5. unkernel + QEMU:
two runs (15-16 minutes each); unkernel + v86: one run (12.7 minutes). Both include the start of QEMU (of Node and v86).
v86 boots TempleOS about as fast as native QEMU TCG on this host (no KVM here) and runs the sieve faster.

Why the nested runs are 100x slower: QEMU's TCG (and V8) keep writing new code, which kwemu has to interpret, then
compile again; unkernel's own roadmap (`.agents/status.md`) reports the same for FreeDOS in Alpine's qemu-system-i386
(about 70 s to the prompt). Hot loops recover (7x on the integer loop through QEMU); boot, which is mostly code run once
(TempleOS compiles its HolyC sources at boot), does not. QEMU emulates x87 with softfloat helper calls, and kwemu runs
the guest's floating point through its interpreter even inside compiled code (unkernel's README, Known limits).

## Linux: Alpine 3.24.4 on both

The same busybox commands on unkernel's Alpine aarch64 image and on v86 booting the Alpine virt ISO's kernel and
initramfs (`console=ttyS0 mitigations=off`, 512 MiB), 32-bit on `v86.wasm` and x86_64 on `v64.wasm`. unkernel: 512 MiB,
one CPU, JIT on, commands through `vm.spawn`; v86: typed on the serial console after a root login. Medians of three
alternating rounds; a row's runs spread by up to 20 % (v86 x86's md5sum by 80 %, 0.53-0.96 s), but the order is the
same in every round except one md5sum round, where v86 x86 was first.

| Alpine 3.24.4 (seconds) | unkernel (aarch64) | v86 x86 | v86 x86_64 |
|---|---:|---:|---:|
| boot to a shell | **0.35** | 44.6 (127x) | 46.3 (132x) |
| shell loop, 300 k steps | **15.9** | 23.3 (1.5x) | 17.4 (1.1x) |
| md5sum 64 MiB | **0.57** | 0.66 (1.2x) | 0.95 (1.7x) |
| sha256sum 32 MiB | **0.71** | 1.79 (2.5x) | 1.20 (1.7x) |
| gzip -1 16 MiB of urandom | 5.91 | 6.47 (1.1x) | **4.94** (0.8x) |
| fork+exec `/bin/true` x 500 | **0.87** | 4.87 (5.6x) | 6.15 (7.1x) |
| `seq 100000 \| sort -r` | **2.41** | 5.31 (2.2x) | 3.73 (1.5x) |
| `seq 250000 \| gzip \| gunzip` | **2.90** | 3.12 (1.1x) | 3.30 (1.1x) |

- **Boot**: not the same work. unkernel's kernel runs as native wasm with no BIOS, no hardware probing and an erofs root
  with a small init; v86 runs SeaBIOS, a whole kernel boot, the ISO's initramfs (mounting the CD, modloop) and OpenRC.
  It is still the time a user waits for a shell: 0.35 s against 45 s.
- **Kernel-heavy work** (fork, exec, page faults, pipes): 5-7x faster on unkernel, since its kernel is compiled, not
  emulated.
- **User-space compute** is close: both emulate a CPU into wasm with a JIT. unkernel leads by 1.1-2.5x on most rows;
  v86's x86_64 core is the fastest on gzip and within 10 % on the shell loop. The busybox builds differ by architecture,
  so the guest's instruction counts differ too.

## Summary

- For Linux, unkernel is the faster design: boots in a third of a second, and syscall-heavy work runs 5-7x faster.
  Compute is roughly at par with v86 (v86's x86_64 core is ahead on gzip).
- For TempleOS (or any OS that is not Linux), unkernel is the wrong tool: it can only host another emulator, which
  makes it 7-140x slower than v86 (boot 110-140x). v86 boots TempleOS in 6.7 s, on par with native QEMU TCG.
