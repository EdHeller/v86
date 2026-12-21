#!/usr/bin/env node
// The Rust front end's remote disk images (config { url, size }, src/frontend/src/ide.rs; as src/buffer.js
// AsyncXHRBuffer): served here over HTTP with range requests. images/linux.iso boots from the CD-ROM drive and
// images/msdos622.img from the hard disk, reading only part of them; a file written to the hard disk is kept in the
// written blocks, and a second machine that takes the state reads it back (the other blocks fetched again).
// Needs build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import http from "node:http";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const core = fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm"));

// the images over HTTP: range requests only (a request without a range is refused, so all of them are ranges)
const files = { "/linux.iso": "images/linux.iso", "/msdos622.img": "images/msdos622.img" };
const served = {};
let requests = 0;
const server = http.createServer((request, response) => {
    const file = files[request.url];
    const range = /^bytes=(\d+)-(\d+)$/.exec(request.headers.range || "");
    if(!file || !range) { response.writeHead(file ? 416 : 404); response.end(); return; }
    const fd = fs.openSync(ROOT + file, "r");
    const size = fs.fstatSync(fd).size;
    const start = +range[1], end = Math.min(+range[2], size - 1);
    const bytes = Buffer.alloc(end - start + 1);
    fs.readSync(fd, bytes, 0, bytes.length, start);
    fs.closeSync(fd);
    served[request.url] = (served[request.url] || 0) + bytes.length;
    requests++;
    response.writeHead(206, { "Content-Range": `bytes ${start}-${end}/${size}`, "Content-Length": bytes.length });
    response.end(bytes);
});
await new Promise(r => server.listen(0, "127.0.0.1", r));
const base = `http://127.0.0.1:${server.address().port}`;
const remote = name => ({ url: base + name, size: fs.statSync(ROOT + files[name]).size });

async function create(config)
{
    return front.Machine.create(core, {
        memory_size: 64 << 20,
        bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
        vga_bios: fs.readFileSync(ROOT + "bios/vgabios.bin"),
        disable_jit: process.env.JIT === "0",
        ...config,
    });
}

/** steps: [command, what the screen shows after it], one after the other; prompt null: already at it */
async function drive(name, machine, prompt, steps)
{
    const screen = () => machine.screen_text().join("\n");
    const t0 = Date.now();
    let phase = prompt ? 0 : 1, next_look = 0;
    if(!prompt) machine.send_text(steps[0][0] + "\n");
    while(Date.now() - t0 < 120000)
    {
        const wait = machine.run_slice();
        if(Date.now() >= next_look)
        {
            next_look = Date.now() + 100;
            if(phase === 0 && prompt.test(screen()))
            {
                console.log(name + ": prompt after " + ((Date.now() - t0) / 1000).toFixed(1) + " s");
                phase = 1;
                machine.send_text(steps[0][0] + "\n");
            }
            else if(phase > 0 && steps[phase - 1][1].test(screen()))
            {
                if(phase === steps.length) return true;
                machine.send_text(steps[phase][0] + "\n");
                phase++;
            }
        }
        if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
        else await new Promise(r => timers.setImmediate(r));
    }
    console.log(name + ": FAIL\n" + screen());
    return false;
}

const failures = [];
const part = (name) => `${served[name] || 0} of ${remote(name).size} bytes`;

const cd = await create({ cdrom: remote("/linux.iso") });
if(!await drive("cdrom (linux.iso by url)", cd, /^\/root%$/m, [["echo ok$((40+2))", /^ok42$/m]])) failures.push("cdrom");
cd.free();
console.log("cdrom: read " + part("/linux.iso"));
if(!(served["/linux.iso"] < remote("/linux.iso").size)) failures.push("cdrom: all of the image was read");

const hd = await create({ hda: remote("/msdos622.img") });
if(!await drive("hda (msdos622.img by url)", hd, /^C:\\>$/m, [["dir c:\\", /COMMAND\s+COM/], ["echo v86w>c:\\w.txt", /w\.txt\n\nC:\\>$/i],
    ["type c:\\w.txt", /^v86w$/m]])) failures.push("hda");
console.log("hda: read " + part("/msdos622.img"));
if(!(served["/msdos622.img"] < remote("/msdos622.img").size / 4)) failures.push("hda: most of the image was read");

// the state to a second machine with the same remote image: the written file is in the state's blocks
const state = hd.save_state();
hd.free();
const second = await create({ hda: remote("/msdos622.img") });
second.restore_state(state);
if(!await drive("restored", second, null, [["cls", /^C:\\>$/m], ["type c:\\w.txt", /^v86w$/m]])) failures.push("restored: the written file");
console.log(`restored: state ${(state.length / 1e6).toFixed(1)} MB; ${requests} range requests in all`);
second.free();
server.close();

if(failures.length) { console.log("FAIL\n" + failures.join("\n")); process.exit(1); }
console.log("ok: booted from remote images (CD-ROM and hard disk), reading part of them; the written blocks kept in a state");
process.exit(0);
