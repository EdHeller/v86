//! v86's front end in Rust: the core (src/rust, build/v86.wasm) instantiated and driven from here, with the
//! imports it needs from its host. What the page sees is `Machine` (wasm-bindgen exports it to JavaScript): create
//! it from the core's bytes and a configuration, call `run_slice` when it asks to be run again, read the serial
//! output, send serial input.
//!
//! First step of the front end (plan.md, "Plan: v86 in Rust only", step 1): a machine with a serial console (the
//! BIOS, a kernel, an initrd, the command line). The devices still in JavaScript (src/*.js) are absent here: the
//! core's calls into them (ports and memory it does not answer itself) read as nothing there.

use js_sys::{Array, Function, Object, Reflect, Uint8Array, WebAssembly};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

mod floppy;
mod fs9p;
mod gpu;
mod ide;
mod input;
mod js_state;
mod net;
mod screen;
mod sound;
mod state;
mod virtio;
mod wisp;

/// src/const.js WASM_TABLE_SIZE and WASM_TABLE_OFFSET: the JIT's modules go into the table from the offset
const WASM_TABLE_SIZE: u32 = 12000;
const WASM_TABLE_OFFSET: u32 = 1024;
/// src/uart.js: the output length and bytes in the core's UART struct
const UART_OUTPUT_LENGTH: u32 = 48;
const UART_OUTPUT: u32 = 52;
/// src/const.js BOOT_ORDER_CD_FIRST
const BOOT_ORDER_CD_FIRST: i32 = 0x123;
const MMAP_BLOCK_SIZE: u32 = 1 << 17;
/// src/rust/cpu/global_pointers.rs memory_size (src/cpu.js: view(Uint32Array, memory, 812, 1))
const MEMORY_SIZE_ADDRESS: u32 = 812;
/// src/cpu.js: the VGA's memory unless the settings say otherwise
const VGA_MEMORY_SIZE: u32 = 8 << 20;

/// What the imports reach once the core is instantiated
struct Core {
    exports: Object,
    memory: WebAssembly::Memory,
    table: WebAssembly::Table,
    jit_imports: Object,
    /// the BIOS and VGA BIOS, loaded again at a reset
    bios: Vec<u8>,
    vga_bios: Vec<u8>,
    /// the floppy disks' images (src/frontend/src/floppy.rs)
    floppies: RefCell<[Vec<u8>; 2]>,
    /// the IDE drives (src/frontend/src/ide.rs), by channel and drive
    ide_drives: RefCell<[[ide::Drive; 2]; 2]>,
    /// the network card's frames (src/frontend/src/net.rs)
    network: RefCell<net::Network>,
    /// the virtio devices (src/frontend/src/virtio.rs) and the virtio-console ports' output
    virtio: RefCell<Vec<virtio::Device>>,
    console_output: RefCell<Vec<Vec<u8>>>,
    /// virtio-input: the core's index of its transport, and whether it is the keyboard (else the tablet)
    virtio_input: std::cell::Cell<Option<(i32, bool)>>,
    /// virtio-balloon: the core's index of its transport
    virtio_balloon: std::cell::Cell<Option<i32>>,
    /// virtio-snd's output, and whether there is a virtio-snd
    snd: RefCell<virtio::SndOutput>,
    has_snd: std::cell::Cell<bool>,
    /// the 9p filesystem (src/frontend/src/fs9p.rs)
    fs9p: RefCell<Option<fs9p::Fs>>,
    /// the JIT's modules compiling now (a state is saved and restored without any: src/frontend/src/state.rs)
    jit_in_flight: std::cell::Cell<u32>,
    /// the remote disk reads in flight (the guest's clock stops while there are any: freeze_clock)
    disk_waits: std::cell::Cell<u32>,
    /// build/v86.wasm's hash (a state is for the core it was saved from)
    core_hash: u64,
}

impl Core {
    fn call(&self, name: &str, args: &[JsValue]) -> JsValue { call(&self.exports, name, args) }

    /// `bytes` copied into memory the core allocates (src/cpu.js bytes_to_core): its address
    fn bytes_to_core(&self, bytes: &[u8]) -> f64 {
        let at = (self.call("v86_malloc", &[num(bytes.len().max(1) as f64)]).as_f64().unwrap() as u32) as f64;
        Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at as u32, bytes.len() as u32).copy_from(bytes);
        at
    }

    /// The BIOS and VGA BIOS into memory (src/cpu.js load_bios)
    fn load_bios(&self) {
        if self.bios.is_empty() {
            return;
        }
        let bios_at = self.bytes_to_core(&self.bios);
        let vga_at = self.bytes_to_core(&self.vga_bios);
        self.call("boot_load_bios", &[num(bios_at), num(self.bios.len() as f64), num(vga_at), num(self.vga_bios.len() as f64)]);
        self.call("v86_free", &[num(bios_at)]);
        self.call("v86_free", &[num(vga_at)]);
    }

    /// A reset of the machine: the chipset's reset control register (0xCF9) or the keyboard controller's
    /// pulse (0xFE to port 0x64), which the core leaves to its host (src/cpu.js reboot_internal)
    fn reboot(&self) {
        self.call("reset_cpu", &[]);
        self.call("ps2_init", &[JsValue::from_bool(false)]);
        self.load_bios();
    }
}

type Shared = Rc<RefCell<Option<Core>>>;

fn get(object: &JsValue, name: &str) -> JsValue { Reflect::get(object, &JsValue::from_str(name)).unwrap_or(JsValue::UNDEFINED) }

fn call(exports: &Object, name: &str, args: &[JsValue]) -> JsValue {
    let f: Function = get(exports, name).dyn_into().unwrap_or_else(|_| panic!("the core has no export {}", name));
    f.apply(&JsValue::NULL, &args.iter().collect::<Array>()).unwrap_or_else(|e| panic!("{}: {:?}", name, e))
}

fn num(v: f64) -> JsValue { JsValue::from_f64(v) }

/// A core export's bool (wasm returns it as the number 0 or 1)
pub(crate) fn truthy(v: &JsValue) -> bool { v.as_f64().map_or(v.as_bool() == Some(true), |n| n != 0.0) }

thread_local! {
    /// What the machine's clock is ahead of the host's (a restored state's clock continues from its saved time)
    static CLOCK_OFFSET: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
    /// While the guest waits for a remote disk: the machine's clock then, and the host's (freeze_clock)
    static FROZEN: std::cell::Cell<Option<(f64, f64)>> = const { std::cell::Cell::new(None) };
    /// The clock ran on after DISK_WAIT_MAX_MS, until the reads in flight are done (not stopped again meanwhile)
    static GAVE_UP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The clock for the core's import, in JavaScript: { p: performance, o: CLOCK_OFFSET, f: the frozen clock or
    /// undefined } (clock_import)
    static CLOCK_STATE: std::cell::RefCell<Option<Object>> = const { std::cell::RefCell::new(None) };
    /// performance.now and performance (None: no performance, Date.now then)
    static NOW: std::cell::RefCell<Option<Option<(Function, JsValue)>>> = const { std::cell::RefCell::new(None) };
}

