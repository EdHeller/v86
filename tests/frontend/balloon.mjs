#!/usr/bin/env node
// The Rust front end's virtio-balloon (src/frontend/src/virtio.rs, the core's model), as tests/devices/virtio_balloon.js:
// buildroot (200 MB) fills and frees 64 MB; free page hinting (balloon_cleanup) zeroes the pages it hints, so a
// saved state (zero pages left out) shrinks; the memory statistics arrive (balloon_get_stats); the balloon inflated
// by 30000 pages is filled by the driver (actual) and the guest's total memory drops; deflated, the pages come back.
// Needs build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 200 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    bzimage: fs.readFileSync(ROOT + "images/buildroot-bzimage68.bin"),
    cmdline: "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on",
    disable_jit: process.env.JIT === "0",
    virtio_balloon: true,
});

let serial = "";
const t0 = Date.now();
const send = text => { serial = ""; machine.serial_send(new TextEncoder().encode(text)); };
/** Runs the machine until `done()` is true (or a minute passed) */
async function until(done, what)
{
    const t = Date.now();
    while(!done())
    {
        if(Date.now() - t > 60000) { console.log("FAIL: " + what + "\n" + serial.slice(-1000)); process.exit(1); }
        const wait = machine.run_slice();
        serial += new TextDecoder().decode(machine.take_serial());
        if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
        else await new Promise(r => timers.setImmediate(r));
    }
}
/** The state's size, saved once no JIT module is compiling */
async function state_size()
{
    let state;
    await until(() => !!(state = machine.save_state()), "a saved state");
    return state.length;
}
const total_mb = () => +(serial.match(/Mem:\s+(\d+)/) || [])[1];

await until(() => /~% $/.test(serial), "the shell");
console.log("shell after " + ((Date.now() - t0) / 1000).toFixed(1) + " s");
send("ls /sys/bus/virtio/drivers/virtio_balloon/ | grep -c virtio; free -m; echo done\n");
await until(() => /\ndone\r?\n/.test(serial), "free");
if(!/^1\r?$/m.test(serial)) { console.log("FAIL: no virtio_balloon device bound\n" + serial); process.exit(1); }
const total_before = total_mb();

// free page hinting: 64 MB used and freed, then the hinted pages zeroed
send("dd if=/dev/urandom of=/tmp/file bs=1M count=64 2>/dev/null; rm /tmp/file; echo 3 > /proc/sys/vm/drop_caches; echo done\n");
await until(() => /\ndone\r?\n/.test(serial), "filling and freeing 64 MB");
const before = await state_size();
machine.balloon_cleanup();
let zeroed;
await until(() => (zeroed = machine.balloon_take_zeroed()) !== undefined, "free page hinting's end");
const after = await state_size();
console.log(`ok: free page hinting zeroed ${zeroed >> 20} MB; the state ${before >> 20} MB -> ${after >> 20} MB`);
if(before - after < 1000000) { console.log("FAIL: not enough space saved"); process.exit(1); }

// the statistics
machine.balloon_get_stats();
let stats;
await until(() => !!(stats = machine.balloon_take_stats()), "the statistics");
if(!(stats.MEMTOT > 100e6 && stats.MEMFREE > 0)) { console.log("FAIL: statistics " + JSON.stringify(stats)); process.exit(1); }
console.log(`ok: statistics: MEMTOT ${stats.MEMTOT >> 20} MB, MEMFREE ${stats.MEMFREE >> 20} MB`);

// inflated: the driver gives 30000 pages up
machine.balloon_inflate(30000);
await until(() => machine.balloon_pages()[1] === 30000, "the driver filling the balloon (" + machine.balloon_pages() + ")");
send("free -m; echo done\n");
await until(() => /\ndone\r?\n/.test(serial), "free");
const total_inflated = total_mb();
if(!(total_before - total_inflated > 100)) { console.log(`FAIL: total ${total_before} MB -> ${total_inflated} MB`); process.exit(1); }
console.log(`ok: inflated by 30000 pages: the guest's memory ${total_before} MB -> ${total_inflated} MB`);
machine.balloon_deflate(30000);
await until(() => machine.balloon_pages()[1] === 0, "the driver taking the pages back");
send("free -m; echo done\n");
await until(() => /\ndone\r?\n/.test(serial), "free");
console.log(`ok: deflated: the guest's memory back to ${total_mb()} MB`);
process.exit(total_mb() === total_before ? 0 : 1);
