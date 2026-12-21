#!/usr/bin/env node
// Profiles and times v86 (v86.wasm, the 32-bit core) and v64 (v64.wasm, x86_64) while a guest boots.
//
//   node tools/profile/profile.mjs --cdrom alpine-virt-3.24.3-x86.iso
//   node tools/profile/profile.mjs --arch x86_64 --cdrom alpine-virt-3.24.3-x86_64.iso --runs 5
//   node tools/profile/profile.mjs --cdrom x.iso --wasm old=/tmp/old.wasm --wasm new=build/v86.wasm --runs 5 --no-profile
//
// What it does, per build:
//   1. one boot under V8's sampling CPU profiler: where the time goes by area (compiled guest code, the
//      interpreter, the JIT itself, devices in JavaScript, ...), by phase of the boot and by function; the
//      .cpuprofile file opens in Chrome DevTools (Performance > Load profile) and in https://speedscope.app
//   2. --runs N: N more boots without the profiler, the builds taking turns: the CPU time of the emulator's
//      thread to each mark (median, fastest, spread), each build against the first round by round, and the
//      counters that do not depend on the machine (instructions, generated modules, interpreter fallbacks)
//
// The guest's clock. By default the guest runs on a virtual clock: its time advances with the instructions it
// executes (--mips, 50 by default: 50 million instructions are one guest second) and jumps ahead while it is
// halted. Every run then does the same work (the instruction counts agree to about 0.1 %), timer interrupts
// arrive at the same places and waiting costs nothing, so the time measured is the emulator's and two builds
// can be compared. --clock real runs the guest on the host's clock as a browser does: the time a user waits,
// idle time included, but the guest's work then depends on the host's speed and load and the times wobble
// (three boots of 32-bit Alpine here: 12 % apart, against 3 % on the virtual clock).
//
// Options
//   --arch x86|x86_64        the core: build/v86.wasm or build/v64.wasm (default x86)
//   --wasm [name=]file[@lib][#k=v] a core to measure; repeat it to compare builds (the first is the baseline); @lib: the
//                            JavaScript of that build, when it differs from --lib; file#k=v,k=v: set_jit_config
//                            values of that build (one core with two settings)
//   --lib file               the JavaScript: src/main.js (default, no build needed) or a build/libv86.mjs
//   --plugin file            more JavaScript to load after --lib (build/libv64.js beside a built libv86.mjs)
//   --cdrom --hda --fda --bzimage --initrd --state <file>, --cmdline <text>, --memory <MiB> (512)
//   --hda-mb N               a blank hard disk of N MiB
//   --bios --vga-bios <file> (bios/seabios.bin, bios/vgabios.bin)
//   --mark name=regex        a point of the boot, found in the serial output; in order; the last one ends the
//                            run. Default: login=login:
//   --screen-mark name=regex the same, found on the text screen (guests without a serial console)
//   --insn-mark name=N       the same, after N million guest instructions (any guest, also graphical ones)
//   --send name=text         type text on the serial console when mark <name> is reached (\n is enter)
//   --keys name=text         the same on the keyboard
//   --guest-map file         also sample the guest: which of its code the instructions go to. file is the
//                            System.map of the guest's kernel (boot it with nokaslr), or "none" for addresses
//   --dump-mem file@phys:len guest memory at the end of the run (hex address and length) into file
//   --watch-page hex         (a profiler build) the JIT's view of a physical page (number, e.g. 1ed7) while it runs:
//                            heat, entry points waiting, whether it has code, compiled entry points
//   --dump-modules dir[@mark] save the wasm modules the 32-bit JIT generates (after the mark) in dir, named
//                            <eip at compile>_<physical start>_<n>.wasm (wasm2wat from wabt reads them)
//   --step-profile           x86_64: the instructions jit64 does not compile, by opcode: those run by the
//                            interpreter inside a compiled block, and those a block ended at
//   --frames                 fill the screen 60 times a second as a browser does (VGA drawing; Node's screen
//                            otherwise never draws)
//   --check-draw             at each mark, the whole VGA screen drawn by the build and by the JavaScript reference
//                            (tools/profile/vga_reference.mjs), compared pixel by pixel
//   --count-crossings        count the calls from the core into JavaScript (port I/O, MMIO, the timer pass), and
//                            the ports behind them
//   --runs N                 timing runs per build (default 0); --no-profile leaves the profiled run out. With two
//                            builds or more each change gets a bootstrap 95 % interval and a verdict (faster,
//                            slower, the same, or how many rounds would tell); a fixed piece of work timed before
//                            each round shows the host's own noise
//   --margin P               two builds are the same when the interval lies inside ±P % (default 1)
//   --count                  the exact work, immune to the host's jitter: each build instrumented by tools/wasm-count
//                            (every WebAssembly instruction the core executes counted, per function) and run
//                            --deterministic (--count-runs N times, default 2: they must agree exactly, else the exit
//                            status is 3: a determinism test); reported per
//                            mark, against the first build, and by function. The counted runs are ~2x slower and
//                            not timed; generated (JIT) code is counted too (one total, beside the core's): each
//                            module instrumented as it is made, by the same tool built for wasm32
//   --fail-above P           with --count: exit with status 2 when a build's exact work (core and generated, to the
//                            last mark) is more than P % above the first build's (a regression check)
//   --deterministic          the JIT's modules compiled at once and handed over after the current slice (instead of
//                            when the engine's background compile finishes): with the virtual clock, every run of a
//                            build executes exactly the same guest and core instructions
//   --pin N                  run the guest's process on CPU N only (taskset); --node-flags "..." flags for node,
//                            e.g. --single-threaded (no compiler threads) to see what the engine's tiering adds
//   --clock virtual|real     see above; --mips N the virtual clock's rate
//   --interval us            the profiler's sampling interval (default 200)
//   --timeout seconds        per run (default 600)
//   --top N                  rows of the function tables (default 30)
//   --jit-config k=v         set_jit_config(k, v) before the guest starts; repeat
//   --v86 json               more options for new V86({...})
//   --out dir                where the .cpuprofile files, serial logs and report.json go (default build/profile)