/// How long run_slice runs the core at most (in 1 ms slices)
const SLICE_MS: f64 = 4.0;

/// How long the guest's clock stays stopped for one wait on a remote disk at most (a fetch that hangs)
const DISK_WAIT_MAX_MS: f64 = 5000.0;

/// The machine's clock in milliseconds: performance.now(), or Date.now() where there is no performance (and the
/// offset of a restore); stopped while the guest waits for a remote disk
pub(crate) fn microtick() -> f64 {
    if let Some((frozen, _)) = FROZEN.with(|f| f.get()) {
        return frozen;
    }
    host_now() + CLOCK_OFFSET.with(|o| o.get())
}

/// The host's clock
fn host_now() -> f64 {
    // (performance.now, looked up once: the core asks for the clock many times a slice)
    let host = NOW.with(|now| {
        let mut now = now.borrow_mut();
        if now.is_none() {
            let performance = get(&js_sys::global(), "performance");
            *now = Some(get(&performance, "now").dyn_into::<Function>().ok().map(|f| (f, performance)));
        }
        match now.as_ref().unwrap() {
            Some((f, performance)) => f.call0(performance).ok().and_then(|v| v.as_f64()).unwrap_or_else(js_sys::Date::now),
            None => js_sys::Date::now(),
        }
    });
    host
}

/// The state clock_import reads (made once)
fn clock_state() -> Object {
    CLOCK_STATE.with(|state| {
        state.borrow_mut().get_or_insert_with(|| {
            let o = Object::new();
            let performance = get(&js_sys::global(), "performance");
            let p = if get(&performance, "now").is_function() { performance } else {
                let shim = Object::new();
                let _ = Reflect::set(&shim, &"now".into(), &get(&get(&js_sys::global(), "Date"), "now"));
                shim.into()
            };
            let _ = Reflect::set(&o, &"p".into(), &p);
            let _ = Reflect::set(&o, &"o".into(), &num(0.0));
            o
        }).clone()
    })
}

/// CLOCK_OFFSET and FROZEN to clock_import's state (when they change)
fn sync_clock_state() {
    let state = clock_state();
    let _ = Reflect::set(&state, &"o".into(), &num(CLOCK_OFFSET.with(|o| o.get())));
    let frozen = FROZEN.with(|f| f.get()).map_or(JsValue::UNDEFINED, |(frozen, _)| num(frozen));
    let _ = Reflect::set(&state, &"f".into(), &frozen);
}

/// microtick for the core, as a plain JavaScript function: the core reads the clock after every batch of
/// instructions and at every RDTSC, and a call through wasm-bindgen's closure (into this module and out to
/// performance.now) cost several times performance.now itself (TempleOS: ~15 % of the page's time)
fn clock_import() -> JsValue {
    let make = Function::new_with_args("s", "const p = s.p; return function microtick() { const f = s.f; return f === undefined ? p.now() + s.o : f; };");
    make.call1(&JsValue::NULL, &clock_state()).unwrap()
}

/// The machine's clock stops (the guest waits for a remote disk: a disk answers in milliseconds, a download can take
/// a second, and drivers time out: Fiwix's "timeout on hard disk"). Only between the core's slices: a slice runs
/// until its time is up.
fn freeze_clock() {
    if FROZEN.with(|f| f.get()).is_none() && !GAVE_UP.with(|g| g.get()) {
        let now = (microtick(), host_now());
        FROZEN.with(|f| f.set(Some(now)));
        sync_clock_state();
    }
}

/// The machine's clock goes on from where it stopped (the reads in flight are done)
pub(crate) fn thaw_clock() {
    GAVE_UP.with(|g| g.set(false));
    if let Some((frozen, _)) = FROZEN.with(|f| f.take()) {
        set_clock(frozen);
    }
}

/// Whether the machine's clock is stopped (and the core is not run), for at most DISK_WAIT_MAX_MS
fn clock_frozen() -> bool {
    match FROZEN.with(|f| f.get()) {
        Some((_, since)) if host_now() - since > DISK_WAIT_MAX_MS => {
            thaw_clock();
            GAVE_UP.with(|g| g.set(true));
            false
        },
        frozen => frozen.is_some(),
    }
}

/// The clock at `now` from here on
pub(crate) fn set_clock(now: f64) {
    FROZEN.with(|f| f.set(None));
    let offset = now - microtick();
    CLOCK_OFFSET.with(|o| o.set(o.get() + offset));
    sync_clock_state();
}

fn console_error(text: &str) {
    let console = get(&js_sys::global(), "console");
    if let Ok(f) = get(&console, "error").dyn_into::<Function>() {
        let _ = f.call1(&console, &JsValue::from_str(text));
    }
}

#[wasm_bindgen]
pub struct Machine {
    core: Shared,
    /// the import closures: alive as long as the core may call them
    _imports: Vec<JsValue>,
    serial: Vec<u8>,
    /// the screen as the core's VGA last reported it: graphical, and columns and rows (text) or width and height
    display: screen::Display,
    /// the keys pressed (scan codes) and whether the mouse controller has the rest of a movement to send
    keys_down: Vec<u16>,
    mouse_pending: bool,
    /// send_text's keys still to type (each key's scan codes), and when the next one is due
    typing: std::collections::VecDeque<Vec<u8>>,
    next_key: f64,
    /// the guest's instruction counter when the last of send_text's keys went
    key_counter: u32,
    /// the sound and the core's other events (src/frontend/src/sound.rs), and whether there is an SB16
    sound: sound::Sound,
    sound_present: bool,
}

