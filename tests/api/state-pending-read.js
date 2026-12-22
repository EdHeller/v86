#!/usr/bin/env node
// A state saved while a read of the CD-ROM (async: read from its file as the guest asks) is under way: the read's
// bytes have not come, the guest waits for them. After the restore the read is asked for again (src/ide.js
// get_state/set_state, src/rust/cpu/ide.rs ide_pending, ide_resume) and the guest boots to its shell; before, the
// restore forgot the read and the guest waited forever (the rare hang of tests/api/state.js, whose save at 2 s
// fell into a read when the host was busy).

import url from "node:url";

const __dirname = url.fileURLToPath(new URL(".", import.meta.url));
process.on("unhandledRejection", exn => { throw exn; });

const TEST_RELEASE_BUILD = +process.env.TEST_RELEASE_BUILD;
const { V86 } = await import(TEST_RELEASE_BUILD ? "../../build/libv86.mjs" : "../../src/main.js");

const emulator = new V86({
    bios: { url: __dirname + "/../../bios/seabios.bin" },
    vga_bios: { url: __dirname + "/../../bios/vgabios.bin" },
    cdrom: { url: __dirname + "/../../images/linux4.iso", async: true },
    autostart: true,
    memory_size: 64 * 1024 * 1024,
    disable_jit: +process.env.DISABLE_JIT,
    log_level: 0,
});

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
// (saved in the middle of the 100th read (of about 126 to the shell): the core has asked for its bytes, they come later)
const AT_READ = 100;
let reads = 0;
let state;
emulator.bus.register("ide-read-start", () => {
    if(++reads === AT_READ) state = emulator.v86.save_state();
});
const t0 = Date.now();
while(!state)
{
    if(Date.now() - t0 > 60000) { console.error("Failed: not " + AT_READ + " reads in 60 s (" + reads + ")"); process.exit(1); }
    await sleep(10);
}
console.log("Saved during read %d", AT_READ);
await sleep(500);
await emulator.restore_state(state);
console.log("Restored");
const shell = await Promise.race([emulator.wait_until_vga_screen_contains("~% ").then(() => true), sleep(90000).then(() => false)]);
if(!shell)
{
    console.error("Failed: no shell after the restore");
    console.error(emulator.screen_adapter.get_text_screen().filter(line => line.trim()).slice(-6).join("\n"));
    process.exit(1);
}
console.log("Done: the shell after a restore in the middle of a read");
emulator.destroy();
process.exit(0);