import fs from "node:fs";
import path from "node:path";
import url from "node:url";
import { spawn, execFileSync } from "node:child_process";
import { analyze, format } from "./analyze.mjs";

const here = path.dirname(url.fileURLToPath(import.meta.url));
const root = path.resolve(here, "../..");

const multi = new Set(["wasm", "mark", "screen-mark", "insn-mark", "send", "keys", "jit-config", "plugin"]);
const flags = new Set(["no-profile", "help", "step-profile", "count-crossings", "frames", "check-draw", "deterministic", "count"]);
const args = {};
const order = [];       // (the marks keep the order of the command line, whatever their kind)
for(let i = 2; i < process.argv.length; i++)
{
    const a = process.argv[i];
    if(!a.startsWith("--")) { console.error("unexpected argument: " + a); process.exit(1); }
    const k = a.slice(2);
    if(flags.has(k)) { args[k] = true; continue; }
    const v = process.argv[++i];
    if(v === undefined) { console.error("missing value for " + a); process.exit(1); }
    if(multi.has(k)) { (args[k] = args[k] || []).push(v); if(k.endsWith("mark")) order.push([k, v]); }
    else args[k] = v;
}
if(args.help || process.argv.length < 3)
{
    const src = fs.readFileSync(url.fileURLToPath(import.meta.url), "utf8").split("\n");
    console.log(src.slice(1, src.findIndex(l => l.startsWith("import"))).map(l => l.replace(/^\/\/ ?/, "")).join("\n"));
    process.exit(0);
}

const arch = args.arch || "x86";
if(!["x86", "x86_64"].includes(arch)) { console.error("--arch: x86 or x86_64"); process.exit(1); }
const split = s => { const i = s.indexOf("="); return i < 0 ? [null, s] : [s.slice(0, i), s.slice(i + 1)]; };
const unescape = s => s.replace(/\\n/g, "\n").replace(/\\t/g, "\t");

const builds = (args.wasm || [path.join(root, arch === "x86_64" ? "build/v64.wasm" : "build/v86.wasm")]).map(w => {
    const [name, files] = split(w);
    const [paths, config] = files.split("#");
    const [file, lib] = paths.split("@");
    return { name: name || path.basename(file).replace(/\.wasm$/, ""), wasm: path.resolve(file), lib: lib && path.resolve(lib),
        jit_config: config && Object.fromEntries(config.split(",").map(split)) };
});
for(const b of builds) if(!fs.existsSync(b.wasm)) { console.error("no such file: " + b.wasm + " (make " + path.relative(root, b.wasm) + ")"); process.exit(1); }

const sends = Object.fromEntries((args.send || []).map(split)), keys = Object.fromEntries((args.keys || []).map(split));
const marks = (order.length ? order : [["mark", "login=login:"]]).map(([kind, text]) => {
    const [name, value] = split(text);
    const m = { name: name || value };
    if(kind === "insn-mark") m.insn = +value * 1e6;
    else { m.re = value; m.screen = kind === "screen-mark"; new RegExp(value); }
    if(sends[m.name] !== undefined) m.send = unescape(sends[m.name]);
    if(keys[m.name] !== undefined) m.keys = unescape(keys[m.name]);
    return m;
});

const out_dir = path.resolve(args.out || path.join(root, "build/profile"));
fs.mkdirSync(out_dir, { recursive: true });
const abs = p => p === undefined ? undefined : path.resolve(p);

