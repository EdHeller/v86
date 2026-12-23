# Plan (continue from here)

## How to work (read first)

- **Don't be verbose.** Only message the user when a task on this list is done and verified. Use one short line,
  e.g. "UEFI boots Alpine aarch64 to a login (tests/a64/uefi.mjs)". Don't report waits, retries, failures or
  intermediate steps. Explain more only if the user asks.
- Repository `EdHeller/v86`, branch `Vibe-Claude`. Commit and push every change. Don't open pull requests unless
  asked. End commit messages with the attribution lines from the session reminder.
- v64, the reference project, is at `/home/user/speedyhkjournalist/v64` (clone `speedyHKjournalist/v64` if it is
  missing). Its docs cover each area: `docs/aarch64.md`, `docs/arm64-virt-android16-plan.md`,
  `docs/android-images-plan.md`, `docs/gpu-devices.md`, `docs/gfxstream-plan.md`, `docs/glbridge.md`, `docs/uefi.md`.
- When you finish an item, check it off here, add a dated line under "Done", and commit.

## State (2026-11-05)

- **32-bit x86 (`v86.wasm`):** SSE3/SSSE3/SSE4 in every mode; as fast as upstream v86 again (`docs/releases.md`, speed note).
- **x86_64 (`v64.wasm`, `libv64.js`):** faster than v64: Alpine x86_64 to login in about 40 s against v64's 44.5 s.
- **ARM (`v86-arm64.wasm`, `libv86-arm.js`):** Alpine aarch64 by direct kernel boot and through UEFI; virtio-gpu 2D
  on virtio-mmio.
- **Machines and devices:** UEFI (OVMF) and Q35, TPM 2.0, USB, HDA, virtio-pci, graphics adapters (bochs_vga,
  vmware_svga, virtio_gpu with virgl 3D on WebGPU), multicore (cooperative and in workers), the JS split per
  architecture.
- **Packages** (git-ignored, in the root; recorded in `docs/releases.md`): `v86-release.tar.gz` (the website files),
  `v86-cube.tar.xz` and `v86-cube-x86.tar.xz` (kmscube on virgl). Send files to the user as attachments; links
  don't reach them. Keep each file under 500 MB (xz).

## Measuring

- **Profiles and build comparisons:** `tools/profile/profile.mjs` (`docs/profiling.md`): areas, functions, boot
  timeline, guest symbols; `--runs N` with several `--wasm` for A/B on a virtual guest clock. Compare only within
  one invocation (the host drifts by 10 %).

- **32-bit against upstream:** upstream's master (315b2b0) builds in a worktree at `/root/upstream-v86`;
  `REPO=<tree> node <scratchpad>/bench86b.mjs` boots 32-bit Alpine and prints the time to login and the best of three
  runs of a 20000-step shell loop and an 8 MiB gzip round trip. Alternate the two trees.
- **x86_64 boot time:** `/root/jitwork/bench3.sh 3` (the scripts and ISOs are in `/root/jitwork`; rebuild them from
  `docs/next-session.md` after a container reset).
- **Tests:** `node tests/x64/run.js` (89 ok), `JIT64=0 node tests/x64/fuzz.js --seed 6 --count 1000`,
  `node tests/uefi.mjs`, `node tests/a64/boot.mjs`, `node tests/a64/virtio_gpu.mjs`, `node tests/virtio_gpu.mjs`.
- Run benchmarks one at a time with nothing else running (no builds). Differences under about 3 % are noise.

## Tasks, in order

The user's order (2026-11-04): ⬜ open, ✅ done; the numbers are the Tasks tab's. Finished items move to "Done" below.

**Packages for the user** (benchmarks, releases): every README starts with the reminder to clear the browser cache
(Ctrl+Shift+R, or DevTools > Network > "Disable cache") and unregister old service workers before trying a new
build; a release always ships v86-fallback.wasm / v64-fallback.wasm with libv86.js (an old fallback beside a new
libv86.js fails with "Missing import").

1. ✅ **32-bit speed back to upstream's** (2026-11-04; `docs/releases.md`, speed note).

