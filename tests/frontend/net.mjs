#!/usr/bin/env node
// The Rust front end's network (src/frontend/src/net.rs): the NE2000 card with the core's network services.
// Buildroot gets an address by DHCP, pings the router and fetches a page from a local HTTP server (port 80
// relayed through fetch; N.external is localhost:N) with a GET and a POST. Its names are looked up with DNS over
// HTTPS, which the same server answers (every name 10.1.2.3). NET_DEVICE=virtio: through virtio-net instead of the
// NE2000. Needs build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import http from "node:http";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
// a DNS answer to a question (RFC 1035): the question again, an A record 10.1.2.3 (none for other types)
function dns_answer(question)
{
    let end = 12;
    while(question[end]) end += question[end] + 1;
    const is_a = question[end + 1] === 0 && question[end + 2] === 1;
    end += 5;
    const header = [question[0], question[1], 0x81, 0x80, 0, 1, 0, is_a ? 1 : 0, 0, 0, 0, 0];
    const answer = is_a ? [0xC0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 10, 1, 2, 3] : [];
    return Buffer.from([...header, ...question.subarray(12, end), ...answer]);
}
let doh_questions = 0;
const server = http.createServer((req, res) => {
    const chunks = [];
    req.on("data", d => chunks.push(d));
    req.on("end", () => {
        const body = Buffer.concat(chunks).toString("latin1");
        if(req.url === "/dns-query")
        {
            doh_questions++;
            res.setHeader("content-type", "application/dns-message");
            res.end(dns_answer(Buffer.concat(chunks)));
            return;
        }
        res.setHeader("content-type", "text/plain");
        res.end(req.method === "POST" ? `posted ${body.length} ${body.slice(0, 5)}\n` : `hello from ${req.url}\n`);
    });
});
await new Promise(r => server.listen(0, "127.0.0.1", r));
const port = server.address().port;
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 128 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    bzimage: fs.readFileSync(ROOT + "images/buildroot-bzimage68.bin"),
    cmdline: "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on",
    disable_jit: process.env.JIT === "0",
    net: true,
    net_device: process.env.NET_DEVICE || "ne2k",
    doh_server: `http://127.0.0.1:${port}/dns-query`,
});
const steps = [
    ["udhcpc 2>&1 | grep lease\n", /lease of 192\.168\.86\.100 obtained from 192\.168\.86\.1/],
    ["ping -c 2 192.168.86.1 | grep transmitted\n", /2 packets transmitted, 2 received/],
    ["nslookup -type=a v86.test\n", /Address: *10\.1\.2\.3/],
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
        if(step >= 0) console.log("ok: " + steps[step][0].trim() + ` (${doh_questions} DoH questions so far)`);
        if(++step === steps.length) { server.close(); process.exit(0); }
        serial = "";
        machine.serial_send(new TextEncoder().encode(steps[step][0]));
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
console.log(`(${doh_questions} DoH questions) FAIL at ` + JSON.stringify(steps[Math.max(step, 0)][0]) + "\n" + serial.slice(-1000));
process.exit(1);