// (a build with the profiler feature, make with-profiler: its counters by name)
let stat_names;
try
{
    const src = fs.readFileSync(path.join(root, "src/rust/profiler.rs"), "utf8");
    const from = src.indexOf("pub enum stat {");
    stat_names = src.slice(from, src.indexOf("}", from)).split("\n").slice(1).map(l => l.trim().replace(",", "")).filter(l => /^[A-Z_0-9]+$/.test(l));
}
catch(e) {}

const base = {
    arch, clock: args.clock || "virtual", mips: +args.mips || 50,
    lib: abs(args.lib || path.join(root, "src/main.js")), plugins: (args.plugin || []).map(abs),
    bios: abs(args.bios || path.join(root, "bios/seabios.bin")), vga_bios: abs(args["vga-bios"] || path.join(root, "bios/vgabios.bin")),
    cdrom: abs(args.cdrom), hda: abs(args.hda), fda: abs(args.fda), bzimage: abs(args.bzimage), initrd: abs(args.initrd),
    state: abs(args.state), cmdline: args.cmdline, hda_mb: +args["hda-mb"] || 0,
    memory: +args.memory || 512, timeout: +args.timeout || 600, interval: +args.interval || 200,
    marks, stat_names, guest_profile: !!args["guest-map"], step_profile: !!args["step-profile"], count_crossings: !!args["count-crossings"], frames: !!args["frames"], check_draw: !!args["check-draw"], deterministic: !!args["deterministic"],
    jit_config: Object.fromEntries((args["jit-config"] || []).map(split)),
    dump_mem: args["dump-mem"] ? path.resolve(args["dump-mem"].split("@")[0]) + "@" + args["dump-mem"].split("@")[1] : undefined,
    watch_page: args["watch-page"] ? parseInt(args["watch-page"], 16) : undefined,
    dump_modules: args["dump-modules"] ? abs(args["dump-modules"].split("@")[0]) : undefined,
    dump_after: args["dump-modules"] ? args["dump-modules"].split("@")[1] : undefined,
    v86: args.v86 ? JSON.parse(args.v86) : undefined,
};
if(!["virtual", "real"].includes(base.clock)) { console.error("--clock: virtual or real"); process.exit(1); }

let run_count = 0;
const node_flags = (args["node-flags"] || "").split(" ").filter(x => x);
const pin = args.pin;
function run(build, extra)
{
    return new Promise(resolve => {
        const result = path.join(out_dir, ".result-" + process.pid + "-" + (run_count++) + ".json");
        // (--no-concurrent-sparkplug: otherwise the child can hang at exit, its main thread joining a baseline compile
        // that waits for a collection: V8 in Node 24)
        const node = ["--no-concurrent-sparkplug", ...node_flags, path.join(here, "child.mjs")];
        const [command, first] = pin === undefined ? [process.execPath, []] : ["taskset", ["-c", String(pin), process.execPath]];
        const child = spawn(command, [...first, ...node, JSON.stringify({ ...base, label: build.name, wasm: build.wasm, ...(build.lib ? { lib: build.lib } : {}), ...(build.jit_config ? { jit_config: { ...base.jit_config, ...build.jit_config } } : {}), result, ...extra })],
            { stdio: ["ignore", "inherit", "inherit"] });
        child.on("close", () => {
            try { resolve(JSON.parse(fs.readFileSync(result, "utf8"))); }
            catch(e) { resolve({ build: build.name, ok: false, error: "no result", marks: [] }); }
            fs.rmSync(result, { force: true });
        });
    });
}

const lines = [];
const say = s => { console.log(s); lines.push(s); };
const top = +args.top || 30;
const runs = +args.runs || 0;
const margin = args.margin === undefined ? 1 : +args.margin;     // (percent: the change below which two builds are the same)
const report = { options: base, builds: {} };

say("v86 profile: " + arch + ", " + (base.clock === "virtual" ? "virtual clock (" + base.mips + " MIPS)" : "real clock") + ", node " + process.version +
    ", marks: " + marks.map(m => m.name).join(", "));
for(const b of builds) { say("  " + b.name.padEnd(12) + path.relative(process.cwd(), b.wasm)); report.builds[b.name] = { wasm: b.wasm, runs: [] }; }

const describe_run = r => r.marks.map(m => m.name + " " + m.wall.toFixed(2) + " s").join(", ") + (r.ok ? "" : "   FAILED: " + r.error);

