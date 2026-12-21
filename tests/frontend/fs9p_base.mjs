#!/usr/bin/env node
// The Rust front end's 9p base filesystem (src/frontend/src/fs9p.rs; as lib/filesystem.js load_from_json and
// src/browser/filestorage.js ServerFileStorageWrapper): filesystem { basefs: a URL of the JSON tree, baseurl } from a
// local HTTP server. The guest lists the tree (no file fetched), reads a file (fetched once), a zstd-compressed one
// (its md5 matches), follows a symlink, appends to a base file; a file the guest never read is fetched for the page
// (load_file, then read_file); two files read at once; a file never touched is never fetched.
// Needs build/frontend/v86_front.js and build/v86.wasm.
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import timers from "node:timers";
import url from "node:url";
import zlib from "node:zlib";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));

const sha = b => crypto.createHash("sha256").update(b).digest("hex");
const motd = Buffer.from("welcome to the base filesystem\n");
const big = crypto.randomBytes(200 * 1024);
const page = Buffer.from("for the page only\n");
const untouched = Buffer.from("never read\n");
const c1 = Buffer.from("concurrent one\n"), c2 = Buffer.from("concurrent two\n");
const files = new Map([[sha(motd), motd], [sha(big) + ".bin.zst", zlib.zstdCompressSync(big)], [sha(page), page], [sha(untouched), untouched], [sha(c1), c1], [sha(c2), c2]]);
const t = 1700000000;
const basefs = { version: 3, size: motd.length + big.length + page.length + untouched.length, fsroot: [
    ["etc", 0, t, 0o40755, 0, 0, [
        ["motd", motd.length, t, 0o100644, 0, 0, sha(motd)],
        ["untouched", untouched.length, t, 0o100644, 0, 0, sha(untouched)],
    ]],
    ["big.bin", big.length, t, 0o100644, 0, 0, sha(big) + ".bin.zst"],
    ["c1", c1.length, t, 0o100644, 0, 0, sha(c1)],
    ["c2", c2.length, t, 0o100644, 0, 0, sha(c2)],
    ["page.txt", page.length, t, 0o100600, 1000, 1000, sha(page)],
    ["motd-link", 8, t, 0o120777, 0, 0, "etc/motd"],
] };
const fetched = [];
const server = http.createServer((req, res) =>
{
    const name = req.url.slice(1);
    if(name === "fs.json") { res.end(JSON.stringify(basefs)); return; }
    const file = files.get(name.replace(/^base\//, ""));
    if(!file) { res.statusCode = 404; res.end(); return; }
    fetched.push(name);
    res.end(file);
});
await new Promise(r => server.listen(0, "127.0.0.1", r));
const origin = "http://127.0.0.1:" + server.address().port;

const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 128 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    bzimage: fs.readFileSync(ROOT + "images/buildroot-bzimage68.bin"),
    cmdline: "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on",
    disable_jit: process.env.JIT === "0",
    filesystem: { basefs: { url: origin + "/fs.json" }, baseurl: origin + "/base" },
});

const text = bytes => new TextDecoder().decode(bytes);
const steps = [
    ["ls -ln /mnt /mnt/etc | cat; echo listed\n", /listed/,
        serial => /1000 +1000 +18 .*page\.txt/.test(serial) && /motd-link -> etc\/motd/.test(serial) && fetched.length === 0],
    ["cat /mnt/etc/motd; cat /mnt/motd-link\n", /welcome[^]*welcome/,
        () => fetched.filter(f => f === "base/" + sha(motd)).length === 1],
    ["md5sum /mnt/big.bin\n", /([0-9a-f]{32}) {2}\/mnt\/big\.bin/,
        serial => serial.match(/([0-9a-f]{32}) {2}\/mnt\/big\.bin/)[1] === crypto.createHash("md5").update(big).digest("hex")],
    // (two requests waiting for their files at once: each answered)
    ["cat /mnt/c1 & cat /mnt/c2 & wait; echo both\n", /both\r?\n/,
        serial => /concurrent one/.test(serial) && /concurrent two/.test(serial)],
    ["echo appended >> /mnt/etc/motd; cat /mnt/etc/motd\n", /appended/,
        () => text(machine.read_file("/etc/motd")) === motd.toString() + "appended\n"],
];
let serial = "", step = -1;
const t0 = Date.now();
while(Date.now() - t0 < 180000)
{
    const wait = machine.run_slice();
    serial += text(machine.take_serial());
    if(step === -1 ? /~% $/.test(serial) : steps[step][1].test(serial) && /~% $/.test(serial))
    {
        if(step >= 0)
        {
            if(steps[step][2] && !steps[step][2](serial)) break;
            console.log("ok: " + steps[step][0].trim());
        }
        if(++step === steps.length) break;
        serial = "";
        machine.serial_send(new TextEncoder().encode(steps[step][0]));
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
if(step !== steps.length)
{
    console.log("FAIL at " + JSON.stringify(steps[Math.max(step, 0)][0]) + "\n" + serial.slice(-1500) + "\nfetched: " + fetched);
    process.exit(1);
}
await machine.load_file("/page.txt");
if(text(machine.read_file("/page.txt")) !== page.toString()) { console.log("FAIL: load_file/read_file of /page.txt"); process.exit(1); }
console.log("ok: /page.txt fetched for the page (load_file) and read");
if(fetched.some(f => f.endsWith(sha(untouched)))) { console.log("FAIL: /etc/untouched was fetched"); process.exit(1); }
console.log("ok: " + fetched.length + " files fetched, the untouched one never");
console.log("ok: the 9p base filesystem from basefs and baseurl");
process.exit(0);
