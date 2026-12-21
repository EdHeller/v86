# Profiling and timing

## tools/profile: where a boot's time goes, and how long it takes

`tools/profile/profile.mjs` boots a guest in Node (24 or later) on `build/v86.wasm` (32-bit) or `build/v64.wasm`
(x86_64) and reports:

    node tools/profile/profile.mjs --cdrom alpine-virt-3.24.3-x86.iso
    node tools/profile/profile.mjs --arch x86_64 --cdrom alpine-virt-3.24.3-x86_64.iso
    node tools/profile/profile.mjs --help

- **Seconds by area** (V8's sampling profiler): compiled guest code, core functions called from it, the main loop
  and dispatch, the interpreter, the JIT generating code, the engine compiling modules, devices in JavaScript,
  garbage collection, idle; per phase when there are several marks (`--mark name=regex`, found in the serial output).
- **Self and inclusive time by function** of the core (Rust names demangled) and of JavaScript.
- **Boot timeline**: the console lines (serial and text screen) that were followed by the most time: what the
  guest was doing while the user waited.
- **Guest instructions by function** with `--guest-map System.map` (boot the kernel with `nokaslr`, e.g.
  `--bzimage vmlinuz --initrd initramfs --cmdline "... nokaslr"`): the guest's instruction pointer is sampled about
  every 100,000 instructions, before interrupts are delivered.
- `--step-profile` (x86_64): the instructions jit64 does not compile, by opcode: those the interpreter ran from
  inside a compiled block and those a block ended at.
- The `.cpuprofile` in `build/profile/` opens in Chrome DevTools (Performance > Load profile) and speedscope.app;
  `node tools/profile/analyze.mjs file.cpuprofile` prints the tables for any profile of v86, also one saved from a
  browser. The profiled run is about 20 % slower than a plain one.

**Timing and comparing builds**: `--runs N` adds N boots without the profiler; with several `--wasm name=file[@lib]`
the builds take turns and the summary gives median, fastest and spread per mark:

    node tools/profile/profile.mjs --cdrom x.iso --no-profile --runs 5 \
        --wasm before=/tmp/old/v86.wasm@/tmp/old/libv86.mjs --wasm after=build/v86.wasm --lib build/libv86.mjs

Use `--lib build/libv86.mjs` (and `--plugin build/libv64.js` for x86_64) to measure the release JavaScript; the
default, `src/main.js`, needs no build but runs with DEBUG on.

**The virtual clock** (the default). The guest's time advances with the instructions it executes (`--mips`, 50
million per guest second) and jumps ahead while it is halted; random numbers are seeded. Every run of a build then
does the same work: the instruction counts of two boots agree to 0.1 %. On the host's clock (`--clock real`, what a
browser does, and what `tools/v86-bench/run.mjs` measures) timer interrupts land elsewhere on every run and waiting
is part of the time: three boots of 32-bit Alpine were 12 % apart, against 3 % on the virtual clock.

**Reading a comparison.** Three things are printed, from the noisiest to the exact:

1. *CPU seconds of the emulator's thread* per build (median, fastest, spread). Not the wall clock: that also
   holds the engine's compiler threads waiting for a core and whatever else the machine did, and varies two to
   three times as much (eight runs of one build here: wall 9.4 to 10.3 s, CPU 9.06 to 9.29 s with one outlier).
2. *Round by round against the first build.* The builds of a round run one after the other, so the machine's
   drift (the same build went from 41 s to 46 s within an hour on this shared host) is the same for both and
   drops out of their ratio. The verdict is "faster in every round", "slower in every round" or "not separable
   from noise". Engine flags and pinning (`--node-flags --single-threaded`, `--pin N`) were tried and do not
   narrow the spread: the noise is the host's.
3. *Counters that do not depend on the machine*: guest instructions, generated modules and bytes, and on
   x86_64 the work by how it was done (instructions in compiled code, interpreted outside it, interpreted from
   inside compiled blocks, helper calls, clock reads). They repeat to about 0.1 %, so a change of 1 % in the work
   shows exactly where 5 % of timing noise would hide it. `--step-profile` adds the opcodes behind them.

Findings so far (Alpine 3.24 to login, 5.3 billion guest instructions on either core):

- 58 % of the time is compiled guest code, 17 % the interpreter, 10 to 13 % the main loop and dispatch, 2 % the
  JIT. JavaScript devices are 1.3 % (0.6 s of 50 s).
- The guest took the emulated CPU for hardware with speculation bugs and ran page table isolation, retpolines,
  RSB filling and VERW. `IA32_ARCH_CAPABILITIES` now says it has none: login 11 % sooner on x86 (46.4 s to 41.1 s),
  20 % sooner on x86_64 (57.4 s to 45.6 s).
- The PIT in Rust (`src/rust/cpu/pit.rs`; the main loop's timer pass no longer calls JavaScript on every pass) and
  the hex strings the IDE data port built in release builds: JavaScript device time 0.64 s to 0.31 s in the
  profile; no difference in the boot time beyond noise (x86 +2.4 % with 7 % spread, x86_64 -3.9 % with 11 %). Moving
  the remaining JavaScript devices to Rust can gain at most the 0.6 % that is left of them.

- After the PIT, the emulator's own JavaScript on this boot is about 0.1 s of 50 s (the loop's `do_tick`, VGA text
  redraws, IDE data reads): there is nothing left for a Rust port of the devices to win here. The time is in
  compiled code, dispatch and the interpreter, so that is where the work goes.
