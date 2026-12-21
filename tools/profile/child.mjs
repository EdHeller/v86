#!/usr/bin/env node
// One boot of one build for profile.mjs: runs the guest to its last mark and prints one JSON line.
// Not meant to be started by hand; see profile.mjs for the options (they arrive as one JSON argument).

import fs from "node:fs";
import path from "node:path";
import url from "node:url";
/* global setImmediate */
import inspector from "node:inspector";

const opt = JSON.parse(process.argv[2]);
const real_now = performance.now.bind(performance);
const VIRTUAL = opt.clock === "virtual";

// ---------------------------------------------------------------------------------------------------------------
// The virtual clock: guest time is a function of the guest's own work (instructions executed), not of the
// host's clock, so every run of one build executes the same instructions and timer interrupts arrive at the
// same places. Time spent halted is skipped (see the yield below). Random numbers are seeded for the same reason.
let emulator = null;
let insn_high = 0, insn_last = 0, insn_view = null;
function instructions()
{
    // (its own view of the counter: cpu.instruction_counter goes through a proxy; a grown memory detaches the view)
    if(!insn_view || insn_view.length === 0)
    {
        const cpu = emulator && emulator.v86 && emulator.v86.cpu;
        if(!cpu) return insn_high + insn_last;
        const c = cpu.instruction_counter;
        insn_view = new Uint32Array(cpu.wasm_memory.buffer, c.byteOffset, 1);
    }
    const v = insn_view[0];
    if(v < insn_last) insn_high += 0x100000000;
    insn_last = v;
    return insn_high + v;
}
const MS_PER_INSN = 1 / (opt.mips * 1000);
let skipped_ms = 0;          // virtual time skipped while the guest was halted
let idle_ms = 0;             // real clock: time the main loop asked to sleep (the guest was halted)
const virtual_now = () => instructions() * MS_PER_INSN + skipped_ms;

if(VIRTUAL)
{
    Object.defineProperty(performance, "now", { value: virtual_now, configurable: true });
    const EPOCH = Date.UTC(2026, 0, 1);
    Date.now = () => EPOCH + Math.floor(virtual_now());
    let seed = 0x2545F491;
    const next = () => { seed ^= seed << 13; seed ^= seed >>> 17; seed ^= seed << 5; return seed >>> 0; };
    Math.random = () => next() / 0x100000000;
    const fill = array => {
        const bytes = new Uint8Array(array.buffer, array.byteOffset, array.byteLength);
        for(let i = 0; i < bytes.length; i++) bytes[i] = next() & 0xFF;
        return array;
    };
    Object.defineProperty(globalThis.crypto, "getRandomValues", { value: fill, configurable: true });
}

