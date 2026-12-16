#!/usr/bin/env node
// The Rust front end (src/frontend) with the VGA as the console: buildroot boots to its shell on the text screen,
// a command typed on the keyboard (PS/2 scan codes) runs, its output is read back from the screen.
// Needs build/frontend/v86_front.js (make build/frontend/v86_front.js) and build/v86.wasm.
import fs from "node:fs";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 128 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    vga_bios: fs.readFileSync(ROOT + "bios/vgabios.bin"),
    bzimage: fs.readFileSync(ROOT + "images/buildroot-bzimage68.bin"),
    cmdline: "tsc=reliable mitigations=off random.trust_cpu=on",
    disable_jit: process.env.JIT === "0",
});
const t0 = Date.now();
const deadline = t0 + 90000;
let phase = 0;
// (the rows come without trailing spaces)
const screen = () => machine.screen_text().join("\n");
let next_look = 0;
while(Date.now() < deadline)
{
    const wait = machine.run_slice();
    const look = Date.now() >= next_look;
    if(look) next_look = Date.now() + 100;
    if(look && phase === 0 && /^~%$/m.test(screen()))
    {
        const size = machine.screen_size();
        console.log("shell on the " + size[0] + "x" + size[1] + " text screen after " + ((Date.now() - t0) / 1000).toFixed(1) + " s");
        phase = 1;
        machine.send_text("echo O$((40+2))K\n");
    }
    if(look && phase === 1 && /^O42K$/m.test(screen()))
    {
        console.log("ok: typed on the keyboard, read back from the screen");
        process.exit(0);
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
console.log("FAIL (graphical " + machine.screen_graphical() + ", size " + machine.screen_size() + ")\n" + screen());
process.exit(1);