#[wasm_bindgen]
impl Machine {
    /// The core from its bytes (build/v86.wasm), set up from `config`: { memory_size (bytes), bios, vga_bios,
    /// bzimage, initrd (Uint8Arrays), cmdline (string), disable_jit }
    pub async fn create(core_bytes: Uint8Array, config: JsValue) -> Result<Machine, JsValue> {
        // (a panic's message to the console: a trap of the core shows what it was)
        std::panic::set_hook(Box::new(|info| console_error(&format!("v86 front end: {}", info))));
        let shared: Shared = Rc::new(RefCell::new(None));
        let (env, closures) = imports(&shared);
        let table = WebAssembly::Table::new(&{
            let d = Object::new();
            Reflect::set(&d, &"element".into(), &"anyfunc".into())?;
            Reflect::set(&d, &"initial".into(), &num((WASM_TABLE_SIZE + WASM_TABLE_OFFSET) as f64))?;
            d
        })?;
        Reflect::set(&env, &"__indirect_function_table".into(), &table)?;
        let import_object = Object::new();
        Reflect::set(&import_object, &"env".into(), &env)?;

        let result = wasm_bindgen_futures::JsFuture::from(WebAssembly::instantiate_buffer(&core_bytes.to_vec(), &import_object)).await?;
        let instance = get(&result, "instance");
        // (a null prototype: not instanceof Object)
        let exports: Object = get(&instance, "exports").unchecked_into();
        let memory: WebAssembly::Memory = get(&exports, "memory").dyn_into()?;

        // what the JIT's modules import (src/cpu.js create_jit_imports): the memory, the table, the core's exports
        let jit_imports = Object::new();
        Reflect::set(&jit_imports, &"m".into(), &memory)?;
        Reflect::set(&jit_imports, &"t".into(), &table)?;
        for name in Object::keys(&exports).iter() {
            let n = name.as_string().unwrap_or_default();
            if n.starts_with('_') || n.starts_with("zstd") || n.ends_with("_js") {
                continue;
            }
            Reflect::set(&jit_imports, &name, &get(&exports, &n))?;
        }
        let bytes = |name: &str| -> Vec<u8> {
            let v = get(&config, name);
            if v.is_undefined() || v.is_null() { Vec::new() } else { Uint8Array::new(&v).to_vec() }
        };
        *shared.borrow_mut() = Some(Core { exports: exports.clone(), memory, table, jit_imports,
            bios: bytes("bios"), vga_bios: bytes("vga_bios"),
            floppies: RefCell::new([Vec::new(), Vec::new()]),
            ide_drives: RefCell::new(Default::default()),
            network: RefCell::new(Default::default()),
            virtio: Default::default(), console_output: Default::default(), virtio_input: Default::default(), virtio_balloon: Default::default(), snd: Default::default(), has_snd: Default::default(), fs9p: Default::default(),
            jit_in_flight: Default::default(), disk_waits: Default::default(), core_hash: state::hash(&core_bytes.to_vec()) });

        let mut machine = Machine { core: shared, _imports: closures, serial: Vec::new(), display: screen::Display::new(), keys_down: Vec::new(), mouse_pending: false,
            typing: Default::default(), next_key: 0.0, key_counter: 0, sound: Default::default(), sound_present: false };
        // files downloaded whole as .zst: decompressed to `<name>_zst_size` bytes (src/browser/starter.js: a .zst file's
        // size is its decompressed size)
        let mut config = config;
        let names = ["fda", "fdb", "hda", "hdb", "cdrom", "bzimage", "initrd", "multiboot", "bios", "vga_bios"];
        if names.iter().any(|name| get(&config, &format!("{}_zst_size", name)).as_f64().is_some()) {
            let copy = Object::assign(&Object::new(), &config.clone().unchecked_into());
            for name in names {
                let Some(size) = get(&config, &format!("{}_zst_size", name)).as_f64() else { continue };
                let packed = get(&config, name);
                if !packed.is_instance_of::<Uint8Array>() {
                    continue;
                }
                let data = machine.core.borrow().as_ref().unwrap().zstd_decompress(size as usize, &Uint8Array::from(packed).to_vec());
                Reflect::set(&copy, &name.into(), &Uint8Array::from(&data[..]))?;
            }
            config = copy.into();
        }
        // the IDE drives' images: bytes, or { url, size } fetched as they are read (src/frontend/src/ide.rs)
        let mut ide_images = Vec::new();
        for name in ["hda", "hdb", "cdrom"] {
            let v = get(&config, name);
            ide_images.push(if v.is_undefined() || v.is_null() { None } else { Some(ide::image_from_config(&machine.core, name, &v).await?) });
        }
        // the 9p base filesystem's JSON (filesystem.basefs: the JSON, a URL of it, or { url })
        let mut basefs = get(&get(&config, "filesystem"), "basefs");
        if basefs.is_object() && !get(&basefs, "url").is_undefined() {
            basefs = get(&basefs, "url");
        }
        if let Some(url) = basefs.as_string() {
            let bytes = ide::fetch_all(&url).await?;
            basefs = js_sys::JSON::parse(&String::from_utf8_lossy(&bytes))?;
        }
        let basefs = if basefs.is_object() { Some(basefs) } else { None };
        // the kernel and initrd from the base filesystem (bzimage_initrd_from_filesystem; src/browser/starter.js
        // get_bzimage_initrd_from_filesystem: vmlinuz/bzimage and initrd/initramfs in / or /boot, not old or fallback)
        if get(&config, "bzimage_initrd_from_filesystem").as_bool() == Some(true) {
            let baseurl = get(&get(&config, "filesystem"), "baseurl").as_string().unwrap_or_default();
            let baseurl = if baseurl.ends_with('/') { baseurl } else { baseurl + "/" };
            let (bzimage, initrd) = basefs.as_ref().map(kernel_in_basefs).unwrap_or_default();
            let (Some(bzimage), Some(initrd)) = (bzimage, initrd) else {
                return Err("bzimage_initrd_from_filesystem: no vmlinuz/bzimage and initrd/initramfs in / or /boot".into());
            };
            let copy = Object::assign(&Object::new(), &config.clone().unchecked_into());
            for (name, (sha256, size)) in [("bzimage", bzimage), ("initrd", initrd)] {
                let mut data = ide::fetch_all(&(baseurl.clone() + &sha256)).await?;
                if sha256.ends_with(".zst") {
                    data = machine.core.borrow().as_ref().unwrap().zstd_decompress(size, &data);
                }
                Reflect::set(&copy, &name.into(), &Uint8Array::from(&data[..]))?;
            }
            config = copy.into();
        }
        machine.setup(&config, ide_images, basefs)?;
        Ok(machine)
    }

    /// One slice of the main loop, then the output it produced collected
    /// @return milliseconds until the machine wants to run again
    pub fn run_slice(&mut self) -> f64 {
        // the core's slices are 1 ms (TIME_PER_FRAME): several in a row while it wants to run on, up to
        // SLICE_MS, so the page's task and its message to itself come once per batch, not once a millisecond
        let start = microtick();
        let mut t = 1.0;
        // (not while the guest waits for a remote disk: its clock stopped, back in a millisecond to look again)
        while !clock_frozen() {
            t = self.call("main_loop", &[]).as_f64().unwrap_or(0.0);
            self.drain_events();
            if self.core.borrow().as_ref().is_some_and(|core| core.disk_waits.get() > 0) {
                freeze_clock();
                t = t.max(1.0);
                break;
            }
            if t > 0.0 || microtick() - start >= SLICE_MS || !self.input_idle() {
                break;
            }
        }
        self.drain_serial();
        self.sync_screen();
        self.flush_mouse();
        self.deliver_net();
        if self.type_next() {
            // (back soon for the next key)
            return t.min(TYPING_INTERVAL_MS);
        }
        t
    }