- The 32-bit JIT's threshold (`set_jit_config(59, n)`, 200,000): 100k +5.9 %, 50k +7.7 %, 20k +9.7 %, 400k +5.4 %,
  800k +13.3 %. It stays.
- x86_64, `--step-profile`: 45 M instructions ran in the interpreter from inside compiled blocks, 35 M of them
  SHA-NI (modloop and module checks). jit64 compiles them now (`SseLane` 20 to 26), and swapgs, rdtscp (3.2 M, the
  largest after SHA), shld/shrd by an immediate, tzcnt/lzcnt/popcnt, punpckhqdq, pcmpgtd
  (`tests/x64/jit/17_bitcount_dshift_sse_sha.asm`, checked against the host CPU). Instructions interpreted inside
  compiled blocks: 45.4 M to 4.3 M (-90.5 %); login -4.1 % (-6.2 % and -2.0 % in two rounds). What is left there
  (4.3 M): stac/clac (0F 01 CA/CB, 0.6 M), pclmulqdq (0.5 M), cmpxchg16b, prefetch, shrd by cl, out, iretq, sysret,
  mov to and from segment registers, syscall, bsr. Interpreted outside compiled code: 47 M (code that is not hot
  yet).

## Exact work: counts that don't jitter (`--count`)

Times on a shared host wander: CPU time of the same boot differs by 10-25 % from run to run, so a 1-2 % change
cannot be seen in it. `--count` measures the work instead, exactly:

    node tools/profile/profile.mjs --bzimage images/buildroot-bzimage68.bin \
        --cmdline "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on" --mark shell="~%" \
        --no-profile --count --wasm old=/tmp/old.wasm --wasm new=build/v86.wasm

- **tools/wasm-count** (a small Rust tool, built on first use into `build/release/wasm-count`) copies a core and
  adds a counter to every function: each straight-line run of instructions adds its length as it starts, so the
  counter is the exact number of the core's WebAssembly instructions executed. The counters are exported globals
  (`__count_<index>`) with the function names in `<core>.json`.
- **`--deterministic`** (implied by `--count`'s runs) makes the run itself repeatable: on the virtual clock the guest's
  time follows its instructions and randomness is seeded already; what was left was the JIT, whose modules arrived
  whenever the engine's background compile finished. Now they are compiled at once and handed over after the current
  slice of the main loop, which ends at the same guest instruction on every run.
- The report: per mark the guest's instructions, the core's instructions and their ratio, whether the runs agree
  (they must: `yes`), and against the first build the change in percent, to 0.001 %; then the core's work by
  function and, for the other builds, the functions whose work changed most.

Measured: three counted boots of buildroot to the shell all executed 635,827,958 guest and 29,256,748,061 core
instructions while their CPU time spread 13 %.

The generated (JIT) modules are counted too, as one total beside the core's: tools/wasm-count is also built as a
library for wasm32 (`instrument_jit`), and the profiler instruments each module as the JIT hands it over, so that its
straight-line runs add into one imported counter (`e.__jit_count`). Buildroot to the shell: 29,256.7 M core and
13,223.9 M generated instructions, 66.8 WebAssembly instructions per guest instruction, the same on both runs. The
counted runs are about 2x slower and are not timed.

## Verdicts on timing runs (`--runs N` with two builds or more)

Each round runs every build once, one after the other, and the change of a build against the first is taken per round
(the machine's drift cancels within a round). The report gives each change's median, the range of the rounds, a
bootstrap 95 % interval of the median (the rounds resampled 10,000 times, with a fixed seed) and a verdict: *faster*
or *slower* when the interval excludes 0, *the same* when it lies inside ±`--margin` % (default 1), and otherwise how
many rounds would narrow it to the margin. Before each round a fixed piece of work (~50 ms of integer and memory
work) is timed in the profiler's own process: its spread is the host's noise floor, and above 5 % the report says so.

On the machine this was written on, one build against itself (8 rounds): the host's fixed work spread 37.5 %, the
interval came out -24.4 % to +5.3 % and the verdict was "not separable: about 1759 rounds for ±1 %". That is what
`--count` is for: there, the same comparison shows 0.000 %.

## Comparing two revisions in one command, and the determinism test

    tools/profile/compare.sh [revision] [profile.mjs options...]

builds the revision's core in a worktree (`build/compare/<commit>`, kept for next time; default `HEAD`, i.e. the last
commit against uncommitted changes) and the working tree's, then runs both with `--count` and timing rounds with
verdicts (by default a buildroot boot to the shell, 5 rounds). `--fail-above P` makes it a regression check: the exit
status is 2 when the working tree does more than P % more exact work (core and generated code, to the last mark).
Comparing HEAD with an unchanged working tree here: the timing said "+14.3 %, not separable" (host noise), the exact
counts said 0.000 %.

`tests/profile/determinism.sh [core.wasm]` boots buildroot three times, counted and deterministic, to 300 M guest
instructions, and fails unless all three execute exactly the same guest, core and generated instructions (`--count`
exits with status 3 when the runs disagree). Under `--deterministic` instruction marks (`--insn-mark`) are checked at
the end of a slice of the main loop, not on the 20 ms poll, so they land at the same point on every run.

## The counters of the profiler build

v86 has a built-in profiler, which instruments generated code to count certain
events and types of instructions. It can be used by building with `make
debug-with-profiler` and opening debug.html; `tools/profile/profile.mjs --wasm` on a `make with-profiler` build
prints the counters by name.

For debugging networking, packet logging is available in the UI in both debug
and release builds. The resulting `traffic.hex` file can be loaded in Wireshark
using file -> import from hex -> tick direction indication, timestamp %s.%f.
