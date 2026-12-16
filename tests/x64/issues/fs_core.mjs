// The 9p filesystem's inode table lives in the core (src/rust/fs9p.rs): a stopped emulator for lib/filesystem.js's FS
import url from "node:url";
const { V86 } = await import(process.env.TEST_RELEASE_BUILD ? "../../../build/libv86.mjs" : "../../../src/main.js");
const root = url.fileURLToPath(new URL("../../../", import.meta.url));

export async function fs_core()
{
    const emulator = new V86({
        wasm_path: root + "build/" + (process.env.TEST_RELEASE_BUILD ? "v86.wasm" : "v86-debug.wasm"),
        bios: { url: root + "bios/seabios.bin" },
        autostart: false,
        log_level: 0,
    });
    await new Promise(resolve => emulator.add_listener("emulator-loaded", resolve));
    return { core: emulator.v86.cpu.wm.exports, destroy: () => emulator.destroy() };
}