    /// Scan codes (set 1, as src/browser/keyboard.js sends them) to the keyboard
    pub fn send_scancodes(&self, codes: &[u8]) {
        let virtio = self.virtio_input(true);
        for &code in codes {
            self.call("ps2_kbd_send_code", &[num(code as f64)]);
            if let Some(d) = virtio {
                self.call("virtio_input_scancode", &[num(d as f64), num(code as f64)]);
            }
        }
    }

    /// Text typed on a US keyboard: each character's key pressed and released (with shift where it needs it), one
    /// key every few milliseconds, as a person types (the BIOS's keyboard buffer holds 15 keys). Characters without
    /// a key are skipped.
    pub fn send_text(&mut self, text: &str) {
        for c in text.chars() {
            if let Some((code, shift)) = screen::scancode(c) {
                let key = if shift {
                    vec![screen::LEFT_SHIFT, code, code | 0x80, screen::LEFT_SHIFT | 0x80]
                }
                else {
                    vec![code, code | 0x80]
                };
                self.typing.push_back(key);
            }
        }
    }

    /// The bytes the guest wrote to COM1 since the last call
    pub fn take_serial(&mut self) -> Vec<u8> { std::mem::take(&mut self.serial) }

    /// Bytes for the guest to read from COM1
    pub fn serial_send(&self, bytes: &[u8]) {
        for &b in bytes {
            self.call("uart_receive", &[num(0.0), num(b as f64)]);
        }
    }

    /// A reset, as the machine's reset button (src/cpu.js reboot_internal)
    pub fn reset(&self) {
        self.core.borrow().as_ref().unwrap().reboot();
    }

    /// A disk into floppy drive 0 or 1 at run time (src/browser/starter.js set_fda): whether a format fits it
    pub fn set_floppy(&self, drive: usize, image: &[u8]) -> bool {
        self.core.borrow().as_ref().unwrap().insert_disk(drive & 1, image.to_vec(), false).is_some()
    }

    /// The disk out of floppy drive 0 or 1 (src/browser/starter.js eject_fda)
    pub fn eject_floppy(&self, drive: usize) { self.core.borrow().as_ref().unwrap().eject_disk(drive & 1); }

    /// The disk in floppy drive 0 or 1, written to as the guest wrote it, or undefined when it is empty
    pub fn floppy_disk(&self, drive: usize) -> Option<Vec<u8>> { self.core.borrow().as_ref().unwrap().disk(drive & 1) }

    /// Another CD into the CD-ROM drive at run time (src/browser/starter.js set_cdrom): bytes, or { url, size,
    /// use_parts, fixed_chunk_size } read as the guest needs it
    pub async fn set_cdrom(&self, image: JsValue) -> Result<(), JsValue> {
        let image = ide::image_from_config(&self.core, "cdrom", &image).await?;
        self.core.borrow().as_ref().unwrap().cdrom_set(image);
        Ok(())
    }

    /// The CD out of the CD-ROM drive (src/browser/starter.js eject_cdrom)
    pub fn eject_cdrom(&self) { self.core.borrow().as_ref().unwrap().cdrom_eject(); }

    /// The core's memory (WebAssembly.Memory), for tests and debugging
    pub fn core_memory(&self) -> JsValue { self.core.borrow().as_ref().unwrap().memory.clone().into() }

    /// The core's export `name` (for tests and the page's controls), called with `args`
    pub fn core_call(&self, name: &str, args: Array) -> JsValue {
        let core = self.core.borrow();
        let exports = &core.as_ref().unwrap().exports;
        let f: Function = get(exports, name).dyn_into().unwrap();
        f.apply(&JsValue::NULL, &args).unwrap_or(JsValue::UNDEFINED)
    }
}

/// src/rust/cpu/global_pointers.rs acpi_enabled, instruction_counter, in_hlt
const ACPI_ENABLED_OFFSET: u32 = 552;
const INSTRUCTION_COUNTER_OFFSET: u32 = 664;
const IN_HLT_OFFSET: u32 = 616;
/// send_text's pace: a key every this many milliseconds, and only once the guest has run this many instructions
/// since the last one (or waits in HLT): on a loaded host the guest runs less per millisecond, and keys sent by the
/// clock alone outran it (a key lost now and then)
const TYPING_INTERVAL_MS: f64 = 8.0;
const TYPING_INTERVAL_INSTRUCTIONS: u32 = 2_000_000;

impl Machine {
    /// The next of send_text's keys when it is due: whether keys are left
    /// No text being typed (send_text paces its keys by the slices)
    fn input_idle(&self) -> bool { self.typing.is_empty() }

    fn type_next(&mut self) -> bool {
        if self.typing.is_empty() {
            return false;
        }
        let now = microtick();
        let memory = self.memory();
        let counter = js_sys::Uint32Array::new_with_byte_offset_and_length(&memory, INSTRUCTION_COUNTER_OFFSET, 1).get_index(0);
        let halted = js_sys::Uint8Array::new_with_byte_offset_and_length(&memory, IN_HLT_OFFSET, 1).get_index(0) != 0;
        let guest_ready = halted || counter.wrapping_sub(self.key_counter) >= TYPING_INTERVAL_INSTRUCTIONS;
        if now >= self.next_key && guest_ready {
            if let Some(key) = self.typing.pop_front() {
                self.send_scancodes(&key);
            }
            self.next_key = now + TYPING_INTERVAL_MS;
            self.key_counter = counter;
        }
        !self.typing.is_empty()
    }

    fn call(&self, name: &str, args: &[JsValue]) -> JsValue {
        let core = self.core.borrow();
        call(&core.as_ref().unwrap().exports, name, args)
    }

    fn memory(&self) -> js_sys::ArrayBuffer {
        self.core.borrow().as_ref().unwrap().memory.buffer().dyn_into().unwrap()
    }

    /// `bytes` copied into memory the core allocates (src/cpu.js bytes_to_core): its address
    fn bytes_to_core(&self, bytes: &[u8]) -> f64 {
        let at = (self.call("v86_malloc", &[num(bytes.len().max(1) as f64)]).as_f64().unwrap() as u32) as f64;
        Uint8Array::new_with_byte_offset_and_length(&self.memory(), at as u32, bytes.len() as u32).copy_from(bytes);
        at
    }