// 1. the profiled boot
if(!args["no-profile"])
{
    for(const b of builds)
    {
        const file = path.join(out_dir, b.name + ".cpuprofile");
        const r = await run(b, { profile: file, serial_log: path.join(out_dir, b.name + ".serial.txt") });
        say("\n==== " + b.name + ": profiled boot (" + describe_run(r) + ") ====");
        if(!fs.existsSync(file)) { say("no profile written" + (r.serial_tail ? "; the serial output ended with:\n" + r.serial_tail : "")); continue; }
        if(!r.ok && r.serial_tail) say("the serial output ended with:\n" + r.serial_tail + "\n");
        const a = analyze(JSON.parse(fs.readFileSync(file, "utf8")));
        report.builds[b.name].profile = { file, run: r, by_area: a.by_area, phases: a.phases, self: a.self.slice(0, 200), inclusive: a.inclusive.slice(0, 200) };

        say("Phases (profiler on: about 20 % slower than the timing runs)");
        say("  " + "mark".padEnd(14) + "wall s".padStart(9) + "cpu s".padStart(9) + "insn M".padStart(10) + "MIPS".padStart(8) + "idle s".padStart(9) + "modules".padStart(9) + "wasm MB".padStart(9));
        let prev = { wall: 0, cpu_main: 0, insn: 0, idle: 0, modules: 0, wasm_bytes: 0 };
        for(const m of r.marks)
        {
            const d = k => m[k] - prev[k];
            say("  " + m.name.slice(0, 13).padEnd(14) + d("wall").toFixed(2).padStart(9) + d("cpu_main").toFixed(2).padStart(9) + (d("insn") / 1e6).toFixed(0).padStart(10) +
                (d("insn") / 1e6 / Math.max(d("cpu_main"), 1e-9)).toFixed(1).padStart(8) + d("idle").toFixed(2).padStart(9) + String(d("modules")).padStart(9) + (d("wasm_bytes") / 1e6).toFixed(1).padStart(9));
            prev = m;
        }
        say("  (cpu: the emulator's thread; idle: " + (base.clock === "virtual" ? "guest time skipped while halted, costs nothing" : "time waited while the guest was halted") +
            "; modules: WebAssembly modules the JIT generated)");
        if(r.jit64) say("  jit64: " + r.jit64.modules + " modules, " + r.jit64.failed + " failed, " + r.jit64.invalidated + " invalidated, " + r.jit64.blocks + " blocks, " +
            (r.jit64.bytes / 1e6).toFixed(1) + " MB, " + r.jit64.instructions + " instructions compiled");
        if(r.timeline && r.timeline.length > 1)
        {
            // the lines after which the most time passed: what the guest was doing while the user waited
            const end = r.end, tl = r.timeline;
            const rows = tl.map((l, i) => { const n = tl[i + 1] || end; return { ...l, dt: n.wall - l.wall, di: n.insn - l.insn }; });
            const slow = rows.filter(x => x.dt >= 0.01 * end.wall).sort((x, y) => y.dt - x.dt).slice(0, 25).sort((x, y) => x.wall - y.wall);
            say("\nBoot timeline: the console lines that were followed by 1 % of the run or more (" + tl.length + " lines; all of them in report.json)");
            say("  " + "at s".padStart(8) + "then s".padStart(8) + "share".padStart(8) + "insn M".padStart(8) + "  line");
            for(const x of slow) say("  " + x.wall.toFixed(2).padStart(8) + x.dt.toFixed(2).padStart(8) + (100 * x.dt / end.wall).toFixed(1).padStart(6) + " %" + (x.di / 1e6).toFixed(0).padStart(8) + "  " + x.text.slice(0, 90));
        }
        if(r.guest && r.guest.length)
        {
            // symbols of the kernel (text), sorted; a sample belongs to the last symbol at or below it
            let syms = [];
            if(args["guest-map"] !== "none")
            {
                syms = fs.readFileSync(args["guest-map"], "utf8").split("\n").map(l => l.split(" ")).filter(p => p.length >= 3 && /^[tTwW]$/.test(p[1]))
                    .map(p => [BigInt("0x" + p[0]), p[2]]).sort((x, y) => x[0] < y[0] ? -1 : x[0] > y[0] ? 1 : 0);
            }
            const first = syms.length ? syms[0][0] : 0n, last = syms.length ? syms[syms.length - 1][0] : 0n;
            const resolve = (cpl, addr) => {
                if(cpl === 3) return "[user space]";
                if(!syms.length || addr < first || addr > last + 0x100000n) return syms.length ? "[kernel, outside the map: modules, the decompressor, firmware] " + (addr >> 20n).toString(16) + "xxxxx" : "0x" + addr.toString(16);
                let lo = 0, hi = syms.length - 1;
                while(lo < hi) { const mid = lo + hi + 1 >> 1; if(syms[mid][0] <= addr) lo = mid; else hi = mid - 1; }
                return syms[lo][1];
            };
            const by = new Map();
            let all = 0, user = 0;
            for(const [key, w] of r.guest)
            {
                const cpl = +key[0], name = resolve(cpl, BigInt("0x" + key.slice(1)));
                by.set(name, (by.get(name) || 0) + w); all += w; if(cpl === 3) user += w;
            }
            say("\nGuest instructions by function (sampled; " + (all / 1e6).toFixed(0) + " M instructions, " + (100 * user / all).toFixed(1) + " % in user space)");
            for(const [name, w] of [...by].sort((x, y) => y[1] - x[1]).slice(0, top)) say("  " + (w / 1e6).toFixed(0).padStart(8) + " M " + (100 * w / all).toFixed(1).padStart(5) + " %  " + name);
            report.builds[b.name].guest = [...by].sort((x, y) => y[1] - x[1]).slice(0, 500);
        }
        if(r.step_profile)
        {
            const name = k => ["", "0F ", "0F 38 ", "0F 3A "][k >>> 24] + ["", "66 ", "F3 ", "F2 "][k >>> 20 & 3] + (k & 0xFF).toString(16).toUpperCase().padStart(2, "0") +
                (k & 0x8000 ? " " + (0xC0 | (k >>> 16 & 7) << 3 | k >>> 12 & 7).toString(16).toUpperCase() : " /" + (k >>> 16 & 7));
            const hex = b => b ? "   " + [b[0], b[1]].map(w => Array.from({ length: 4 }, (_, i) => (w >>> 8 * i & 0xFF).toString(16).padStart(2, "0")).join(" ")).join(" ") : "";
            for(const [title, list] of [["Instructions the interpreter ran from inside compiled blocks: the JIT does not compile them (map, prefix, opcode, /reg)", r.step_profile.in_block],
                ["Instructions interpreted outside compiled code (not hot yet, or the block could not be entered)", r.step_profile.cold || []],
                ["Instructions compiled blocks ended at (with the first bytes seen)", r.step_profile.block_end]])
            {
                const sum = list.reduce((s, e) => s + e.count, 0);
                say("\n" + title + ": " + (sum / 1e6).toFixed(1) + " M");
                for(const e of list.slice(0, top)) say("  " + String(e.count).padStart(10) + (100 * e.count / sum).toFixed(1).padStart(6) + " %  " + name(e.key) + hex(e.bytes));
            }
        }
        say("");
        say(format(a, top));
        if(r.stats)
        {
            say("\nCounters of the profiler build");
            for(const [k, v] of Object.entries(r.stats)) say("  " + k.padEnd(52) + v);
        }
        say("\n  " + path.relative(process.cwd(), file) + ": open in Chrome DevTools (Performance > Load profile) or speedscope.app");
    }
}