2. ✅ **Full instruction coverage on x86: 16-bit, 32-bit and x86_64** (2026-11-04). The tool: `tools/x86_coverage`
   (`reference.py`: every encoding GNU objdump decodes, per mode; `probe.mjs`: one flat binary that runs each form from
   patterned registers and memory and records the exception, registers, flags, xmm and memory; `run.mjs 32 all`:
   runs it in v86 and in QEMU (TCG, `-cpu max`) and writes `coverage-32.md`).
   - ✅ 32-bit protected mode (2026-11-04): added the SSE4.2 string compares, AES-NI, SHA, ADX, lzcnt, rdtscp
     (IA32_TSC_AUX), rdseed, monitor/mwait, clac/stac, fbld, 16-bit fsave/frstor, 16-bit movbe, hint NOPs (0F 1A/1B);
     fixed the x87 indefinite's sign, fninit's selectors, SSE4a #UD; CPUID reports them. What only QEMU runs is
     AMD-only (3DNow, SSE4a) or TSX; every value difference has its reason in the report (QEMU's deviations from the
     SDM, undefined flags).
   - ✅ 64-bit long mode (2026-11-04, `run.mjs 64 all`, `coverage-64.md`, 47,632 forms): the probe runs on an IST
     stack with a shared dump routine. Fixed in v64: `enter` (missing), lahf/sahf (and their CPUID bit), push/pop
     fs/gs (8 bytes), REX.W over 66 for stack operations, lss/lfs/lgs with REX, swapgs with REX.B, movd r8d..r15d,
     mm (lost the write), cvt(t)ps2pi with REX.R (wrote past mm7 and crashed the core), mmx memory forms with REX.B
     (addressed [rax] for [r8]), 66 for fnstenv/fldenv/fnsave/frstor, fxsave64's 64-bit pointers, #UD for movnti
     and prefetch register forms and xgetbv with a prefix; both cores: ptwrite/clrssbsy #UD, clwb. Every remaining
     difference has its reason in the report (AMD-only, TSX, QEMU's REX-on-mmx bug, undefined flags).
   - ✅ 16-bit code (`run.mjs 16 all`, `coverage-16.md`): the probes in 16-bit code segments of protected mode
     (16-bit operand and address sizes, [bx+si] memory forms). v86 matches; QEMU runs crc32, popcnt and movbe with
     32-bit operands in 16-bit code. Known: a bt/btc/btr/bts bit offset beyond the segment does not wrap the 16-bit
     effective address at 64 KiB (rare).
   - ✅ The JIT (`run.mjs <bits> jit`, `jit-<bits>.md`): every probe interpreted and compiled (many passes, the JIT's
     threshold lowered through `set_jit_config(59, ..)`), no differences. Fixed: compiled `bound` with a 16-bit operand
     (read 32-bit bounds: the handler asked the prefixes at run time), compiled `fbld` (#UD), `fpu_fbstp` not
     exported (a LinkError when a compiled block used fbstp; `tests/x64/js/jit_exports.js` now checks every function
     name the code generators call), jit64's push/pop/leave with 66 and REX.W.
   - Left for later: real mode specifics (segment loads without descriptors) are covered by the hand-written tests.
3. ⬜ **Fewer switches between JavaScript and WebAssembly** (copy/v86#924: "Port pic+apic to Rust. Allows running
   more of the main loop in Rust (fewer switches between Rust/JS)"; the PIC, APIC and I/O APIC are in Rust already).
   Every pass of the main loop still calls JavaScript: `run_hardware_timers` (the PIT, RTC, HPET, ACPI timer and the
   devices' timers), `microtick` for the clock, and port I/O to devices written in JavaScript. Move the PIT, RTC, HPET
   and ACPI PM timer to Rust, read the clock without a call per check (`performance.now` once per slice), and run the
   timer pass in Rust, so a slice leaves WebAssembly only for devices that need JavaScript (disks, network, screen).
   Measure with the micro benchmarks (task 6's harness) and `tools/v86-bench`.
   - ✅ Measured (2026-11-04, a profile of Alpine's boot and the four workloads): JavaScript is **1.2 %** of the time
     (the main loop calls it twice per 100,000 instructions), so moving the timers to Rust gains at most about 1 %.
     The switch that costs is between the main module and compiled code: 406 M entries into compiled blocks (about 40
     instructions each), 89 % of the exits leave for another page, and `main_loop` itself is 11 % of the time (about
     30 ns per round trip: an indirect call into another instance, registers loaded and stored at each end). Calls
     from compiled code into the main module (helpers) cost the same way: see task 6's SSE work.
   - ✅ Block chaining re-measured on the user's machine (bench7, `SCALE=4`): slower (loop +7.8 % against +6.2 %
     without it, against upstream); stays off. A page change costs about 8 ns here (micro `page_hop`: the same loop
     on one page takes a quarter of the time); upstream pays the same.
   - ✅ The generated code against upstream's (`DUMP_WASM`, wasm2wat): the same apart from the inline indirect-jump
     lookup and the loop limit, which was loaded from memory on every back edge (`a8ada50f`: a constant now; a tight
     loop +10.5 % -> +2.8 %).
   - ⬜ The CPUID features we report send the guest down other paths: 70,000 monitor/mwait (mwait is a no-op, so
     Linux's idle loop spins), 1.7 M stac/clac (SMAP; each ends a compiled block), 25 M SHA-NI instructions
     (sha256sum; each a call into the interpreter). `set_jit_config(62, bits)` hides groups; bench8 sent to measure
     them. Then: compile the 0F 38 / 0F 3A instructions (SHA, pshufb, palignr, pclmulqdq) instead of interpreting
     them, mwait as hlt when interrupts are on, the rdtsc clock read and the JavaScript devices' port I/O.
   - ✅ The indirect-jump lookup in a function of the module (`8c2cfe12`): in the main function it slowed every
     loop of the module on the user's CPU (code16 +96 %, segment +13 %); through upstream's call it is slow itself.
   - ✅ Modules move only the registers they use (`9727e77e`): page_hop -11 %, call_pages -13 % against upstream here.
   - ✅ bench11 on the user's machine (2026-11-05, `REPEAT=50`, 5 rounds, medians against upstream): nothing slower
     beyond noise (worst: spinlock +4.1 %, smc +3.2 %, bitops +3.2 %). Faster: unaligned -56.5 %, pagewalk -42.7 %,
     page_hop -35.9 %, tlb4k -19.9 %, cpuid -18.9 %, indirect -16.4 %, pagefault -16.2 %, scalar_fp -15.9 %, sysenter
     -12.3 %, call_pages -9.9 %, call_near -9.8 %, call_deep -9.3 %, sse -8.9 %, call_far -8.3 %, pit -7.1 %.
     `ours11-allregs` (every register moved at each module boundary) loses most of it: page_hop +1.1 %, call_pages
     -6.8 %, spinlock +14.2 %, interrupt +5.3 %; moving only the registers a module uses stays.
   - ✅ The dispatcher's own share (2026-11-05): its hot path is about 15 loads and the call; nothing left to cut
     there. Fewer round trips need bigger modules, and those cost compile time: `set_jit_config(1, 4)` and `(1, 8)`
     halve page_hop but log in 3 % and 18 % slower.
   - ✅ 0F 38 / 0F 3A (SSSE3, SSE4, SHA, AES-NI, crc32, movbe) no longer end a compiled block: the module calls the
     interpreter's function and leaves only on an exception (`jit_instr_0F38`). `run.mjs 32 jit`: 0 forms differ;
     Alpine boots. ⬜ Measure with programs that use them (glibc's SSSE3/SSE4 string functions, sha256 with SHA-NI).
4. ✅ **The lazy-compile cost** (measured 2026-11-04; Alpine x86_64 boot to login and the four workloads,
   `ARCH=x86_64 JIT64_STATS=1 node tools/v86-bench/run.mjs --child <build>`, `--trace-wasm-compilation-times`).
   - The main thread's Liftoff compiles: 3,633 functions, 45 MB of WebAssembly, **1.0 s** in a 95 s boot (about 1 %,
     the main module's functions included), not 1-3 s. TurboFan tiers the hot ones up in background threads: 2,371
     functions, **52 s of CPU** (no main-thread time; costs on machines with few cores).
   - jit64 generates 48 MB per boot: memory accesses 19 MB (inline TLB checks), flags 6 MB; 3,207 modules, a third
     of them invalidated (pages freed and reused). Smaller code costs speed: memory accesses out of line in the
     module (`set_jit_config(63, 2)`) 39.6 MB but login 103 s instead of 75 s; a shared retry exit (`64`) only 3 %
     smaller. A page cannot ask V8 for eager compilation (only `--no-wasm-lazy-compilation` does). Closed: nothing
     to gain worth the speed; revisit if compiled code gets much larger.
5. ⬜ **v64 parity on x86.** See "Plan: v64 parity" (devices, firmware, memory above 4 GiB, disk formats and
   persistence, the VM manager). The ARM half of v64 parity is task 8.
6. ⬜ **Speed ideas from copy/v86#924** (copy's comment of 2023-09-19). Profile first as copy suggests: the Firefox
   profiler (https://profiler.firefox.com/docs/), `make debug-with-profiler` (stats at the bottom of debug.html), the
   generated wasm and x86 code (`docs/profiling.md`).
   - ✅ a. Dead flags in the 32-bit JIT (2026-11-16): a pass over each basic block (`flags_dead_after`, `flag_effect`)
     finds add/sub/cmp/and/or/xor/test whose flags the next such instruction overwrites before a read; the 32-bit
     add/sub/bitwise emitters and cmp/test of any size then store nothing. Unknown instructions, block ends and other
     memory instructions count as reads; plain loads, stores, push and pop do not (`set_jit_config(19, 0)` makes them
     reads: the frame of an exception they raise would hold older arithmetic flags, as jit64 already accepts).
     Alpine x86 boot: 334 M of 1,305 M flag stores left out; login -2.5 % (median of 4 rounds, -5.5 % to +0.1 %);
     with movzx/movsx and mov to/from a fixed address as neutral: 356 M, login -3.0 % (faster in every round, -5.9 %
     to -0.8 %);
     registers only (19 = 0): 245 M left out, no measurable change. `set_jit_config(18, 0)` turns it off.
     Tests: `tests/x64/jit/19_flag_elision_32.asm`, `run.mjs 32 jit` 0 forms differ. cmp+jcc fusing was there.
     Across the basic blocks of a module (`flags_live_out`, a fixpoint over the blocks; `set_jit_config(20, 0)` turns
     it off): flags at a block's end are dead when every successor in the module overwrites them first; 395 M of
     1,305 M left out. Test: `tests/x64/jit/20_flag_elision_blocks.asm`. Login -1.1 % against block-local elision
     (median of 6 rounds, -4.8 % to +4.7 %: within the noise).
     A cmp/test/bitwise/add/sub right before a block's jcc, its flags dead after the jump, stores nothing when the
     jump computes its condition from registers (`codegen::condition_from_locals`; `set_jit_config(23, 0)` turns it
     off): 456 M of 1,305 M left out; login -0.9 % (5 rounds, -2.7 % to +1.2 %). Test: `21_flag_elision_jcc.asm`.
   - ✅ jit64's dispatcher measured (2026-11-17): an Alpine x86_64 boot calls try_run_block 18 M times; 13 M run a
     ready slot, 7.6 M of those after the slot's epoch changed (a MOV CR3 steps the user epoch, about 33 K times), so
     the slot checks its page again (a page walk: probe_fetch does not fill the tlb). A per-epoch cache of those
     probes did not change the boot (+1.0 %, within the noise); reverted. The hot path is cheap: 10 M calls and
     returns across pages take 0.35 s (`tests/x64/manual/bench_dispatch.asm`). Counters: tools/profile for x86_64
     ("dispatch: ..."). Then (option 2): per call run about 22 ns, try_run_block 74 ns, call_block 126 ns (18 M, 18 M
     and 12.6 M calls), against 17 ns per entry in the micro benchmark: the boot's slots (65536 x 48 bytes, hashed
     apart) and 3,126 modules miss the caches. The rest is small: revalidations 0.19 s, first visits 0.9 s (refill_slot
     0.5 s), counting slots 1.6 s with the interpreter they run. jit64's chaining (tail calls between modules,
     `set_jit_config(56, 0)` off) is what keeps the entries few: off, 197 M entries instead of 12.6 M and login
     +5.3 % (every round), unlike the 32-bit JIT's chaining (+6.7 %). Possible later: a smaller slot table (less
     than 1 %).
   - ✅ 2026-11-17, 32-bit JIT on buildroot (i686) workloads (`tools/profile`, rounds against the build before):
     rol/ror inline (sha256 -9 to -11 %); the last 15 bytes of a page compiled when the instruction ends before
     the page's last byte (boot -4.3 %, shell loop -5.7 %, sha256 -7.2 %; Alpine -0.9 %); pages with code
     recompiled after 50 K heat instead of 200 K (boot -1.6 %, loop -2.1 %); up to 4 modules compiled at once
     (boot -6.3 %, loop -5.3 %); more flag elision (inc/dec, shifts; memory-operand ALU kills flags: noise).
     Against `Vibe-Claude` on the host clock (`bench.mjs`, 3 rounds): sha256 -48 %, md5 -20 %, gzip -7 %, boot,
     shell loop and forks about -3 %. Also: the guest sampler of `--guest-map` was mostly measuring IRQ stubs
     (fixed: eip from the core's timer pass). Not better: a lower first-compile threshold (100 K, 50 K), 8
     modules at once.
   - ✅ 2026-11-18 instructions crossing a page compiled at the end of their block (plain ones from an allowlist,
     jcc/jmp rel; their bytes in the next page compared through the TLB before they run): gzip -4.4 %, shell loop
     -1.7 % (noise).
   - ✅ 2026-11-18 interpreter: read_imm inlined, flat segment bases without loads, modrm_resolve inlined, the TLB
     fast path of compiled code for safe_read/safe_write/safe_read_write 8/16/32. JIT off (the interpreter alone):
     buildroot boot -24 %, faster in every round. With the JIT: within noise (Alpine +1.7 %, buildroot -3.5 %).
     Not better: going on interpreting across jumps in a page instead of returning to the dispatcher; the 24 modrm
     arms as one compact function (noise; inlined everywhere +2 MB of wasm). Next for the interpreter: decoded
     instructions cached per page (a larger change).
   - ✅ 2026-11-18 calls that cross (`call rel32`: the pushed return address is in the next page,
     `codegen::gen_get_real_eip`) and blocks that start at a crossing instruction (a jump's target, a call's return).
     Buildroot shell loop -2 % (noise). Test `tests/x64/jit/28_crossing_call`.
   - ✅ 2026-11-18 dispatch (12 % of the shell loop) looked at again: its hot path is the tlb_code lookup, the state
     check and the indirect call; the profiler-only branches compile out. Nothing cheap left; fewer round trips
     need the measured-and-lost options (chaining +6.7 %, nested calls +5.9 %, bigger modules). Removed a leftover
     IRQ debug log from the interrupt path.
   - ✅ 2026-11-18 interpreter phase 2: decoded instructions cached per physical page (`cpu/decoded.rs`, the
     handlers generated from the interpreter's arms by `gen/generate_decoded.js`: 354 opcodes); a page is decoded
     after 32 interpreted runs (`set_jit_config(73, n)`; 72 turns it off); writes reach it through jit_dirty_page.
     JIT off: buildroot boot -19 %; with the JIT: -2 to -4 % (noise). Lost: handlers as function pointers (an
     indirect call per instruction, +13 %); decoding on the first run (+6 % with the JIT: cold code). Test
     `tests/x64/jit/27_decoded_cache_smc`; nasm tests 15,659/15,659 with every page decoded.
   - ⬜ For later (2026-11-17): measure the experiments that lost in V8 in Firefox (SpiderMonkey): chaining with tail
     calls (`set_jit_config(17, 1)`, +6.7 % in V8), nested calls (`(21, 1)`, +5.9 %), bigger modules
     (`(1, 4)`, `(1, 8)`). Their cost in V8 was the call between generated modules; another engine may make it
     cheaper. tools/profile runs in Node only: needs a page-based harness (or the browser tests) for Firefox.
   - ✅ The JIT's per-page entry points in a bitmap instead of a hash set (2026-11-17): every interpreted run notes
     one, and SipHash cost 0.5 s of a boot (hotness bookkeeping 2.0 s -> 1.5 s inclusive in the profile).
   - ✅ b. call/ret as wasm calls, measured (2026-11-17), off by default: a call out of a module (32-bit JIT) calls
     the callee's module (`codegen::gen_nested_call`, `set_jit_config(21, 1)`; depth at most 16; the callee's
     instructions count for the caller's loop limit) and goes on at the return address when the callee returns.
     Alpine boot: 58 M nested calls, the caller goes on after 43 M of them (each two passes through the dispatcher
     saved), and still +5.9 % (+4.5 % with the code in the main function): in V8 a call from one generated module into
     another costs about 85 ns, more than the dispatcher's round trips. As chaining (+6.7 %). Counters:
     `set_jit_config(22, 1)`, `get_jit_config(32)` / `(33)`, shown by tools/profile for x86. Worth measuring in other
     engines (Firefox).
     (was: ⬜ b. Function boundaries instead of one big br_table; call/ret as wasm calls. jit64 has one function per page;)
     call/ret still return to Rust; the 32-bit JIT is as upstream.
   - ⬜ c. VGA memory writes through the memory fast path (copy/v86#301).
   - ⬜ d. The boot CPU in a Web Worker (copy/v86#534, #219); the cores after the first already run in workers.
   - ⬜ e. Stack accesses: translate ESP to physical once per block when the access size is known.
   - ✅ f. Micro benchmarks (`tools/v86-bench/micro`, 33 benchmarks, no OS) and whole-system runs (`tools/v86-bench`);
     packages with one improvement taken out per build. The user's machine (low noise), 2026-11-04, ours against
     upstream: unaligned -56 %, pagewalk -43 %, tlb4k -17 %, indirect -13 %, call_deep -10 %, sysenter -10 %, call_far
     -9 %; slower: sse +34 %, spinlock +28 %, scalar_fp +19 % (before its fma fix), rep_small +8.5 %, interrupt +6 %.
     Whole system: shell loop +5.8 %, login +2.5 %. Taken out: the dispatcher fixes cost +42 % on the loop without
     them, the inline lookup -10 points on indirect, the SSE fast paths -41 points on scalar_fp.
     - ✅ Inline indirect-jump lookup (`20b72004`); ✅ dispatcher inlined again (`6721d285`, `7d89c947`); ✅ SSE fast
       paths (`684914a5`, `2fe2b6d6`); ✅ chaining with tail calls: slower, off; ✅ bigger modules: no gain.
     - ✅ SSE inline with wasm SIMD (`2e5fec9b`): the bitwise and integer packed instructions are one SIMD
       instruction; addps/subps/mulps and the scalar add/sub/mul the operation and a cheap bit check, the helper only
       when a lane needs it; cvtsi2sd, cvttsd2si inline. The call from compiled code into the main module was the
       cost (a trivial helper like xorps took as long as upstream's whole addsd). Here: sse +45 % -> +8 %,
       scalar_fp +127 % -> +48 % (the micro benchmarks' values stay exact, so the inexact test runs every time;
       with the flag set, as in real programs: sse -4 %, scalar_fp +5 %). `tests/x64/js/sse_fast_paths.js` checks
       45 forms against the host CPU bit for bit and found three old flag bugs (sums with far apart exponents,
       underflowing double products, conversions without flags), fixed.
     - ✅ bench11 (task 3): sse -8.9 %, scalar_fp -15.9 %, rep_small -4.9 %, interrupt +0.3 %, spinlock +4.1 %
       against upstream (were +34 %, +19 %, +8.5 %, +6 %, +28 %).
     - ✅ jit64: imul, adc and sbb whose flags are dead compile inline (2026-11-16); they were 40 M of the 108 M helper
       calls of an Alpine x86_64 boot (`jit64_alu_ops_addr`: the helper's counts per operation). Micro
       (`tests/x64/manual/bench_alu.asm`, 30 M iterations): 1.44 s -> 0.34-0.45 s; Alpine x86_64 login -3.3 % (median of
       4 rounds, within the noise). Test: `tests/x64/jit/18_dead_flag_alu.asm`. Tried and dropped: a cheap hasher for the
       32-bit JIT's entry sets (no change), chaining (+6.7 %) and a lower JIT threshold (+3.8 % at 50K) re-measured.
       Known deviation (old, by design: `FLAGS_ACROSS_ACCESSES`): an ALU instruction with a memory operand that faults
       in compiled code shows the flags from before the previous flag-setting instruction in its exception frame
       (that one's flags were dead); the retried instruction overwrites them all, so only a handler that reads the
       frame's arithmetic flags sees it. Adding memory -> also memory destinations with live flags inline.
     - ⬜ Next: spinlock, smc and bitops (+3 to 4 %, near noise); more SSE inline (movaps/movdqa, comparisons, shuffles, the remaining conversions, divs/sqrt).
7. ⬜ **virtio-gpu, the rest.**
   - ⬜ a. The ARM machine through `new V86({ cpu_type: "arm64", graphics_adapter: "virtio_gpu" })` (today only
     `examples/alpine-arm64.html?gpu=1`).
   - ⬜ b. virgl 3D on arm64 (host visible memory as device memory on the ARM bus).
   - ⬜ c. Venus (Vulkan) through v64's gfxstream path (`docs/gfxstream-plan.md` there).
   - It stays optional: without WebGPU the device is 2D, and without the option nothing changes.
8. ⬜ **ARM: PCIe, then Android.** Wire `src/arm/virt/pcie.js` in (`virtio_transport: "pci"`), boot Alpine on
   virtio-blk-pci by direct kernel boot and through UEFI (`make a64-boot-tests`), virtio-gpu-pci; then the rest of
   v64's ARM devices and Android, see "Plan: Android".
9. ⬜ **Apple: Darwin up through Mac OS X 10.14 Mojave on x86; the iPhone 4 on ARM.** See "Plan: Apple".
10. ⬜ **Buildroot: an x86_64 build and multicore** (`tools/buildroot/build.sh`): a 64-bit kernel and userland next to
   the 32-bit one; ACPI, SMP with the local and I/O APIC, HPET and TSC; the matching v86 options in the run
   instructions (`acpi`, `cpu_cores`, `cpu_type: "x86_64"`, the worker build). Check: `nproc` shows the cores.
11. ⬜ **The JavaScript devices in Rust** (added 2026-11-05). About 98,000 lines of device and machine code in
   `src/` (`cpu.js`, IDE, floppy, VGA, NE2000, virtio, SB16, HDA, USB, PS/2, the graphics adapters) become Rust in
   the wasm module; `src/browser/` (13,000 lines: DOM, canvas, WebGPU, Web Audio, fetch, WebSocket, files) stays
   JavaScript, since only JavaScript reaches those APIs. Expect: task 3 measured JavaScript at 1.2 % of the time,
   so the speed comes from the hot paths (port I/O and MMIO from compiled code, timers, interrupts), not the line
   count; the rest is for one language and fewer boundaries (snapshots, workers).
   - a. The boundary first: one Rust device trait (port and MMIO handlers, a timer callback, save/restore state),
     a table of devices in Rust that the I/O dispatch calls without leaving wasm, and a small import set for what
     must stay in JavaScript (a frame ready, audio samples, a network packet, a disk block request). Every device
     moves behind this one at a time, each build passing the tests before the next.
   - b. Timers and the clock (task 3's item): PIT, RTC/CMOS, HPET, ACPI PM timer, `run_hardware_timers` in Rust;
     `performance.now` once per slice.
   - c. The hot devices: PS/2, the serial UART, DMA, the PCI configuration space, IDE/ATAPI's register file (the
     data comes asynchronously from JavaScript buffers), NE2000 and virtio's rings (packets handed to JavaScript).
   - d. VGA and the graphics adapters' register and memory paths in Rust (task 6c's VGA memory writes), the drawing
     to canvas and WebGPU stays JavaScript and reads the framebuffer from wasm memory.
   - e. Sound (SB16, HDA, the AC97 family) and USB (UHCI/EHCI/xHCI): emulation in Rust, sample output stays in
     JavaScript.
   - f. The large protocol tables (`venus_protocol.js`, `gfxstream_protocol.js`, `svga_constants.js`): generated
     code, move only with the device that uses them; the WebGPU side stays JavaScript.
   - g. `cpu.js` last: machine setup, memory map, snapshots; `starter.js`'s API (`new V86({...})`) unchanged.
   - Check per step: `make all`, the boot tests (`tests/full/run.js`, `tests/x64/run.js`, `tests/uefi.mjs`,
     `tests/a64/boot.mjs`, `tests/virtio_gpu.mjs`), snapshots from the step before restore, and the micro benchmarks
     (`port`, `pit`, `interrupt`, `rdtsc`) against the JavaScript version. Same rule for ARM (`src/arm/`) after x86.

## Fixed 2026-11-18: hang at "Run /init" (the user's buildroot no-GUI image, learncode.nekoweb.org)

A block of only an instruction that crosses into the next page (allowed since the crossing-call change) whose
check of the next page's bytes failed (that page not in the TLB) returned without running anything; the
dispatcher called it again at the same eip, forever: the tab froze (Firefox and Chrome). Now the dispatcher runs
the instruction interpreted when a compiled run made no progress (`cycle_internal`). The user's image boots to its
prompt (5 of 5 on v86.wasm, 2 of 2 on v86-fallback.wasm; `set_jit_config(71, 0)` had made it boot too). No small
test reproduces it (the block, its entry and a TLB miss of only the next page together); the image is the check.

## Profile (2026-11-18, rust c3368cc): where the time goes

Buildroot boot + the kit's five workloads, host clock (`--clock real`; the virtual clock hangs on this sequence),
22.3 s CPU, 11.25 G guest instructions (99.3 % run compiled, 84 % in user space).

| phase | CPU s | compiled code | dispatch (main loop) | interpreter + rest of core | JIT codegen |
|---|---|---|---|---|---|
| boot | 3.16 | 1.16 | 0.36 | 0.97 | 0.27 |
| shell loop | 5.54 | 3.90 | 0.79 | 0.41 | 0.13 |
| md5 | 1.37 | 0.84 | 0.15 | 0.13 | 0.05 |
| sha256 | 2.84 | 2.26 | 0.31 | 0.10 | 0.01 |
| gzip | 6.13 | 5.68 | 0.10 | 0.14 | 0.02 |
| fork | 3.28 | 2.12 | 0.45 | 0.39 | 0.09 |
| all | 22.33 | 15.96 (71.5 %) | 2.15 (9.6 %) | 2.14 (9.6 %) | 0.56 (2.5 %) |

Per 1000 guest instructions (profiler counters): 460 memory accesses with the inline TLB check (307 reads, 136
writes, 17 read-modify-writes; slow paths ~0), 282 of them base register + offset (the stack); flags stored 128
(elided 216); conditions read from stored flags 23 (from locals 89); loop-safety checks 35; module entries 12.2
(an entry runs ~82 instructions), of which exits to another page 8.4; indirect jumps 9.1, 4.6 of them leaving the
module (no entry for the target). Guest side: the kernel's ChaCha (/dev/urandom, the gzip input) is 6 % of all
instructions; the boot's decompressor and initramfs unpacking 4.5 %.

## Round 3 (2026-11-26)

- ✅ #28 sub/add/and/or/xor (32-bit) whose flags only the next jcc reads compute its condition into a local
  (Instruction::Condition, as cmp/test): sub any condition but o/p, logic ops all but p, add e/ne/s/ns; memory and
  register destinations. Test `jit/31_alu_condition` (210 cases; each path broken in turn fails its own range).
  Measured neutral: kit within ±2 %; flags stored 127.7 -> 127.1 per 1000 instructions, jumps reading stored flags
  22.7 -> 22.7: the remaining stores come from other patterns (inc/dec count as flag readers: they keep CF).
- 2026-11-26 #27 exits back to the same page (3.8 per 1000 instructions, ~10 M over the kit): by the instruction
  that ended the run (profiler opstats, `jit_exits` in the report), mostly rep string instructions (rep movsb 3.5 M,
  rep stosb 0.9 M, rep movsd 0.9 M, repne scasb 0.7 M), then segment loads, faulting loads, lfence. A rep string
  instruction ended its block unconditionally; now (`rep_string`, set_jit_config 24) the block goes on when it
  finished in its call (eip still after it) and, for movs/stos, no compiled code was freed (CODE_INVALIDATIONS).
  Test `jit/32_rep_string` (fails with the invalidation check off). Measured: same core, on vs off, 6 rounds:
  sha256 -2.3 %, md5 -2.6 %, boot -1.7 % (all within noise); the kit against the build before shows sha256 +8 %
  in every round, which the on/off comparison puts on the build's code layout, not on the change.
  Note: tests/x64 run on v64 (rebuild v64-debug); a short loop may never reach the JIT threshold: check with
  `make build/v64-prof.wasm` and PROFILER_STATS=1 X64_TEST_WASM=build/v86-prof.wasm node tests/x64/worker.js <bin>
  (29-31 are compiled: 4-6 modules, 0.8 M compiled runs each; 32_rep_string needed N=200000).
- 2026-11-26 #26 page anchors (codegen::gen_access_anchor, set_jit_config 25). The generated code of gzip's
  hottest loop (`--dump-modules dir@mark` in tools/profile, wasm2wat from npm's wabt) is half inline TLB checks
  (968 in one module), gcc reloading `[esp]`, `[esp+4]` with esp unchanged. Now, per basic block, the first access at
  reg+disp (|disp| < 128, flat segment; also [reg]) keeps the TLB entry its check loaded as the register's anchor
  (0 when the register is within 128 bytes of its page's edge); later accesses through the unchanged register test
  only that entry (7 wasm instructions instead of 18, no load), the full check if it fails. Register writes are
  versioned in the wasm builder, the structure (blocks, else, loops, internal functions) by tokens; anchors drop
  at every basic block. In the gzip run 984 M of 2.84 G accesses test an anchor, 619 M create one. Test
  `jit/33_page_anchor` (paging, two pages at unrelated physical pages; fails with the version check or the edge
  window removed). Same core on vs off, 6 rounds, the whole kit sequence: -3.0 % (5 of 6 rounds faster; per
  workload loop -3.2 %, md5 -4.7 %, sha256 -6.7 %, gzip -4.5 %, fork -3.0 %, each within its rounds' noise);
  wasm +6.6 %.
- 2026-11-26 #29 loop safety: the check itself is a compare on a local and a br_if; each iteration also stored eip's
  low bits (load, and, or, store) for that exit only. Moved into the exit (set_jit_config 26): measured on vs off, 6
  rounds, +1.5 % to +3.8 % per workload, all within noise: no gain in V8 (the store is cheap; the if around the exit
  may cost as much). Off by default, the code kept for Firefox.
- 2026-11-26 #32 the profiler's virtual-clock hang on chained workloads no longer reproduces: the whole kit sequence
  (boot, loop, md5, sha256, gzip, fork) runs to its end on the virtual clock, profiled and timed (fork mark at
  31.95 s profiled). Probably fixed with the no-progress fallback of 2026-11-18 (a crossing-only block whose guard
  failed was called forever; the same hang as the user's image at "Run /init"). The virtual clock is usable again
  for A/B runs of the kit's sequence.
- 2026-11-26 #30 the boot's interpreter time (jit_run_interpreted 0.79 s of a 3.6 s profiled boot, 57 M of 636 M
  instructions interpreted): by address (profiler `interp_addrs`, now sorted by steps; `--watch-page`, `--dump-mem` in
  tools/profile), the largest are the kernel's inflate_fast unpacking the initramfs (c126fbec, 7 M steps in 1577
  runs), the decompressor before paging (1ed7xxx, 100 k-step runs) and cold init code. The hot pages are compiled
  early but then wait: while the kernel's init runs, all 4 compile slots (MAX_COMPILING) stay full for up to ~10 M
  instructions at a time, the hot page's heat climbing to 700 k+ meanwhile. Not better: 16 compile slots (boot
  +6.5 %, noise), threshold 100 k instead of 200 k (+5.0 %, noise; 117 modules instead of 92). The engine's compile
  throughput is the limit; nothing cheap left here.
- 2026-11-26 #31 nested calls in Firefox: Firefox 161 headless runs the kit (tools/bench-kit: bench.html with
  `builds=new,new%2321=1`, `auto`, `report=/log`; serve.mjs collects the lines). 4 rounds, the same core:
  nested calls (21=1): boot -0.9 %, shell loop -8.2 % (every round), md5 -9.5 %, sha256 +7.3 %, gzip -2.2 %,
  fork +2.7 % (every round): about -4 % of the whole sequence. Page anchors off (25=0) in Firefox: sha256 +12.4 %
  (every round), the rest within noise: anchors help there too. In V8 nested calls make 8.7 M calls on sha256 +
  fork, 71 % of which the caller goes on after; fork +5.6 % (every round). The depth limit (new set_jit_config 27:
  1, 4, 16) changes nothing measurable: the fork loss is not deep nesting. Left off by default (V8 loses); a page
  could turn it on for Firefox (`set_jit_config(21, 1)` when navigator.userAgent has "Firefox").
- 2026-11-26 #35 a priority lane for hot pages (heat >= 4x the threshold: 2 compile slots beyond the 4): the boot
  interprets 42.5-52.6 M instructions either way (3 runs each, profiler counter; wall time +2.0 %, noise of
  +-20 %). Reverted: the engine's compile throughput is the limit, as for 16 slots.
- 2026-11-26 #33 page anchors for push/pop (set_jit_config 29): esp's anchor follows push, pop and stack adjustments
  with the offset esp moved by. Test `jit/33_page_anchor` (40 pushes across a page, checked at the physical pages;
  fails with the offset not kept; the test needed values that change per iteration and its data off the code page).
  6 rounds on vs off: +3.6 % to +8.1 % per workload (each within noise, all slower). Off by default.
- 2026-11-26 #34 nested calls' fork loss: every nested call the caller could not go on after was one whose callee
  left its page other than by returning (new counter: none needed the dispatcher). A per-site skip after 4 misses
  (set_jit_config 30, on when nested calls are) helps the shell loop but not fork. Firefox, 4 rounds against
  nested calls off: with the skip shell loop -17.3 % (every round), md5 -3.3 %, sha256 +2.7 %, gzip +0.1 %,
  fork +8.4 %; without it shell loop -12.4 %, fork +8.1 %. V8, 5 rounds: both slower everywhere (skip: loop +5.5 %,
  sha256 +5.4 %, fork +4.6 %). The fork loss is not the failed attempts; nested calls stay off by default, and are
  worth turning on for Firefox (set_jit_config(21, 1)) when the guest runs shell-style code.
- 2026-11-26 #36 site files and kit refreshed with 9077eb3 (the fallback core boots too). Kit, 5 rounds, original
  (b1aaf25) against rust: boot -8.1 %, shell loop -6.1 %, md5 -16.7 %, sha256 -68.2 %, gzip -16.8 %, fork -12.9 %
  (the round before: -13.6, -8.1, -25.4, -65.0, -12.2, -4.8 %; this machine's speed varies between sessions).
- 2026-11-26 #37 smaller modules for the boot: not worth it. The boot's 89 modules (7.6 MB) take 21.7 ms from
  codegen_finalize to codegen_finalize_finished (median; p90 81 ms, max 177 ms), the guest running ~1 M
  instructions meanwhile (p90 12 M); the latency does not follow the size (the three largest, 205-266 KB: 14, 25,
  64 ms): it is the engine's scheduling, not compile work. The code is ~28 % i32.const and half TLB checks; a
  smaller encoding would not shorten the wait.
- 2026-11-26 the shell loop now (100 000 iterations after the boot, profiled): compiled code 5.24 s, main loop and
  dispatch 1.05 s (~48 ns per module entry at ~12 entries per 1000 instructions), interpreter 0.86 s (the first
  run's warm-up), JIT codegen 0.21 s. Fewer entries is the lever left; chaining (17), bigger modules (1=4) and
  nested calls (21) were each measured before: neutral in V8, nested calls -17 % in Firefox.

## Next round of speedups (2026-11-18, branch `Vibe-Claude-rust`)

Numbers from the last profile (buildroot boot and shell loop) and the kit (rust against original: boot -7 %, shell
loop -11 %, md5 -23 %, sha256 -66 %, gzip -11 %, fork +2 %).

1. ✅ 2026-11-18 What the shell loop interprets: in steady state under 1 % of its instructions (profiler export
   `interp_addrs`: the interpreted entry addresses; the top one a crossing instruction that is a jump target, run
   once per iteration, its page not hot enough to recompile). The ~20 % of the profile is the first run's warm-up.
   Not better: heat for every interpreted run on top of its instructions (+10 per run: loop +2.5 %, +40: +9 %).
2. ✅ 2026-11-18 measured, not extended (profiler counters in `interp_opcodes`, entries 1024-1027): buildroot's
   boot interprets 48 M instructions, 89 % from the decoded cache, 8 % on pages not decoded yet, 1.9 % not
   cacheable (prefixes), 0.8 % 16-bit; FreeDOS's 6 M are 86 % 16-bit but under 0.1 s. Prefixed or 16-bit decoding
   would gain at most a few percent of the interpreter's share.
3. ✅ 2026-11-18 JIT code generation: the analysis's and code generator's maps and sets hash with
   `page::FastHasher` (FxHash's step) instead of SipHash with a random seed: generating code 0.21-0.28 s ->
   0.20-0.21 s of a buildroot boot, the core 30 KB smaller. What is left is spread thin (no function above 1 %).
4. ✅ 2026-11-18 The fork workload is not slower: on the virtual clock (4 rounds) 500 forks take 3.45 s against
   3.55 s on `Vibe-Claude` (-3 %, noisy; the kit's +2 % was noise). Its time: compiled code 54 %, interpreter 18 %
   (cold kernel paths of exec), dispatch 13 %; nothing particular to fork stands out.
5. ✅ 2026-11-18 Compiled code of gzip's hot loop (longest_match: byte loads and `cmp m8, r8; jne`): a cmp whose
   flags only the next jcc reads computes the jump's condition into a local at the cmp (`Instruction::Condition`;
   any size, memory operands), instead of storing the lazy flags and reloading them. Kit, 5 rounds against the
   build before: md5 -3.9 %, gzip -2.5 %, sha256 -0.6 %, fork faster in 4 of 5 rounds. Test `jit/29_cmp_condition`.
   The same for `test` (CF and OF clear: every condition from the result's sign and zero; test `jit/30_test_condition`):
   within noise on the kit (md5 -4.1 %, gzip -1.8 %, sha256 +4.7 %).
6. ⬜ The experiments lost in V8 (chaining, nested calls, bigger modules) measured in Firefox: no Firefox in this
   environment; the kit's `bench.html` runs the workloads in any browser with switches for the three (checked in
   headless Chromium: nested calls on, shell loop +6.5 %, fork +27 %, as in Node). The user's Firefox 160 (Windows,
   3 rounds, no experiments), rust against original, faster in every round: boot -10.2 %, shell loop -8.9 %, md5
   -28.3 %, sha256 -58.3 %, gzip -12.4 %, fork -7.4 %. One experiment at a time (rust, medians of 3; two baseline runs:
   shell loop 9.00/9.02, md5 0.59/0.61, sha256 1.54/1.28 (it flips between ~1.3 and ~1.55 s: one mode per boot),
   gzip 2.86/2.88, fork 1.51/1.54): chaining neutral (9.10, 0.61, 1.31, 2.88, 1.54); bigger modules neutral (8.89,
   0.63, 1.28, 2.89, 1.50); nested calls shell loop 8.40 (-7 %, every round) but fork 1.61 (+5 %), the rest the
   same. In Chrome nested calls lost on both (+6.5 %, +27 %). Not switched on: next, find what nested calls cost
   in fork (kernel paths, deep call chains) before a Firefox-only default.
7. ✅ 2026-11-18 Kit refreshed (rust at c18db79), 5 rounds against original: boot -13.6 %, shell loop -8.1 %, md5
   -25.4 %, sha256 -65.0 %, gzip -12.2 %, fork -4.8 %.

## Plan: the Rust port (branch `Vibe-Claude-rust`)

**Views of the module's memory**: the core's heap grows the WebAssembly memory after the devices are made (the
JIT's hash maps), and growing detaches every typed array JavaScript holds on the old buffer. A device in Rust is
reached from JavaScript through views made at each use, or kept through `view()` (src/lib.js), which makes a
fresh one on every access. (PCI's first version kept plain arrays: SeaBIOS saw no host bridge.)

Task 11, device by device. Each device moves to `src/rust/cpu/<name>.rs` with its state in a `#[repr(C)]` struct;
the JavaScript file shrinks to a shim (snapshot format, bus messages, the ports when they are reached through
JavaScript: 16-bit accesses, machines with more cores). The core's port dispatch (`io_port_read8` / `write8` in
`cpu.rs`) asks the Rust devices first; `pit::run_hardware_timers` runs their timers and calls JavaScript's only
when due. Check per device: Alpine boots on both cores, a serial login, `tools/profile` A/B against `Vibe-Claude`
(`--wasm main=...@lib --wasm rust=...`), a snapshot taken mid-boot restores, `tests/x64/run.js`.

| Device | JavaScript | Rust | State |
|---|---|---|---|
| PIT (8254) | `pit.js` 359 -> 119 | `pit.rs` | ✅ (on `Vibe-Claude` too) |
| RTC / CMOS | `rtc.js` 424 -> 160 | `rtc.rs` | ✅ 2026-11-14 |
| Serial ports (16550) | `uart.js` 457 -> 150 | `uart.rs` | ✅ 2026-11-14 (output buffered in the core, taken after each slice) |
| ACPI PM block, GPE, PM timer | `acpi.js` 273 -> 176 | `acpi.rs` | ✅ 2026-11-14 (the PCI function and the hotplug registers stay in the shim); the timer pass of the main loop calls JavaScript only for plugin timers |
| PS/2 controller, keyboard, mouse | `ps2.js` 901 -> 205 | `ps2.rs` | ✅ 2026-11-14 |
| DMA registers | `dma.js` 430 -> 235 | `dma.rs` | ✅ 2026-11-14 (transfers stay with JavaScript's buffers) |
| PCI configuration spaces, 0xCF8/0xCFC | `pci.js` 724 (kept: BARs, ROM, PAM, hooks, IRQ routing, Q35) | `pci.rs` | ✅ 2026-11-15; the guest's device list matches `Vibe-Claude` on i440FX and Q35 |
| IDE task file (status, error, count, LBA, device, features, drive selection), device control, bus master registers | `ide.js` (accessors) | `ide.rs` | ✅ 2026-11-15; data reads and writes in blocks (`io_port_read_block`, `io_port_write_block`) |
| IDE drives: every ATA command, ATAPI packet commands, the data port, bus master DMA, identify data | `ide.js` 3044 -> 920 (images through `ide_read`/`ide_write`, CMOS geometry, insert/eject, snapshots) | `ide.rs` | ✅ 2026-11-17; cdrom-insert-eject, iso9660, state, reset; Alpine x86 from CD; buildroot DMA write/read 3 MB |
| VGA planar memory and host interface (0xA0000-0xBFFFF: read modes, latches, write modes, chain 4, odd/even, plane masks) | `vga.js` (views, accessors, `sync_from_core`) | `vga_legacy.rs` | ✅ 2026-11-15; text cells and graphics ranges marked in the core, drawn after each slice. The register ports (0x3C0-0x3DF, VBE) and drawing stay in `vga.js` |
| VGA drawing (planes to palette indices, indices to RGBA, the 256 colour VBE fill) | `vga.js` (`screen_fill_buffer` calls it) | `vga_legacy.rs` | ✅ 2026-11-15; 0.52 ms a frame against 2.03 ms (TempleOS 640x480x16); TempleOS with 60 frames a second -16.3 % against Vibe-Claude, faster in every round. Every pixel as the JavaScript reference (`tools/profile/vga_reference.mjs`, `--check-draw`) in modes 13h, 04h, 06h, 0Dh, 12h, VBE 0x101 (`tests/devices/vga_modes.asm`) and TempleOS |
| VGA register ports (attribute controller, sequencer, graphics controller, DAC and palette, CRT controller, status) | `vga.js` (accessors; it keeps the writes that change size, layout, mode or font) | `vga_legacy.rs` | ✅ 2026-11-15; redraws and cursor moves are events for `sync_from_core`. Planes, palettes and registers as Vibe-Claude in every mode of `tests/devices/vga_modes.asm`; Alpine's text screen at ten points; TempleOS pixel check; calls into JavaScript per boot 31,569 -> 20,453 |
| NE2000 (first card: registers, buffer memory, remote DMA) | `ne2k.js` (accessors) | `ne2k.rs` | ✅ 2026-11-15; i440FX interrupt routing in `pci.rs`; on Q35 the card runs in JavaScript. 2026-11-17: transmit and receive (filter, ring, header) too; fetch_network passes |
| Floppy controller (registers, all commands, drive geometry and heads) | `floppy.js` 1515 -> 670 (images, snapshots) | `floppy.rs` | ✅ 2026-11-15; 2026-11-17 the DMA transfers too (`floppy_io`); FreeDOS boots, lists and writes the floppy as the original build. 2026-11-18: the READ/WRITE transfer starts in the command's port write again (waiting for the timer pass left the halted guest asleep until the next timer interrupt: 24 M instructions and 12 s of guest time to the prompt, now 10 M as `Vibe-Claude`) |
| Virtio split virtqueues (descriptor chains with indirect tables, available and used rings, interrupt decision) | `virtio.js` (queue state, transport capabilities, devices) | `virtio.rs` | ✅ 2026-11-15; one call per queue operation instead of five per descriptor. The PCI transport's capability registers and the device models (net, blk, rng, console, balloon, 9p, input, snd, gpu) stay JavaScript |
| USB UHCI controller (registers, root ports, the frame schedule of queue heads and TDs) | `usb/uhci.js` (devices, attach, snapshots; Q35 and EHCI's companions run it in JavaScript) | `uhci.rs` | ✅ 2026-11-15; one call per transaction to the JavaScript device (`usb_transaction`). tests/usb.mjs: tablet and stick enumerate, 4 MiB through the stick written and read back |
| USB xHCI controller (registers, ports, command and event rings, slots and contexts, transfer rings, the 1 ms retry timer) | `usb/xhci.js` (devices, attach, PCI function, snapshots in the old array format; Q35 runs it in JavaScript) | `xhci.rs` | ✅ 2026-11-15; the same `usb_transaction` call (port bit, data at a pointer into the module's memory). tests/usb.mjs xhci: tablet and stick, 4 MiB written and read back, snapshot save and restore mid-session |
| USB HID tablet with the USB device layer (address, configuration, endpoint 0's control transfers, standard requests, halts) | `usb/hid_tablet.js` CoreTablet (pointer, snapshots in the old format, transactions from controllers JavaScript runs) | `usb_tablet.rs` | ✅ 2026-11-15; the core's UHCI and xHCI ask it directly. Idle with the tablet open: JavaScript device calls per 10 s 1,250 → 0 (UHCI), 8,762 → 0 (xHCI); reports checked in the guest (/dev/hidraw0), snapshots on both |
| USB mass storage: the Bulk-Only data stage (read queue, the host's data for the image) | `usb/mass_storage.js` (control, CBW, SCSI, CSW, the async block backend, snapshots) | `usb_storage.rs` | ✅ 2026-11-15; the core's UHCI and xHCI move the data packets; JavaScript once per command and per 64 KiB piece. 4 MiB written and read back: JavaScript device calls 131,344 → 400 (UHCI), 8,464 → 400 (xHCI); snapshots on both |
| Graphics adapter bochs_vga on i440FX | `graphics_adapters/vga_core.js` stays for Q35 and inside vmware_svga / virtio-vga | the built-in VGA (`vga_legacy.rs`) | ✅ 2026-11-15; `graphics_adapter: "bochs_vga"` (vram_size kept) is v86's own VGA, the same device: Alpine boot 110,500 → 16,859 calls into JavaScript; bochs-drm binds, 1024x768x32. Snapshots of the plugin's VGA do not restore into it |
| virtio PCI transport (common configuration, notifications, ISR, queue state) | `virtio.js` (accessors; capability-BAR adapters and Q35 keep its own) | `virtio_pci.rs` | ✅ 2026-11-17; buildroot 9p, virtio_9p/console/balloon tests, snapshots |
| virtio device models: rng, blk, net, console, balloon, input, snd | their .js files keep the backends (image, network adapter, bus, speaker), the configuration and the API | `virtio_dev.rs`, `virtio_{rng,blk,net,console,balloon,input,snd}.rs` | ✅ 2026-11-17; fixes on the way: virtio-input's events never reached the driver (a missing `present()`), virtio-snd's timer was never registered. 9p's server and filesystem (`lib/9p.js`, `lib/filesystem.js`) are the host's storage and stay JavaScript, as virtio-gpu (a renderer bridge) |
| SB16 (DSP, mixer, DMA playback, MPU reset, FM ports) | `sb16.js` 1895 -> 196 (bus, unmask listener, snapshots) | `sb16.rs` | ✅ 2026-11-17; `tests/devices/sb16.js` same on old and new |
| HD Audio controller and codec (i440FX) | `hd_audio/controller.js` (PCI function, snapshots; Q35 runs its own) | `hda.rs` | ✅ 2026-11-17; `tests/devices/hd_audio.js` same on old and new; snapshot mid-stream |
| fw_cfg data port (0x511) | `cpu.js` makes the selected item | `fw_cfg.rs` | ✅ 2026-11-17 |
| VMware backdoor pointer (GETVERSION, absolute pointer, packet queue) | `vmware.js` (mouse events, clipboard, GETTIME) | `vmware.rs` | ✅ 2026-11-17; `tests/devices/vmware.js` same on old and new |
| vmware_svga, virtio-gpu (shared with ARM) | the GPU protocols | | ⬜ renderer bridges: stay JavaScript |
| Port table: which accesses a JavaScript device answers (`ports.rs`); port 0x92 | `io.js` keeps it in step | `ports.rs` | ✅ 2026-11-15: accesses nobody answers return the empty port's value in the core |
| Firmware MMIO: the VGA option ROM at 0xFEB00000, the BIOS alias at 0xFFF00000 | `cpu.js` load_bios (hands them over; registers the ranges) | `firmware_rom.rs` | ✅ 2026-11-18; calls into JavaScript per buildroot boot 10,052 -> 967 (port I/O 437, the timer pass 530) |
| Port and MMIO handler tables (`io.js`), machine setup and snapshots (`cpu.js`, `state.js`) | 3,800 | | stays: the tables hold the closures of the devices that stay JavaScript (renderers, 9p, network, images); setup builds those objects. What reaches JavaScript at run time is now firmware-time setup only |
| `src/browser/` (DOM, canvas, audio, network, files) | 13,000 | | stays JavaScript |

**Still JavaScript (2026-11-17)**, and why. Boot crossings into JavaScript on i686 buildroot to a shell: about 10,000,
all at firmware time (SeaBIOS reading the VGA option ROM through MMIO 9,089, PCI configuration writes 195, the rest
VGA and PS/2 setup): about 1 ms a boot, so none of this is on a hot path.
- PCI (`pci.js`): BAR moves, the option ROM, PAM, IRQ routing on Q35 and hooks call into JavaScript device objects
  (io.js port remapping, mmap ranges). Movable once those tables are the core's (next item).
- Port and MMIO handler tables (`io.js`) and machine setup (`cpu.js`, `state.js`): the tables hold JavaScript
  closures of the devices still in JavaScript; setup builds the JavaScript device objects.
- VGA: the register writes that change size, layout, mode or font (they resize the page's screen).
- The disk, CD, floppy and USB images (`buffer.js`): asynchronous (network, files): the devices ask through imports.
- USB: EHCI (refused by Linux on both branches: fix first), the mass storage SCSI commands (once per command, the
  async block backend), UHCI/xHCI/storage on Q35 (JavaScript's interrupt routing).
- NE2000 cards after the first and on Q35; HD Audio on Q35; virtio PCI capability adapters on Q35.
- 9p server and filesystem, virtio-gpu, vmware_svga, the graphics adapters' renderers, TPM (libtpms), ACPI tables
  (generated once), the network adapters, the speaker: the host's side.

**Tests per step** (2026-11-15): `images/` from https://i.copy.sh/ (linux4.iso, linux.iso, buildroot-bzimage68.bin,
buildroot-bzimage.bin, msdos622.img, freedos722.img; TinyCore-11.0.iso for tests/api/floppy.js is missing); `/root/jitwork`
with the Alpine 3.24.3 ISOs and their kernels for tests/usb.mjs and tests/q35.mjs. Results on this branch: tests/devices
virtio_9p (4 allowed failures, as Vibe-Claude), virtio_console, virtio_balloon pass; tests/api 2g-mem, cdrom-insert-eject,
clean-shutdown, iso9660, parallel, reboot, reset, serial, state pass (reboot-buildroot times out on Vibe-Claude too;
test.js runs FreeDOS from floppy forever, the same screens as Vibe-Claude); tests/usb.mjs uhci and xhci read the stick
(ehci is refused on both branches). Alpine's virt kernel finds no sound card for HDA or SB16: they need another guest to test.

Calls from the core into JavaScript (`tools/profile --count-crossings`, Alpine x86 to a shell): 4,149,603 on
`Vibe-Claude`; 4,147,693 with PIT, RTC, UART, ACPI, PS/2 and DMA in Rust; **135,428** with `rep insw/insd` read in
blocks (`io_port_read_block`, the IDE data port: 4.01 M of the calls were reads of port 0x170). x86_64: 144,140.
Boot time: not separable from noise (+0.7 %, rounds -5.0 % to +4.5 %): a call cost about 100 ns, 0.4 s of 41 s.
With PCI and the IDE task file in Rust: **108,975**, of which port I/O 16,800 and MMIO 86,500 (VGA memory writes).
With VGA memory in Rust: **31,569** (port I/O 16,800, the timer pass 5,600, MMIO reads 9,100).
With the VGA register ports in Rust: **20,453** (the most: IDE data writes and commands, ISA PnP 0x279, 0x92, NE2000 on 0xC0xx).

Measured so far (Alpine x86 to a serial login and a command, 3 rounds): RTC and UART in Rust -1.0 % CPU time
(-1.1 % to -0.5 %, faster in every round).

## Plan: Android

Follows v64's `docs/arm64-virt-android16-plan.md` and `docs/android-images-plan.md`. v64 runs Android 16 on the
`virt` board with Cuttlefish's arm64-only phone images, so its path, not `ranchu`, is the one to port first.

- A1. Device groundwork: PCIe and virtio-pci (task 8), virtio-console with several ports, virtio-input (keyboard,
  tablet, multi-touch), virtio-vsock (adbd), more than 2 GiB of RAM (the core has `extended.rs`; the machine
  refuses more than 2 GiB today).
- A2. The GKI kernel (android16-6.12) with Alpine's initramfs on our `virt` board: the kernel's own features
  (39-bit VA, SW_TTBR0_PAN, pseudo-NMIs, KASLR) and the virtio modules load. This is v64's P10.6.
- A3. Images. Port v64's `src/android/` (boot.img, vendor_boot, bootconfig, AVB, GPT, super/lp, sparse, erofs,
  ext4) and `tools/a64_android.mjs`, which fetches the pinned public Cuttlefish build (BP4A.251205.006) from
  ci.android.com. If that download is blocked here, ask the user once for the images or a URL.
- A4. Boot to `sys.boot_completed=1` with adb over vsock, with SwiftShader (software) graphics.
- A5. Display and input: virtio-gpu 2D scanout, touch through virtio-input; then GPU acceleration through Venus on
  WebGPU (task 7c).
- A6. Sound, Wi-Fi over virtio-net, snapshots, a reboot. Check: v64's A9 scenario (launcher, an APK, input,
  reboot).
- Later: the `ranchu` board (goldfish devices, the Android Emulator's images) as a second Android machine.

## Plan: Apple

What exists for which CPU decides where each step runs:

- Mac OS X 10.0-10.3 ran on PowerPC only, 10.4-10.5 on PowerPC and Intel, and 10.6-10.14 Mojave on Intel only. No
  release up to Mojave ever ran on ARM; macOS on ARM starts with 11 Big Sur on Apple silicon, which is not feasible
  here (arm64e pointer authentication, Apple's private CPU extensions, the SEP, the AGX GPU, no public
  documentation).
- So the Darwin and Mac OS X ladder runs on the **x86 target**, our fastest core. The ARM side of Apple is the
  iPhone/iPod (ARMv7, Darwin's ARM kernel), which v64 has planned (`docs/iphone4-plan.md`: iPhone 4, A4/S5L8930,
  iOS 6.1.3, on the AArch32 core; v64 has started it with Mach-O, the Apple device tree, IMG3, IPSW and HFS+
  tooling).
- Legal: v86 ships no Apple files. The user supplies installers or firmware. Apple's licence allows macOS virtual
  machines only on Apple hardware; the docs will say so. The SMC's OSK key cannot be shipped: the user supplies it,
  or the guest uses an open replacement (VirtualSMC).

Shared groundwork (x86), before the ladder:

- G1. (SSE3/SSSE3/SSE4 in every mode: done 2026-11-03.) POPCNT, and CPUID leaves that Darwin reads (cache info, TSC
  frequency or a matching FSB in SMBIOS).
- G2. Port from v64: AHCI/SATA (`src/ahci.js`; later Mac OS X drops PIIX IDE), e1000 (Mac OS X has the 8254x driver),
  SMBIOS (`src/smbios.js`), HPET (check ours against v64's), Q35 extras (ICH9 LPC details, PCIe root ports).
- G3. An AppleSMC device (ports 0x300-0x31F, as QEMU's `applesmc`), keys supplied by the user.
- G4. Firmware: BIOS with Darwin's own boot-132 loader for the early steps; UEFI with OVMF and the open-source
  OpenCore bootloader (it supplies the Apple protocols that boot.efi needs) for 10.6 and later.

The ladder (each step: the installer boots, it installs to an AHCI disk, the installed system boots to its
login or desktop, network works; one test per step under `tests/apple/`; each step only starts when the one before
passes):

| Step | Release | Kernel | Needs |
| --- | --- | --- | --- |
| D1 | Darwin 8 (open source xnu-792, PureDarwin) | 32-bit | boot-132, IDE or AHCI, SSE2/SSE3; text console |
| D2 | Darwin 9-17 (PureDarwin 17 = xnu of 10.13) | 32/64-bit | the same, then UEFI + OpenCore |
| M4 | Mac OS X 10.4 Tiger (Intel) | 32-bit | SSE3, AppleSMC, boot-132 or OpenCore |
| M5 | 10.5 Leopard | 32-bit | the same, a VESA/GOP framebuffer |
| M6 | 10.6 Snow Leopard | 32/64-bit | UEFI + OpenCore, x86_64 |
| M7 | 10.7 Lion | 64-bit | SSSE3 |
| M8 | 10.8 Mountain Lion | 64-bit only | 64-bit EFI, HPET, the TSC calibrated |
| M9-M11 | 10.9 Mavericks, 10.10 Yosemite, 10.11 El Capitan | 64-bit | AHCI, e1000, SMBIOS model matched to the release |
| M12 | 10.12 Sierra | 64-bit | SSE4.1/4.2, POPCNT |
| M13 | 10.13 High Sierra | 64-bit | APFS boot (OpenCore's driver) |
| M14 | 10.14 Mojave | 64-bit | a framebuffer without Metal (software rendering) |

Expect each later release to be much slower than Linux: they are large and the desktop renders in software. A
WebGPU-backed display for Mac OS X would be a separate, later project.

ARM track (after Android): v64's iPhone 4 plan on our AArch32 core, as a new `s5l8930` machine, iOS 4 up through
6.1.3, with firmware and keys from the user.

## Plan: v64 parity

What v64 has and we don't yet (2026-10-31, by comparing the two trees and v64's docs):

- ARM (task 8): PCIe/virtio-pci; virtio-gpu 3D and Venus on ARM (task 7); virtio-console, -input, -vsock, -snd;
  snapshots; RAM above 2 GiB; Android (Cuttlefish images and tooling, `ranchu`); the iPhone 4 machine (v64 has it
  only as a plan and tooling).
- x86 devices: AHCI/SATA, e1000, SMBIOS, PCIe root ports, ICH9 TCO/SMBus; virtio-gpu and virtio-vsock.
- x86 firmware: the UEFI variable store as CFI flash with write-back, and Secure Boot (ours keeps variables in RAM for
  the session).
- x86 memory: RAM above 4 GiB (v64's extended memory).
- Graphics: v64's GLES proxy and gfxstream (`src/gles/`), and the GeForce 6800 plan.
- Storage and app: disk image formats (qcow2, VMDK, VHD/VHDX, VDI, OVA), disk persistence (OPFS, write-back to a
  local file), and the VM manager web app (`src/app/`).
- Performance: x86 is already faster than v64; ARM boot speed against v64 has not been compared on the same host.

## Done

- ✅ 2026-11-18 Multi-core cores rebuilt with the new JS (`v86-parallel.wasm`, `v64-parallel.wasm`, `vcpu-worker.js`);
  `tests/parallel_bench.mjs` passes every workload (its io workload read the PM timer at 0x608, where nothing is
  without firmware: the block stays at 0xB000; it failed on `Vibe-Claude` too). Workers, 2 / 4 cores, against
  `Vibe-Claude`: compute 0.12 / 0.13 s against 0.44 / 0.34 s; lock about the same.
- ✅ 2026-11-18 Marking a page as holding code scanned the x86_64 TLB tables (empty outside long mode) and, without
  paging, every TLB entry: 66 % of a FreeDOS boot. Now skipped / one entry: FreeDOS from floppy to its prompt in a
  quarter of the CPU time of `Vibe-Claude` (-73 %). The floppy transfer starts at the command again (24 M -> 10 M
  instructions to the prompt).
- ✅ 2026-11-14 `tools/profile` (profiler and A/B timing on a virtual guest clock, `docs/profiling.md`); the CPU
  reports no speculation bugs (`IA32_ARCH_CAPABILITIES`): Alpine to login -11 % on x86, -20 % on x86_64; the PIT
  and the main loop's timer pass in Rust (task 3/11b's first step: JavaScript device time halved in the profile,
  0.64 s to 0.31 s of 50 s, the boot time unchanged within noise). jit64 compiles SHA-NI: x86_64 login -3.1 %.
  Then swapgs, rdtscp,
  shld/shrd, tzcnt/lzcnt/popcnt, punpckhqdq, pcmpgtd: interpreted inside compiled blocks 45.4 M -> 4.3 M, login -4.1 %.
  Comparisons print CPU time round by round and machine-independent counters (`docs/profiling.md`).
- ✅ 2026-11-04 32-bit speed back to upstream's: the multicore loop kept the dispatcher of compiled code from being
  inlined (`docs/releases.md`, speed note).
- ✅ 2026-11-03 virtio-gpu 2D on arm64 over virtio-mmio (`tests/a64/virtio_gpu.mjs`, `alpine-arm64.html?gpu=1`).
- ✅ 2026-11-03 virgl 3D on x86: kmscube on 32- and 64-bit Alpine with WebGPU (`tests/virtio_gpu_3d.mjs`,
  `tools/cube_disk.mjs`); the CPU wakes when the GPU answers.
- ✅ 2026-11-03 SSE3/SSSE3/SSE4 in every x86 mode: the 32-bit JIT passes 0F 38 / 0F 3A's prefixes
  (`tests/x64/jit/16_sse4_prefix_x86.asm`).
- ✅ 2026-11-03 The JS split per architecture (libv86.js, libv64.js, libv86-arm.js; `docs/architectures.md`); one
  core without cross-origin isolation; coi-serviceworker for static servers.
- ✅ 2026-11-03 Buildroot extras: neofetch, tput, curl, OpenSSL and CA certificates, sudo, the `student` user,
  TERM=xterm-256color on the serial port.
- ✅ 2026-10-31 virtio-gpu 2D on x86 (`tests/virtio_gpu.mjs`).
- ✅ 2026-10-31 jit64 faster than v64.
- ✅ 2026-10-31 UEFI on ARM (edk2 ArmVirtQemu; `tests/a64/uefi.mjs`).
- ✅ Earlier: UEFI and Q35 on x86, TPM 2.0, USB, HDA, virtio-pci, graphics adapters, multicore.

## WebAssembly feature levels (2026-12-16, Rust 1.100.1)

The 32-bit core built six ways (tools/wasm-variants.sh): mvp (WebAssembly 1.0), generic (Rust's default: bulk memory,
multi-value, reference types, sign extension, non-trapping float conversions; = v86-fallback.wasm), simd (+SIMD, the
default v86.wasm), simd + tail calls, simd + relaxed SIMD, bleeding-edge (everything LLVM has). Node 24 (V8), the
kit's sequence, 4 rounds, against simd: no level separable from noise (rounds spread 20-40 % on this machine);
medians mvp -2..-6 %, generic -4..+17 %, tail calls -8..+10 %, relaxed SIMD -3..+5 %, bleeding-edge -6..0 %. The time
goes to the JIT's generated code, which these flags do not change. The default stays (simd); the fallback core
stays generic. Rust 1.97 -> 1.100.1 builds and boots unchanged.

## Plan: reliable profiling, immune to jitter (the user's goal, 2026-12-21)

Goal (the user's): a set of profiling tools whose numbers can be trusted on a noisy, shared host: a 1-2 % change
should show up the same way run after run, whatever else the machine is doing. Today tools/profile/profile.mjs
already runs the guest on a virtual clock (the work is the same every run) and reports CPU time, but the times still
wander by up to 10 % between invocations and anything under ~3 % is noise.

Steps:
1. Counters that cannot jitter, beside the times: the guest's instructions (have), plus the host work counted
   exactly: an instrumented build of the core (a counter per wasm function/basic block, added by a post-build pass
   over build/v86.wasm, or a cargo feature) gives "wasm instructions executed" per area and per function, the same on
   every run and on every machine (as cachegrind does for native code). The JIT's generated modules counted the same
   way at codegen_finalize.
2. Where the host has them, hardware counters (perf stat: instructions, cycles of the emulator's thread only);
   detect when they are unavailable (containers) and say so instead of guessing.
3. Statistics for the times: many short interleaved rounds (A B A B ...) rather than a few long ones, warm-up runs
   discarded, the median with a bootstrap confidence interval for each build and for the difference; a result is
   called a change only when the interval excludes zero.
4. Host-noise detection: a fixed calibration loop timed before and after each run (and the run's CPU time against
   its wall time); runs taken while the host was busy are flagged, retried or normalized; optional CPU pinning
   (taskset) when available.
5. One command (tools/profile/compare.mjs or profile.mjs --compare) that builds or takes two cores, runs all of
   this and prints a verdict per metric (faster / slower / no change, with its interval), plus a regression check
   for the scheduled rounds (fail on a confirmed slowdown of the counted work, not on wall-time wobble).
6. Docs (docs/profiling.md) and a test that the counted metrics are identical across two runs.

## Plan: v86 in Rust only (branches `Vibe-Claude-rust-only`, `Vibe-Claude-rust-only-v86api`), 2026-12-16

Goal (the user's): all code in Rust; the page's buttons call functions exported from Rust. The browser's own APIs
(canvas, events, WebSocket, fetch, audio) need JavaScript between them and WebAssembly: wasm-bindgen generates it
from the Rust code (accepted). `Vibe-Claude-rust-only` gets a new small API (start(config), save_state(),
load_state(), send keys/text, serial...); `Vibe-Claude-rust-only-v86api` the same work with a V86 class in Rust
with today's options, methods and events (src/browser/starter.js), so existing pages run unchanged.

What is JavaScript now (the x86 path, static imports of src/main.js): 77 files, 41 922 lines; the whole tree has
177 files, 162 561 lines (ARM, the WebGPU GL bridges, virtio-gpu, VMware SVGA, TPM, USB...). The core's boundary:
36 imported functions (port and MMIO callbacks into the JS device halves, ide/floppy/virtio/usb/sb16/hda events,
ne2k_send, codegen_finalize and jit_clear_func for the JIT, microtick, get_rand_int, console_log), 1108 exports.

Architecture:
- the core crate (src/rust, as now) takes everything that does not touch the browser: the device halves
  (DMA transfers, IDE/floppy/virtio/ne2k data paths, the USB and HD Audio front parts), lib/9p.js and
  lib/filesystem.js, the user-space network stack (fake_network.js), state.js, kernel.js and elf.js,
  acpi_tables.js, bus.js; its imports shrink to the clock, randomness, logging and the JIT's module hand-off.
- a new front-end crate (wasm-bindgen, web-sys, js-sys) loads the files, instantiates the core and the JIT's
  modules, draws the screen into the canvas, takes keyboard and mouse, serial, the network sockets
  (WebSocket/fetch/wisp), sound, and exports the page API. Two modules: the core's build (imported table the JIT
  fills, the parallel build's shared memory) stays as it is; the calls between them are few per frame.

Order (each step keeps the emulator working on the old path and is tested: tests/x64, nasm --force-jit, tests/api,
a boot):
1. the front-end crate: wasm-bindgen build, the core instantiated from Rust, buildroot booted to a serial console in
   headless Chromium (the devices still in JS are stubs until they move)
2. the screen (VGA text and graphics into a canvas), keyboard, mouse
3. the device halves into the core, one by one: DMA, floppy, IDE (CD-ROM/disk images, async loading), ne2k and
   virtio-net, virtio-blk/console/balloon/rng/input/snd, SB16 and HD Audio, USB
4. networking: the stack (fake_network.js) into the core; WebSocket/fetch/wisp in the front end
5. 9p (lib/9p.js, lib/filesystem.js) into the core, the filesystem option
6. state save/restore in Rust
7. the page API, vm.html/index.html switched; then the V86-compatible branch

Status and remaining work (updated 2026-12-21; the dated log under "Progress" has the details):
- Done: steps 1, 2, 4 and 6 and most of 3. The Rust front end (src/frontend) runs serial, VGA, keyboard, mouse;
  floppy, IDE, CD, remote, split and zstd disks, disks changed and ejected at run time; NE2000 and virtio-net with
  fetch, relay, DoH and wisp; virtio-console/-rng/-blk/-9p (an empty filesystem)/-input/-balloon/-snd; SB16 and
  the PC speaker; multiboot, bzImage and ACPI; its own save format (state.rs); the page facade
  (src/browser/rust_v86.js). It restores states saved by the JavaScript emulator (js_state.rs) for the core devices.
- Done 2026-12-21 (round 15): JS-emulator states with virtio devices (restore_virtio: transport and queues,
  console size, balloon counts, blk image, snd stream, input events). tests/frontend/js_state_virtio.mjs passes
  with the JIT on and off.
- Next, in this order:
  A. 9p, the largest piece (step 5; the site's Arch profile needs it):
     A1. (done 2026-12-21) fs9p.rs loads a base filesystem: `filesystem: { basefs, baseurl }` (lib/filesystem.js load_from_json:
         the fs.json tree, files fetched from baseurl on first open, zstd-compressed ones decompressed).
     A2. (done 2026-12-21) JS-emulator states with 9p (state[45]): lib/9p.js and lib/filesystem.js set_state, the inode tree,
         the files' contents and which are not yet fetched.
     A3. (done 2026-12-21) A test: the JS emulator with a 9p filesystem saves; the Rust machine restores it and the guest reads
         and writes /mnt. Then the Arch profile's saved state boots in the Rust front end.
  B. (closed 2026-12-21: no profile uses them) USB, HD Audio and TPM: the front end has no such devices yet (usb_transaction is a stub), so their
     JS-emulator states are an error. Port the devices only if a profile needs them, then their states.
  C. (done 2026-12-21) Step 7: the page API, and index.html/vm.html switched to the Rust front end (rust_v86.js). Profile by profile
     against the JavaScript emulator; whatever a profile uses and the front end lacks goes on this list.
  D. The `Vibe-Claude-rust-only-v86api` branch: the V86 class (src/browser/starter.js: options, methods, events)
     in Rust, so existing pages run unchanged.
  E. Open issues: (E1 fixed 2026-12-22) the rare hang in tests/api/state.js after a restore (since 2026-12-16; save at a fixed guest
     point and compare each module's state); (E2 fixed 2026-12-22) the 88 Closure Compiler errors in build/v86_all.js (older than the
     port).
- How each step is tested: tools/port/round.sh (builds, a buildroot boot, every tests/frontend test and
  variants, tools/port/suites.sh). Commit and push only a step whose round passes; otherwise revert and log why.

Progress (branch `Vibe-Claude-rust-only`):
- 2026-12-16 ba37d2eb boot setup into the core (src/rust/cpu/boot.rs: kernel.js, fw_cfg items and files, option
  ROMs); 71520d1d CMOS setup and BIOS loading; 22c50801 the core's event queue (src/rust/cpu/events.rs, drained by
  src/cpu.js drain_core_events) with the PIT's speaker, the UART's DTR/RTS and the PS/2 mouse's start. A buildroot
  boot now calls into JavaScript ~630 port writes and 520 timer passes in all: what is left in the device
  wrappers is setup, side effects and snapshots. Test images fetched from i.copy.sh (buildroot, linux.iso,
  linux4.iso, msdos622, freedos722, windows101, TinyCore-11.0); Closure Compiler from npm
  (google-closure-compiler-java@20210601.0.0: Maven Central answered 429). Hourly scheduled continuation set up
  for the night (2026-12-16).
- 2026-12-16 dab0ccd6 the parallel ports into the core (src/rust/cpu/lpt.rs; events parallel<n>-data-output and
  -control-output). Next (for the hourly continuations): pci.js and io.js go together. Every device registers its
  PCI function through pci.js (register_device with pci_bars objects whose JS callbacks run when the firmware
  moves an I/O BAR: set_io_bars rewires the device's port handlers in io.js), raise_irq/lower_irq route through
  it, update_pam remaps the BIOS shadow, Q35 replaces the i440FX bridges. Plan: a device registry in the core
  (config space, BARs with the device's port range owner id, IRQ pin) and a port table in the core whose entries
  are "core device n" or "JavaScript handler n"; BAR moves update that table; JS devices register their ports
  as before through io.js until each of them moves. Then ACPI's hotplug registers (0xAE00-0xAE0C) and its PM
  block move follow it, and the remaining device wrappers (vmware, sb16, dma, vga's side) shrink to snapshots.
- 2026-12-16 9cbb5f24 PCI's PAM (pci_update_pam) and interrupt routing (pci_set_irq) in the core; 15ee7007 the VMware
  backdoor's clipboard and GETTIME in the core (events vmware-absolute-mouse, vmware-clipboard-guest; the core's
  imports 36 -> 35; tests/devices/vmware extended with the clipboard both ways and GETTIME). Next: SB16 onto the
  event queue (events widened to [kind, a, b, c]: its volume message has three values; the sb16_event import goes)
  with DMA's unmask hook in the core; then pci.js's BAR moves together with io.js's port table.
- 2026-12-16 SB16 messages on the event queue (events 24 bytes, a as a double), DMA unmasking in the core (sb16_event
  import gone: 34 left). Known: devices/hd_audio times out on Vibe-Claude-rust too (not this port's).
- 2026-12-16 VGA sub-step 1+2: every VGA register write is the core's; the display follows through the core's VGA
  event word (size, layers, mode, font, font plane, font page, SVGA off), applied by vga.js sync_from_core. Checked
  with tests/devices/vga_modes under tools/profile --check-draw (0 pixels differ, same hashes as Vibe-Claude-rust;
  now part of the suite script). VGA sub-steps left: 3 the Bochs VBE ports 0x1CE/0x1CF (SVGA modes, bank offset),
  4 update_vga_size/update_layers/text cells/cursor/fonts computed in the core as a display description (events
  with sizes, layers), 5 the drawing (screen_fill_buffer) for the Rust front end.
- 2026-12-16 VGA sub-step 3: the Bochs VBE (dispi) ports 0x1CE/0x1CF/0x1D0 are the core's (vga_legacy.rs struct
  Svga, dispi_port_read/write) and so is the banked window at 0xA0000 in VBE mode (memory.rs mmap_* through
  banked_serves). vga.js's svga_* fields, dispi_index and screen_width are accessors on the core's struct; a mode set
  reaches the display as the event SVGA_SIZE (set_size_graphical) in sync_from_core. tools/profile --check-draw
  syncs before it compares (a mark in the slice of a mode set otherwise sees the old size). VGA modes A-F: 0 pixels
  differ, the same hashes as Vibe-Claude-rust. Left: 4 the display description in the core, 5 the drawing.
- 2026-12-16 VGA sub-step 4: the display's layout is the core's: vga_update_size (text columns and rows, or the
  graphical size, virtual size and bpp), vga_update_layers (the layers from start address, byte and pixel panning, split
  line, blanking) and vga_vertical_retrace (status bit, latched start address); the screen and virtual sizes and the
  latched start address are fields of the core's struct Svga. vga.js keeps the screen adapter calls (set_size_text,
  set_size_graphical, the layer objects with its image_data, text_mode_redraw). tests/devices/vga_modes.asm got a mark
  G (mode 12h panned with a split screen: four layers). Checked by a dump of sizes and layers at each mark (identical to
  Vibe-Claude-rust) and the check-draw (G 0 pixels differ, 41749dc5/947fe728 as on Vibe-Claude-rust). One suite run had
  tests/x64 js/jit64_mask fail while a baseline profile ran beside it; alone it passed 3/3 and the x64 suite again 106
  ok. Left: the text cells, cursor and fonts (still in vga.js), then the drawing.
- 2026-12-16 VGA sub-step 4b: text mode is the core's: vga_text_cells (the written cells, a full redraw, or one cell:
  row, column, character, blink/font-page flags and both colours through the attribute and DAC palettes),
  vga_cursor, vga_cursor_scanline, vga_font (height, 9/16 pixels wide, 8th column copied) and vga_font_page;
  max_cols, max_rows and font_page_ab_enabled are fields of the core's struct Svga. vga.js only hands the answers to the
  screen adapter (put_char, update_cursor, set_font_bitmap with plane 2, set_font_page). Checked by a recording of
  the screen adapter's calls booting MS-DOS 6.22 (identical to the previous commit) and linux.iso (identical but for
  the kernel's timestamps and two driver messages' timing order). Note: since sub-step 1+2 the screen sees the VGA
  BIOS's mode set once per slice, not its intermediate states (Vibe-Claude-rust's screen also got mode 0, 80x16 and
  80x256 on the way); the final states are the same. Found by tests/api/state and 2g-mem: the core's heap addresses
  (vga_text_cells_addr, vga_layers_addr) can be above 2 GB, so JS reads them unsigned (>>> 0); the layers one was
  latent in the previous commit. Left: the drawing (sub-step 5).
- 2026-12-16 PCI BARs and the port table: the core sizes BARs, keeps memory BARs where they were registered, answers
  the ROM address and moves I/O BARs (pci.rs bar_write, from pci_set_bar/pci_set_rom at registration); a move is a
  port map in ports.rs (port -> the port its device registered, or EMPTY), which the core's handled() and io.js's
  port_* lookups go through, so io.js's table no longer changes. Left to JavaScript: moves of relocatable memory BARs
  (their devices' on_move: hda, xhci, ehci, virtio, plugins), 8/16-bit BAR writes, and every write of functions with
  hooks or on Q35 (pci.js set_io_bars calls the core's io_ports_move). Snapshots: pci_restore_io_bars rebuilds the
  map from the restored spaces. Checked by booting buildroot with ne2k or virtio-net, virtio console and the IDE bus
  master: configuration spaces, the guest's /proc/ioports and lspci, the NIC up, and a snapshot round trip identical
  to Vibe-Claude-rust (but for the random MAC).
- 2026-12-16 ACPI: the PCI hotplug registers (0xAE00-0xAE0C) and PIIX4's PMBA/PMREGMISC (UEFI) are the core's
  (acpi.rs hotplug, update_pm_base after a configuration write of 00:01.3 and after a snapshot's PCI restore); acpi.js
  registers no ports (register_pm, which Q35 calls, sets the core's base). The workers' forwarded port accesses go
  through the machine core's dispatch (cpu.rs io_port_machine_read/write, from parallel/machine.js), so JavaScript
  wrappers that only existed for them are not needed. io.js's port_read*/port_write* are the whole dispatch now (core,
  then JavaScript); what the core calls for its fallback is js_port_*. Checked: tests/x64 acpi_hotplug_ports; buildroot
  with acpi (ACPI messages, PM timer port, GPEs) identical to Vibe-Claude-rust; OVMF to its shell identical, the core's
  PM base following PMBA (0xB000) and the timer counting.
  Open issue (2026-12-16): tests/api/state.js fails rarely: about 3 in 126 runs on this branch hung after a restore
  (twice waiting for the shell, once a guest kernel panic "Attempted to kill init"), a 9cbb5f24 build once stuck in
  ISOLINUX's loading after a restore under load; Vibe-Claude-rust 0 in 48 (too few runs to tell the rates apart). The
  case saves 2 s after start, so where in the boot it saves varies with the host's load. To do: save at a fixed guest
  point and compare the state each core module saves with what it holds (which state is missing from snapshots).
- 2026-12-16 Q35's interrupt routing is the core's (pci.rs q35_route, pci_q35_reroute, the RCBA block in the core's
  memory; set_irq routes through it on Q35), so the first NE2000, the UHCI controller and the virtio PCI transport run
  in the core on Q35 machines too (they ran in JavaScript there). q35.js keeps the MCH/LPC functions' hooks, ECAM and
  RCBA mapping. Checked: buildroot on Q35 with ne2k or virtio-net and a virtio console: lspci, the NIC up, the
  interrupt counts and a snapshot's /proc/ioports identical to Vibe-Claude-rust. (tests/q35.mjs, with Alpine and the
  IOAPIC inputs 16-23, needs images not here: not run.)
- 2026-12-16 The NE2000 is the core's whatever its place in net_devices (one card at most; a second place gave it
  id 1, port 0x400, and the JavaScript copy of its registers). ne2k.js lost that copy (about 900 lines: the port
  handlers, the data port, the receive ring); it keeps the bus, the MAC translation and the snapshot format on the
  core's fields. Checked: buildroot with net_devices [ne2k] and [virtio, ne2k] on the fetch adapter: DHCP, 3/3 pings
  and the card's interrupts, before and after a snapshot round trip, as on Vibe-Claude-rust; suites passed.
- 2026-12-16 Fix: the core's VGA option ROM (firmware_rom.rs, since 36bd334f on Vibe-Claude-rust) answered the whole
  MB from 0xFEB00000, so a memory BAR placed there read 0: virtio-gpu's capabilities at 0xFEBC0000, whose driver then
  saw no VIRTIO_F_VERSION_1 and failed (tests/virtio_gpu.mjs failed on Vibe-Claude-rust too). It answers the ROM's
  bytes only now. Checked: tests/virtio_gpu.mjs ok (x86_64, 1024x768 console); tests/q35.mjs ok (the IOAPIC route
  of the Q35 step, Alpine downloaded now); tests/graphics_adapter.mjs (vmware_svga) fb0 1280x800; suites passed.
- 2026-12-16 virtio's memory-BAR transport is the core's too (virtio_pci.rs mmio_*: the display adapters' function,
  all four capabilities in one BAR, byte by byte as virtio.js's range did; memory.rs asks it before JavaScript). The
  device-specific configuration still goes to virtio.js (core_config, size | 0x100). Checked: tests/virtio_gpu.mjs ok
  on x86_64 and x86, only the two device-config reads reach JavaScript; tests/q35.mjs ok; suites passed.
- 2026-12-16 virtio.js's own transport is gone (about 410 lines): every device takes the core's (virtio_pci.rs, 32
  devices now; a device beyond them is an error), the capabilities' structs give their sizes only (the PCI capability
  list), the I/O port handlers, the JavaScript MMIO range and the interrupt fallback are removed. virtio.js keeps the
  devices' options, the device-specific configuration's fields (core_config, byte by byte in a memory BAR as before),
  the queues' views and the snapshot format. Checked: tests/devices virtio_9p, virtio_balloon, virtio_console,
  fetch_network; tests/virtio_gpu.mjs; tests/q35.mjs (virtio-rng); buildroot virtio-net DHCP and pings across a
  snapshot as on Vibe-Claude-rust; suites passed.
- 2026-12-16 Disk geometry is the core's: floppy formats (floppy.rs fdc_find_format: the table of qemu's fdc.c and
  v86's own, same size and type, medium, size, else the nearest larger, padded by floppy.js) and IDE geometry
  (ide.rs ide_set_geometry: the sector count, CHS from the MBR or 16/63, the BIOS translation and the CMOS bytes;
  ide.js copies the cached MBR in). floppy.js's unused seek and chs2lba removed (the core's are used). Checked:
  234 floppy cases (6 drive types x 39 sizes) and 8 hard disk images (no MBR, MBR geometries giving each translation,
  msdos622.img): formats, geometry and CMOS identical to Vibe-Claude-rust; suites passed.
- 2026-12-16 The emulated network's stateless services are the core's (src/rust/net.rs: frames parsed there; ARP for
  the router's subnet, ping, DHCP, NTP, static DNS and the UDP echo port answered there). fake_network.js keeps TCP
  and DNS over HTTPS (fetch; its answer's frame: net_udp_reply), about 530 lines fewer. The adapters get the core's
  exports from starter.js (net_core). Checked: 9120 frames (ARP, ping, DHCP, NTP at a fixed clock, DNS with invalid
  UTF-8 and BOM labels, UDP echo, 3000 fuzzed, x3 settings: masquerade off, MTU 576) give the same replies as
  Vibe-Claude-rust's fake_network.js, byte for byte; tests/devices/fetch_network.js and fetch_network_post.js pass;
  buildroot DHCP and pings over ne2k, virtio-net and both; suites passed (js/jit64_mask failed once under the
  parallel load again, 3/3 alone). Not run: the wisp adapter (no server here), DoH against a live server.
- 2026-12-16 The emulated network's TCP is the core's (src/rust/net_tcp.rs): the connection table, the state machine
  (SYN/accept, connect and probe, data and acknowledgements, keep-alives, active and passive close, delayed FIN, resets),
  the send buffer and every frame to the guest. TCPConnection (fake_network.js) is a handle on it with the same API
  (on/emit, accept, write, writev, close, pump, release, state, sport/dport/tuple, on_close/on_shutdown that wisp
  overrides); the core calls out through one import, net_tcp_event (a frame, a new connection, connect, probe, data,
  FIN, RST, released), and calls from its handlers nest. fake_network.js is down to 290 lines (from 931; all the frame
  parsing and building is gone, create_eth_encoder_buf too). Differences on purpose: a connection the guest opened and
  nobody accepted at once is gone (before, a late accept() could still answer), and writes to a released connection send
  nothing (before, frames for a connection the guest no longer had). Checked: 2000 random sessions x 300 steps (guest
  segments of every kind incl. stale acks, keep-alives, odd flags; host accept, write, writev, close, connect, probe;
  MTU 576/1500/9000) give the same frames, events and states as Vibe-Claude-rust's fake_network.js, every state
  reached; netdiff (9120 frames) still identical; tests/devices/fetch_network.js and fetch_network_post.js pass;
  buildroot over ne2k: DHCP, pings, wget through the fetch adapter, 200 KB posted and 300 KB answered, as on
  Vibe-Claude-rust; suites passed. Not run: wisp (no server here).
- 2026-12-16 9p/filesystem, first slice: the POSIX record locks are the core's (src/rust/fs_lock.rs: the per-inode
  region lists, the conflict check, carving the request out of the owner's regions and merging alike neighbours, with
  JavaScript numbers for offsets and lengths, infinity included). An inode's locks are a handle (LockList, lib/
  filesystem.js) on a core list; the snapshot keeps the same [type, start, length, proc_id, client_id] regions.
  FS.core is set by starter.js (and passed on to mounted filesystems). Checked: 360000 random requests (GetLock and
  Lock, three owners and four client names, offsets up to 2**52, unbounded lengths) give the same answers and the
  same region lists as Vibe-Claude-rust's lib/filesystem.js (its debug asserts stripped: it can leave a list unsorted,
  which the core reproduces), and a state round trip; tests/devices/virtio_9p.js as on Vibe-Claude-rust (File Locks
  passes; Statfs, Xattr x2 and capabilities fail there too, allowed); tests/x64/issues/fs_* pass; suites passed.
- 2026-12-16 9p/filesystem, second slice: the inode table is the core's (src/rust/fs9p.rs): inodes (all numbers
  JavaScript numbers), directory entries in insertion order (as a Map), the mounts and their backtrack maps, the qid
  counter (shared by mounted filesystems), sizes; create, search, SearchPath, link/unlink, divert, copy_inode,
  forwarders across mounts, GetParent/GetFullPath, recursive list/delete, FillDirectory's entries, caps. lib/
  filesystem.js keeps the data (inodedata, storage), Read/Write, Rename's orchestration and the snapshot format; an
  Inode is a handle (fields as accessors). Behaviour kept down to the baseline's quirks: copy_inode/divert share one
  qid object between two inodes (an Rc cell here), a forwarder to a foreign directory without a parent keeps
  foreign_id undefined (-1 in the core, undefined to JavaScript), the inode lookups that threw there throw here (a
  panic, or GetFullPath's TypeError). new FS(storage, qidcounter, core) needs the core: tests/x64/issues/fs_* get one
  from a stopped emulator (fs_core.mjs). Checked: a random-operation harness (creates, links, unlinks, renames within
  and across mounts, mounts, reads/writes/resizes, attributes, caps, recursive deletes, a state round trip) gives
  the same results and the same whole inode tables, data and mounts as Vibe-Claude-rust's lib/filesystem.js (asserts
  stripped) over 12 seeds x 16000 steps; the harness keeps to what the kernel sends (no "."/".."/existing names on
  create, no linked directories, directories reachable from the root: orphaned ones' ".." chains can loop, which the
  baseline's GetFullPath never leaves) and stops a round where the baseline threw part way. The lock harness still
  matches; virtio_9p.js as before (the same 4 allowed failures); buildroot on the 9p root (guest mkdir, writes, hard
  and symbolic links, rename, mknod, rm, host create_file/read_file, a snapshot round trip) identical to the
  baseline; suites passed. Not yet: core filesystems are never freed (one per emulator; FS objects are kept per core).
- 2026-12-16 9p/filesystem, third slice: the 9p request handler is the core's (src/rust/p9.rs): message parsing and
  marshalling (lib/marshall.js's rules, including its NaN reads past the end), the fid table, version/msize, every
  op (statfs .. xattrwalk) in the baseline's order with its error codes and its quirks (link checks the target
  before the parent, mkdir under an unknown parent, Math.min keeping NaN in read counts and version lengths, mknod's
  raw major/minor), a resumable step machine: lib/9p.js copies a request in, calls p9_step and does only the awaits
  the core asks for (OpenInode/CloseInode/ChangeSize/Read/Write/Rename), the bus events (9p-create, read/write
  start/end, attach) in the baseline's order, throws (TypeError/RangeError as there) and asserts. The reply buffer
  is the core's; the snapshot layout (version, blocksize, msize, reply, replysize, fids) is unchanged. lib/
  filesystem.js throws the baseline's TypeError for unknown inode ids instead of trapping in the core. Checked: a
  protocol harness (random requests of every type, valid and invalid fids/offsets/names, truncated messages, state
  round trips) gives the same replies, bus events, throws, fid tables and inode tables as Vibe-Claude-rust's
  lib/9p.js over 27 seeds x ~1000 requests; the filesystem and lock harnesses still match; virtio_9p.js as before (the
  same 4 allowed failures); the buildroot 9p session identical to the baseline; suites passed. Not yet: 9p devs, like
  core filesystems, are never freed.
- 2026-12-16 State files: the container is the core's (src/rust/state_file.rs): the buffer layout (4-aligned offsets,
  with src/state.js's int32 wrap), the info block placement, the 16-byte header written on save and checked on
  restore (length, magic, version, total length; the info length check; the zstd path's padding). src/state.js keeps
  the object walk (get_state/set_state are JavaScript objects'), JSON and the copies. Checked (scratchpad
  statediff.mjs): the baseline's save_state and this one give the same file for one emulator (only bytes that
  differ between two baseline saves differ), each restores the other's file, a zstd-compressed state restores the
  same in both, and 10 broken files give the same errors; tests/api/state.js and the suites passed.
- 2026-12-16 VGA: src/vga.js's copy of the legacy window's host interface (read modes, latches, the four write
  modes, rotate/set-reset/logical/bitmask, chain 4, odd/even, text cells, VBE banked access) is gone: its memory map
  handler, still reached by the parallel vCPU workers' accesses through the main thread, calls the core's
  (vga_host_read8/vga_host_write8, the code the core runs for its own accesses), and the address-to-pixel and shift
  helpers are the core's (vga_addr_to_pixel, vga_addr_shift_count); the unused vga_bytes_per_line and
  scan_line_to_screen_row copies are gone. New tests/x64/smp/14_worker_vga.asm: a worker core writes and reads text
  cells at 0xB8000 and the boot core reads them back (it fails with the handler broken). Suites passed.
- 2026-12-16 Virtio: a chain's buffers are read and written by the core (src/rust/cpu/virtio.rs virtio_blob):
  VirtQueueBufferChain's get_next_blob/set_next_blob pass the readable or writable descriptors and the cursor, the
  core walks them and moves the bytes between guest memory and a staging buffer (dirtying the JIT's pages on writes),
  JavaScript copies the staging buffer from or into its own. A source that is a view of the module's memory (the 9p
  reply) is copied first, since the staging buffer can grow the memory. Different from before only where the guest
  gives buffers past the end of memory: they read as 0 and are not written (JavaScript threw or read short), and
  addresses at or above 2 GB, which JavaScript's negative int32 offsets got wrong. Checked (scratchpad blobdiff.mjs):
  the old walk and the core's give the same bytes, counts and cursors over 36000 random reads/writes (300 MB) on
  random chains; virtio_9p (the same 4 allowed failures), virtio_balloon, virtio_console, the buildroot 9p session
  identical to the baseline; suites passed (tests/api/state.js once stopped after "async cdrom", the known rare hang after a restore, #7; 8 runs on their own passed).
- 2026-12-16 ACPI tables: built by the core (src/rust/acpi_tables.rs: the AML encoding, the PC and Q35 DSDTs with
  their links, _PRT, _OSC and ISA/LPC devices, FACS, FADT, MADT, MCFG, HPET, TPM2, RSDT/XSDT/RSDP and the
  linker/loader script). src/acpi_tables.js passes the platform's description (src/platform.js) as numbers and
  keeps locate_acpi_tables (diagnostics). Checked (scratchpad acpidiff.mjs): the old builder and the core's give the
  same tables, RSDP, loader script and TPM log for 6000 random platforms (PC/Q35, SeaBIOS/UEFI windows, 1-256
  cores, TPM, plus the paths no platform takes today: HPET, the non-QEMU ISA devices, several serial/parallel ports,
  sleep states, random APIC ids); tests/q35.mjs boots Alpine to the login prompt with SeaBIOS and with OVMF;
  suites passed. (tests/tpm.mjs not run: bios/libtpms.wasm is not here.)
- 2026-12-16 HD Audio: the core's controller (src/rust/cpu/hda.rs) now serves the Q35 machine's ICH9 function too
  (the core's PCI interrupt already routes Q35's PIRQs); src/audio_devices/hd_audio/controller.js keeps the PCI
  function, the speaker glue and the snapshot format (unchanged, so snapshots taken with the JavaScript controller
  restore into the core's), and its own controller (registers, CORB/RIRB, streams, timer) and codec.js are gone.
  tests/devices/hd_audio.js takes MACHINE=q35 (with ACPI: a Q35 machine without it stops after SeaBIOS's banner,
  as before this change) and hd_audio.asm finds 8086:293E as well. Checked: hd_audio on i440FX and Q35, a snapshot
  saved and restored mid-playback on both, suites passed.
- 2026-12-16 USB: the core's xHCI controller, tablet and mass-storage data stages (src/rust/cpu/xhci.rs and friends)
  now serve the Q35 machine too; src/usb/xhci.js keeps the PCI function, the devices' transactions and the snapshot
  format (unchanged), and its JavaScript controller model (registers, rings, slots, timer: ~1200 lines) is gone.
  tests/usb.mjs takes MACHINE=q35 (with ACPI). Checked: Q35 xHCI and i440FX UHCI/xHCI see the tablet and read the
  disk; a save/restore round trip with xHCI on both machines reads the disk again; suites passed. Already broken
  before this change (verified with the previous device_plugin.js): UHCI on Q35 (uhci_hcd never probes) and EHCI
  (not supported yet).
- 2026-12-16 USB on Q35: UHCI now sits at ICH9's 00:1d.0 there (src/cpu.js). At PIIX3's 00:01.2 the function had
  no function 0 beside it, so Linux never scanned it and uhci_hcd found nothing (the failure noted in the entry
  above). Checked: tests/usb.mjs with UHCI on Q35 and i440FX (tablet input, the disk read), a save/restore round trip
  on both, suites passed.
- 2026-12-16 USB disks' SCSI commands: the core's (src/rust/cpu/usb_scsi.rs: TEST UNIT READY, REQUEST SENSE,
  INQUIRY with its VPD pages, MODE SENSE/SELECT, START STOP UNIT, PREVENT ALLOW, READ FORMAT CAPACITIES, READ
  CAPACITY 10/16, READ/WRITE/VERIFY 6/10/12/16, SYNCHRONIZE CACHE, REPORT LUNS), through the plugin handle's
  core_scsi; mass_storage.js keeps the Bulk-Only transport, the block backend and the snapshot format, and acts on
  the core's verdict (fail, reply, data stage, read, write, flush, eject). A command block shorter than its command
  now reads its missing bytes as 0 (it read undefined before: e.g. a 2-byte MODE SELECT(6) was a phase error).
  Checked (scratchpad scsidiff.mjs): the old and new mass_storage.js on 4 seeds x 30000 random CBWs (all the
  opcodes, sizes 0 to 2^45, read-only, eject/load, prevent) end in the same state, data and backend calls, apart
  from the short command blocks; tests/usb.mjs on UHCI and xHCI, i440FX and Q35, a write read back with O_DIRECT,
  a save/restore round trip; suites passed. (build/v64.wasm, the release core the source tree loads, had been
  stale since 18:48: no Rust changed in the steps between.)
- 2026-12-16 PCI configuration writes: the ones that still come through JavaScript (functions with hooks, the Q35
  chipset's, ECAM, workers) are the core's too now (src/rust/cpu/pci.rs pci_config_write, with pci.js's old
  rules: 8-bit plain bytes, 16-bit ones skip the BARs, 32-bit ones size/move the BARs and the ROM address and leave
  the command/status dword alone), and so is the address register's query (pci_query). pci.js keeps registering
  devices, the hooks (a relocatable BAR's on_move, which the core reports; on_command_change, on_config_write),
  0xCF9's reset, interrupt routing glue and the snapshot format: its pci_write8/16/32_raw and set_io_bars are
  gone (-250 lines). Checked (scratchpad pcidiff.mjs): HEAD's pci.js and the new one on the same core, 6 runs of
  20000-30000 random 8/16/32-bit writes (BARs incl. sizing, command, ROM, PAM, every function) on i440FX and Q35
  with xHCI, HD Audio and ne2k: the same 256 configuration spaces and the same BAR moves; tests/q35.mjs with
  SeaBIOS and UEFI, tests/usb.mjs (xHCI on both machines, UHCI on Q35), hd_audio on both; suites passed.
- 2026-12-16 virtio.js: its JavaScript ring accessors (get_descriptor, the avail/used ring getters and setters, the
  ring size constants) were unused since the rings moved to the core (src/rust/cpu/virtio.rs): removed (only
  avail_get_idx, for the wrap fix, stays). Checked: virtio_9p (the same 4 allowed failures), virtio_balloon,
  virtio_console, Closure 0 errors, suites passed.
- 2026-12-16 Surveyed what is left (next steps, largest first):
  - src/graphics_adapters/vga_core.js (2790 lines): the display adapter plugins (bochs_vga, the SVGA II,
    virtio-vga) still carry their own JavaScript VGA; src/vga.js, whose state is the core's, is not created when a
    plugin is. Same snapshot format (get_state/set_state field for field), but they have drifted: the plugins'
    frame buffer is device memory (mmio_ram) behind a movable BAR0 and they draw as a DisplaySource on the display
    hub's vblank, src/vga.js keeps the LFB fixed at 0xE0000000 and draws through its own screen. The step: give
    src/vga.js the movable mmio_ram LFB and the DisplaySource interface, then hand it to the plugins through the
    plugin handle (core_vga) instead of vga_core.js.
  - io.js, pci.js's device registration, ide.js/virtio.js remainders, device_machine/device_plugin: the glue that
    JavaScript devices (plugins, graphics adapters) register through; it goes when those devices do.
  - buffer.js, browser/*, lib/filesystem.js's storage side: the host's side (fetch, files, IndexedDB): stays
    JavaScript by design (the page API's binds).
- 2026-12-16 The core VGA's frame buffer is device memory (an mmio_ram region at 0xE0000000), as the display
  adapter plugins' are: memory.rs's own LFB paths (in_svga_lfb in every read/write width, memcpy_into_svga_lfb,
  VGA_LFB_HIDDEN/set_vga_lfb_hidden) and vga.rs's own dirty bitmap are gone; vga.rs takes the region's written pages
  (mmio_ram::take_region_dirty_pages), the banked window and the memory clear address the region, Q35's ECAM hides
  it through mmio_ram_reserve like any device memory, and rep movs's page-at-a-time fast path now covers every
  writable region (the plugins' frame buffers too). First sub-step of handing src/vga.js to the plugins (see the
  survey above). Checked: Linux's bochs DRM driver on the core VGA (i440FX and Q35): 3 MiB through /dev/fb0 read
  back, the RGBA picture equal to the frame buffer after a full redraw, a 3-page write redrawing just rows 100-102,
  a no-change frame drawing nothing, a snapshot round trip; the vmware_svga and bochs_vga plugins and virtio-gpu as
  their baselines; tests/q35.mjs with SeaBIOS and UEFI; suites passed (VGA modes: 0 pixels differ).
- 2026-12-16 The core VGA's BAR0 moves (src/vga.js on_move → svga_move_lfb → mmio_ram_map; its place is in the
  snapshot, state[65], old snapshots 0xE0000000). SeaBIOS now puts it at 0xFE000000 (as on real hardware), OVMF at
  0x80000000, out of its ECAM window; so Q35 with UEFI no longer needs the bochs_vga plugin: v86's own VGA is the
  display everywhere, and `graphics_adapter: "bochs_vga"` without a graphics_adapter_path is it on Q35 too.
  Second sub-step of handing src/vga.js to the plugins. Checked: Q35+OVMF, Q35+SeaBIOS and i440FX: the guest's
  BAR0 equals the core's, bochs-drm binds, a write to /dev/fb0 is in the frame buffer, a snapshot round trip keeps
  the place and the contents, writes after it land; tests/q35.mjs (SeaBIOS, UEFI); graphics_adapter.mjs bochs_vga
  (only the frame buffer address differs from its baseline) and vmware_svga (same); virtio_gpu; suites passed.
- 2026-12-16 The display adapter plugins' VGA is v86's own: src/graphics_adapters/vga_core.js (2790 lines of
  JavaScript VGA) is gone. src/vga.js is also a DisplaySource (vblank_period, on_vblank, render, invalidate,
  redisplay) and draws through the display hub when a plugin embeds it; the plugin handle's core_vga (src/
  graphics_adapter.js, create_core_vga) makes it, and the plugins' CoreVGA (graphics_adapters/machine.js) wraps it:
  the frame buffer region and view, move_lfb, the ROM's place, the source's calls and the snapshot. vmware_svga
  and virtio-vga embed it (pci: false, display_source: false), bochs_vga's plugin is it with its own PCI function
  and the hub's picture. cpu.devices.vga is that one VGA whichever adapter. Checked: graphics_adapter.mjs
  vmware_svga as its baseline (2 fewer repeated 80x25 size events); virtio_gpu; from the source tree and from the
  built libv86.mjs with build/v86-{vmware-svga,bochs-vga,virtio-gpu}.js: SeaBIOS/ISOLINUX text through the hub,
  each driver binding (vmwgfx 1280x800, bochs-drm 1024x768 with the guest's BAR0 = the core's, virtio_gpu
  1024x768), a snapshot round trip (the same text screen, or the same picture with the machine stopped), the shell
  after it; Q35 + OVMF with vmware_svga (vmwgfx binds); Closure 0 errors for libv86 and the three bundles; suites
  passed.
- 2026-12-16 The i440FX's own PCI functions (00:00.0 host bridge with PAM0, 00:01.0 PIIX3 ISA bridge) are the core's:
  pci_add_i440fx_functions (src/rust/cpu/pci.rs); src/pci.js adopts them (adopt_core_function). Checked: q35.mjs,
  usb.mjs on i440FX, Closure 0 errors, suites passed.
- 2026-12-16 Task #3 started: the front-end crate src/frontend (wasm-bindgen 0.2.130; `make build/frontend/v86_front.js`):
  instantiates the core from Rust, its imports (clock, randomness, logs, the JIT's module hand-off; the calls into
  JavaScript devices answer as nothing), the setup of a serial-console machine, main_loop slices, COM1 output.
  WORK IN PROGRESS, not used by any page: tests/frontend/serial_boot.mjs does not pass yet (SeaBIOS stops early at
  an INT3 with no IDT: some setup the JavaScript devices do is still missing on this path).
- 2026-12-16 The Rust front end boots buildroot: `node tests/frontend/serial_boot.mjs` reaches the shell in 1.9 s
  (JIT; 5.7 s without; the JavaScript path 2.4 s) and runs a command over COM1. What was missing: the resets the
  core leaves to its host (0xCF9, 0x64 0xFE: reset_cpu, ps2_init, load_bios), fw_cfg's data port 0x511
  (fw_cfg_read), the port table (io_ports_flags_addr + io_ports_ready: without it port 0x92 read 0xFF, whose
  fast-reset bit rebooted SeaBIOS), and the kernel's option ROM (boot_load_kernel adds genroms/kernel.bin; the
  empty one the front end added replaced it: "No bootable device"). The test yields to the event loop on every
  slice (the JIT's modules compile asynchronously). The core and the main build are unchanged by this step.
  Next: the screen (VGA text and graphics into a canvas), keyboard and mouse, then the page API (task #5).
- 2026-12-16 The Rust front end's screen and keyboard: the core's VGA set up from src/frontend (vga_legacy_init,
  vga_regs_init, svga_allocate_memory, and new pci_add_vga_function in src/rust/cpu/pci.rs: the VGA's PCI function
  as src/vga.js registers it, so SeaBIOS runs the VGA BIOS from its ROM; BAR0 is a new kind, moved by the core
  itself through svga_move_lfb). Machine.screen_text / screen_size / screen_graphical follow the core's size events
  (src/vga.js sync_from_core); send_text / send_scancodes type through ps2_kbd_send_code (set 1, US layout).
  tests/frontend/vga_boot.mjs: buildroot's shell on the 80x25 text screen in 1.9 s, a typed command's output read
  back from the screen. The JS path is unchanged (it keeps registering src/vga.js's function). Checked: all wasm
  builds, buildroot to the shell (2.2 s), suites passed (107 ok/1 known, 15659/15659, api, devices, VGA modes),
  serial_boot.mjs. Next: graphical modes into pixels (vga_replot / vga_redraw / vga_svga8_fill), then a page.
- 2026-12-16 The Rust front end draws the graphical modes and boots floppies. src/frontend/src/screen.rs follows the
  core's VGA as src/vga.js does (mode, size, layers, dirty ranges, the vertical retrace at 60 Hz) and
  Machine.render_frame draws the screen as RGBA with the core's vga_replot / vga_redraw / vga_svga8_fill /
  svga_fill_pixel_buffer, the layers placed as the page's putImageData does (clipped: a panned layer starts left of
  the screen). src/frontend/src/floppy.rs: the drives as src/floppy.js sets them up (two 1.44 MB drive types in
  CMOS), disks fda/fdb kept in the front end, the core's floppy_io answered at once. tests/frontend/vga_modes.mjs:
  the vga_modes.asm floppy (13h, 04h, 12h, 0Dh, 06h, VBE 0x101, 12h panned with a split screen) drawn and laid out
  as tools/profile/vga_reference.mjs and putImageData would: 0 pixels differ in all seven, with and without the
  JIT. Only the front end changed (the core as in the last tested commit); serial_boot and vga_boot pass.
- 2026-12-16 The Rust front end's input and page: src/frontend/src/input.rs (key_event by KeyboardEvent.code with
  src/browser/keyboard.js's table, release_keys, mouse_move / mouse_buttons / mouse_wheel into the core's PS/2
  mouse, the rest of large movements flushed after each slice), Machine.reset. rust.html: the page (Start, Pause,
  Reset, Ctrl+Alt+Del; the text screen or a canvas from render_frame; the browser's key, mouse and wheel events
  passed on; zero-wait slices scheduled through a MessageChannel, not setTimeout's 4 ms clamp).
  tests/frontend/page.mjs: rust.html in headless Chromium boots buildroot to the shell on its screen in 3.0 s and
  runs a command typed with key events. The page's canvas checked with the VGA modes floppy (mode 12h).
  Only the front end changed. Next (task #5): disks (IDE/CD-ROM images), network, then index.html/vm.html on it.
- 2026-12-16 The Rust front end's IDE drives: new core export pci_add_ide_function (src/rust/cpu/pci.rs: the PIIX3
  IDE function as src/ide.js registers it); src/frontend/src/ide.rs sets the channels and drives up as src/ide.js
  does (a hard disk channel with hda/hdb, the CD-ROM drive on the secondary channel), keeps the images and answers
  the core's ide_read / ide_write / ide_event at once (the core answers every IDE port itself). send_text now types
  a key every 8 ms (a 16-character DOS line overflowed the BIOS's 15-key buffer). rust.html takes hda, hdb, cdrom.
  tests/frontend/disks.mjs: linux.iso from the CD-ROM to its shell in 1.7 s and a command; msdos622.img from the
  hard disk to C:\> in 9.6 s, DIR, a file written and read back. Checked: all wasm builds, buildroot (2.0 s), suites
  passed (107/1 known, 15659/15659, api, devices, VGA modes), all five front-end tests.
  Next: network (ne2k / virtio-net and the core's network stack, a WebSocket/fetch relay from the front end).
- 2026-12-17: Rust front end network: core ne2k_add + pci_add_ne2k_function; src/frontend/src/net.rs routes NE2000 frames through the core's net services (DHCP, ARP, ICMP); truthy() fix for bool core exports; tests/frontend/net.mjs (udhcpc lease, ping 2/2). All builds, buildroot 1.8 s, suites pass. Next: TCP via fetch/WebSocket relay.
- 2026-12-17: Rust front end HTTP over the guest network: port 80 connections (net_tcp NEW/DATA/RELEASE events) parsed in net.rs and relayed through the page's fetch, as fetch_network.js (N.external = localhost:N, mixed-content upgrade, 400/502 replies, multi-segment POST bodies); rust.html net option (default on). net.mjs: wget GET and a 2000-byte POST from a local server. All checks pass (this container is slower after a restart: buildroot 4.5 s for the same 636 M instructions).
- 2026-12-17: Rust front end network relay: config net_relay sends every frame to the page (no services), rust.html relay=ws://... connects a WebSocket as src/browser/network.js (queue while connecting, reconnect after 10 s). tests/frontend/peer.mjs (ARP/ping peer); net_relay.mjs and page.mjs RELAY=1 (Playwright routeWebSocket) ping through it. Core unchanged (its checks from 78c4bdd9 stand); all front-end tests pass.
- 2026-12-17: Rust front end DNS over HTTPS: config doh_server (a host, or a URL) turns off static DNS; NET_DOH questions are POSTed with fetch and the answer goes back through net_udp_reply (fake_network.js handle_fake_dns_doh); rust.html doh=. net.mjs: its local server answers DoH, nslookup and wget's lookups go through it. Core unchanged; front-end tests pass.
- 2026-12-17: Rust front end state: src/frontend/src/state.rs saves the core's linear memory (zero 4K pages left out; every device's state is there, its one global the stack pointer at its base between slices), the Display, the writable disk images and the clock; a restore checks the core's hash, grows memory if needed, clears the JIT cache (the table's modules are the old machine's) and continues the clock from the saved time (microtick offset). Saved/restored only with no JIT module compiling (jit_busy; codegen_finalize counts them). rust.html Save/Restore buttons. tests/frontend/state.mjs: restore into the same machine and into a fresh one (file, screen, a JIT loop, sleep 1), JIT on and off; page.mjs saves, clears, restores. 64 MB guest: 54 MB state, ~0.3 s each way. Core unchanged.
- 2026-12-17: Rust front end virtio: new core export pci_add_function (a whole 256-byte configuration space); src/frontend/src/virtio.rs builds a virtio function as src/virtio.js (capabilities in I/O BARs, PCI_CFG terminator), fills the core transport's fields, resets on EVENT_RESET, answers the device-specific configuration (virtio_config) and takes the models' events. First device virtio-console (config virtio_console: take_console/console_send); tests/frontend/virtio_console.mjs: echo ping > /dev/hvc0 arrives, sent text read by head. All builds, buildroot 4.4 s (636 M instructions), suites pass.
- 2026-12-17: Rust front end virtio-rng (key from crypto.getRandomValues) and virtio-net (config net_device: "virtio": the network's card, frames via virtio_net_receive / the model's send event, MAC from the control queue); virtio.rs takes single-handler notification and an empty device-specific capability as src/virtio.js. tests/frontend/virtio.mjs (was virtio_console.mjs) reads /dev/hwrng; net.mjs NET_DEVICE=virtio passes DHCP, ping, DoH, GET and POST. rust.html net_device/virtio_console/virtio_rng. Core unchanged.
- 2026-12-17: Rust front end virtio-blk (config virtio_blk: an image, virtio_blk_readonly): the core's model asks for reads and writes (virtio_blk_io), answered at once from the image here; the image is in the state (format version 2); virtio_blk_image() for the page. virtio.mjs reads /dev/vda and writes it with dd (the image changes). rust.html virtio_blk=. Core unchanged.
- 2026-12-17: Rust front end 9p filesystem: new core exports virtio_host_pop/request/reply/notify_me_after (a host model answering each request at once). src/frontend/src/fs9p.rs: virtio-9p (mount tag host9p) with one filesystem in the core's fs9p, the core's p9 steps run synchronously, file contents in memory (open fills a directory, close of an unlinked inode, ChangeSize, Write's growth by half, Read into the reply at read-end, Rename within the filesystem, RoundToDirentry); create_file/read_file for the page; contents in the state (format 3). A panic hook logs the front end's panics. tests/frontend/fs9p.mjs (page file read in /mnt, write/mkdir/mv/ls/rm, 300 KB md5 both sides); state.mjs checks a 9p file after a restore. rust.html: filesystem (default on), Send file to /mnt. All builds, buildroot 3.2 s (637 M instructions), suites pass.
- 2026-12-17: index.html/debug.html on the Rust front end: src/browser/rust_v86.js is the V86 API main.js uses (listeners and events emulator-loaded/ready/started/stopped, download-progress, screen-set-size, serial0-output-byte, net0-send; run/stop/restart/destroy, keyboard/serial/mouse, screen scale/fullscreen/screenshot, save/restore_state, create/read_file, get_instruction_counter) over build/frontend/v86_front.js, loading the profile's files itself and drawing text into the screen container's div and graphics into its canvas; main.js picks it with ?engine=rust (the debug panel is skipped). Machine config boot_order (default CD first). Not there: async/part images, JS saved states, multiboot, ACPI, sound, wisp, disk change/eject. Closure-safe (quoted names for the front end), but build/v86_all.js already failed to compile before (88 errors in other files). tests/frontend/main_page.mjs: debug.html?profile=buildroot6&engine=rust reaches the shell (4.5 s), keys incl. a Shift chord, a /mnt file, save/clear/restore. All builds, buildroot 3.0 s (635 M instructions), front-end tests and suites pass.
- 2026-12-17: Rust front end virtio-input (config virtio_input: "keyboard" or "tablet", as src/virtio_input.js: 00:10.0, ports 0x6800..., QEMU's names/IDs/event bits/axes in the select/subsel window, class 09 00/09 80), its model the core's: the keyboard's scancodes (send_scancodes) also go to it; the tablet takes mouse_absolute(x, y, w, h) (new), mouse_buttons and mouse_wheel. virtio.rs: Options.class_code, writable devcfg fields (select, subsel). tests/frontend/virtio_input.mjs (Alpine x86 from /root/jitwork; skipped without it): the guest's /dev/input/eventN reads a key (KIND=keyboard) or position/click/wheel. select/subsel are not in saved states (transient). All builds, buildroot 3.4 s (636 M instructions), front-end tests and suites pass.
- 2026-12-17: Stopped for the day; the four overnight scheduled tasks are paused (disabled, not deleted). Next: sound (SB16/speaker → WebAudio), virtio-balloon/snd, wisp, async disks, the v86_all.js Closure errors (task #8), the V86-API branch (task #6).
- 2026-12-21: Resumed the scheduled port. Rust front end sound and core events (src/frontend/src/sound.rs): the core's event queue (src/rust/cpu/events.rs) is now drained after every slice (before, it was never cleared: a slow leak), keeping the PC speaker's gate and tone, the SB16's DAC on/off and rate, PS/2 mouse-enable and the VMware pointer mode, and popping guest clipboard texts. The SB16 is set up as src/sb16.js does (config sound: false leaves it out); sound_state() = [tone Hz, DAC on, rate], dac_take() = the next samples (left then right). src/browser/rust_v86.js plays them with WebAudio (square-wave oscillator, scheduled buffers; disable_speaker honoured; suspended on stop). Not applied: the SB16 mixer (volumes, gains, treble, bass); rust.html has no sound yet. tests/frontend/sb16.mjs: tests/devices/sb16.asm's expectations (serial, 256 ramp samples, DAC on, 11111.1 Hz) and tests/frontend/pcspeaker.asm's 1000.15 Hz tone; main_page.mjs checks the WebAudio graph. All builds, buildroot 2.0 s (636 M instructions), front-end tests and suites pass.
- 2026-12-21: rust.html plays sound as src/browser/rust_v86.js does (the PC speaker's square wave, the SB16's samples in scheduled buffers; suspended while paused; sound=0 leaves the SB16 out). page.mjs checks the WebAudio graph. Buildroot 2.2 s (636 M instructions), page tests and suites pass.
- 2026-12-21: Rust front end virtio-balloon (config virtio_balloon, as src/virtio_balloon.js: 00:0b.0, ports 0xD800..., the core's model; its configuration read from the model's counts): balloon_inflate/deflate, balloon_pages ([target, actual]), balloon_get_stats/balloon_take_stats ({MEMFREE, ...}), balloon_cleanup/balloon_take_zeroed (free page hinting). tests/frontend/balloon.mjs (buildroot 200 MB, also JIT=0): hinting zeroed 120 MB and the state shrank 112 -> 65 MB; statistics; inflated by 30000 pages the guest's memory 174 -> 57 MB, deflated back.
- 2026-12-21: Rust front end virtio-snd (config virtio_snd, as src/virtio_snd.js: 00:0f.0, ports 0x7800..., the core's model): its started stream and samples (S16/S32, mono/stereo) come as model events and go to the page through dac_take/sound_state like the SB16's (at most 2 s kept). tests/frontend/virtio_snd.mjs: tests/frontend/pcm_play.c (a raw-syscall ALSA player built with clang for i386, sent over 9p) plays 9600 frames in Alpine and the page takes exactly them at 48000 Hz. Both steps: all builds, buildroot 2.2 s (636 M instructions), front-end tests and suites pass. (One vga_modes run timed out after printing ok while the Alpine test and clang ran beside it; three reruns exit 0 in ~18 s.)
- 2026-12-21: Multiboot ported from JavaScript into the core: src/rust/cpu/multiboot.rs (was src/cpu.js load_multiboot_option_rom, ~250 lines: header search, the option ROM, the load on `in eax, 0xF4` with the info at 0x7C00, command line, memory map from in_mapped_range, the address-field and ELF32 loaders, the module, flat 32-bit protected mode). cpu.js now calls multiboot_prepare/multiboot_load (its kvm-unit-test write hooks stay); the read_elf import is gone. The Rust front end takes multiboot (with initrd, cmdline); the facade and rust.html pass it. tests/frontend/multiboot.mjs: tests/frontend/multiboot.asm reports magic, command line, memory map and module identically on the front end and the JS emulator, and as the old JS loader did (checked against the baseline worktree). nasm (15659, all booted through multiboot) passes; all builds, buildroot 2.4 s (635 M instructions), front-end tests (all exit 0) and suites pass.
- 2026-12-21: Rust front end ACPI (config acpi, cpu_cores 1-8; as src/acpi.js and src/cpu.js): acpi_enabled, smp_init(cores), the core's ACPI registers and PM timer with the PM block at 0xB000, PIIX4's ACPI function at 00:07.0. SeaBIOS hung on the SMM handshake (it spins until port 0xB3 reads 0, which only src/cpu.js answered): the core now answers 0xB3 with 0 and the JS handler is gone. The facade passes acpi/cpu_cores. tests/frontend/acpi.mjs: buildroot with acpi and 2 cores sees APIC/DSDT/FACP and the acpi_pm clocksource; without acpi no tables. (This kernel has no SMP: nproc 1 and no I/O APIC lines, the same as with src/cpu.js.) On a loaded host the kernel can reject the PM timer's rate (it measures it against the PIT over 50 ms of host time: 108-150%), with src/cpu.js as well (4 of 4 parallel runs); the test accepts that rejection, since the timer was read. All builds, buildroot 2.2 s (635 M instructions), front-end tests (all exit 0) and suites pass.
- 2026-12-21: Rust front end SB16 mixer (src/frontend/src/sound.rs Mixer, as src/browser/speaker.js SpeakerMixer): the core's mixer events (volumes of master, DAC and PC speaker per channel; master gains; treble; bass) kept as numbers, mixer_state() = [master L/R with gains, DAC L/R, speaker L/R, treble L/R dB, bass L/R dB]; sb16_mixer_reset after setup (src/sb16.js did it on speaker-has-initialized) and sb16_mixer_full_update after a restore. src/browser/rust_v86.js and rust.html build the same per-channel WebAudio graph (DAC/speaker volume -> 2000 Hz high shelf -> 200 Hz low shelf -> master -> merger) and apply mixer_state when it changes. tests/frontend/sb16.mjs: the reset defaults (-14 dB master and DAC, -18 dB speaker), writes through ports 0x224/0x225 (master 0 dB with +12 dB gain, treble +14 dB), and a save/restore keeping them; page.mjs and main_page.mjs check the page applied the settings. All builds, buildroot 2.4 s (635 M instructions), front-end tests (all exit 0) and suites pass.
- 2026-12-21: New goal from the user: reliable profiling tools that are immune to jitter (section "Plan: reliable profiling, immune to jitter"); queued after the Rust front end's last areas (async disks in progress, wisp).
- 2026-12-21: Rust front end remote disk images (src/frontend/src/ide.rs; as src/buffer.js AsyncXHRBuffer): hda/hdb/cdrom may be { url, size }: 256-byte blocks fetched with HTTP range requests as the guest reads them (the missing span in one request, 3 tries; a server ignoring ranges works too), the first two at create for the MBR/geometry; the core's read finishes later (ide_read_done). The guest's writes stay in written blocks, which a state keeps (state VERSION 4: the other blocks are fetched again). The facade passes { url, async: true, size } through (size from a HEAD request when missing), so debug.html?profile=custom&hda.url=... works. tests/frontend/async_disk.mjs: linux.iso from a CD URL (6.2 of 6.5 MB read), msdos622.img from a disk URL (0.66 of 64 MB read to the prompt), a written file back on a second machine from the state; main_page.mjs boots hda.url through the page (0.4 MB read). All builds, buildroot 2.5 s (635 M instructions), front-end tests (all exit 0) and suites pass.
- 2026-12-21: Rust front end wisp (config wisp_url, src/frontend/src/wisp.rs; as src/browser/wisp_network.js): the guest's TCP connections (the core's TCP, every port) become streams of one WebSocket to a wisp v1 server: CONNECT with the address and port the guest dialled, DATA both ways, CONTINUE credit (stream 0's for new streams; the guest's data queued until the server grants more), CLOSE both ways (a shutdown closes, wisp has no half-close); reconnects 10 s after the server closes. DHCP/DNS stay the core's services. The facade and rust.html take wisp:// and wisps:// relay URLs. tests/frontend/wisp.mjs (its own WebSocket and wisp server, credit 2): GET, a 100 kB POST and a 300 kB download from 10.20.30.40:8080 (3 streams, 72 DATA frames, 35 CONTINUE waits). (busybox wget --post-file sends no body here, so the test posts with --post-data.)
- 2026-12-21: Rust front end send_text paced by the guest as well as the clock: the next key waits for 8 ms and 2 M guest instructions (or the guest waiting in HLT), so a loaded host no longer outruns the guest (async_disk lost a key in one round: "c:\w.xt"); two async_disk, disks and vga_boot at once pass. Also seen: node 24 can hang in process.exit (main thread joining a concurrent Sparkplug compile job that waits for a GC: a V8/Node deadlock, gdb backtrace; vga_modes after "ok"); the round runs the front-end tests with --no-concurrent-sparkplug. With wisp: all builds, buildroot 2.4 s (636 M instructions), front-end tests (all exit 0) and suites pass.
- 2026-12-21: Jitter-immune profiling, step 1 (exact counts) done: tools/wasm-count (Rust, wasmparser/wasm-encoder) instruments a core so every function counts the WebAssembly instructions it executes (a counter add at the start of each straight-line run: exact); tools/profile --deterministic hands the JIT's modules over after the current slice (compiled at once) so a run on the virtual clock repeats exactly; --count instruments each build, runs it deterministically (--count-runs, 2) and reports guest and core instructions per mark, whether the runs agree, the change against the first build (to 0.001 %), the work by function and the functions that changed most. Buildroot to the shell: 635,827,958 guest and 29,256,748,061 core instructions on every run (CPU time spread 13 %); before --deterministic the core count varied 1.9 %. docs/profiling.md has the section. Next: the JIT modules' own instructions, bootstrap intervals and host-noise calibration for the timing runs, a one-command compare.
- 2026-12-21: Jitter-immune profiling, step 1b done: the JIT's generated modules are counted too. tools/wasm-count is now a library (src/lib.rs: instrument_core, instrument_jit) and a command; built for wasm32 (C-ABI alloc/instrument_jit/output_ptr), tools/profile/child.mjs instruments each generated module as it is made (instantiate and new Module paths) so its straight-line runs add into one imported i64 global e.__jit_count. --count reports core and generated M per mark, and the total per guest instruction. Buildroot to the shell: 29,256.7 M core + 13,223.9 M generated (66.8 per guest instruction), both runs identical; the core count is unchanged by instrumenting the JIT. Next: bootstrap intervals and host-noise calibration for the timing runs, a one-command compare with verdicts, a determinism test.
- 2026-12-21: Jitter-immune profiling, steps 3 and 4: timing runs with two builds or more get a bootstrap 95 % interval of the median per-round change and a verdict (faster / slower / the same within ±--margin %, default 1 / how many rounds would tell); a fixed ~50 ms piece of work timed before each round reports the host's noise floor and drift. Children now run with --no-concurrent-sparkplug (one hung at exit in an 8-round run). A vs itself, 8 rounds: host spread 37.5 %, interval -24 % to +5 %, "not separable" -- the case for --count. Next: a one-command compare of two git revisions, and a determinism test.
- 2026-12-21: Jitter-immune profiling, steps 5 and 6 done: tools/profile/compare.sh [rev] builds the revision in build/compare/<commit> and compares it with the working tree (--count plus timing verdicts); --fail-above P exits 2 when the exact work grows more than P %; --count exits 3 when its runs disagree; tests/profile/determinism.sh (3 counted boots to 300 M instructions, 15 s) passes 3/3. Instruction marks under --deterministic are now checked at slice ends (on the 20 ms poll the three runs stopped at different points: 22.83/22.74/22.83 G). HEAD vs working tree: timing +14.3 % "not separable", counts 0.000 %. Left from the plan: perf counters (no perf on this host).
- 2026-12-21: Rust front end: disks changed and ejected at run time. floppy.rs eject_disk/disk, ide.rs cdrom_set/cdrom_eject (as src/ide.js set_cdrom/eject: has_disk, disk_bytes, status, unit attention, medium_changed NOT_PRESENT, IRQ); Machine set_floppy/eject_floppy/floppy_disk/set_cdrom (bytes or {url,size} read remotely)/eject_cdrom; rust_v86.js set_fda/fdb, eject_fda/fdb, get_disk_fda/fdb, set_cdrom (also {url, async}), eject_cdrom. tests/frontend/disk_change.mjs: MS-DOS, dir d: fails, linux4.iso inserted and listed (BOOT <DIR>), ejected (fails again), freedos722.img into A:, a file written and found in floppy_disk(0), ejected. Round 12: all builds, buildroot 2.6 s (636 M instructions), every front-end test exit 0, suites pass. Left on the front end: split images (use_parts), JS-emulator initial_state.
- 2026-12-21: Rust front end: split images (use_parts, as src/buffer.js AsyncXHRPartfileBuffer). ide.rs Parts {basename, extension (.img.zst: both), chunk, zstd}: without fixed_chunk_size the range read is fetched as name-start-end.ext, with it the whole chunks holding it (.zst decompressed by the core's zstd: Core::zstd_decompress); image_from_config used for the config and set_cdrom; rust_v86.js passes use_parts/fixed_chunk_size (size required) for hda/hdb/cdrom and set_cdrom. tests/frontend/parts_disk.mjs: MS-DOS boots from msdos622-<s>-<e>.img parts (0.54 of 64 MB read), a file written and read back; linux4.iso as 64 KiB zstd chunks put in with set_cdrom and listed. Round 13: all builds, buildroot 2.1 s (635 M), 25 front-end runs exit 0, suites pass. Left on the front end: the JS emulator's initial_state.
- 2026-12-21: Rust front end restores the JavaScript emulator's saved states (initial_state; restore_state of either format): src/frontend/src/js_state.rs reads the file (zstd or not; the core checks the header), the JSON tree and its buffers, and writes each saved value where src/cpu.js set_state and the devices' set_state put it: registers, FPU/SSE, APIC/IOAPIC, RTC, DMA, ACPI, PS/2, UARTs, FDC (and its disks), IDE channels and drives (a SyncBuffer image replaces this machine's), PCI spaces, PIT, NE2000 registers, PIC, SB16, VMware mouse, LPT, fw_cfg, VGA/SVGA, the packed memory; then the display is resynchronised through its mode/size events. New core export guest_memory_offset. Not yet: virtio devices, 9p, USB, HD audio, TPM (an error names the device). tests/frontend/js_state.mjs: the JS emulator boots linux4.iso and saves; the Rust machine restores it (raw and zstd): the same screen, and the shell answers. Round 14: all builds, buildroot 3.3 s (636 M), 26 front-end runs exit 0, suites pass.
- 2026-12-21: handoff for a cleared history: CONTINUE.md (how to continue, how to test); the round and suite scripts
  moved from the scratchpad to tools/port/ (round.sh, suites.sh; output in build/port). In progress, not yet tested:
  JS states with virtio devices (tools/port/wip-virtio-js-state.patch: transport fields, console size, balloon
  counts, blk image, snd stream, input events); 9p, USB, HD audio, TPM states still give an error.
- 2026-12-21: JS-emulator states with virtio devices: the WIP patch applied (virtio.rs virtio_find, virtio_set_transport,
  virtio_console_size, virtio_input_select; js_state.rs restore_virtio after restore_cpu; an error only for 9p, USB,
  HD Audio, TPM, and for a virtio device this machine lacks). New tests/frontend/js_state_virtio.mjs: the JS emulator
  boots buildroot with virtio-console, -balloon and -blk, writes /dev/hvc0 and /dev/vda, fills the balloon to 5000
  pages and saves (54.6 MB); the Rust machine restores it: the blk image with the write, the balloon at 5000/5000, the
  shell answers, /dev/vda reads back, /dev/hvc0 written, the balloon emptied. Passes with JIT on and off. Added to
  tools/port/round.sh; round 15 running. The plan's "Status and remaining work" block rewritten (A 9p with basefs and
  states, B USB/HD Audio/TPM, C the page switch, D the V86 API branch, E open issues).
- 2026-12-21: Round 15 passed (all builds, buildroot 2.6 s / 635 M, 27 front-end runs exit 0, suites pass): the virtio JS-state step committed; the patch file deleted.
- 2026-12-21: A1 done: the Rust front end's 9p base filesystem (filesystem: { basefs, baseurl }; basefs the JSON, a URL or { url }, fetched in create). fs9p.rs loads the tree through the core's fs9p_load (lib/filesystem.js LoadRecursive) and sets the used size; a file still at baseurl is fetched (baseurl/<sha256>, .zst decompressed by the core's zstd, 3 tries) when the guest reads it, writes it or changes its size: the request waits (fs9p_run resumes it at that step) and every request waiting for the same file shares one fetch; the file is then STATUS_OK and kept like any other. Machine.load_file(path) (a promise) for the page; rust_v86.js passes basefs/baseurl and awaits load_file in read_file. tests/frontend/fs9p_base.mjs (its own HTTP server): the tree listed with nothing fetched, a file read (fetched once), a symlink, a zstd file's md5, an append, a file fetched for the page, an untouched file never fetched; JIT on and off. Round 16: all builds, buildroot 3.4 s (636 M), 28 front-end runs exit 0, suites pass.
- 2026-12-21: A2 and A3 done. js_state.rs restore_9p (lib/9p.js Virtio9p.set_state, lib/filesystem.js FS/Inode set_state): the transport, version, msize, reply and fids, every inode (mode, directory entries, sha256 or symlink, device numbers, the fields, lock regions), the qid counter, the files' contents, the sizes; a state with mounts is an error. Found by the Arch state: the core's host-side virtio model kept one current request (HOST_CHAIN), so a 9p request waiting for a fetch lost its reply when the next request was popped (the guest hung on `ls /usr/bin | wc -l`): new core exports virtio_host_hold/virtio_host_resume/virtio_host_drop_held, used by fs9p.rs; fs9p_base.mjs now reads two unfetched files at once (fails without the fix). tests/frontend/js_state_9p.mjs: the JS emulator with a base filesystem (files on disk) writes and saves; the Rust machine (the same files over HTTP) restores: the written file, the cwd, base files fetched now, a write and a remove. tests/frontend/arch_state.mjs: the site's archlinux profile (arch_state-v3.bin.zst from i.copy.sh in images/arch-dl, 9p root at https://i.copy.sh/arch/) restored; typed commands read /etc/os-release (Arch Linux 32), list /usr/bin (2596) and write a file. Round 18: all builds, buildroot 2.5 s (636 M), 30 front-end runs exit 0, suites pass.
- 2026-12-21: B closed without porting: no profile in src/browser/main.js or the pages sets usb, tpm or audio_device ("hd_audio"), so the Rust front end leaves them out; a JS-emulator state with one of them stays an error that names the device. Port them when a page needs them.
- 2026-12-21: C done: the page (src/browser/main.js, debug.html and index.html) runs on the Rust front end by default; index.html?engine=js keeps the JavaScript emulator. Before the switch the profiles were compared on both engines (tests/frontend/profiles.mjs: every profile whose images are in images/: freedos, windows1, linux26, linux4, buildroot, buildroot6, tinycore); found and fixed: the default boot order (floppy first with fda, the hard disk with hda, as src/browser/starter.js: windows1 tried the CD first); added cpuid_level and bzimage_initrd_from_filesystem (the archlinux-boot profile: the kernel and initrd picked in / and /boot of the base filesystem as get_bzimage_initrd_from_filesystem does, fetched and decompressed before the machine is set up; tests/frontend/fs9p_kernel.mjs). For the compiled page: main.js's emulator is of unknown type to Closure Compiler (it inlined V86's get_instruction_counter into the UI), and rust_v86.js names its file options in full (a loop over their names read renamed properties). mac_address_translation (4 profiles) is not done: a JS state's NE2000 keeps the state's MAC in the Rust front end. index.html itself needs E2 (the bundle did not build); with E2's changes, PAGE=index.html profiles.mjs passes on both engines. Round 20: all builds, buildroot 2.5 s (636 M), 32 front-end runs exit 0, suites pass.
- 2026-12-22: E1 fixed: the rare hang of tests/api/state.js after a restore. A state saved while an async CD-ROM read was under way (the core had asked ide.js for the bytes, the guest waited with BSY) restored the waiting drive, but set_state cancelled the read (cancel_io_operations, ide_cancel) and nothing asked for it again: the guest waited forever. The save at 2 s fell into a read when the host was busy, so the rate followed the load: 11 of 15 runs hung with 4 at once; saving at 600 ms hung every time. Now ide.js saves the read or write under way (state[29], from the core's ide_pending: its kind, start, length and continuation) and after the restore the core asks for the read again (ide_resume; a DMA write ends, its bytes were in the image). tests/api/state-pending-read.js saves in the middle of the 100th read (fails without the fix: stuck at "Loading /boot/bzImage"); in suites.sh and the Makefile's api tests. state.js: 24 of 24 runs with 4 at once passed. Not changed: the Rust front end's own states (its remote image reads, src/frontend/src/ide.rs) have the same window: a read under way at save time completes only if its id matches after the restore. Round 22 passed.
- 2026-12-22: E2 fixed: build/v86_all.js (index.html's bundle) builds with 0 Closure Compiler errors (it had 88) and runs. src/externs.js declares the properties the devices define with Object.defineProperty from lists of names (the views over the core's fields: channel_*, cmd_buffer, crtc, pixel_buffer, inodes, ... and 239 names found as strings in dma, floppy, ide, ne2k, sb16, vga, virtio, filesystem, uhci and q35 that are also used as properties): ADVANCED renamed the dotted uses but not the defined names, so the compiled page broke at run time (engine=js: "could not read the boot disk"). The Makefile builds v86_all with --define=ARCH_PLUGINS=true (else x86_64 profiles: "needs v64.wasm"). round.sh builds v86_all.js and runs tests/frontend/profiles.mjs on index.html with both engines (7/7 each). Round 23: all builds, 34 front-end runs exit 0, suites pass. With E2 the list A-E is done; the work stops here (the user's instruction) and the scheduled tasks are deleted.
- 2026-12-22: Speed of the Rust front end on the page (Chrome CPU profiles of debug.html, buildroot; tools: a Playwright CDP profile grouped by core, JIT modules, front end, page). With a busy guest, the core and its compiled code are ~85 %, the front end and page ~8 % (the text screen's rows built and decoded on every frame, a task and postMessage each 1 ms slice, performance.now looked up through Reflect on every clock read); an idle shell is 93 % idle. Three changes: run_slice runs the core's 1 ms slices in a row up to 4 ms while it wants to run on (not while send_text is typing: its keys are paced by slices); screen_text_version (the cells, size and mode compared) so the page fetches the rows only when the text screen changed; performance.now looked up once. Instructions per second in the guest, 3 rounds each before / after: a shell arithmetic loop 318 -> 351 M/s (+10 %), a loop printing to the screen 140 -> 185 M/s (+32 %). Round 24: all builds, 34 front-end runs exit 0, suites pass.
- 2026-12-22: Fix: on the Rust front end, the page's serial console (xterm.js, when build/xterm.js is there) threw "Cannot read properties of undefined" in the built page (main.js writes to emulator.serial_adapter.term) and showed nothing: set_serial_container_xtermjs was a no-op. It now makes src/browser/serial.js's SerialAdapterXtermJS (as the JavaScript emulator does) with a bus over the facade's events (serial0-output-byte; serial0-input to COM1). tests/frontend/serial_xterm.mjs (debug.html, index.html, index.html engine=js; skipped without build/xterm.js; fails on the old facade); round.sh builds build/xterm.js (the Makefile's rule) and runs the three. Round 25 passed. In round 25 the boot timing step (tools/profile/profile.mjs, the JavaScript emulator) once hung for 20 minutes with no CPU used (killed; 3 of 3 runs alone passed): not reproduced, to watch.
- 2026-12-22: Every site profile tested, and the page's list cut to the systems that boot. tools/port/os_server.mjs serves the repo and /images/ from images/ or i.copy.sh (cached in images/upstream/ up to 300 MB a file, larger ones by range; CORS); tools/port/os_check.mjs boots profiles on debug.html with the release core and BIOS (debug.html's debug builds are slower and stop at debug assertions; DEBUG_BUILDS=1 keeps them) and records errors, instruction counts, the screen and a screenshot per profile (build/os-check/<engine>/). builds.kolibrios.org (the kolibrios profile's image) was added to the environment's allowed hosts. All 137 profiles on the Rust engine, the unclear ones on the JavaScript emulator and on upstream v86 (master, built in a scratch worktree) for comparison. Fixed on the Rust engine: (1) JS states of an older v86 (state[56]/[57]: only the primary IDE channel; the APIC and I/O APIC as lists) were refused: haiku, reactos, windows-me, 9front now restore (js_state.rs, as src/cpu.js); (2) a state whose memory is smaller than the machine's was refused (windows-me: 128 MB state, 256 MB profile): now the guest gets the state's size, as src/cpu.js; (3) whole-file .zst images (forthos20.img.zst) were not decompressed (rust_v86.js passes <name>_zst_size, Machine.create decompresses with the core's zstd); (4) split images of 4 GB and more had an empty first part (ide.rs fetch_span truncated to (size - first) as usize, 32 bits on wasm32): archhurd, chokanji4; (5) core: two PIT counter reads closer than performance.now's resolution gave the same count, so 386BSD's delay calibration divided by zero (trap 18) every time on the Rust engine (the JS emulator 1 in 3): pit.rs read_time makes a counter's reads at least 2.5 ticks apart (at most 1 ms ahead of the clock; not part of the state). Not working: openbsd-boot (Maximum call stack size exceeded; upstream too), 9legacy (on this branch's core with either engine, works on upstream: right after the kernel starts it jumps to 0xb0231, zeros under the VGA hole, while switching to real mode with the IDT at 0/1023, then "Unimplemented: #GP handler"; not the JIT, not the decoded cache: both off, the same; to find), icaros (blank after 3 minutes, upstream too). index.html's list leaves out 9legacy and icaros (90 systems). Page redesign: a header with a search box (every word must match the row) and a count, the filters in a collapsible panel of chip groups, the systems as cards (name, notes, tags), the setup table stacked on phones (no horizontal scroll at 360 px). Still the same element ids and the same row markup, so main.js's filters work unchanged. On the v86api branch the .zst and 4 GB fixes still need to be applied. Round 26 passed.
- 2026-12-22: 9legacy and OpenBSD (openbsd-boot, from scratch) fixed in the core; both boot on both engines (9legacy to its rc, OpenBSD to login:). (1) 9legacy: the 16-bit instruction pointer wrapped at 64k on every instruction once EIP was 0x10000 or more; Plan 9's switch to real mode far-jumps to 0x48:0x100229 (a 16-bit segment with a 4 GB limit), so EIP drifted into zeros. Now it wraps only when one instruction runs past 0xFFFF (tests/x64/issues/ip_wraparound_1253.asm still passes). (2) A fault while delivering a fault recursed until the JS stack overflowed: call_interrupt_vector now raises #DF for contributory/page-fault pairs and a triple fault resets the machine (port 0x64 0xFE). (3) OpenBSD's switch to PAE writes cr3 = page directory | 0xfe0 with 32-bit paging (the PDPT in the last 32 bytes of that page) and then sets CR4.PAE: set_cr3 cleared those bits, so the PDPT was read from the wrong place (all zero) and the kernel triple-faulted. CR3 now keeps its low bits; the 32-bit walk masks them, load_pdpte aligns to 32 bytes. (4) Without ACPI the machine has no APIC (CPUID says none) but SeaBIOS writes an MP table with an I/O APIC; OpenBSD's mpbios trusted it and panicked (apic_intr_establish of non-apic interrupt 0xa). pci.rs hides the MP floating pointer once the BIOS segment is made read-only, when ACPI is off. tools/port/os_check.mjs also maps build/v64-debug.wasm (the JavaScript emulator's core) to its release build. index.html lists 9legacy again (91 systems; Icaros left out). Round 27 passed.
- 2026-12-22: Icaros works with ACPI: its profile gets acpi: true (it boots to the desktop, 1920x1080, on both engines; without ACPI it stayed blank). index.html lists it again (92 systems, every system now listed). Round 28 passed.
- 2026-12-22: Regression tests, Android, x86_64 and WebGPU on the Rust front end. (1) Core tests (tests/x64/issues): ip_16bit_above_64k (9legacy's far jump to a 16-bit segment above 64k), cr3_low_bits_pae (OpenBSD's cr3 = page directory | 0xfe0, then CR4.PAE loads the PDPT from there), double_fault_contributory (#NP while delivering #GP is #DF, error code 0); all three fail on the core of cbbb45ee and pass now. tests/frontend/os_boot.mjs boots the systems fixed on this branch (9legacy, openbsd-boot, icaros, 386bsd, haiku, windows-me, forthos, archhurd, templeos) through tools/port/os_check.mjs and checks each one's marker; in round.sh (Rust engine only, at the user's request: the JavaScript emulator is not looked at any more). (2) Android: the Rust facade typed nothing from phone keyboards (Android's keydown has no code, keyCode 229; the text comes as input events) and touch did not move the guest's mouse (no pointer lock on Android). rust_v86.js now sends insertText/insertLineBreak through send_text and deleteContentBackward as a backspace in the same typing queue (screen.rs scancode maps \b; a backspace sent around the queue overtook the text), and a finger moved over the screen moves the mouse, a tap clicks. tests/frontend/android.mjs (Playwright's Pixel 7): the list without horizontal scroll, FreeDOS typed on the phone keyboard with a backspace, windows1's mouse moved by touch; in round.sh. (3) x86_64 on the Rust front end: cpu_type "x86_64" loads build/v64.wasm (v86*.wasm -> v64*.wasm, as starter.js) and turns long mode on (it was always off). New profile templeos (TempleOS 5.03, images/TempleOS.ISO from templeos.org, not on i.copy.sh), listed with a new 64-bit filter. (4) WebGPU (src/frontend/src/gpu.rs, opt in: ?webgpu=1, V86 option webgpu): a fragment shader does vga_replot + vga_redraw + the layers from the planes in the core's memory (all shift modes, 256 colours, CGA address substitution, panning and split screen); the VBE modes are drawn by render_frame and uploaded. WebGPU through js_sys::Reflect (no web-sys). Where WebGPU is missing the page keeps the 2D canvas. tests/frontend/webgpu.mjs compares the GPU's picture with render_frame in the 7 modes of tests/devices/vga_modes.asm: 0 pixels differ in each; in round.sh. Headless Chromium here can't present a WebGPU canvas (the device is lost even for a bare clear: no shared image backing), so tests use webgpu=offscreen (a texture of its own, read back). (5) Faster drawing on both paths: a frame of a legacy mode with nothing to replot or redraw and the same layers is not drawn again (render_frame returns nothing; gpu_draw skips). TempleOS's racing demo Varoom: the page's draw per frame 1.53 ms -> 0.37 ms (CPU) / 0.06 ms (WebGPU); the guest's own FPS stays 7-8 (its CPU, 99 %, is the limit: the 64-bit JIT runs 96 % of its instructions compiled). Rounds 30/31: js_state hung once in the JavaScript emulator's boot (3 of 3 alone pass; as the earlier profile.mjs hang), icaros reached its desktop after the 150 s os_boot gave it (150-200 s, the last commit's front end too): os_boot now waits 210 s.
- 2026-12-22: The built page (index.html, build/v86_all.js) loads build/v86.wasm?<version>: the facade's v86 -> v64 rename for cpu_type x86_64 needed the .wasm at the end, so TempleOS got the 32-bit core there ("requires a 64-bit capable processor"); the query is kept now. Found by booting systems from the local package (serve.py).
- 2026-12-22: Every system of the page's list (93) booted on the Rust front end (os_check, 90-210 s each): all boot. Prompt-only ones typed into: sectorlisp answers (CAR (QUOTE (A B))) with A, bootbasic print 6*7 with 42, unix-v7 to its # shell, t3xforth loads, sectorforth answers (its !! for an unknown word: it has no number literals); 86dos/msdos4 wait for the date, mcp at its prompt; netboot.xyz waits for DHCP (the network relay is blocked in this container). Fixed: (1) Fiwix failed ("timeout on hard disk", no root filesystem) when its 1 MB parts came slowly (~0.5-1.3 s from i.copy.sh): the guest's clock now stops while it waits for a remote disk (lib.rs freeze_clock/thaw_clock: between the core's slices only, since a slice runs until its time is up; at most 5 s a wait); with every part 1.5 s late it boots in 72 s, the front end before failed. (2) Split images with fixed parts: each part fetched once (a read needing a part in flight waits for it; two fetches of one part were seen), and a read that goes on where the last ended fetches the next 4 parts ahead: Icaros to its desktop with every part 300 ms late 123 -> 93 s (11 % more requests; 16 ahead: 91 s, 50 % more), no change without delay (55-59 s both). (3) tools/port/os_server.mjs cached nothing from i.copy.sh: Node's fetch asks for brotli, and the compressed HEAD answer has no Content-Length; HEAD asks for identity now (every split image was fetched from i.copy.sh on each read in os_check). DELAY_MS delays its images (a slow network). tests/frontend/os_boot.mjs runs fiwix with DELAY_MS=1500 ("(root):~#"). Round 34 passed.
- 2026-12-22: The core's clock import (microtick) is a plain JavaScript function now (lib.rs clock_import: performance.now() + the offset, or the frozen clock, from a state object Rust updates when they change). A CPU profile of TempleOS's Varoom on the Rust engine had ~15 % in clock reads: performance.now 6.8 %, the rest wasm-bindgen's closure call into the front end and back (invoke, the thread-local, wasm-to-js, getDataViewMemory0); the core reads the clock after every batch of instructions and at every RDTSC. Varoom, guest instructions per second (counter sampled every 0.5 s, wraps added up), 5 alternating rounds each: 330 -> 372 M/s median (+12.6 %, faster in 4 of 5 pairs). Round 35 passed.
- 2026-12-22: RDTSC reads the clock less (cpu.rs read_tsc): one within 1000 instructions of an RDTSC that read it takes the clock as unchanged and goes through the existing extrapolation (always below one step of the clock, so the TSC stays monotonic); every main_loop, a core switch (smp.rs) and set_tsc start over (a halt doesn't count instructions). TempleOS reads the TSC ~1.2 million times a second (Varoom), each a performance.now() (~57 ns; the browser's clock moves in 5-100 µs steps). Varoom, 3 alternating rounds each: 379 -> 425 M instructions/s median (+12 %, faster in every pair; with the clock import before it, about +26 % in all with both). Round 36 passed (kvm-unit-tests, the Linux boots and os_boot included).
- 2026-12-22: jit64 compiles x87 instructions with a memory operand (Insn::X87, x87_form): fld/fst/fstp m32 m64, fild m16 m32 m64, fist/fistp m16 m32, fistp m64, and fadd fmul fcom fcomp fsub fsubr fdiv fdivr with m32 m64. The module checks CR0.EM/TS (set: the interpreter runs it and raises #NM), does the memory access itself (a fault leaves before the FPU changes; a store's pop comes after its write) and calls j64_x87, which does what fpu.rs's handlers do on the value (80-bit softfloat as before). Before, each went through j64_interp1 (decoded again, the interpreter's dispatch): in Varoom ~2.2 M a second (HolyC's F64 is x87), now ~0.3 M (register forms such as fstp st(i) are still interpreted). Varoom, 3 alternating rounds: 425 -> 497 M instructions/s median (+17 %, every pair). tests/x64/long/36_x87_mem_jit.asm (sync jit64: every form compiled gives the interpreted run's results and status words, the values, #NM with CR0.TS); it catches a wrong fadd in j64_x87 (synchronous compilation needed: with the default asynchronous one the module came too late). From these three changes together (clock import, RDTSC, x87), Varoom 330 -> ~497 M instructions/s, about +50 %. Round 37 passed.
