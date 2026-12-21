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

The last pushed commit is ece8f421, which restores JS-emulator saved states. Everything passed on it in round 14.

## The step in progress (not committed)

**Restoring JS-emulator states that contain virtio devices.** The work in progress is saved in
`tools/port/wip-virtio-js-state.patch`. It builds, but it is **untested**. Apply it with:

```bash
git apply tools/port/wip-virtio-js-state.patch
```

What the patch does:
- **`virtio.rs`** gets new `Core` methods:
  - `virtio_find(kind)` and `virtio_set_transport(...)`. The second maps `VirtIO.get_state`: ten fields followed by
    the queues, each `VirtQueue` being ten numbers. Note that `F_ISR` is index 15 in the core, while it is state[8]
    in the JS state.
  - `virtio_console_size` and `virtio_input_select`.
- **`js_state.rs`**:
  - The error now applies only to 9p (state index 45), USB (95), HD audio (96) and TPM (101).
  - A state with a virtio device that this machine lacks is an error, checked before anything is written.
  - `restore_virtio()` runs after `restore_cpu`, because virtio-snd reads guest memory. It handles:
    - console: rows and cols;
    - balloon: num_pages and actual;
    - blk: a SyncBuffer image;
    - snd: `virtio_snd_load` through `virtio_scratch` as f64 values;
    - input: select, subsel and pending events, through `virtio_input_load`.

Still to do for this step:
1. Add a test: `tests/frontend/js_state.mjs`, or a new `js_state_virtio.mjs`. The JS emulator should boot with
   virtio-console (and/or virtio-net, balloon, input) and save. The Rust machine, created with the same devices,
   restores that state and the guest keeps working.
   - The JS emulator's options are `virtio_console: true`, `net_device: { type: "virtio" }`, `virtio_balloon: true`.
   - For the Rust front end's matching config keys, see `src/frontend/src/lib.rs` create().
2. Run `tools/port/round.sh`. Add the new test to its list. If everything passes, commit and push; then delete the
   patch file and update this file and plan.md.

## What remains after that (rough order)

1. **9p in JS states** (state[45]). This means porting `lib/9p.js` and `lib/filesystem.js` set_state, including the
   inode tree, into `src/frontend/src/fs9p.rs`. It's the biggest piece, and the site's Arch profile needs it.
2. USB, HD audio and TPM in JS states, if they're wanted.
3. Task #5: the page API and switching `index.html`/vm.html over to the Rust front end.
4. Task #6: the `Vibe-Claude-rust-only-v86api` branch, with the exact V86 API (src/browser/starter.js) in Rust.
5. Task #7: a rare hang in tests/api/state.js after restore.
6. Task #8: the 88 Closure errors in build/v86_all.js. They were already there before the port.

## Scheduled tasks

Four scheduled tasks fire into this session at :01, :16, :31 and :46:
- trig_017tAavWCSjWguqfGYEcLKNA
- trig_01Vq6Vu31E1ugPS2oDeWg6jd
- trig_01L61yzFrNVD3riunNuuN2PG
- trig_01NC6tRFBdRZ75RDocHFtUBy

Each one says to continue the port: finish the step in progress, otherwise take the next area, then test, commit and
push. Their prompts now point to this file. Delete them when the port is done, or disable them to pause.