// 2. the timing runs

// A random number generator with a fixed seed: the bootstrap gives the same interval for the same runs
function seeded(seed)
{
    return () => { seed ^= seed << 13; seed ^= seed >>> 17; seed ^= seed << 5; return (seed >>> 0) / 0x100000000; };
}

// The verdict on per-round changes (percent): a bootstrap 95 % interval of their median (the rounds resampled 10,000
// times); faster or slower when the interval excludes 0, the same when it lies inside ±margin, and otherwise how many
// rounds would narrow it to the margin (the interval shrinks with the square root of the rounds)
function verdict(changes)
{
    if(changes.length < 3) return { ci: null, text: "too few rounds to tell (3 or more)" };
    const random = seeded(0x9E3779B9), n = changes.length, medians = [];
    const med = v => { const s = [...v].sort((a, b) => a - b); return s.length % 2 ? s[s.length >> 1] : (s[s.length / 2 - 1] + s[s.length / 2]) / 2; };
    for(let k = 0; k < 10000; k++) medians.push(med(Array.from({ length: n }, () => changes[Math.floor(random() * n)])));
    medians.sort((a, b) => a - b);
    const ci = [medians[249], medians[9749]];
    if(ci[1] < 0) return { ci, text: "faster" };
    if(ci[0] > 0) return { ci, text: "slower" };
    if(ci[0] > -margin && ci[1] < margin) return { ci, text: "the same (within ±" + margin + " %)" };
    const need = Math.ceil(n * Math.pow((ci[1] - ci[0]) / (2 * margin), 2));
    return { ci, text: "not separable: about " + need + " rounds for ±" + margin + " %" };
}

// The host's speed now: thread CPU milliseconds for a fixed piece of integer and memory work (~50 ms)
function calibrate()
{
    const a = new Int32Array(1 << 16);
    const t = process.threadCpuUsage();
    let x = 0x12345678;
    for(let i = 0; i < 2e7; i++) { x ^= x << 13; x ^= x >>> 17; x ^= x << 5; a[x & 0xFFFF] += i; }
    const d = process.threadCpuUsage(t);
    if(a[0] === 0x7FFFFFFF) console.log("");          // (keeps the loop's work)
    return (d.user + d.system) / 1000;
}