    fn free(&self, at: f64) { self.call("v86_free", &[num(at)]); }

    /// An fw_cfg file (src/cpu.js option_rom_to_core)
    fn option_rom(&self, name: &str, data: &[u8]) {
        let name_at = self.bytes_to_core(name.as_bytes());
        let data_at = self.bytes_to_core(data);
        self.call("option_rom_add", &[num(name_at), num(name.len() as f64), num(data_at), num(data.len() as f64)]);
        self.free(name_at);
        self.free(data_at);
    }

    /// What src/cpu.js CPU (constructor) and CPU.init do for a machine with a serial console
    fn setup(&mut self, config: &JsValue, ide_images: Vec<Option<ide::Image>>, basefs: Option<JsValue>) -> Result<(), JsValue> {
        let bytes = |name: &str| -> Option<Vec<u8>> {
            let v = get(config, name);
            if v.is_undefined() || v.is_null() { None } else { Some(Uint8Array::new(&v).to_vec()) }
        };
        self.call("rust_init", &[]);
        self.call("set_tsc", &[num(0.0), num(0.0)]);

        // the memory (src/cpu.js create_memory)
        let initrd = bytes("initrd");
        let minimum: u32 = if initrd.is_some() { 64 << 20 } else { 1 << 20 };
        let mut size = get(config, "memory_size").as_f64().unwrap_or((64 << 20) as f64) as u32;
        size = size.max(minimum);
        size = ((size - 1) | (MMAP_BLOCK_SIZE - 1)) + 1;
        // (src/cpu.js memory_size: a u32 the core keeps at MEMORY_SIZE_ADDRESS)
        js_sys::Uint32Array::new_with_byte_offset_and_length(&self.memory(), MEMORY_SIZE_ADDRESS, 1).set_index(0, size);
        self.call("allocate_memory", &[num(size as f64)]);

        if get(config, "disable_jit").as_bool() == Some(true) {
            self.call("set_jit_config", &[num(0.0), num(1.0)]);
        }
        // (cpuid_level: the highest standard CPUID leaf, as src/cpu.js)
        if let Some(level) = get(config, "cpuid_level").as_f64().filter(|&l| l > 0.0) {
            self.call("set_cpuid_level", &[num(level)]);
        }
        // (cpu_type "x86_64": the 64-bit core, build/v64.wasm, reports long mode; else a 32-bit x86, as upstream v86)
        let long_mode = get(config, "cpu_type").as_string().as_deref() == Some("x86_64");
        self.call("set_long_mode_supported", &[JsValue::from_bool(long_mode)]);
        self.call("boot_setup", &[JsValue::from_bool(false), JsValue::from_bool(false)]);
        // ACPI (acpi: true; src/cpu.js acpi_enabled): the APIC and I/O APIC, the tables SeaBIOS builds, the PM block;
        // and then cores that take turns on this thread (cpu_cores, 1-8: src/rust/cpu/smp.rs)
        let acpi = get(config, "acpi").as_bool() == Some(true);
        js_sys::Uint8Array::new_with_byte_offset_and_length(&self.memory(), ACPI_ENABLED_OFFSET, 1).set_index(0, acpi as u8);
        let cores = if acpi { get(config, "cpu_cores").as_f64().unwrap_or(1.0).clamp(1.0, 8.0).floor() } else { 1.0 };
        self.call("smp_init", &[num(cores)]);
        self.call("reset_cpu", &[]);

        // the BIOS and the VGA BIOS (src/cpu.js load_bios)
        self.core.borrow().as_ref().unwrap().load_bios();

        // the kernel, its initrd and command line, and the option ROM that starts it (src/cpu.js kernel_to_core)
        if let Some(bzimage) = bytes("bzimage") {
            let rd = initrd.clone().unwrap_or_default();
            let cmdline = get(config, "cmdline").as_string().unwrap_or_default();
            let bz_at = self.bytes_to_core(&bzimage);
            let rd_at = self.bytes_to_core(&rd);
            let cmd_at = self.bytes_to_core(cmdline.as_bytes());
            self.call("boot_load_kernel", &[num(bz_at), num(bzimage.len() as f64), num(rd_at), num(rd.len() as f64),
                num(cmd_at), num(cmdline.len() as f64)]);
            self.free(bz_at);
            self.free(rd_at);
            self.free(cmd_at);
            // (boot_load_kernel added the option ROM genroms/kernel.bin that starts it)
        }
        // a multiboot kernel (multiboot), with initrd as its module and cmdline (src/rust/cpu/multiboot.rs): the core
        // keeps it, and its option ROM loads it through port 0xF4 once SeaBIOS is done
        else if let Some(kernel) = bytes("multiboot") {
            let rd = initrd.unwrap_or_default();
            let cmdline = get(config, "cmdline").as_string().unwrap_or_default();
            let k_at = self.bytes_to_core(&kernel);
            let rd_at = self.bytes_to_core(&rd);
            let cmd_at = self.bytes_to_core(cmdline.as_bytes());
            let rom_at = self.call("multiboot_prepare", &[num(k_at), num(kernel.len() as f64), num(rd_at), num(rd.len() as f64),
                num(cmd_at), num(cmdline.len() as f64)]).as_f64().unwrap_or(0.0) as u32;
            self.free(k_at);
            self.free(rd_at);
            self.free(cmd_at);
            if rom_at == 0 {
                return Err(JsValue::from_str("multiboot: no multiboot header in the image"));
            }
            let rom = Uint8Array::new_with_byte_offset_and_length(&self.memory(), rom_at, 0x200).to_vec();
            self.option_rom("genroms/multiboot.bin", &rom);
        }

        // the devices in the core that a serial console machine needs (src/cpu.js CPU.init, in its order)
        self.call("pci_init", &[]);
        self.call("pci_set_q35", &[JsValue::from_bool(false)]);
        self.call("pci_add_i440fx_functions", &[]);
        // the ACPI device (src/acpi.js): the core's registers and timer, the PM block at 0xB000 (the tables SeaBIOS
        // builds for v86), PIIX4's ACPI function at 00:07.0
        if acpi {
            self.call("acpi_init", &[num(microtick())]);
            self.call("acpi_set_pm_base", &[num(0xB000 as f64)]);
            let mut space = [0u8; 256];
            space[..64].copy_from_slice(&[
                0x86, 0x80, 0x13, 0x71, 0x07, 0x00, 0x80, 0x02, 0x08, 0x00, 0x80, 0x06, 0x00, 0x00, 0x80, 0x00,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x09, 0x01, 0x00, 0x00,
            ]);
            let at = self.bytes_to_core(&space);
            self.call("pci_add_function", &[num((0x07 << 3) as f64), num(at)]);
            self.free(at);
        }
        self.call("rtc_init", &[num(js_sys::Date::now()), num(microtick())]);
        // (boot_order: src/rtc.js's; unless given, as src/browser/starter.js: floppy first with fda, else the hard disk
        // with hda, else the CD-ROM)
        let given = |name: &str| { let v = get(config, name); !v.is_undefined() && !v.is_null() };
        let default_order = if given("fda") { 0x321 } else if given("hda") { 0x312 } else { BOOT_ORDER_CD_FIRST };
        let boot_order = get(config, "boot_order").as_f64().filter(|&b| b > 0.0).unwrap_or(default_order as f64);
        self.call("boot_fill_cmos", &[num(boot_order), num(1.0), JsValue::from_bool(false)]);
        self.call("dma_init", &[]);
        self.call("ps2_init", &[JsValue::from_bool(false)]);
        self.call("uart_init", &[num(0.0)]);
        self.call("lpt_init", &[num(0.0), num(0x378 as f64), num(7.0)]);
        // the floppy controller and its drives, the disks fda and fdb in them
        let image = |name: &str| { let v = get(config, name); if v.is_undefined() || v.is_null() { None } else { Some(Uint8Array::new(&v).to_vec()) } };
        self.core.borrow().as_ref().unwrap().floppy_setup([image("fda"), image("fdb")]);
        // the IDE controller: hda and hdb, a CD-ROM drive with cdrom
        let mut ide_images = ide_images.into_iter();
        let mut next = || ide_images.next().flatten();
        let (hda, hdb, cdrom) = (next(), next(), next());
        self.core.borrow().as_ref().unwrap().ide_setup(hda, hdb, cdrom);
        // the network card (net: true), its frames answered by the core's network services; or (net_relay: true)
        // all of them to the page, for a relay (src/browser/network.js: ethernet over a WebSocket)
        // (doh_server: DNS over HTTPS through that server, else static DNS answers); or (wisp_url) the services with
        // the TCP connections as streams of a wisp server (src/frontend/src/wisp.rs)
        let relay = get(config, "net_relay").as_bool() == Some(true);
        let wisp = get(config, "wisp_url").as_string().filter(|u| !u.is_empty());
        if get(config, "net").as_bool() == Some(true) || relay || wisp.is_some() {
            let virtio = get(config, "net_device").as_string().as_deref() == Some("virtio");
            self.core.borrow().as_ref().unwrap().net_setup(relay && wisp.is_none(), get(config, "doh_server").as_string(), virtio, wisp)
                .map_err(|e| JsValue::from_str(&e))?;
        }
        // virtio-console (virtio_console: true), virtio-rng (virtio_rng: true)
        if get(config, "virtio_console").as_bool() == Some(true) {
            self.core.borrow().as_ref().unwrap().virtio_console_setup().map_err(|e| JsValue::from_str(&e))?;
        }
        // virtio-input (virtio_input: "keyboard" or "tablet"): the keyboard's scancodes, or the absolute pointer, also go to it
        if let Some(kind) = get(config, "virtio_input").as_string() {
            let keyboard = match kind.as_str() {
                "keyboard" => true,
                "tablet" => false,
                _ => return Err(JsValue::from_str("virtio_input: \"keyboard\" or \"tablet\"")),
            };
            let core = self.core.borrow();
            let core = core.as_ref().unwrap();
            let d = core.virtio_input_setup(keyboard).map_err(|e| JsValue::from_str(&e))?;
            core.virtio_input.set(Some((d, keyboard)));
        }
        // virtio-snd (virtio_snd: true): its samples go to the page as the SB16's do
        if get(config, "virtio_snd").as_bool() == Some(true) {
            let core = self.core.borrow();
            let core = core.as_ref().unwrap();
            core.virtio_snd_setup().map_err(|e| JsValue::from_str(&e))?;
            core.has_snd.set(true);
        }
        // virtio-balloon (virtio_balloon: true)
        if get(config, "virtio_balloon").as_bool() == Some(true) {
            let core = self.core.borrow();
            let core = core.as_ref().unwrap();
            let d = core.virtio_balloon_setup().map_err(|e| JsValue::from_str(&e))?;
            core.virtio_balloon.set(Some(d));
        }
        // virtio-blk (virtio_blk: its image; virtio_blk_readonly)
        if let Some(image) = image("virtio_blk") {
            let readonly = get(config, "virtio_blk_readonly").as_bool() == Some(true);
            self.core.borrow().as_ref().unwrap().virtio_blk_setup(image, readonly).map_err(|e| JsValue::from_str(&e))?;
        }
        // the 9p filesystem (filesystem: true, or { basefs, baseurl }; basefs fetched in create)
        let filesystem = get(config, "filesystem");
        if filesystem.as_bool() == Some(true) || filesystem.is_object() {
            let baseurl = get(&filesystem, "baseurl").as_string();
            let shared = Rc::downgrade(&self.core);
            self.core.borrow().as_ref().unwrap().fs9p_setup(shared, basefs.as_ref(), baseurl).map_err(|e| JsValue::from_str(&e))?;
        }
        if get(config, "virtio_rng").as_bool() == Some(true) {
            self.core.borrow().as_ref().unwrap().virtio_rng_setup().map_err(|e| JsValue::from_str(&e))?;
        }
        // the SB16 (sound: false leaves it out)
        if get(config, "sound").as_bool() != Some(false) {
            self.sound_setup();
        }
        // the VGA (src/vga.js VGAScreen): its planar memory and register ports, the SVGA memory
        self.call("vga_legacy_init", &[]);
        self.call("vga_regs_init", &[]);
        self.display.svga_memory = self.call("svga_allocate_memory", &[num(VGA_MEMORY_SIZE as f64)]).as_f64().unwrap() as u32;
        // (its PCI function, whose ROM is the VGA BIOS that SeaBIOS runs)
        self.call("pci_add_vga_function", &[num(VGA_MEMORY_SIZE as f64)]);

        // the ports the core leaves to its host (src/io.js's table, src/rust/cpu/ports.rs): the rest get the empty
        // port's value in the core, without a call. 0x64 and 0xCF8/0xCF9 for the resets, 0x511 fw_cfg's data
        let flags_at = self.call("io_ports_flags_addr", &[]).as_f64().unwrap() as u32;
        let flags = js_sys::Uint8Array::new_with_byte_offset_and_length(&self.memory(), flags_at, 0x10000);
        flags.fill(0, 0, 0x10000);
        const READ8: u8 = 1;
        const WRITE8: u8 = 8;
        const WRITE16: u8 = 16;
        const WRITE32: u8 = 32;
        for (port, what) in [(0x64, READ8 | WRITE8), (0xCF8, WRITE8 | WRITE16 | WRITE32), (0xCF9, WRITE8),
            (0x511, READ8)] {
            flags.set_index(port, what);
        }
        self.call("io_ports_ready", &[JsValue::from_bool(true)]);
        Ok(())
    }