// ---------------------------------------------------------------------------------------------------------------
// Generated code: every WebAssembly module the JIT hands to the engine (count, bytes, synchronous compile time)
const wasm = { modules: 0, bytes: 0, sync_ms: 0 };
// (--count: every generated module instrumented by tools/wasm-count's instrument_jit, built for wasm32, so that it adds
// the instructions it executes to one counter, the import e.__jit_count)
let jit_count = null, jit_counter = null;
if(opt.jit_count)
{
    const tool = new WebAssembly.Instance(new WebAssembly.Module(fs.readFileSync(opt.jit_count)), {}).exports;
    jit_counter = new WebAssembly.Global({ value: "i64", mutable: true }, 0n);
    jit_count = code => {
        const bytes = new Uint8Array(code.buffer || code, code.byteOffset || 0, code.byteLength);
        const ptr = tool.alloc(bytes.length);
        new Uint8Array(tool.memory.buffer, ptr, bytes.length).set(bytes);
        const n = tool.instrument_jit(ptr, bytes.length);
        tool.free(ptr, bytes.length);
        if(!n) throw new Error("wasm-count: a generated module could not be instrumented");
        return new Uint8Array(tool.memory.buffer, tool.output_ptr(), n).slice();
    };
}
// (a generated module: the JIT's, imported from "e" once the core is running)
const generated = () => !!(emulator && emulator.v86 && emulator.v86.cpu && emulator.v86.cpu.jit_imports);
function counted_imports(imports)
{
    if(imports && imports.e) imports.e.__jit_count = jit_counter;
    return imports;
}
{
    const size = code => code.byteLength === undefined ? 0 : code.byteLength;
    const instantiate = WebAssembly.instantiate, Module = WebAssembly.Module;
    WebAssembly.instantiate = function(code, imports)
    {
        if(!(code instanceof Module))
        {
            wasm.modules++; wasm.bytes += size(code);
            // (V86_DUMP_WASM=dir: every generated module to dir/<n>.wasm, to read with wasm2wat)
            if(process.env.V86_DUMP_WASM && wasm.modules > 1)
            {
                fs.writeFileSync(path.join(process.env.V86_DUMP_WASM, wasm.modules + ".wasm"), new Uint8Array(code.buffer || code, code.byteOffset || 0, size(code)));
            }
        }
        if(opt.deterministic && !(code instanceof Module))
        {
            // (deterministic: compiled now, handed over by a promise that is already resolved: the generated code is
            // there after the current slice of the main loop, which ends at the same guest instruction on every run of
            // the virtual clock, instead of whenever the engine's background compile finishes)
            const t = real_now();
            if(jit_count && generated()) { code = jit_count(code); imports = counted_imports(imports); }
            const module = new Module(code);
            const instance = new WebAssembly.Instance(module, imports);
            wasm.sync_ms += real_now() - t;
            return Promise.resolve({ module, instance });
        }
        return instantiate.call(WebAssembly, code, imports);
    };
    WebAssembly.Module = new Proxy(Module, {
        construct(target, args)
        {
            // (V86_DUMP_WASM=dir: every generated module to dir/<n>.wasm, to read with wasm2wat)
            if(process.env.V86_DUMP_WASM && wasm.modules > 0)
            {
                fs.writeFileSync(path.join(process.env.V86_DUMP_WASM, wasm.modules + ".wasm"), new Uint8Array(args[0]));
            }
            const t = real_now();
            if(jit_count && generated())
            {
                args = [jit_count(args[0])];
                counted_imports({ e: emulator.v86.cpu.jit_imports });
            }
            const m = new target(...args);
            wasm.sync_ms += real_now() - t; wasm.modules++; wasm.bytes += size(args[0]);
            return m;
        },
    });
}

// ---------------------------------------------------------------------------------------------------------------
const reference_draw = opt.check_draw ? (await import("./vga_reference.mjs")).reference_draw : null;
// (Node has no ImageData: the VGA keeps its frame in one; a stand-in with the same fields)
if((opt.frames || opt.check_draw) && typeof globalThis.ImageData === "undefined")
{
    globalThis.ImageData = class
    {
        constructor(data, width, height) { this.data = data; this.width = width; this.height = height; }
    };
}
const { V86 } = await import(url.pathToFileURL(path.resolve(opt.lib)).href);
for(const extra of opt.plugins || []) await import(url.pathToFileURL(path.resolve(extra)).href);

const buf = p => { const b = fs.readFileSync(p); return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength); };
const file = p => p ? { buffer: buf(p) } : undefined;

emulator = new V86({
    wasm_path: opt.wasm,
    bios: file(opt.bios), vga_bios: file(opt.vga_bios),
    cdrom: file(opt.cdrom), fda: file(opt.fda),
    // (--hda-mb N: a blank hard disk of N MiB)
    hda: opt.hda ? file(opt.hda) : opt.hda_mb ? { buffer: new ArrayBuffer(opt.hda_mb << 20) } : undefined,
    bzimage: file(opt.bzimage), initrd: file(opt.initrd), cmdline: opt.cmdline,
    initial_state: file(opt.state),
    memory_size: opt.memory * 1024 * 1024,
    vga_memory_size: 8 * 1024 * 1024,
    cpu_type: opt.arch,
    autostart: false,
    log_level: 0,
    ...(opt.v86 || {}),
    // (--v86 '{"virtio_blk_mb": N}': a blank virtio block device of N MiB)
    ...(opt.v86 && opt.v86.virtio_blk_mb ? { virtio_blk: { buffer: new ArrayBuffer(opt.v86.virtio_blk_mb << 20) } } : {}),
});

