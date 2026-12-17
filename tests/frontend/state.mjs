#!/usr/bin/env node
// The Rust front end's save_state and restore_state (src/frontend/src/state.rs): buildroot boots, writes a file and
// is saved; the file is changed, the state restored and the old contents are back. A second machine, made with the
// same settings and never booted, takes the state and goes on from the same point: the file, the text screen, the
// clock, a 9p file and a loop that the JIT compiles. Needs build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const core = fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm"));
const config = {
    memory_size: 64 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    vga_bios: fs.readFileSync(ROOT + "bios/vgabios.bin"),
    bzimage: fs.readFileSync(ROOT + "images/buildroot-bzimage68.bin"),
    cmdline: "console=ttyS0 console=tty0 tsc=reliable mitigations=off random.trust_cpu=on",
    disable_jit: process.env.JIT === "0",
    filesystem: true,
};
const tick = () => new Promise(r => timers.setImmediate(r));

/** runs `machine` until its serial output matches `pattern` (after sending `text`) */
async function until(machine, text, pattern, what)
{
    if(text) machine.serial_send(new TextEncoder().encode(text));
    let serial = "";
    const t0 = Date.now();
    while(Date.now() - t0 < 120000)
    {
        const wait = machine.run_slice();
        serial += new TextDecoder().decode(machine.take_serial());
        if(pattern.test(serial)) return serial;
        if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
        else await tick();
    }
    console.log("FAIL: " + what + "\n" + serial.slice(-1000));
    process.exit(1);
}

async function save(machine)
{
    // (the JIT's modules finish compiling while no slice runs)
    let state;
    while(!(state = machine.save_state())) await tick();
    return state;
}

async function restore(machine, state)
{
    while(machine.jit_busy()) await tick();
    machine.restore_state(state);
}

const a = await front.Machine.create(core, config);
await until(a, "", /~% $/, "boot");
await until(a, "echo one > /tmp/a; echo ninep > /mnt/n; echo saved\n", /saved\r?\n~% $/, "write");
const t_save = Date.now();
const state = await save(a);
console.log(`saved: ${(state.length / 1e6).toFixed(1)} MB in ${Date.now() - t_save} ms`);

await until(a, "echo two > /tmp/a; cat /tmp/a\n", /two\r?\n~% $/, "change");
const t_restore = Date.now();
await restore(a, state);
console.log(`restored in ${Date.now() - t_restore} ms`);
await until(a, "cat /tmp/a\n", /one\r?\n~% $/, "the file after a restore into the same machine");
console.log("ok: restored into the same machine, the file as saved");

const b = await front.Machine.create(core, config);
await restore(b, state);
const text = b.screen_text().join("\n");
if(!/Files send via emulator/.test(text)) { console.log("FAIL: the screen after the restore\n" + text); process.exit(1); }
await until(b, "cat /tmp/a\n", /one\r?\n~% $/, "the file in a second machine");
await until(b, "cat /mnt/n\n", /ninep\r?\n~% $/, "the 9p file in a second machine");
if(new TextDecoder().decode(b.read_file("/n")) !== "ninep\n") { console.log("FAIL: read_file after the restore"); process.exit(1); }
const out = await until(b, "i=0; while [ $i -lt 30000 ]; do i=$((i+1)); done; echo done$i; sleep 1; echo slept\n", /slept\r?\n~% $/, "a loop and the clock in the second machine");
if(!/done30000/.test(out)) { console.log("FAIL: the loop\n" + out); process.exit(1); }
console.log("ok: a second machine took the state: the file, the screen, a loop, sleep 1");
process.exit(0);
