#!/usr/bin/env node
// Multiboot kernels, loaded by the core (src/rust/cpu/multiboot.rs) through the option ROM SeaBIOS runs:
// tests/frontend/multiboot.asm reports on COM1 the bootloader's magic, its command line, the memory map and its
// module (the initrd). The Rust front end (multiboot, initrd, cmdline) and the JavaScript emulator (src/main.js)
// must both give "M" + the command line + "|00000000-000A0000;000C0000-<memory size>;|" + the module's first bytes + "Z".
// Needs nasm, build/frontend/v86_front.js, build/v86.wasm and build/v86-debug.wasm.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "multiboot-"));
execFileSync("nasm", ["-f", "bin", "-o", path.join(dir, "mb.bin"), ROOT + "tests/frontend/multiboot.asm"]);
const kernel = fs.readFileSync(path.join(dir, "mb.bin"));
fs.rmSync(dir, { recursive: true });
const MEMORY = 64 << 20;
const initrd = new TextEncoder().encode("MODULE CONTENTS");
const cmdline = "hello multiboot";
const EXPECTED = "M" + cmdline + "|00000000-000A0000;000C0000-" + MEMORY.toString(16).toUpperCase().padStart(8, "0") + ";|MODUZ";
let failed = false;

// the Rust front end
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: MEMORY,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    vga_bios: fs.readFileSync(ROOT + "bios/vgabios.bin"),
    multiboot: kernel,
    initrd,
    cmdline,
});
let serial = "";
const t0 = Date.now();
while(Date.now() - t0 < 60000 && !serial.endsWith("Z"))
{
    const wait = machine.run_slice();
    serial += new TextDecoder().decode(machine.take_serial());
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
const front_out = serial.slice(serial.lastIndexOf("M" + cmdline));
if(front_out !== EXPECTED) { console.log(`FAIL: the Rust front end: ${JSON.stringify(serial.slice(-200))}, expected ${JSON.stringify(EXPECTED)}`); failed = true; }
else console.log("ok: the Rust front end: " + front_out);

// the JavaScript emulator
const { V86 } = await import(ROOT + "src/main.js");
const emulator = new V86({
    bios: { url: ROOT + "bios/seabios.bin" },
    vga_bios: { url: ROOT + "bios/vgabios.bin" },
    wasm_path: ROOT + "build/v86-debug.wasm",
    memory_size: MEMORY,
    multiboot: { buffer: kernel.buffer.slice(kernel.byteOffset, kernel.byteOffset + kernel.length) },
    initrd: { buffer: initrd.buffer },
    cmdline,
    autostart: true,
    log_level: 0,
});
let js_serial = "";
await new Promise(resolve => {
    const timeout = setTimeout(resolve, 60000);
    emulator.add_listener("serial0-output-byte", byte => {
        js_serial += String.fromCharCode(byte);
        if(js_serial.endsWith("Z")) { clearTimeout(timeout); resolve(); }
    });
});
emulator.destroy();
const js_out = js_serial.slice(js_serial.lastIndexOf("M" + cmdline));
if(js_out !== EXPECTED) { console.log(`FAIL: the JavaScript emulator: ${JSON.stringify(js_serial.slice(-200))}`); failed = true; }
else console.log("ok: the JavaScript emulator: " + js_out);
process.exit(failed ? 1 : 0);