let serial = "";
emulator.add_listener("serial0-output-byte", b => { serial += String.fromCharCode(b); check(); });

const screen_text = () => {
    try { return emulator.screen_adapter.get_text_screen().join("\n"); }
    catch(e) { return ""; }
};

// The boot's timeline: every line the guest prints (serial console and text screen) with the time it appeared
const timeline = [], seen_lines = new Set();
let serial_line = "";
function note_line(source, text)
{
    text = text.replace(/\x1b\[[0-9;?]*[A-Za-z]/g, "").replace(/[\x00-\x1f]/g, " ").trim();
    if(!text || !t0 || seen_lines.has(text)) return;
    seen_lines.add(text);
    timeline.push({ wall: (real_now() - t0) / 1000, insn: instructions(), source, text: text.slice(0, 110) });
}
emulator.add_listener("serial0-output-byte", b => {
    if(b === 10 || b === 13) { note_line("serial", serial_line); serial_line = ""; }
    else serial_line += String.fromCharCode(b);
});
function note_screen()
{
    const rows = screen_text().split("\n");
    // (the row the cursor is on is still being written: the rows above it are complete)
    for(let i = 0; i < rows.length - 1; i++) if(rows[i + 1].trim()) note_line("screen", rows[i]);
}

// The guest's side: where its instructions go. The guest's instruction pointer at the end of each slice of the main
// loop is a sample (weighted with the instructions since the last one).
// Addresses are resolved in profile.mjs with a System.map of the guest's kernel (--guest-map).
let dump_on = !opt.dump_after;
const guest = new Map();
let guest_view = null, guest_last = 0;
function guest_sample()
{
    if(!guest_view || guest_view.length === 0)
    {
        const cpu = emulator.v86.cpu;
        guest_view = new Int32Array(cpu.wasm_memory.buffer, 0, 512);
    }
    const now = instructions(), weight = now - guest_last;
    guest_last = now;
    if(weight <= 0) return;
    // (the core's record of eip at its last timer pass, before interrupts are delivered; else eip now)
    const exports = emulator.v86.cpu.wm.exports;
    const at = exports["get_sample_eip_addr"] ? exports["get_sample_eip_addr"]() >>> 0 : 0;
    const sample = at ? new Int32Array(emulator.v86.cpu.wasm_memory.buffer, at, 2) : null;
    const cpl = sample ? sample[1] & 3 : guest_view[612 >> 2] & 3;
    const lo = sample ? sample[0] >>> 0 : guest_view[556 >> 2] >>> 0, hi = opt.arch === "x86_64" ? guest_view[1440 >> 2] >>> 0 : 0;
    // (64 bytes per bucket; the key is cpl, then the address in hex)
    const key = cpl + (hi ? hi.toString(16) + ((lo & ~63) >>> 0).toString(16).padStart(8, "0") : ((lo & ~63) >>> 0).toString(16));
    guest.set(key, (guest.get(key) || 0) + weight);
}

const session = new inspector.Session();
const post = (method, params) => new Promise((resolve, reject) => session.post(method, params, (e, r) => e ? reject(e) : resolve(r)));

const result = { build: opt.label, marks: [], ok: false };
let t0 = 0, cpu0 = null, thread0 = null;
let mark_index = 0, serial_from = 0, finished = false;

/** --check-draw: the whole screen drawn by the build and by the JavaScript reference, compared pixel by pixel */
function check_draw()
{
    const vga = emulator && emulator.v86 && emulator.v86.cpu.devices.vga;
    // (what the core's register writes of this slice asked of the display, as at the slice's end)
    if(vga && vga.sync_from_core) vga.sync_from_core();
    if(!vga || !vga.graphical_mode || !vga.dest_buffet_offset) return "text";
    if(vga.svga_enabled)
    {
        if(vga.svga_bpp !== 8) return "svga " + vga.svga_bpp + " bpp";
        // (a pattern written into the frame buffer first: the BIOS cleared it)
        const memory = new Uint8Array(emulator.v86.cpu.wasm_memory.buffer, vga.svga_memory.byteOffset, vga.vga_memory_size);
        for(let i = 0; i < 1 << 20; i++) memory[i] = i * 7 + (i >> 9) & 0xFF;
        vga.screen_fill_buffer();
        const count = Math.min(vga.screen_width * vga.screen_height, vga.vga_memory_size - vga.svga_offset);
        const drawn = new Int32Array(emulator.v86.cpu.wasm_memory.buffer, vga.dest_buffet_offset, count);
        let differ = 0;
        for(let i = 0; i < count; i++)
        {
            const color = vga.vga256_palette[memory[vga.svga_offset + i]];
            if(drawn[i] !== (color & 0xFF00 | color << 16 | color >> 16 | 0xFF000000)) differ++;
        }
        return "svga " + vga.screen_width + "x" + vga.screen_height + " 8 bpp, " + differ + " pixels differ";
    }
    vga.complete_replot();
    vga.screen_fill_buffer();
    const drawn = new Int32Array(emulator.v86.cpu.wasm_memory.buffer, vga.dest_buffet_offset, vga.virtual_width * vga.virtual_height);
    const expected = reference_draw(vga);
    let differ = 0, colors = new Set();
    const n = Math.min(expected.length, 8 * 64 * 1024);
    for(let i = 0; i < n; i++) { if(drawn[i] !== expected[i]) differ++; colors.add(expected[i]); }
    return vga.virtual_width + "x" + vga.virtual_height + " " + colors.size + " colours, " + differ + " pixels differ";
}

/** the VGA's planes (its memory in JavaScript or in the core, whichever this build has) */
function vga_hash()
{
    const vga = emulator && emulator.v86 && emulator.v86.cpu.devices.vga;
    const m = vga && vga.vga_memory;
    if(!m) return "";
    let h = 0x811C9DC5;
    for(let i = 0; i < m.length; i += 4) h = Math.imul(h ^ (m[i] | m[i + 1] << 8 | m[i + 2] << 16 | m[i + 3] << 24), 0x01000193);
    // (and the palettes and the registers that pick colours and the screen's shape)
    let p = 0x811C9DC5;
    const mix = v => { p = Math.imul(p ^ (v | 0), 0x01000193); };
    for(let i = 0; i < 256; i++) mix(vga.vga256_palette[i]);
    for(let i = 0; i < 16; i++) mix(vga.dac_map[i]);
    for(const name of ["attribute_mode", "color_plane_enable", "color_select", "dac_mask", "start_address", "offset_register",
        "crtc_mode", "max_scan_line", "cursor_address", "line_compare", "clocking_mode", "planar_mode"]) mix(vga[name]);
    return (h >>> 0).toString(16) + "/" + (p >>> 0).toString(16) + "/" + (vga.graphical_mode ? "g" : "t");
}

function crypto_hash(text)
{
    let h = 0x811C9DC5;
    for(let i = 0; i < text.length; i++) h = Math.imul(h ^ text.charCodeAt(i), 0x01000193);
    return (h >>> 0).toString(16);
}

// The exact count of the core's own work (a core instrumented by tools/wasm-count: an i64 counter per function,
// exported as __count_<index>): the WebAssembly instructions it executed, the same on every run of the same work
let count_globals = null;
function wasm_counted()
{
    if(count_globals === null)
    {
        const ex = emulator && emulator.v86 && emulator.v86.cpu && emulator.v86.cpu.wm && emulator.v86.cpu.wm.exports;
        if(!ex) return undefined;
        count_globals = Object.keys(ex).filter(k => k.startsWith("__count_")).map(k => [k, ex[k]]);
    }
    if(!count_globals.length) return undefined;
    let total = 0n;
    for(const [, g] of count_globals) total += g.value;
    return Number(total);
}

function snapshot(name)
{
    const all = process.cpuUsage(cpu0), main = process.threadCpuUsage(thread0);
    return {
        name,
        wall: (real_now() - t0) / 1000,
        cpu_main: (main.user + main.system) / 1e6,
        cpu_all: (all.user + all.system) / 1e6,
        insn: instructions(),
        wasm_insn: wasm_counted(),
        jit_insn: jit_counter ? Number(jit_counter.value) : undefined,
        idle: (VIRTUAL ? skipped_ms : idle_ms) / 1000,
        modules: wasm.modules, wasm_bytes: wasm.bytes, wasm_sync: wasm.sync_ms / 1000,
        draw: opt.check_draw ? check_draw() : undefined,
        // (what the text screen showed: compares two builds' output without a serial console)
        screen: crypto_hash(screen_text()),
        vga: vga_hash(),
    };
}

// (slice_end: called at the end of a slice of the main loop. --deterministic checks instruction marks only there, a
// point that is the same on every run, instead of on the poll's timer, which fires at whatever the guest is doing)
function check(slice_end)
{
    while(!finished && mark_index < opt.marks.length)
    {
        const m = opt.marks[mark_index];
        let hit = false;
        if(m.insn !== undefined)
        {
            if(opt.deterministic && !slice_end) return;
            hit = instructions() >= m.insn;
        }
        else if(m.screen) hit = new RegExp(m.re, "m").test(screen_text());
        else
        {
            const found = new RegExp(m.re).exec(serial.slice(serial_from));
            if(found) { hit = true; serial_from += found.index + found[0].length; }
        }
        if(!hit) return;
        result.marks.push(snapshot(m.name));
        mark_index++;
        if(opt.dump_modules && m.name === opt.dump_after) dump_on = true;
        if(m.send) emulator.serial0_send(m.send);
        if(m.keys) emulator.keyboard_send_text(m.keys);
    }
    if(!finished && mark_index >= opt.marks.length) finish(true);
}

async function finish(ok, error)
{
    if(finished) return;
    finished = true;
    result.ok = ok;
    if(error) result.error = error;
    result.end = snapshot("(end)");
    note_screen(); note_line("serial", serial_line);
    result.timeline = timeline;
    if(opt.guest_profile) result.guest = [...guest].sort((a, b) => b[1] - a[1]).slice(0, 20000);
    if(opt.profile)
    {
        const { profile } = await post("Profiler.stop");
        // (the marks on the profile's own time axis: its samples are microseconds from startTime)
        profile.v86_marks = result.marks.map(m => ({ name: m.name, us: m.wall * 1e6 + (t0 - result.profile_t0) * 1000 }));
        fs.writeFileSync(opt.profile, JSON.stringify(profile));
    }
    const cpu = emulator.v86.cpu, ex = cpu.wm.exports;
    if(wasm_counted() !== undefined)
    {
        // the counted work by function (names: tools/wasm-count's <core>.json beside the core)
        let names = {};
        try { names = JSON.parse(fs.readFileSync(opt.wasm + ".json", "utf8")); } catch(e) {}
        result.wasm_functions = count_globals.map(([k, g]) => [names[k] || k, Number(g.value)]).filter(f => f[1] > 0)
            .sort((a, b) => b[1] - a[1]);
    }
    if(opt.arch !== "x86_64" && ex["get_jit_config"])
    {
        const g = i => ex["get_jit_config"](i) >>> 0;
        // the 32-bit JIT's nested calls (made, and those after which the caller went on)
        result.counters = { "nested calls made": g(32), "nested calls the caller went on after": g(33), "nested calls that needed the dispatcher": g(34) };
    }
    if(opt.arch === "x86_64" && ex["get_jit_config"])
    {
        const g = i => ex["get_jit_config"](i) >>> 0;
        result.jit64 = { modules: g(5), failed: g(6), invalidated: g(8), blocks: g(16), bytes: g(17), instructions: g(13) };
        // the work, by how it was done (the core's own counters; 32-bit ones, so they wrap at 4295 M)
        result.counters = {
            "block runs (entries into compiled code)": g(7),
            "instructions in compiled code": g(13),
            "instructions interpreted outside compiled code": g(14),
            "instructions interpreted inside compiled blocks": g(6017),
            "helper calls: arithmetic and SSE (j64_alu)": g(6016),
            "helper calls: flags (j64_flags)": g(6018),
            "memory accesses on the slow path": [20, 21, 22, 23, 24, 25, 26, 27].reduce((n, i) => n + g(i), 0),
            "dispatch: calls": g(36),
            "dispatch: slot misses (another rip in the slot)": g(37),
            "dispatch: ready slots run": g(34),
            "dispatch: of them checked again (address space or module changed)": g(35),
            "dispatch: refill_slot": g(38),
            "dispatch: counting slots": g(39),
            "dispatch: call_block": g(40),
            "dispatch: run (calls from the main loop)": g(41),
            "clock reads: rdtsc": g(30),
            "clock reads: main loop": g(31),
        };
    }
    if(opt.step_profile && ex["step_profile_len"])
    {
        // jit64's step profile: the instructions it left to the interpreter, by opcode
        const list = (len, key, count, bytes) => Array.from({ length: ex[len]() }, (_, i) => ({ key: ex[key](i) >>> 0, count: ex[count](i) >>> 0,
            bytes: bytes ? [ex[bytes](i, 0) >>> 0, ex[bytes](i, 1) >>> 0] : undefined })).sort((a, b) => b.count - a.count);
        result.step_profile = {
            in_block: ex["inblock_profile_len"] ? list("inblock_profile_len", "inblock_profile_key", "inblock_profile_count") : [],
            cold: list("step_profile_len", "step_profile_key", "step_profile_count"),
            block_end: list("interp_profile_len", "interp_profile_key", "interp_profile_count", "interp_profile_bytes"),
        };
    }
    if(ex["interp_addrs"])
    {
        // (profiler build) the physical addresses where the most instructions ran interpreted: [phys, runs, steps, virt]
        const at = ex["interp_addrs"](2) >>> 0, f = new Float64Array(emulator.v86.cpu.wasm_memory.buffer, at, 256);
        result.interp_addrs = [];
        for(let i = 0; i < 64 && f[4 * i + 1]; i++) result.interp_addrs.push([f[4 * i].toString(16), f[4 * i + 1], f[4 * i + 2], f[4 * i + 3].toString(16)]);
    }
    if(ex["get_opstats_buffer"] && ex["get_opstats_buffer"].length >= 8)
    {
        // which instruction ended each compiled run (profiler build), the most frequent first
        const exits = [];
        for(let is_0f = 0; is_0f < 2; is_0f++) for(let op = 0; op < 256; op++) for(let m = 0; m < 2; m++) for(let g = 0; g < 8; g++)
        {
            const v = ex["get_opstats_buffer"](false, true, false, false, op, !!is_0f, !!m, g);
            if(v) exits.push({ op: (is_0f ? "0F " : "") + op.toString(16).padStart(2, "0") + (m ? " mem" : " reg") + " /" + g, count: v });
        }
        exits.sort((a, b) => b.count - a.count);
        if(exits.length) result.jit_exits = exits.slice(0, 40);
    }
    if(ex["profiler_stat_get"] && opt.stat_names)
    {
        result.stats = {};
        opt.stat_names.forEach((n, i) => { const v = ex["profiler_stat_get"](i); if(v) result.stats[n] = v; });
        if(!Object.keys(result.stats).length) delete result.stats;
    }
    if(opt.dump_mem)
    {
        // --dump-mem file@physhex:len: guest memory at the end (objdump -D -b binary -m i386 --adjust-vma=...)
        const [file, range] = opt.dump_mem.split("@"), [at, len] = range.split(":").map(x => parseInt(x, 16));
        fs.writeFileSync(file, emulator.v86.cpu.mem8.slice(at, at + len));
    }
    if(opt.serial_log) fs.writeFileSync(opt.serial_log, serial);
    if(opt.serial_log) fs.writeFileSync(opt.serial_log.replace(/serial\.txt$/, "screen.txt"), screen_text());
    if(!ok) result.serial_tail = serial.slice(-400);
    // (to a file: a long line on a pipe is cut off by process.exit)
    fs.writeFileSync(opt.result, JSON.stringify(result));
    process.exit(0);
}

emulator.add_listener("emulator-ready", async () => {
    const v86 = emulator.v86;
    if(opt.dump_modules)
    {
        // --dump-modules dir[@mark]: the wasm modules generated (after the mark), as <eip at compile>_<phys>_<n>.wasm
        fs.mkdirSync(opt.dump_modules, { recursive: true });
        const cpu = v86.cpu, finalize = cpu.codegen_finalize;
        let n = 0;
        cpu.codegen_finalize = function(index, start, state_flags, ptr, len)
        {
            if(dump_on)
            {
                const name = (cpu.instruction_pointer[0] >>> 0).toString(16) + "_" + (start >>> 0).toString(16) + "_" + n++ + ".wasm";
                fs.writeFileSync(opt.dump_modules + "/" + name, new Uint8Array(cpu.wasm_memory.buffer, ptr >>> 0, len >>> 0));
                // (and the guest's page the module starts in: objdump -D -b binary -m i386 --adjust-vma=...)
                const page = (start >>> 0) & ~0xFFF;
                fs.writeFileSync(opt.dump_modules + "/" + name.replace(/\.wasm$/, ".page"), cpu.mem8.slice(page, page + 4096));
            }
            return finalize.call(cpu, index, start, state_flags, ptr, len);
        };
    }
    // The yield of the main loop: t is how long the halted guest wants to sleep. With the virtual clock that
    // time is skipped at once (nothing else can wake the guest), with the real clock it is waited out and counted.
    v86.yield = function(t, tick)
    {
        instructions();     // (read often enough to see the 32-bit counter wrap)
        if(opt.deterministic && !finished) check(true);
        if(VIRTUAL)
        {
            // (a timer that is due exactly now reports 0: without a step the halted guest's clock would stand still)
            // (t > 0 without a halted current core: a machine with more cores, all of them idle)
            if(this.cpu.in_hlt[0] || t > 0) skipped_ms += Math.max(t, 0.001);
            setImmediate(() => this.yield_callback(tick));
        }
        else if(t < 1) setImmediate(() => this.yield_callback(tick));
        else
        {
            const from = real_now();
            setTimeout(() => { idle_ms += real_now() - from; this.yield_callback(tick); }, t);
        }
    };
    if(opt.guest_profile)
    {
        // (after each slice of the main loop: it ends after a fixed time of work, at whatever the guest was doing.
        // The JavaScript timer pass was used before; with the timers in the core it runs mostly when an interrupt
        // is due, and the samples were then mostly interrupt entry code)
        const cpu = v86.cpu, after_slice = cpu.after_slice;
        cpu.after_slice = function()
        {
            if(!cpu.in_hlt[0]) guest_sample(); else guest_last = instructions();
            return after_slice.call(cpu);
        };
    }
    // Calls from the core into JavaScript, by kind: port I/O, memory-mapped I/O, the timer pass
    if(opt.count_crossings)
    {
        const cpu = v86.cpu, io = cpu.io;
        result.crossings = {};
        const count = (obj, name, label) => {
            const f = obj[name];
            if(typeof f !== "function") return;
            result.crossings[label] = 0;
            obj[name] = function(...a) { result.crossings[label]++; return f.apply(this, a); };
        };
        for(const n of ["port_read8", "port_read16", "port_read32", "port_write8", "port_write16", "port_write32"]) count(io, n, "port " + n.slice(5));
        for(const n of ["mmap_read8", "mmap_read32", "mmap_write8", "mmap_write16", "mmap_write32", "mmap_write64", "mmap_write128"]) count(cpu, n, "mmio " + n.slice(5));
        count(cpu, "run_hardware_timers", "timer pass");
        // (per port, the ten most frequent, to see what is left; MMIO by 4 KiB page)
        result.ports = {};
        for(const n of ["mmap_read8", "mmap_read32", "mmap_write8", "mmap_write16", "mmap_write32"])
        {
            const f = cpu[n];
            cpu[n] = function(addr, ...a) { const k = n.slice(5) + " 0x" + (addr >>> 12 << 12 >>> 0).toString(16); result.ports[k] = (result.ports[k] || 0) + 1; return f.call(this, addr, ...a); };
        }
        for(const n of ["port_read8", "port_read16", "port_read32", "port_write8", "port_write16", "port_write32"])
        {
            const f = io[n];
            io[n] = function(port, ...a) { const k = n.slice(5) + " 0x" + port.toString(16); result.ports[k] = (result.ports[k] || 0) + 1; return f.call(this, port, ...a); };
        }
    }
    if(opt.step_profile && v86.cpu.wm.exports["step_profile_enable"]) v86.cpu.wm.exports["step_profile_enable"](1);
    for(const [k, v] of Object.entries(opt.jit_config || {})) v86.cpu.wm.exports["set_jit_config"](+k, +v);

    if(opt.profile)
    {
        session.connect();
        await post("Profiler.enable");
        await post("Profiler.setSamplingInterval", { interval: opt.interval });
        await post("Profiler.start");
        result.profile_t0 = real_now();
    }
    t0 = real_now(); cpu0 = process.cpuUsage(); thread0 = process.threadCpuUsage();
    timeline.push({ wall: 0, insn: 0, source: "", text: "(the start: firmware, boot loader, the kernel before its first line)" });
    emulator.run();

    // (--frames: the screen filled 60 times a second, as a browser's animation frames do; Node's dummy screen
    // never asks for a frame, so drawing would not show in a profile)
    if(opt.frames)
    {
        result.frames = 0;
        setInterval(() => {
            const vga = emulator.v86.cpu.devices.vga;
            if(vga && vga.screen_fill_buffer)
            {
                vga.screen_fill_buffer();
                result.frames++;
            }
        }, 1000 / 60);
    }

    // (screen marks, instruction marks and the time limit are polled; serial marks are checked on every byte)
    let polls = 0;
    // --watch-page hex (profiler build): the JIT's view of a physical page when it changes: [M instructions, heat,
    // entry points waiting, has code, compiled entry points]
    const watch = opt.watch_page !== undefined && emulator.v86.cpu.wm.exports["jit_page_debug"];
    let watch_last = "";
    if(watch) result.watch_page = [];
    const poll = setInterval(() => {
        if(watch)
        {
            const g = i => watch(opt.watch_page, i);
            const now = [g(0), g(1), g(2), g(3), "compiling", g(4)];
            const k = opt.stat_names ? opt.stat_names.indexOf("RUN_INTERPRETED_STEPS") : -1;
            const interp = k >= 0 ? +(emulator.v86.cpu.wm.exports["profiler_stat_get"](k) / 1e6).toFixed(1) : 0;
            if(now.join() !== watch_last) { watch_last = now.join(); result.watch_page.push([+(instructions() / 1e6).toFixed(1), ...now, "interp M", interp]); }
        }
        if(polls++ % 5 === 0) note_screen();
        check();
        if(!finished && real_now() - t0 > opt.timeout * 1000)
        {
            clearInterval(poll);
            finish(false, "timeout at mark " + (opt.marks[mark_index] ? opt.marks[mark_index].name : "?"));
        }
    }, 20);
});
