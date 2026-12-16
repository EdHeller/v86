#!/usr/bin/env node
// The front end in Rust (src/frontend, build/frontend/v86_front.js): the core instantiated and driven from Rust
// boots buildroot to its shell on COM1 and runs a command there. JIT=0 runs without the JIT.
import fs from "node:fs";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 128 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    bzimage: fs.readFileSync(ROOT + "images/buildroot-bzimage68.bin"),
    cmdline: "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on",
    disable_jit: process.env.JIT === "0",
});
let serial = "";
const t0 = Date.now();
const decoder = new TextDecoder();
let phase = 0;
const deadline = t0 + 120000;
while(Date.now() < deadline)
{
    const wait = machine.run_slice();
    serial += decoder.decode(machine.take_serial());
    if(phase === 0 && /~% $/.test(serial))
    {
        console.log("shell after " + ((Date.now() - t0) / 1000).toFixed(1) + " s");
        phase = 1;
        serial = "";
        machine.serial_send(new TextEncoder().encode("echo O$((40+2))K\n"));
    }
    if(phase === 1 && /O42K/.test(serial))
    {
        console.log("ok: the front end in Rust booted buildroot and ran a command");
        process.exit(0);
    }
    // (a turn of the event loop either way: the JIT's modules are compiled asynchronously)
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
console.log("FAIL: no shell\n" + serial.slice(-1500));
process.exit(1);
