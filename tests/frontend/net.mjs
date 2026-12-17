#!/usr/bin/env node
// The Rust front end's network (src/frontend/src/net.rs): the NE2000 card with the core's network services.
// Buildroot gets an address by DHCP, pings the router and fetches a page from a local HTTP server (port 80
// relayed through fetch; N.external is localhost:N) with a GET and a POST. Needs build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import http from "node:http";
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
    net: true,
});
const server = http.createServer((req, res) => {
    let body = "";
    req.on("data", d => body += d);
    req.on("end", () => {
        res.setHeader("content-type", "text/plain");
        res.end(req.method === "POST" ? `posted ${body.length} ${body.slice(0, 5)}\n` : `hello from ${req.url}\n`);
    });
});
await new Promise(r => server.listen(0, "127.0.0.1", r));
const port = server.address().port;
const steps = [
    ["udhcpc 2>&1 | grep lease\n", /lease of 192\.168\.86\.100 obtained from 192\.168\.86\.1/],
    ["ping -c 2 192.168.86.1 | grep transmitted\n", /2 packets transmitted, 2 received/],
    [`wget -qO- http://${port}.external/v86/page\n`, /hello from \/v86\/page/],
    [`wget -qO- --post-data=$(printf 'abcde%.0s' $(seq 400)) http://${port}.external/p\n`, /posted 2000 abcde/],
];
let serial = "", step = -1;
const t0 = Date.now();
while(Date.now() - t0 < 120000)
{
    const wait = machine.run_slice();
    serial += new TextDecoder().decode(machine.take_serial());
    machine.take_net_frames();
    if(step === -1 ? /~% $/.test(serial) : steps[step][1].test(serial) && /~% $/.test(serial))
    {
        if(step >= 0) console.log("ok: " + steps[step][0].trim());
        if(++step === steps.length) { server.close(); process.exit(0); }
        serial = "";
        machine.serial_send(new TextEncoder().encode(steps[step][0]));
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
console.log("FAIL at " + JSON.stringify(steps[Math.max(step, 0)][0]) + "\n" + serial.slice(-1000));
process.exit(1);
