# How to continue the Rust-only port

Written 2026-12-21 so the chat history can be cleared. Read this first. Then read `plan.md`, the section
"Plan: v86 in Rust only", which has the full dated log.

## Goal and the user's rules

- **The goal.** Port v86 to Rust entirely. JavaScript stays only where wasm-bindgen generates glue and where the
  page's buttons call Rust exports. Use the latest Rust (1.100.1 is installed).
- **Branches.**
  - Work on `Vibe-Claude-rust-only`, and push there: `git push origin Vibe-Claude-rust-only`.
  - `Vibe-Claude-rust-only-v86api` is for a later step: the same port, but keeping the exact V86 API.
  - `Vibe-Claude-rust` is older work. The firmware_rom fix e7512255 also applies to it; the user hasn't been told yet.
- **Commits.**
  - Commit and push every change, but only steps that are tested. Never push a failing step: revert it and note why
    in plan.md.
  - Don't open pull requests unless asked.
  - Keep plan.md updated with dated lines.
  - End every commit message with:
    ```
    Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
    Claude-Session: https://claude.ai/code/session_01MirvXjeobxa7ZxWgPRgsBC
    ```
- **GitHub.** Only `gh api` REST works. GraphQL, `gh pr` and `gh issue` don't.
- **Privacy.** Never share the user's email address externally.

## How to test a step

Run the whole check, about 40–60 minutes:

```bash
mkdir -p build/port && nohup bash tools/port/round.sh > build/port/round.log 2>&1 &
```

It does the following:
1. Builds the cores and the front end.
2. Boots buildroot through `tools/profile/profile.mjs`. Expect about 636 M instructions and 2–3.3 s.
3. Runs every `tests/frontend/*.mjs` test plus four variants. All 26 lines should say `exit 0`.
4. Runs `tools/port/suites.sh`.
5. Prints `ROUND DONE`.

What a pass looks like in the suites output:
- `107 ok, 1 error`. That one error was already there before the port: `12_page_function.asm` is missing an incbin.
- `[+] Passed 15659/15659 tests.`
- The API test lines are fine. In the cdrom-insert-eject line, "Abort, Retry, Fail?" is normal output.
- The VGA line says `0 pixels differ` for every mode.

When something fails, compare against a baseline built from an earlier commit. Two ways:
- `tools/profile/compare.sh <rev>`, which builds that revision in `build/compare/<commit>`.
- `git worktree add ../base <rev>`.

Other profiling tools are described in `docs/profiling.md`:
- `profile.mjs --count`: exact instruction counts.
- `--fail-above`: fails on growth in exact work.
- bootstrap verdicts on timings.
- `tests/profile/determinism.sh`.

Two practical notes:
- Run Node with `--no-concurrent-sparkplug`, or `process.exit` can hang.
- The build commands:
  - cores: `make build/v86.wasm build/v86-debug.wasm build/v64-debug.wasm build/v64-parallel-debug.wasm`
  - front end: `make build/frontend/v86_front.js`

## Where things are

- **Core (Rust).** `src/rust/`. Devices are in `src/rust/cpu/*.rs`. The virtio transport is
  `src/rust/cpu/virtio_pci.rs` and the device models are `virtio_*.rs`.
- **Front end (Rust).** `src/frontend/src/`, built with wasm-bindgen 0.2.130. It covers:
  - screen, input, disks (`ide.rs`, `floppy.rs`), network (`net.rs`, `wisp.rs`);
  - `virtio.rs` and `fs9p.rs`;
  - `state.rs`, the Rust save format;
  - `js_state.rs`, which restores states saved by the JavaScript emulator.
- **Page facade.** `src/browser/rust_v86.js`.
- **Front-end tests.** `tests/frontend/*.mjs`.

## What's done

The Rust front end runs these:
- serial, VGA, keyboard and mouse;
- floppy, IDE, CD and remote disks, split and zstd images, changing and ejecting disks at run time;
- the NE2000 and virtio-net network cards, with fetch, relay, DoH and wisp;
- its own save/restore, plus JS-emulator states for the core devices;
- virtio-console, -rng, -blk, -9p, -input, -balloon and -snd;
- SB16 and the PC speaker;
- multiboot and ACPI;
- the page facade.

JS-emulator states with virtio devices are restored too (round 15 passed).

## The step in progress

None. A, B and C are done. E2's changes (the Closure errors, so index.html's build/v86_all.js builds) are ready in
the worktree /home/user/e2 (src/externs.js, Makefile ARCH_PLUGINS for v86_all); if that worktree is gone, redo E2
from plan.md. D is done (branch Vibe-Claude-rust-only-v86api), E1 and E2 are done (2026-12-22): the list A-E is finished. The work was stopped there on the user's instruction and the overnight scheduled tasks were deleted; wait for the user before starting anything new. The user said: stop the work (and the scheduled tasks) after E2 is finished.
2026-12-22: after A-E, at the user's request: every site profile tested (tools/port/os_check.mjs, through
tools/port/os_server.mjs, which caches i.copy.sh's images in images/upstream/), five Rust-engine bugs fixed, the
page's list cut to the systems that boot, the page redesigned. Then 9legacy and OpenBSD from scratch fixed (core:
16-bit IP wrap, double/triple faults, CR3's low bits, the MP table hidden without ACPI; plan.md), and Icaros (ACPI on). Then: regression tests (core asm tests, tests/frontend/os_boot.mjs), Android input, x86_64 on the
Rust front end (TempleOS), a WebGPU screen (?webgpu=1, src/frontend/src/gpu.rs), unchanged frames skipped. Only the
Rust engine is looked at now (the user's instruction). All 93 listed systems boot on it (2026-12-22); remote disks: the guest's
clock stops while it waits for one, split images read ahead. Open: the .zst/4 GB image fixes still to apply on the v86api branch.
`tests/frontend/arch_state.mjs` needs `images/arch-dl/arch_state-v3.bin.zst` (from https://i.copy.sh/, not in git);
without it the test is skipped.

## What remains after that

See plan.md, "Plan: v86 in Rust only", the block "Status and remaining work". In short:
- **A. 9p.** Load a base filesystem (`filesystem: { basefs, baseurl }`), then restore 9p from JS states (state[45]),
  then test it with the site's Arch profile. This is the biggest piece.
- **B. USB, HD Audio and TPM** (closed: no profile uses them). The front end has none of these devices yet. Port them only if a profile needs them.
- **C. The page API**, and index.html/vm.html switched to the Rust front end, profile by profile.
- **D. The `Vibe-Claude-rust-only-v86api` branch**, with the exact V86 API in Rust.
- **E. Open issues:** the rare hang in tests/api/state.js after a restore; the 88 Closure errors (older than the port).

## Scheduled tasks

None. The four overnight tasks were deleted on 2026-12-22, when the work stopped after E2.