if(runs > 0)
{
    say("\n==== timing: " + runs + " runs per build, taking turns ====");
    const calibration = [];
    for(let i = 0; i < runs; i++)
    {
        calibration.push(calibrate());
        for(let j = 0; j < builds.length; j++)
        {
            const b = builds[(i + j) % builds.length];      // (the order rotates: no build always runs first)
            const r = await run(b, {});
            report.builds[b.name].runs.push(r);
            say("  run " + String(i + 1).padStart(2) + "  " + b.name.padEnd(12) + describe_run(r) + "   cpu " + (r.end ? r.end.cpu_main.toFixed(2) : "-") +
                " s, " + (r.end ? (r.end.insn / 1e6).toFixed(0) : "-") + " M instructions");
        }
    }
    const median = v => { const s = [...v].sort((a, b) => a - b); return s.length % 2 ? s[s.length >> 1] : (s[s.length / 2 - 1] + s[s.length / 2]) / 2; };
    const pct = x => (x > 0 ? "+" : "") + x.toFixed(1) + " %";
    // The time that counts is the emulator thread's CPU time: the wall clock also holds the engine's compiler
    // threads waiting for a core and whatever else the machine did (here it varies two to three times as much).
    say("\nSummary: CPU seconds of the emulator's thread from the start to each mark (wall: the clock's median)");
    say("  " + "build".padEnd(12) + "mark".padEnd(14) + "median".padStart(8) + "fastest".padStart(9) + "spread".padStart(8) + "wall".padStart(9) + "   insn M");
    for(const b of builds)
    {
        const good = report.builds[b.name].runs.filter(r => r.ok);
        if(!good.length) { say("  " + b.name.padEnd(12) + "no successful run"); continue; }
        marks.forEach((m, i) => {
            const wall = good.map(r => r.marks[i].wall), cpu = good.map(r => r.marks[i].cpu_main), insn = good.map(r => r.marks[i].insn);
            say("  " + b.name.padEnd(12) + m.name.slice(0, 13).padEnd(14) + median(cpu).toFixed(2).padStart(8) + Math.min(...cpu).toFixed(2).padStart(9) +
                ((Math.max(...cpu) / Math.min(...cpu) - 1) * 100).toFixed(1).padStart(6) + " %" + median(wall).toFixed(2).padStart(9) + (median(insn) / 1e6).toFixed(0).padStart(9));
        });
    }
    {
        // The machine's own noise: the same fixed work, timed before every round. Its spread is the floor under
        // every spread above, and its drift is what the rounds' pairing cancels.
        const c = calibration, first = c[0], last = c[c.length - 1];
        const spread = (Math.max(...c) / Math.min(...c) - 1) * 100;
        report.calibration = { ms: c, spread };
        say("\nThe host (a fixed piece of work timed before each round): median " + median(c).toFixed(1) + " ms, spread " + spread.toFixed(1) +
            " %, first to last round " + pct((last / first - 1) * 100) + (spread > 5 ? "   (a noisy machine: more rounds, or --pin a core)" : ""));
    }
    if(builds.length > 1)
    {
        // Round by round: the builds of one round ran one after the other, so the machine's drift (10 % within an
        // hour here) is the same for both and drops out of their ratio
        say("\nAgainst " + builds[0].name + ", round by round (CPU time; the machine's drift cancels within a round; 95 %: a bootstrap");
        say("interval of the median; the same: inside ±" + margin + " %, --margin)");
        say("  " + "build".padEnd(12) + "mark".padEnd(14) + "median".padStart(9) + "  range of the rounds".padEnd(24) + "  95 % interval".padEnd(22) + "verdict");
        const base_runs = report.builds[builds[0].name].runs;
        for(const b of builds.slice(1))
        {
            const runs_b = report.builds[b.name].runs;
            marks.forEach((m, i) => {
                const ratios = [];
                for(let k = 0; k < runs; k++) if(base_runs[k] && runs_b[k] && base_runs[k].ok && runs_b[k].ok) ratios.push((runs_b[k].marks[i].cpu_main / base_runs[k].marks[i].cpu_main - 1) * 100);
                if(!ratios.length) return;
                const lo = Math.min(...ratios), hi = Math.max(...ratios);
                const v = verdict(ratios);
                report.builds[b.name].compare = report.builds[b.name].compare || [];
                report.builds[b.name].compare.push({ mark: m.name, median: median(ratios), lo, hi, ci: v.ci, verdict: v.text });
                say("  " + b.name.padEnd(12) + m.name.slice(0, 13).padEnd(14) + pct(median(ratios)).padStart(9) + ("  " + pct(lo) + " to " + pct(hi)).padEnd(24) +
                    ("  " + (v.ci ? pct(v.ci[0]) + " to " + pct(v.ci[1]) : "-")).padEnd(22) + v.text);
            });
        }
    }
    // What does not depend on the machine at all: the work itself. On the virtual clock these agree between runs
    // to about 0.1 %, so a change shows here exactly even when the time cannot show it.
    say("\nCounters at the last mark (median; the same on every run to about 0.1 % on the virtual clock)");
    say("  " + "build".padEnd(12) + "insn M".padStart(9) + "modules".padStart(9) + "wasm MB".padStart(9) + (arch === "x86_64" ? "blocks".padStart(9) + "invalid.".padStart(9) + (base.step_profile ? "in-blk M".padStart(10) + "cold M".padStart(9) + "blk-end M".padStart(10) : "") : ""));
    for(const b of builds)
    {
        const good = report.builds[b.name].runs.filter(r => r.ok);
        if(!good.length) continue;
        const col = f => median(good.map(f));
        const sum = l => (l || []).reduce((s, e) => s + e.count, 0);
        say("  " + b.name.padEnd(12) + (col(r => r.end.insn) / 1e6).toFixed(0).padStart(9) + col(r => r.end.modules).toFixed(0).padStart(9) + (col(r => r.end.wasm_bytes) / 1e6).toFixed(1).padStart(9) +
            (arch === "x86_64" && good[0].jit64 ? col(r => r.jit64.blocks).toFixed(0).padStart(9) + col(r => r.jit64.invalidated).toFixed(0).padStart(9) +
                (base.step_profile ? (col(r => sum(r.step_profile && r.step_profile.in_block)) / 1e6).toFixed(2).padStart(10) + (col(r => sum(r.step_profile && r.step_profile.cold)) / 1e6).toFixed(1).padStart(9) + (col(r => sum(r.step_profile && r.step_profile.block_end)) / 1e6).toFixed(2).padStart(10) : "") : ""));
    }
    const with_counters = builds.filter(b => report.builds[b.name].runs.some(r => r.ok && r.counters));
    if(with_counters.length)
    {
        const med = (b, k) => { const v = report.builds[b.name].runs.filter(r => r.ok && r.counters).map(r => r.counters[k]).sort((x, y) => x - y); return v[v.length >> 1]; };
        say("\nThe work by how it was done (the core's counters, median; these do not depend on the machine)");
        say("  " + with_counters.map(b => b.name.slice(0, 13).padStart(14)).join("") + (with_counters.length > 1 ? "    change" : "") + "  counter");
        for(const k of Object.keys(report.builds[with_counters[0].name].runs.find(r => r.ok && r.counters).counters))
        {
            const v = with_counters.map(b => med(b, k));
            const change = with_counters.length > 1 && v[0] ? ((v[v.length - 1] / v[0] - 1) * 100) : 0;
            say("  " + v.map(x => String(x).padStart(14)).join("") + (with_counters.length > 1 ? ((change > 0 ? "+" : "") + change.toFixed(1) + " %").padStart(10) : "") + "  " + k);
        }
    }
}

