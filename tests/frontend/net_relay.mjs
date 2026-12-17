#!/usr/bin/env node
// The Rust front end's network with a relay (net_relay: every frame to the page, as src/browser/network.js passes
// them to a WebSocket): this test is the other end of the wire. It answers the guest's ARP request for 10.0.2.1 and
// its pings (tests/frontend/peer.mjs), and the guest sees the replies. Needs build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import timers from "node:timers";
import url from "node:url";
import { peer, counts } from "./peer.mjs";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 128 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    bzimage: fs.readFileSync(ROOT + "images/buildroot-bzimage68.bin"),
    cmdline: "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on",
    disable_jit: process.env.JIT === "0",
    net_relay: true,
});

const steps = [
    ["ifconfig eth0 10.0.2.15 netmask 255.255.255.0 up && ping -c 2 10.0.2.1 | grep transmitted\n", /2 packets transmitted, 2 received/],
];
let serial = "", step = -1;
const t0 = Date.now();
while(Date.now() - t0 < 120000)
{
    const wait = machine.run_slice();
    serial += new TextDecoder().decode(machine.take_serial());
    for(const frame of machine.take_net_frames()) for(const reply of peer(frame)) machine.net_receive(reply);
    if(step === -1 ? /~% $/.test(serial) : steps[step][1].test(serial) && /~% $/.test(serial))
    {
        if(step >= 0) console.log("ok: " + steps[step][0].trim() + ` (${counts.arp_requests} ARP requests, ${counts.pings} pings relayed)`);
        if(++step === steps.length) process.exit(counts.arp_requests && counts.pings === 2 ? 0 : 1);
        serial = "";
        machine.serial_send(new TextEncoder().encode(steps[step][0]));
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
console.log("FAIL at " + JSON.stringify(steps[Math.max(step, 0)][0]) + "\n" + serial.slice(-1000));
process.exit(1);