    /// COM1's output since the last slice (src/uart.js drain)
    fn drain_serial(&mut self) {
        let at = self.call("get_uart_addr", &[num(0.0)]).as_f64().unwrap() as u32;
        let buffer = self.memory();
        let length_view = js_sys::Uint32Array::new_with_byte_offset_and_length(&buffer, at + UART_OUTPUT_LENGTH, 1);
        let length = length_view.get_index(0);
        if length == 0 {
            return;
        }
        let bytes = Uint8Array::new_with_byte_offset_and_length(&buffer, at + UART_OUTPUT, length).to_vec();
        length_view.set_index(0, 0);
        self.serial.extend_from_slice(&bytes);
    }
}

/// The core's imports (src/browser/starter.js wasm_shared_funcs): the clock, randomness, logging and the JIT's
/// module hand-off; the calls into JavaScript devices answer as an empty bus
fn imports(shared: &Shared) -> (Object, Vec<JsValue>) {
    let env = Object::new();
    let mut keep = Vec::new();
    let mut add = |name: &str, f: JsValue| {
        Reflect::set(&env, &JsValue::from_str(name), &f).unwrap();
        keep.push(f);
    };

    add("microtick", clock_import());
    add("get_rand_int", Closure::<dyn Fn() -> i32>::new(|| (js_sys::Math::random() * 4294967296.0) as u32 as i32).into_js_value());
    add("stop_idling", Closure::<dyn Fn()>::new(|| {}).into_js_value());
    add("cpu_event_halt", Closure::<dyn Fn()>::new(|| {}).into_js_value());
    add("run_hardware_timers", Closure::<dyn Fn(i32, f64) -> f64>::new(|_acpi, _now| 100.0).into_js_value());

    {
        let shared = shared.clone();
        add("console_log_from_wasm", Closure::<dyn Fn(u32, u32)>::new(move |offset, len| {
            let core = shared.borrow();
            if let Some(core) = core.as_ref() {
                let bytes = Uint8Array::new_with_byte_offset_and_length(&core.memory.buffer(), offset, len).to_vec();
                console_error(&String::from_utf8_lossy(&bytes));
            }
        }).into_js_value());
    }

    // the debug build's (build/v86-debug.wasm)
    {
        let shared = shared.clone();
        add("log_from_wasm", Closure::<dyn Fn(u32, u32)>::new(move |offset, len| {
            let core = shared.borrow();
            if let Some(core) = core.as_ref() {
                let bytes = Uint8Array::new_with_byte_offset_and_length(&core.memory.buffer(), offset, len).to_vec();
                console_error(&String::from_utf8_lossy(&bytes));
            }
        }).into_js_value());
    }
    add("dbg_trace_from_wasm", Closure::<dyn Fn()>::new(|| {}).into_js_value());
    add("cpu_exception_hook", Closure::<dyn Fn(i32) -> bool>::new(|_| false).into_js_value());

    // the JIT: a generated module compiled and put into the table, then the core told (src/cpu.js codegen_finalize)
    {
        let shared = shared.clone();
        add("codegen_finalize", Closure::<dyn Fn(u32, u32, u32, u32, u32)>::new(move |index, start, state_flags, ptr, len| {
            let (code, jit_imports) = {
                let core = shared.borrow();
                let core = core.as_ref().unwrap();
                core.jit_in_flight.set(core.jit_in_flight.get() + 1);
                (Uint8Array::new_with_byte_offset_and_length(&core.memory.buffer(), ptr, len).to_vec(), core.jit_imports.clone())
            };
            let imports = Object::new();
            Reflect::set(&imports, &"e".into(), &jit_imports).unwrap();
            let promise = WebAssembly::instantiate_buffer(&code, &imports);
            let shared = shared.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let result = wasm_bindgen_futures::JsFuture::from(promise).await;
                if let Some(core) = shared.borrow().as_ref() {
                    core.jit_in_flight.set(core.jit_in_flight.get() - 1);
                }
                match result {
                    Ok(result) => {
                        let f = get(&get(&get(&result, "instance"), "exports"), "f");
                        let core = shared.borrow();
                        let core = core.as_ref().unwrap();
                        if let Ok(f) = f.dyn_into::<Function>() {
                            let _ = core.table.set(index + WASM_TABLE_OFFSET, &f);
                        }
                        call(&core.exports, "codegen_finalize_finished", &[num(index as f64), num(start as f64), num(state_flags as f64)]);
                    }
                    Err(e) => console_error(&format!("v86: a generated module did not compile: {:?}", e)),
                }
            });
        }).into_js_value());
    }
    {
        let shared = shared.clone();
        add("jit_clear_func", Closure::<dyn Fn(u32)>::new(move |index| {
            if let Some(core) = shared.borrow().as_ref() {
                let _ = core.table.set(index + WASM_TABLE_OFFSET, &JsValue::NULL.unchecked_into());
            }
        }).into_js_value());
    }

    // the ports and memory ranges of devices that are JavaScript in v86's page (src/io.js): nothing here
    // (except fw_cfg's data port 0x511, which the core answers through fw_cfg_read, as src/cpu.js does)
    {
        let shared = shared.clone();
        add("io_port_read8", Closure::<dyn Fn(i32) -> i32>::new(move |port| {
            if port == 0x511 {
                if let Some(core) = shared.borrow().as_ref() {
                    return core.call("fw_cfg_read", &[]).as_f64().unwrap_or(255.0) as i32;
                }
            }
            0xFF
        }).into_js_value());
    }
    add("io_port_read16", Closure::<dyn Fn(i32) -> i32>::new(|_| 0xFFFF).into_js_value());
    add("io_port_read32", Closure::<dyn Fn(i32) -> i32>::new(|_| -1).into_js_value());
    // (the resets the core leaves to its host: see Core::reboot)
    {
        let shared = shared.clone();
        add("io_port_write8", Closure::<dyn Fn(i32, i32)>::new(move |port, value| {
            if port == 0xCF9 && value & 0x06 == 0x06 || port == 0x64 && value == 0xFE {
                if let Some(core) = shared.borrow().as_ref() {
                    core.reboot();
                }
            }
        }).into_js_value());
    }
    {
        let shared = shared.clone();
        add("io_port_write16", Closure::<dyn Fn(i32, i32)>::new(move |port, value| {
            if port == 0xCF8 && value >> 8 & 0x06 == 0x06 {
                if let Some(core) = shared.borrow().as_ref() {
                    core.reboot();
                }
            }
        }).into_js_value());
    }
    add("io_port_write32", Closure::<dyn Fn(i32, i32)>::new(|_, _| {}).into_js_value());
    add("io_port_read_block", Closure::<dyn Fn(i32, u32, u32, i32) -> i32>::new(|_, _, _, _| 0).into_js_value());
    add("io_port_write_block", Closure::<dyn Fn(i32, u32, u32, i32) -> i32>::new(|_, _, _, _| 0).into_js_value());
    add("mmap_read8", Closure::<dyn Fn(u32) -> i32>::new(|_| 0xFF).into_js_value());
    add("mmap_read32", Closure::<dyn Fn(u32) -> i32>::new(|_| -1).into_js_value());
    add("mmap_write8", Closure::<dyn Fn(u32, i32)>::new(|_, _| {}).into_js_value());
    add("mmap_write16", Closure::<dyn Fn(u32, i32)>::new(|_, _| {}).into_js_value());
    add("mmap_write32", Closure::<dyn Fn(u32, i32)>::new(|_, _| {}).into_js_value());
    add("mmap_write64", Closure::<dyn Fn(u32, i32, i32)>::new(|_, _, _| {}).into_js_value());
    add("mmap_write128", Closure::<dyn Fn(u32, i32, i32, i32, i32)>::new(|_, _, _, _, _| {}).into_js_value());

    // the devices still in JavaScript, absent here
    add("hda_event", Closure::<dyn Fn(i32, i32)>::new(|_, _| {}).into_js_value());
    {
        let shared = shared.clone();
        add("ide_read", Closure::<dyn Fn(i32, i32, i32, f64, f64)>::new(move |channel, drive, id, start, length| {
            ide::read(&shared, channel, drive, id, start, length);
        }).into_js_value());
    }
    {
        let shared = shared.clone();
        add("ide_write", Closure::<dyn Fn(i32, i32, i32, f64, u32, i32, i32)>::new(move |channel, drive, id, start, data, length, notify| {
            if let Some(core) = shared.borrow().as_ref() {
                core.ide_write(channel, drive, id, start, data, length, notify != 0);
            }
        }).into_js_value());
    }
    {
        let shared = shared.clone();
        add("ide_event", Closure::<dyn Fn(i32, i32, i32)>::new(move |channel, drive, kind| {
            if let Some(core) = shared.borrow().as_ref() {
                core.ide_event(channel, drive, kind);
            }
        }).into_js_value());
    }
    {
        let shared = shared.clone();
        add("floppy_io", Closure::<dyn Fn(i32, i32, f64, u32, i32)>::new(move |kind, drive, offset, data, length| {
            if let Some(core) = shared.borrow().as_ref() {
                core.floppy_io(kind, drive, offset, data, length);
            }
        }).into_js_value());
    }
    {
        let shared = shared.clone();
        add("virtio_blk_io", Closure::<dyn Fn(i32, i32, i32, f64, i32)>::new(move |device, id, write, offset, length| {
            if let Some(core) = shared.borrow().as_ref() {
                core.virtio_blk_io(device, id, write != 0, offset, length);
            }
        }).into_js_value());
    }
    {
        let shared = shared.clone();
        add("virtio_model_event", Closure::<dyn Fn(i32, i32, u32, i32)>::new(move |device, kind, data, length| {
            if let Some(core) = shared.borrow().as_ref() {
                core.virtio_model_event(device, kind, data, length);
            }
        }).into_js_value());
    }
    {
        let shared = shared.clone();
        add("virtio_config", Closure::<dyn Fn(i32, i32, i32, i32, i32) -> i32>::new(move |device, offset, size, write, value| {
            shared.borrow().as_ref().map_or(0, |core| core.virtio_config(device, offset, size, write != 0, value))
        }).into_js_value());
    }
    {
        let shared = shared.clone();
        add("virtio_event", Closure::<dyn Fn(i32, i32, i32)>::new(move |device, kind, value| {
            if let Some(core) = shared.borrow().as_ref() {
                core.virtio_event(device, kind, value);
            }
        }).into_js_value());
    }
    add("usb_transaction", Closure::<dyn Fn(i32, i32, i32, i32, u32, i32) -> i32>::new(|_, _, _, _, _, _| -1).into_js_value());
    {
        let shared = shared.clone();
        add("net_tcp_event", Closure::<dyn Fn(i32, i32, i32, u32, i32)>::new(move |_adapter, id, kind, data, length| {
            if let Some(core) = shared.borrow().as_ref() {
                core.net_tcp_event(id, kind, data, length);
            }
        }).into_js_value());
    }
    {
        let shared = shared.clone();
        add("ne2k_send", Closure::<dyn Fn(u32, i32)>::new(move |data, length| {
            if let Some(core) = shared.borrow().as_ref() {
                core.net_send(data, length);
            }
        }).into_js_value());
    }

    (env, keep)
}