// 3. the exact work (--count)
let disagreed = false;          // (a counted run failed, or the runs of a build did not agree: exit status 3)
if(args.count)
{
    const tool = path.join(root, "build/release/wasm-count");
    if(!fs.existsSync(tool))
    {
        say("\n(building tools/wasm-count)");
        execFileSync("cargo", ["build", "--release", "-q", "--manifest-path", path.join(root, "tools/wasm-count/Cargo.toml")], { stdio: "inherit" });
    }
    // (the same instrumenter for wasm32: the child instruments each generated module with it, synchronously)
    const jit_tool = path.join(root, "build/wasm32-unknown-unknown/release/wasm_count.wasm");
    if(!fs.existsSync(jit_tool))
    {
        say("\n(building tools/wasm-count for wasm32)");
        execFileSync("cargo", ["build", "--release", "-q", "--lib", "--target", "wasm32-unknown-unknown", "--manifest-path", path.join(root, "tools/wasm-count/Cargo.toml")], { stdio: "inherit" });
    }
    const count_runs = Math.max(1, +args["count-runs"] || 2);
    say("\n==== exact work: each build instrumented (tools/wasm-count), " + count_runs + " deterministic runs ====");
    const counted = {};
    for(const b of builds)
    {
        const wasm = path.join(out_dir, b.name + "-count.wasm");
        execFileSync(tool, [b.wasm, wasm], { stdio: ["ignore", "ignore", "inherit"] });
        counted[b.name] = [];
        for(let i = 0; i < count_runs; i++)
        {
            const r = await run({ ...b, wasm }, { deterministic: true, jit_count: jit_tool });
            counted[b.name].push(r);
            say("  " + b.name.padEnd(12) + describe_run(r) + "   " + (r.end && r.end.wasm_insn !== undefined ? (r.end.wasm_insn / 1e9).toFixed(4) + " G core, " + (r.end.jit_insn / 1e9).toFixed(4) + " G generated instructions" : "no counts"));
        }
        report.builds[b.name].count = counted[b.name].map(r => ({ ok: r.ok, marks: r.marks.map(m => ({ name: m.name, insn: m.insn, wasm_insn: m.wasm_insn, jit_insn: m.jit_insn })),
            functions: (r.wasm_functions || []).slice(0, 500) }));
    }
    const first = b => counted[b.name].find(r => r.ok && r.end && r.end.wasm_insn !== undefined);
    for(const b of builds) if(!first(b)) disagreed = true;
    say("\nExact work to each mark: the guest's instructions, the WebAssembly instructions (M) of the core and of the generated");
    say("code, and both per guest instruction");
    say("  " + "build".padEnd(12) + "mark".padEnd(14) + "guest M".padStart(10) + "core M".padStart(12) + "generated M".padStart(13) + "per insn".padStart(10) + "  runs agree" + (builds.length > 1 ? "   total vs " + builds[0].name : ""));
    for(const b of builds)
    {
        const r = first(b);
        if(!r) { say("  " + b.name.padEnd(12) + "no counted run"); continue; }
        const base_r = first(builds[0]);
        marks.forEach((m, i) => {
            const all = counted[b.name].filter(x => x.ok && x.marks[i]);
            const total = x => x.wasm_insn + (x.jit_insn || 0);
            const agree = all.every(x => x.marks[i].wasm_insn === r.marks[i].wasm_insn && x.marks[i].jit_insn === r.marks[i].jit_insn && x.marks[i].insn === r.marks[i].insn);
            if(!agree || all.length < counted[b.name].length) disagreed = true;
            const vs = b !== builds[0] && base_r ? ((total(r.marks[i]) / total(base_r.marks[i]) - 1) * 100) : null;
            say("  " + b.name.padEnd(12) + m.name.slice(0, 13).padEnd(14) + (r.marks[i].insn / 1e6).toFixed(3).padStart(10) + (r.marks[i].wasm_insn / 1e6).toFixed(1).padStart(12) +
                ((r.marks[i].jit_insn || 0) / 1e6).toFixed(1).padStart(13) +
                (total(r.marks[i]) / r.marks[i].insn).toFixed(2).padStart(10) + (agree ? "  yes" : "  NO (" + all.map(x => total(x.marks[i])).join(", ") + ")").padEnd(13) +
                (vs === null ? "" : "   " + (vs > 0 ? "+" : "") + vs.toFixed(3) + " %"));
        });
    }
    // where the core's work goes, and (between builds) where it changed
    const fns = r => new Map(r.wasm_functions || []);
    const base_r = first(builds[0]);
    if(base_r)
    {
        const total = base_r.end.wasm_insn;
        say("\nThe core's work by function (" + builds[0].name + ", to the last mark)");
        for(const [name, n] of (base_r.wasm_functions || []).slice(0, top)) say("  " + (n / 1e6).toFixed(1).padStart(11) + " M" + (100 * n / total).toFixed(1).padStart(6) + " %  " + name);
        for(const b of builds.slice(1))
        {
            const r = first(b);
            if(!r) continue;
            const a = fns(base_r), c = fns(r);
            const diff = [...new Set([...a.keys(), ...c.keys()])].map(k => [k, (c.get(k) || 0) - (a.get(k) || 0)]).filter(d => d[1]).sort((x, y) => Math.abs(y[1]) - Math.abs(x[1]));
            say("\nWhere " + b.name + "'s core work differs from " + builds[0].name + "'s (M instructions, to the last mark)");
            for(const [name, d] of diff.slice(0, top)) say("  " + ((d > 0 ? "+" : "") + (d / 1e6).toFixed(1)).padStart(12) + " M  " + name);
        }
    }
}

