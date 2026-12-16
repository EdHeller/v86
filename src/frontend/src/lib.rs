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

mod screen;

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

/// performance.now(), or Date.now() where there is no performance
fn microtick() -> f64 {
    let performance = get(&js_sys::global(), "performance");
    match get(&performance, "now").dyn_into::<Function>() {
        Ok(now) => now.call0(&performance).ok().and_then(|v| v.as_f64()).unwrap_or_else(js_sys::Date::now),
        Err(_) => js_sys::Date::now(),
    }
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
    graphical: bool,
    size: (u32, u32),
}

#[wasm_bindgen]
impl Machine {
    /// The core from its bytes (build/v86.wasm), set up from `config`: { memory_size (bytes), bios, vga_bios,
    /// bzimage, initrd (Uint8Arrays), cmdline (string), disable_jit }
    pub async fn create(core_bytes: Uint8Array, config: JsValue) -> Result<Machine, JsValue> {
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
            bios: bytes("bios"), vga_bios: bytes("vga_bios") });

        let machine = Machine { core: shared, _imports: closures, serial: Vec::new(), graphical: false, size: (80, 25) };
        machine.setup(&config)?;
        Ok(machine)
    }

    /// One slice of the main loop, then the output it produced collected
    /// @return milliseconds until the machine wants to run again
    pub fn run_slice(&mut self) -> f64 {
        let t = self.call("main_loop", &[]).as_f64().unwrap_or(0.0);
        self.drain_serial();
        self.sync_screen();
        t
    }

    /// Whether the screen is graphical (else text)
    pub fn screen_graphical(&self) -> bool { self.graphical }

    /// The screen's size: columns and rows in text mode, width and height in pixels in graphical modes
    pub fn screen_size(&self) -> Vec<u32> { vec![self.size.0, self.size.1] }

    /// The text screen's rows (code page 437 as Unicode), empty in graphical modes
    pub fn screen_text(&self) -> Vec<String> {
        if self.graphical {
            return Vec::new();
        }
        let (cols, rows) = (self.size.0 as usize, self.size.1 as usize);
        let mut grid = vec![vec![' '; cols]; rows];
        let count = self.call("vga_text_cells", &[num(1.0), num(0.0)]).as_f64().unwrap_or(0.0) as u32;
        let at = self.call("vga_text_cells_addr", &[]).as_f64().unwrap() as u32;
        let cells = js_sys::Int32Array::new_with_byte_offset_and_length(&self.memory(), at, 6 * count).to_vec();
        for cell in cells.chunks(6) {
            let (row, col, chr) = (cell[0] as usize, cell[1] as usize, cell[2] as u8);
            if row < rows && col < cols {
                grid[row][col] = if chr == 0 { ' ' } else { screen::cp437(chr) };
            }
        }
        grid.into_iter().map(|row| row.into_iter().collect::<String>().trim_end().to_string()).collect()
    }

    /// Scan codes (set 1, as src/browser/keyboard.js sends them) to the keyboard
    pub fn send_scancodes(&self, codes: &[u8]) {
        for &code in codes {
            self.call("ps2_kbd_send_code", &[num(code as f64)]);
        }
    }

    /// Text typed on a US keyboard: each character's key pressed and released (with shift where it needs it).
    /// Characters without a key are skipped.
    pub fn send_text(&self, text: &str) {
        for c in text.chars() {
            if let Some((code, shift)) = screen::scancode(c) {
                if shift {
                    self.send_scancodes(&[screen::LEFT_SHIFT]);
                }
                self.send_scancodes(&[code, code | 0x80]);
                if shift {
                    self.send_scancodes(&[screen::LEFT_SHIFT | 0x80]);
                }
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

impl Machine {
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
    #[allow(dead_code)]
    fn option_rom(&self, name: &str, data: &[u8]) {
        let name_at = self.bytes_to_core(name.as_bytes());
        let data_at = self.bytes_to_core(data);
        self.call("option_rom_add", &[num(name_at), num(name.len() as f64), num(data_at), num(data.len() as f64)]);
        self.free(name_at);
        self.free(data_at);
    }

    /// What src/cpu.js CPU (constructor) and CPU.init do for a machine with a serial console
    fn setup(&self, config: &JsValue) -> Result<(), JsValue> {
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
        self.call("set_long_mode_supported", &[JsValue::from_bool(false)]);
        self.call("boot_setup", &[JsValue::from_bool(false), JsValue::from_bool(false)]);
        self.call("smp_init", &[num(1.0)]);
        self.call("reset_cpu", &[]);

        // the BIOS and the VGA BIOS (src/cpu.js load_bios)
        self.core.borrow().as_ref().unwrap().load_bios();

        // the kernel, its initrd and command line, and the option ROM that starts it (src/cpu.js kernel_to_core)
        if let Some(bzimage) = bytes("bzimage") {
            let rd = initrd.unwrap_or_default();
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

        // the devices in the core that a serial console machine needs (src/cpu.js CPU.init, in its order)
        self.call("pci_init", &[]);
        self.call("pci_set_q35", &[JsValue::from_bool(false)]);
        self.call("pci_add_i440fx_functions", &[]);
        self.call("rtc_init", &[num(js_sys::Date::now()), num(microtick())]);
        self.call("boot_fill_cmos", &[num(BOOT_ORDER_CD_FIRST as f64), num(1.0), JsValue::from_bool(false)]);
        self.call("dma_init", &[]);
        self.call("ps2_init", &[JsValue::from_bool(false)]);
        self.call("uart_init", &[num(0.0)]);
        self.call("lpt_init", &[num(0.0), num(0x378 as f64), num(7.0)]);
        // the floppy controller, no drives (CMOS 0x10)
        self.call("fdc_init", &[]);
        self.call("cmos_write", &[num(0x10 as f64), num(0.0)]);
        // the VGA (src/vga.js VGAScreen): its planar memory and register ports, the SVGA memory
        self.call("vga_legacy_init", &[]);
        self.call("vga_regs_init", &[]);
        self.call("svga_allocate_memory", &[num(VGA_MEMORY_SIZE as f64)]);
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
    /// What the VGA's register writes changed for the display (src/vga.js sync_from_core): the mode and the size
    fn sync_screen(&mut self) {
        let buffer = self.memory();
        let regs_at = self.call("get_vga_regs_addr", &[]).as_f64().unwrap() as u32;
        let events_view = js_sys::Int32Array::new_with_byte_offset_and_length(&buffer, regs_at + 4 * screen::REGS_EVENTS, 1);
        let events = events_view.get_index(0);
        if events == 0 {
            return;
        }
        events_view.set_index(0, 0);
        let svga_at = self.call("get_svga_addr", &[]).as_f64().unwrap() as u32;
        let svga = js_sys::Int32Array::new_with_byte_offset_and_length(&buffer, svga_at, screen::SVGA_ANSWER + 8);
        if events & screen::EVENT_MODE != 0 {
            let legacy_at = self.call("get_vga_legacy_addr", &[]).as_f64().unwrap() as u32;
            let legacy = js_sys::Int32Array::new_with_byte_offset_and_length(&buffer, legacy_at, 8);
            self.graphical = legacy.get_index(screen::LEGACY_GRAPHICAL_MODE) != 0;
        }
        if events & screen::EVENT_SVGA_SIZE != 0 {
            self.graphical = true;
            let s = svga.to_vec();
            self.size = (s[2] as u32, s[3] as u32);
        }
        if events & screen::EVENT_SIZE != 0 {
            let kind = self.call("vga_update_size", &[]).as_f64().unwrap_or(0.0) as i32;
            let answer = svga.to_vec();
            let a = &answer[screen::SVGA_ANSWER as usize..];
            if kind == 1 {
                self.graphical = false;
                svga.set_index(screen::SVGA_MAX_COLS, a[0]);
                svga.set_index(screen::SVGA_MAX_ROWS, a[1]);
                self.size = (a[0] as u32, a[1] as u32);
            }
            else if kind == 2 {
                self.graphical = true;
                svga.set_index(screen::SVGA_SCREEN_WIDTH, a[0]);
                svga.set_index(screen::SVGA_SCREEN_HEIGHT, a[1]);
                self.size = (a[0] as u32, a[1] as u32);
            }
        }
    }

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

    add("microtick", Closure::<dyn Fn() -> f64>::new(microtick).into_js_value());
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
                (Uint8Array::new_with_byte_offset_and_length(&core.memory.buffer(), ptr, len).to_vec(), core.jit_imports.clone())
            };
            let imports = Object::new();
            Reflect::set(&imports, &"e".into(), &jit_imports).unwrap();
            let promise = WebAssembly::instantiate_buffer(&code, &imports);
            let shared = shared.clone();
            wasm_bindgen_futures::spawn_local(async move {
                match wasm_bindgen_futures::JsFuture::from(promise).await {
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
    add("ide_read", Closure::<dyn Fn(i32, i32, i32, f64, i32)>::new(|_, _, _, _, _| {}).into_js_value());
    add("ide_write", Closure::<dyn Fn(i32, i32, i32, f64, u32, i32, i32)>::new(|_, _, _, _, _, _, _| {}).into_js_value());
    add("ide_event", Closure::<dyn Fn(i32, i32, i32)>::new(|_, _, _| {}).into_js_value());
    add("floppy_io", Closure::<dyn Fn(i32, i32, f64, u32, i32)>::new(|_, _, _, _, _| {}).into_js_value());
    add("virtio_blk_io", Closure::<dyn Fn(i32, i32, i32, f64, i32)>::new(|_, _, _, _, _| {}).into_js_value());
    add("virtio_model_event", Closure::<dyn Fn(i32, i32, u32, i32)>::new(|_, _, _, _| {}).into_js_value());
    add("virtio_config", Closure::<dyn Fn(i32, i32, i32, i32, i32) -> i32>::new(|_, _, _, _, _| 0).into_js_value());
    add("virtio_event", Closure::<dyn Fn(i32, i32, i32)>::new(|_, _, _| {}).into_js_value());
    add("usb_transaction", Closure::<dyn Fn(i32, i32, i32, i32, u32, i32) -> i32>::new(|_, _, _, _, _, _| -1).into_js_value());
    add("net_tcp_event", Closure::<dyn Fn(i32, i32, i32, u32, i32)>::new(|_, _, _, _, _| {}).into_js_value());
    add("ne2k_send", Closure::<dyn Fn(u32, i32)>::new(|_, _| {}).into_js_value());

    (env, keep)
}