/// The kernel and the initrd of a base filesystem's JSON (lib/filesystem.js's version 3): each one's sha256 name and
/// size, as src/browser/starter.js get_bzimage_initrd_from_filesystem picks them among / and /boot
fn kernel_in_basefs(basefs: &JsValue) -> (Option<(String, usize)>, Option<(String, usize)>) {
    let entries = |list: &JsValue| -> Vec<Array> { Array::from(list).iter().map(|e| Array::from(&e)).collect() };
    let root = entries(&get(basefs, "fsroot"));
    let mut files: Vec<Array> = root.clone();
    if let Some(boot) = root.iter().find(|e| e.get(0).as_string().as_deref() == Some("boot")) {
        files.extend(entries(&boot.get(6)));
    }
    let (mut bzimage, mut initrd): (Option<(String, usize, bool)>, Option<(String, usize, bool)>) = (None, None);
    for e in files {
        let name = e.get(0).as_string().unwrap_or_default().to_lowercase();
        // (regular files only: their sha256 names)
        if e.get(3).as_f64().unwrap_or(0.0) as i32 & 0xF000 != 0x8000 {
            continue;
        }
        let old = name.contains("old") || name.contains("fallback");
        let file = (e.get(6).as_string().unwrap_or_default(), e.get(1).as_f64().unwrap_or(0.0) as usize, old);
        if (name.contains("vmlinuz") || name.contains("bzimage")) && (bzimage.is_none() || !old) {
            bzimage = Some(file.clone());
        }
        if (name.contains("initrd") || name.contains("initramfs")) && (initrd.is_none() || !old) {
            initrd = Some(file);
        }
    }
    (bzimage.map(|(s, n, _)| (s, n)), initrd.map(|(s, n, _)| (s, n)))
}