// the regression check (--fail-above): the exact work to the last mark against the first build
let regressed = false;
if(args.count && args["fail-above"] !== undefined)
{
    const limit = +args["fail-above"];
    const work = b => { const c = report.builds[b.name].count, r = c && c.find(x => x.ok && x.marks.length); const m = r && r.marks[r.marks.length - 1]; return m ? m.wasm_insn + (m.jit_insn || 0) : undefined; };
    const base_work = work(builds[0]);
    for(const b of builds.slice(1))
    {
        const w = work(b);
        const change = base_work && w !== undefined ? (w / base_work - 1) * 100 : undefined;
        const bad = change === undefined || change > limit;
        if(bad) regressed = true;
        say((bad ? "\nREGRESSION: " : "\nwithin the limit: ") + b.name + (change === undefined ? " has no counted run" : " does " + (change > 0 ? "+" : "") + change.toFixed(3) + " % the work of " + builds[0].name) + " (--fail-above " + limit + " %)");
    }
}

fs.writeFileSync(path.join(out_dir, "report.json"), JSON.stringify(report, null, 1));
fs.writeFileSync(path.join(out_dir, "report.txt"), lines.join("\n") + "\n");
console.log("\nreport: " + path.relative(process.cwd(), path.join(out_dir, "report.txt")) + " (and report.json)");
if(disagreed) { console.log("the counted runs did not all succeed and agree exactly"); process.exit(3); }
if(regressed) process.exit(2);
