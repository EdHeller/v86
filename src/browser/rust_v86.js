// The V86 API of the Rust front end for src/browser/main.js (index.html, debug.html): the emulator is
// src/frontend/src/v86api.rs's V86 (build/frontend/v86_front.js): it loads the files, makes and runs the machine,
// draws its screen into the page, takes the keyboard and mouse, plays the sound and answers the methods. This file
// only loads that module (wasm-bindgen's), passes the options on with their names (the compiled page,
// build/v86_all.js, renames properties) and keeps the calls made before the module is there.

/** @const */
const FRONT_END = "build/frontend/v86_front.js";

/**
 * (an import Closure Compiler leaves alone: the front end is wasm-bindgen's module)
 * @param {string} path
 * @return {!Promise<!Object>}
 */
const import_module = path => (new Function("p", "return import(p)"))(path);

/**
 * A file of the options, by name
 * @param {Object|undefined} f
 */
function file(f)
{
    return f && { "url": f.url, "buffer": f.buffer, "async": f.async, "size": f.size, "use_parts": f.use_parts,
        "fixed_chunk_size": f.fixed_chunk_size };
}

/**
 * The options of src/browser/starter.js, by name
 * @param {Object} o
 */
function named_options(o)
{
    const net = o.net_device || {};
    const fs = o.filesystem;
    return {
        "wasm_path": o.wasm_path, "memory_size": o.memory_size, "boot_order": o.boot_order,
        "bios": file(o.bios), "vga_bios": file(o.vga_bios), "fda": file(o.fda), "fdb": file(o.fdb),
        "hda": file(o.hda), "hdb": file(o.hdb), "cdrom": file(o.cdrom), "bzimage": file(o.bzimage),
        "initrd": file(o.initrd), "multiboot": file(o.multiboot), "initial_state": file(o.initial_state),
        "cmdline": o.cmdline, "disable_jit": o.disable_jit, "disable_speaker": o.disable_speaker,
        "filesystem": fs && { "basefs": fs.basefs, "baseurl": fs.baseurl },
        "bzimage_initrd_from_filesystem": o.bzimage_initrd_from_filesystem,
        "net_device": { "type": net.type, "relay_url": net.relay_url }, "network_relay_url": o.network_relay_url,
        "virtio_console": o.virtio_console, "acpi": o.acpi, "cpu_cores": o.cpu_cores, "cpuid_level": o.cpuid_level,
        "screen": { "container": o.screen && o.screen.container }, "autostart": o.autostart,
    };
}

/**
 * @constructor
 * @param {Object} options as V86's
 */
export function RustV86(options)
{
    this.emulator = null;
    // (calls before the module is loaded: made once it is)
    this.pending = [];
    // (what main.js reads of the JavaScript emulator's internals: nothing of them is there)
    this.v86 = { cpu: { wm: { exports: { "profiler_is_enabled": () => false } }, devices: {} } };
    if(options.filesystem) this.fs9p = {};
    if(options.cdrom) this.v86.cpu.devices.cdrom = { has_disk: () => true, buffer: null };
    this.speaker_adapter = null;
    this.emulator_bus = { register: () => {}, send: () => {} };
    const named = named_options(options);
    import_module(new URL(FRONT_END, location.href).href).then(async front => {
        await front["default"]();
        this.emulator = new front["V86"](named);
        for(const [name, args] of this.pending) this.emulator[name](...args);
        this.pending = [];
    }).catch(e => console.error(e));
}

const METHODS = ["add_listener", "remove_listener", "run", "stop", "is_running", "restart", "destroy", "save_state",
    "restore_state", "get_instruction_counter", "get_instruction_stats", "set_fda", "set_fdb", "eject_fda",
    "eject_fdb", "get_disk_fda", "get_disk_fdb", "set_cdrom", "eject_cdrom", "keyboard_send_scancodes",
    "keyboard_send_keys", "keyboard_send_text", "keyboard_set_enabled", "keyboard_set_status", "mouse_set_enabled",
    "mouse_set_status", "lock_mouse", "serial0_send", "serial_send_bytes", "serial_set_carrier_detect",
    "serial_set_ring_indicator", "serial_set_data_set_ready", "serial_set_clear_to_send",
    "set_serial_container_xtermjs", "set_virtio_console_container_xtermjs", "screen_set_scale",
    "screen_go_fullscreen", "screen_make_screenshot", "wait_until_vga_screen_contains", "read_memory",
    "write_memory", "create_file", "read_file", "audio_mixer_state"];
for(const name of METHODS)
{
    RustV86.prototype[name] = function(...args)
    {
        if(this.emulator) return this.emulator[name](...args);
        if(name === "is_running") return false;
        if(name === "get_instruction_counter") return 0;
        this.pending.push([name, args]);
        return undefined;
    };
}
