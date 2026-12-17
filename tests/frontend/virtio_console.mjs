#!/usr/bin/env node
// The Rust front end's virtio-console (src/frontend/src/virtio.rs, the core's transport and model): buildroot writes
// to /dev/hvc0 and the front end gets it (take_console); text sent to the port (console_send) is what cat reads from
// it. As tests/devices/virtio_console.js. Needs build/frontend/v86_front.js and build/v86.wasm.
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
    virtio_console: true,
});

let serial = "", hvc = "", stage = 0, sent_at = 0;
const t0 = Date.now();
while(Date.now() - t0 < 120000)
{
    const wait = machine.run_slice();
    serial += new TextDecoder().decode(machine.take_serial());
    hvc += new TextDecoder().decode(machine.take_console(0));
    if(stage === 0 && /~% $/.test(serial))
    {
        stage = 1;
        machine.serial_send(new TextEncoder().encode("ls /sys/bus/virtio/devices/; echo ping > /dev/hvc0\n"));
    }
    else if(stage === 1 && /ping/.test(hvc))
    {
        console.log("ok: the guest wrote to /dev/hvc0: " + JSON.stringify(hvc));
        stage = 2;
        serial = "";
        machine.serial_send(new TextEncoder().encode("head -n 1 /dev/hvc0\n"));
        sent_at = Date.now();
    }
    else if(stage === 2 && Date.now() - sent_at > 1000)
    {
        // (once head has the port open)
        stage = 3;
        machine.console_send(0, new TextEncoder().encode("pong\n"));
    }
    else if(stage === 3 && /pong\r?\n~% $/.test(serial))
    {
        console.log("ok: what was sent to the port, read from /dev/hvc0");
        process.exit(0);
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
console.log(`FAIL at stage ${stage}\n` + serial.slice(-1500) + "\nhvc: " + JSON.stringify(hvc));
process.exit(1);
