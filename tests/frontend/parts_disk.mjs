#!/usr/bin/env node
// The Rust front end's split images (config { url, size, use_parts, fixed_chunk_size }, src/frontend/src/ide.rs;
// as src/buffer.js AsyncXHRPartfileBuffer), served here as files of their parts:
//   images/msdos622.img as msdos622-<start>-<end>.img for any range read (no fixed_chunk_size): MS-DOS boots from the
//   hard disk, a file is written and read back;
//   images/linux4.iso as 64 KiB chunks compressed with zstd, linux4-<start>-<end>.iso.zst: put into the CD-ROM drive
//   while DOS runs (set_cdrom), its directory listed.
// Needs build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import http from "node:http";
import timers from "node:timers";
import url from "node:url";
import zlib from "node:zlib";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });

const CHUNK = 64 << 10;
const images = { msdos622: fs.readFileSync(ROOT + "images/msdos622.img"), linux4: fs.readFileSync(ROOT + "images/linux4.iso") };
const served = { msdos622: 0, linux4: 0 }, bad = [];
let requests = 0;
const server = http.createServer((request, response) => {
    const m = /^\/parts\/(msdos622|linux4)-(\d+)-(\d+)\.(img|iso\.zst)$/.exec(request.url);
    if(!m) { bad.push(request.url); response.writeHead(404); response.end(); return; }
    const [, name, s, e, ext] = m, start = +s, end = +e, image = images[name];
    let bytes = image.subarray(start, Math.min(end, image.length));
    if(ext === "iso.zst")
    {
        if(start % CHUNK || end - start !== CHUNK) { bad.push(request.url); response.writeHead(404); response.end(); return; }
        const chunk = Buffer.alloc(CHUNK);
        chunk.set(bytes);
        bytes = zlib.zstdCompressSync(chunk);
    }
    served[name] += end - start;
    requests++;
    response.writeHead(200, { "Content-Length": bytes.length });
    response.end(bytes);
});
await new Promise(r => server.listen(0, "127.0.0.1", r));
const base = `http://127.0.0.1:${server.address().port}/parts/`;

const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 32 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    vga_bios: fs.readFileSync(ROOT + "bios/vgabios.bin"),
    disable_jit: process.env.JIT === "0",
    hda: { url: base + "msdos622.img", size: images.msdos622.length, use_parts: true },
});
const screen = () => machine.screen_text().join("\n");

// [what the screen must show, what to do then]
const steps = [
    [/^C:\\>$/m, () => machine.send_text("cls\necho v86p>c:\\p.txt\n")],
    [/p\.txt\n\nC:\\>\s*$/i, () => machine.send_text("cls\ntype c:\\p.txt\n")],
    [/^v86p$/m, async () => {
        console.log("hda: written and read back, " + served.msdos622 + " of " + images.msdos622.length + " bytes read");
        await machine.set_cdrom({ url: base + "linux4.iso.zst", size: images.linux4.length, use_parts: true, fixed_chunk_size: CHUNK });
        machine.send_text("cls\ndir d:\n");
    }],
    [/BOOT\s+<DIR>/, null],
];

const t0 = Date.now();
let step = 0, next_look = 0, ok = false;
while(Date.now() - t0 < 120000)
{
    const wait = machine.run_slice();
    if(Date.now() >= next_look)
    {
        next_look = Date.now() + 100;
        const [want, then] = steps[step];
        if(want.test(screen()))
        {
            if(!then) { ok = true; break; }
            await then();
            step++;
            next_look = Date.now() + 300;
        }
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
const last_screen = screen();
machine.free();
server.close();
console.log("cdrom: " + served.linux4 + " of " + images.linux4.length + " bytes in " + CHUNK / 1024 + " KiB zstd chunks; " + requests + " parts in all");
const failures = [];
if(!ok) failures.push("stopped at step " + step + "\n" + last_screen);
if(bad.length) failures.push("requests for files that are not parts: " + bad.slice(0, 5).join(", "));
if(!(served.msdos622 < images.msdos622.length / 4)) failures.push("hda: most of the image was read");
if(!(served.linux4 > 0 && served.linux4 < images.linux4.length)) failures.push("cdrom: read " + served.linux4);
if(failures.length) { console.log("FAIL\n" + failures.join("\n")); process.exit(1); }
console.log("ok: images in parts (ranges, and zstd chunks of a fixed size) read as the guest needs them");
process.exit(0);
