#!/usr/bin/env node
// A state saved by the JavaScript emulator, with a 9p filesystem, restored into the Rust front end
// (src/frontend/src/js_state.rs restore_9p): the JavaScript emulator (src/main.js) boots buildroot with a base
// filesystem (basefs, baseurl: files on disk), reads one base file, writes a new file into a new directory, appends to
// a base file and leaves a shell in /mnt/d; it saves. A Rust front end machine whose filesystem has the same baseurl
// (over HTTP) takes the state: the guest sees what was written, reads base files it never read before (fetched now),
// writes and removes files, and the page reads them (read_file).
// Needs build/frontend/v86_front.js and build/v86.wasm.
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import timers from "node:timers";
import url from "node:url";
import zlib from "node:zlib";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const CMDLINE = "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on";

// the base filesystem: fs.json and the files by sha256 (one zstd-compressed)
const DIR = path.join(ROOT, "build/port/js_state_9p");
fs.rmSync(DIR, { recursive: true, force: true });
fs.mkdirSync(DIR, { recursive: true });
const sha = b => crypto.createHash("sha256").update(b).digest("hex");
const motd = Buffer.from("welcome to the base filesystem\n");
const later = Buffer.from("read only after the restore\n");
const big = crypto.randomBytes(150 * 1024);
const t = 1700000000;
fs.writeFileSync(path.join(DIR, sha(motd)), motd);
fs.writeFileSync(path.join(DIR, sha(later)), later);
fs.writeFileSync(path.join(DIR, sha(big) + ".bin.zst"), zlib.zstdCompressSync(big));
fs.writeFileSync(path.join(DIR, "fs.json"), JSON.stringify({ version: 3, size: motd.length + later.length + big.length, fsroot: [
    ["etc", 0, t, 0o40755, 0, 0, [
        ["motd", motd.length, t, 0o100644, 0, 0, sha(motd)],
        ["later", later.length, t, 0o100644, 0, 0, sha(later)],
    ]],
    ["big.bin", big.length, t, 0o100644, 0, 0, sha(big) + ".bin.zst"],
    ["motd-link", 8, t, 0o120777, 0, 0, "etc/motd"],
] }));

const { V86 } = await import(ROOT + "src/main.js");
const js = new V86({ bios: { url: ROOT + "bios/seabios.bin" }, bzimage: { url: ROOT + "images/buildroot-bzimage68.bin" },
    cmdline: CMDLINE, autostart: true, memory_size: 128 << 20, log_level: 0,
    filesystem: { basefs: { url: path.join(DIR, "fs.json") }, baseurl: DIR + "/" },
    wasm_path: ROOT + (process.env.CORE || "build/v86.wasm") });
let js_serial = "";
js.add_listener("serial0-output-byte", b => { js_serial += String.fromCharCode(b); });
const js_until = async (re, what) =>
{
    const t0 = Date.now();
    while(!re.test(js_serial))
    {
        if(Date.now() - t0 > 120000) { console.log("FAIL (JavaScript emulator): " + what + "\n" + js_serial.slice(-1500)); process.exit(1); }
        await new Promise(r => setTimeout(r, 20));
    }
};
await new Promise(r => js.add_listener("emulator-ready", r));
await js_until(/~% $/, "no shell");
js_serial = "";
js.serial0_send("cat /mnt/etc/motd; mkdir /mnt/d; echo written by js > /mnt/d/new.txt; echo appended >> /mnt/etc/motd; cd /mnt/d; echo s$((1+1))\n");
await js_until(/s2\r?\n\S*% $/, "the 9p commands");
if(!/welcome/.test(js_serial)) { console.log("FAIL: the JavaScript emulator's guest did not read /mnt/etc/motd\n" + js_serial); process.exit(1); }
await new Promise(r => setTimeout(r, 300));
await js.stop();
const state = new Uint8Array(await js.save_state());
js.destroy();
console.log("the JavaScript emulator's state: " + (state.length / 1e6).toFixed(1) + " MB (9p: a base filesystem, a new directory and file)");

const fetched = [];
const server = http.createServer((req, res) =>
{
    const name = path.basename(req.url);
    const file = path.join(DIR, name);
    if(!/^[0-9a-f]{64}(\.bin\.zst)?$/.test(name) || !fs.existsSync(file)) { res.statusCode = 404; res.end(); return; }
    fetched.push(name);
    res.end(fs.readFileSync(file));
});
await new Promise(r => server.listen(0, "127.0.0.1", r));
const origin = "http://127.0.0.1:" + server.address().port;

const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 128 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    bzimage: fs.readFileSync(ROOT + "images/buildroot-bzimage68.bin"),
    cmdline: CMDLINE,
    disable_jit: process.env.JIT === "0",
    filesystem: { baseurl: origin + "/base/" },
});
machine.restore_js_state(state);
const text = bytes => new TextDecoder().decode(bytes);
if(text(machine.read_file("/d/new.txt")) !== "written by js\n") { console.log("FAIL: /d/new.txt after the restore: " + JSON.stringify(text(machine.read_file("/d/new.txt") || []))); process.exit(1); }
console.log("ok: the file the JavaScript emulator's guest wrote is in the Rust machine's filesystem");

const steps = [
    ["pwd; cat new.txt; cat /mnt/etc/motd; ls /mnt | cat\n", /appended[^]*motd-link/,
        serial => /^\/mnt\/d\r?$/m.test(serial) && /written by js/.test(serial) && /welcome to the base filesystem\r?\nappended/.test(serial)],
    ["cat /mnt/etc/later; cat /mnt/motd-link | head -n 1; md5sum /mnt/big.bin\n", /([0-9a-f]{32}) {2}\/mnt\/big\.bin/,
        serial => /read only after the restore/.test(serial) && serial.match(/([0-9a-f]{32}) {2}\/mnt\/big\.bin/)[1] === crypto.createHash("md5").update(big).digest("hex")
            && fetched.includes(sha(later)) && !fetched.includes(sha(motd))],
    ["echo by rust > rust.txt; rm new.txt; ls | cat; echo done\n", /done/,
        serial => /rust\.txt/.test(serial) && !/new\.txt\r?\n/.test(serial.replace(/rm new\.txt/, "")) && text(machine.read_file("/d/rust.txt")) === "by rust\n" && !machine.read_file("/d/new.txt")],
];
let serial = "", step = 0;
machine.serial_send(new TextEncoder().encode(steps[0][0]));
const t0 = Date.now();
while(Date.now() - t0 < 120000)
{
    const wait = machine.run_slice();
    serial += text(machine.take_serial());
    if(steps[step][1].test(serial) && /% $/.test(serial))
    {
        if(!steps[step][2](serial)) break;
        console.log("ok: " + steps[step][0].trim());
        if(++step === steps.length)
        {
            console.log("ok: the JavaScript emulator's 9p state restored into the Rust front end (fetched: " + fetched.length + ")");
            process.exit(0);
        }
        serial = "";
        machine.serial_send(new TextEncoder().encode(steps[step][0]));
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
console.log("FAIL at " + JSON.stringify(steps[step][0]) + "\n" + serial.slice(-1500) + "\nfetched: " + fetched);
process.exit(1);
