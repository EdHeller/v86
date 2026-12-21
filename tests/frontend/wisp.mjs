#!/usr/bin/env node
// The Rust front end's wisp client (config wisp_url, src/frontend/src/wisp.rs; as src/browser/wisp_network.js):
// buildroot's TCP connections become streams of one WebSocket to a wisp (v1) server, here a small one in this test
// (its WebSocket framing included) that opens each stream to a local HTTP server and grants 2 DATA frames at a time
// (CONTINUE), so that the client has to wait for the server. The guest gets its address by DHCP and fetches a page,
// posts 100 kB and downloads 300 kB from 10.20.30.40:8080, an address the wisp server receives in CONNECT.
// Needs build/frontend/v86_front.js and build/v86.wasm.
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });

// the HTTP server behind the wisp server
const web = http.createServer((req, res) => {
    let length = 0;
    req.on("data", d => length += d.length);
    req.on("end", () => {
        res.setHeader("content-type", "text/plain");
        if(req.url === "/big") res.end("x".repeat(300000));
        else res.end(req.method === "POST" ? `posted ${length}\n` : `hello from ${req.url}\n`);
    });
});
await new Promise(r => web.listen(0, "127.0.0.1", r));

// a WebSocket server (RFC 6455: the handshake, masked frames from the client, binary frames to it)
const GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
function ws_frame(payload)
{
    const n = payload.length;
    const head = n < 126 ? Buffer.from([0x82, n]) : n < 65536 ? Buffer.from([0x82, 126, n >> 8, n & 255]) :
        Buffer.concat([Buffer.from([0x82, 127]), (b => { b.writeBigUInt64BE(BigInt(n)); return b; })(Buffer.alloc(8))]);
    return Buffer.concat([head, payload]);
}
const connects = [];
let data_frames = 0, waits = 0;
const CREDIT = 2;
const wisp = http.createServer((req, res) => { res.writeHead(400); res.end(); });
wisp.on("upgrade", (req, socket) => {
    const accept = crypto.createHash("sha1").update(req.headers["sec-websocket-key"] + GUID).digest("base64");
    socket.write("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: " + accept + "\r\n\r\n");
    const send = (type, stream, payload) => {
        const head = Buffer.alloc(5);
        head[0] = type;
        head.writeUInt32LE(stream, 1);
        socket.write(ws_frame(Buffer.concat([head, payload])));
    };
    const u32 = n => { const b = Buffer.alloc(4); b.writeUInt32LE(n); return b; };
    send(3, 0, u32(CREDIT)); // CONTINUE on stream 0: every stream's first credit
    const streams = new Map();
    let buffer = Buffer.alloc(0);
    socket.on("data", chunk => {
        buffer = Buffer.concat([buffer, chunk]);
        for(;;)
        {
            if(buffer.length < 2) return;
            const opcode = buffer[0] & 0x0F;
            let length = buffer[1] & 0x7F, at = 2;
            if(length === 126) { if(buffer.length < 4) return; length = buffer.readUInt16BE(2); at = 4; }
            else if(length === 127) { if(buffer.length < 10) return; length = Number(buffer.readBigUInt64BE(2)); at = 10; }
            const masked = buffer[1] & 0x80;
            if(buffer.length < at + (masked ? 4 : 0) + length) return;
            const mask = masked ? buffer.subarray(at, at + 4) : null;
            at += masked ? 4 : 0;
            const payload = Buffer.from(buffer.subarray(at, at + length));
            if(mask) for(let i = 0; i < payload.length; i++) payload[i] ^= mask[i & 3];
            buffer = buffer.subarray(at + length);
            if(opcode === 8) { socket.end(); return; }
            if(opcode !== 2) continue;
            const type = payload[0], id = payload.readUInt32LE(1);
            if(type === 1) // CONNECT: TCP, the port, the host
            {
                const port = payload.readUInt16LE(6), host = payload.subarray(8).toString();
                connects.push(host + ":" + port);
                const tcp = net.connect(web.address().port, "127.0.0.1");
                const s = { tcp, received: 0 };
                streams.set(id, s);
                tcp.on("data", d => { for(let i = 0; i < d.length; i += 16384) send(2, id, d.subarray(i, i + 16384)); });
                tcp.on("end", () => { if(streams.delete(id)) send(4, id, Buffer.from([2])); });
                tcp.on("error", () => { if(streams.delete(id)) send(4, id, Buffer.from([3])); });
            }
            else if(type === 2) // DATA: to the connection; more credit after every CREDIT frames
            {
                const s = streams.get(id);
                if(!s) continue;
                data_frames++;
                s.tcp.write(payload.subarray(5));
                if(++s.received % CREDIT === 0) { waits++; send(3, id, u32(CREDIT)); }
            }
            else if(type === 4) // CLOSE
            {
                const s = streams.get(id);
                if(s) { streams.delete(id); s.tcp.end(); }
            }
        }
    });
    socket.on("error", () => {});
});
await new Promise(r => wisp.listen(0, "127.0.0.1", r));

const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 128 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    bzimage: fs.readFileSync(ROOT + "images/buildroot-bzimage68.bin"),
    cmdline: "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on",
    disable_jit: process.env.JIT === "0",
    wisp_url: `wisp://127.0.0.1:${wisp.address().port}/`,
});
const steps = [
    ["udhcpc 2>&1 | grep lease\n", /lease of 192\.168\.86\.100 obtained from 192\.168\.86\.1/],
    ["wget -qO- http://10.20.30.40:8080/page\n", /hello from \/page/],
    ["x=$(head -c 100000 /dev/zero | tr '\\0' a); wget -qO- --post-data=\"$x\" http://10.20.30.40:8080/p\n", /posted 100000/],
    ["wget -qO- http://10.20.30.40:8080/big | wc -c\n", /^\s*300000\s*$/m],
];
let serial = "", step = -1;
const t0 = Date.now();
while(Date.now() - t0 < 180000)
{
    const wait = machine.run_slice();
    serial += new TextDecoder().decode(machine.take_serial());
    if(step === -1 ? /~% $/.test(serial) : steps[step][1].test(serial) && /~% $/.test(serial))
    {
        if(step >= 0) console.log("ok: " + steps[step][0].trim());
        if(++step === steps.length) break;
        serial = "";
        machine.serial_send(new TextEncoder().encode(steps[step][0]));
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
web.close();
wisp.close();
const failures = [];
if(step < steps.length) failures.push("at " + JSON.stringify(steps[Math.max(step, 0)][0]) + "\n" + serial.slice(-1000));
if(!connects.length || !connects.every(c => c === "10.20.30.40:8080")) failures.push("CONNECTs: " + connects.join(", "));
if(!(waits > 10)) failures.push(`the client waited for CONTINUE only ${waits} times`);
console.log(`${connects.length} streams (${[...new Set(connects)].join(", ")}), ${data_frames} DATA frames from the guest, ${waits} CONTINUEs`);
if(failures.length) { console.log("FAIL\n" + failures.join("\n")); process.exit(1); }
console.log("ok: the guest's TCP connections through a wisp server");
process.exit(0);
