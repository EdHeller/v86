// The V86 API (src/browser/starter.js: its options, methods and events) in Rust, over the Rust front end's Machine:
// `new V86(options)` loads the files (progress as download-progress events), makes the machine, runs it in slices,
// draws its screen into the page (the text in the screen container's first div, graphics in its canvas), takes the
// page's keyboard and mouse, plays its sound with WebAudio, connects a network relay, and answers the methods pages
// call (run, stop, save_state, restore_state, keyboard_send_text, serial0_send, create_file, read_file, set_fda...).
// What starter.js's emulator has and this one does not: the JavaScript emulator's internals (emulator.v86.cpu), the
// screen of graphical text (use_graphical_text), xterm.js serial containers, USB, HD audio, TPM and the ARM machine.

use super::{console_error, get, num, Machine};
use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};

const TYPING_TARGETS: &[&str] = &["INPUT", "TEXTAREA", "SELECT"];
/// the core's instruction counter (src/rust/cpu/global_pointers.rs)
const INSTRUCTION_COUNTER: u32 = 664;

fn global() -> JsValue { js_sys::global().into() }
fn set(object: &JsValue, name: &str, value: &JsValue) { let _ = Reflect::set(object, &name.into(), value); }
/// object.name(...args)
fn invoke(object: &JsValue, name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let f: Function = get(object, name).dyn_into().map_err(|_| JsValue::from_str(&format!("no method {}", name)))?;
    f.apply(object, &args.iter().collect::<Array>())
}
fn construct(name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let c: Function = get(&global(), name).dyn_into()?;
    Ok(Reflect::construct(&c, &args.iter().collect::<Array>())?.into())
}
async fn wait(promise: JsValue) -> Result<JsValue, JsValue> { JsFuture::from(promise.dyn_into::<Promise>()?).await }
fn closure<F: FnMut(JsValue) + 'static>(f: F) -> Function { Closure::<dyn FnMut(JsValue)>::new(f).into_js_value().unchecked_into() }
fn set_timeout(f: &Function, ms: f64) -> f64 {
    invoke(&global(), "setTimeout", &[f.clone().into(), num(ms)]).ok().and_then(|x| x.as_f64()).unwrap_or(0.0)
}
fn object(pairs: &[(&str, JsValue)]) -> JsValue {
    let o: JsValue = Object::new().into();
    for (k, v) in pairs {
        set(&o, k, v);
    }
    o
}
fn present(v: &JsValue) -> bool { !v.is_undefined() && !v.is_null() && v.as_bool() != Some(false) }

/// The WebAudio graph (src/browser/speaker.js SpeakerMixer): per channel the DAC's and the PC speaker's volumes, then
/// the treble, the bass and the master volume; the PC speaker as a square wave
struct Audio {
    context: JsValue,
    dac: JsValue,
    gains: Vec<[JsValue; 5]>,
    beep: JsValue,
    oscillator: JsValue,
    next_time: f64,
    tone: f64,
    mixer_state: Vec<f64>,
    timer: f64,
}

#[derive(Default)]
struct Screen {
    container: Option<JsValue>,
    text: Option<JsValue>,
    canvas: Option<JsValue>,
    context: Option<JsValue>,
    size: [f64; 3],
    last_text: String,
    frame_request: f64,
    scale: (f64, f64),
}

#[derive(Default)]
struct Inner {
    options: JsValue,
    machine: RefCell<Option<Machine>>,
    listeners: RefCell<Vec<(String, Function)>>,
    running: Cell<bool>,
    destroyed: Cell<bool>,
    /// 0: no slice pending; -1: one posted on the message channel; else a timer's handle
    timer: Cell<f64>,
    mouse_enabled: Cell<bool>,
    keyboard_enabled: Cell<bool>,
    screen: RefCell<Screen>,
    audio: RefCell<Option<Audio>>,
    socket: RefCell<Option<JsValue>>,
    socket_queue: RefCell<Vec<Uint8Array>>,
    dom_listeners: RefCell<Vec<(JsValue, String, Function)>>,
    channel: RefCell<Option<JsValue>>,
    slice: RefCell<Option<Function>>,
}

/// The emulator, as src/browser/starter.js's V86
#[wasm_bindgen(js_name = V86)]
pub struct V86 {
    inner: Rc<Inner>,
}

#[wasm_bindgen(js_class = V86)]
impl V86 {
    /// new V86(options): the options of src/browser/starter.js (wasm_path, memory_size, bios, vga_bios, fda, fdb, hda,
    /// hdb, cdrom (each { url, async, size, use_parts, fixed_chunk_size } or { buffer }), bzimage, initrd, multiboot,
    /// cmdline, boot_order, initial_state, filesystem { basefs, baseurl }, bzimage_initrd_from_filesystem,
    /// net_device { type, relay_url }, network_relay_url, virtio_console, acpi, cpuid_level, disable_jit,
    /// disable_speaker, screen { container }, autostart)
    #[wasm_bindgen(constructor)]
    pub fn new(options: JsValue) -> V86 {
        let inner = Rc::new(Inner { options, ..Default::default() });
        inner.mouse_enabled.set(true);
        inner.keyboard_enabled.set(true);
        // the slices: another at once after the browser's other work (a message channel), or after a timer
        let weak = Rc::downgrade(&inner);
        let slice = closure(move |_| { if let Some(i) = weak.upgrade() { run_slice(&i); } });
        if let Ok(channel) = construct("MessageChannel", &[]) {
            set(&get(&channel, "port1"), "onmessage", &slice);
            *inner.channel.borrow_mut() = Some(channel);
        }
        *inner.slice.borrow_mut() = Some(slice);
        let i = inner.clone();
        spawn_local(async move {
            if let Err(e) = init(&i).await {
                console_error(&format!("v86: {:?}", e));
                let name = e.as_string().or_else(|| get(&e, "message").as_string()).unwrap_or_else(|| format!("{:?}", e));
                emit(&i, "download-error", &object(&[("file_name", name.into())]));
            }
        });
        V86 { inner }
    }

    pub fn add_listener(&self, name: &str, f: Function) { self.inner.listeners.borrow_mut().push((name.to_string(), f)); }

    pub fn remove_listener(&self, name: &str, f: Function) {
        self.inner.listeners.borrow_mut().retain(|(n, g)| !(n == name && g == &f));
    }

    /// Starts (or continues) the machine
    pub fn run(&self) -> Promise {
        run(&self.inner);
        Promise::resolve(&JsValue::UNDEFINED)
    }

    /// Stops the machine (its state stays)
    pub fn stop(&self) -> Promise {
        let i = &self.inner;
        if i.running.get() {
            i.running.set(false);
            if let Some(a) = i.audio.borrow().as_ref() {
                let _ = invoke(&a.context, "suspend", &[]);
            }
            emit(i, "emulator-stopped", &JsValue::UNDEFINED);
        }
        Promise::resolve(&JsValue::UNDEFINED)
    }

    pub fn is_running(&self) -> bool { self.inner.running.get() }

    /// The machine reset (as the reset button)
    pub fn restart(&self) {
        if let Some(m) = self.inner.machine.borrow().as_ref() {
            m.reset();
        }
    }

    /// Stops everything and lets go of the page
    pub fn destroy(&self) -> Promise {
        let i = &self.inner;
        i.running.set(false);
        i.destroyed.set(true);
        if let Some(s) = i.socket.borrow_mut().take() {
            let _ = invoke(&s, "close", &[]);
        }
        if let Some(a) = i.audio.borrow_mut().take() {
            let _ = invoke(&global(), "clearInterval", &[num(a.timer)]);
            let _ = invoke(&a.context, "close", &[]);
        }
        for (target, kind, f) in i.dom_listeners.borrow_mut().drain(..) {
            let _ = invoke(&target, "removeEventListener", &[kind.into(), f.into()]);
        }
        let request = i.screen.borrow().frame_request;
        if request != 0.0 {
            let _ = invoke(&global(), "cancelAnimationFrame", &[num(request)]);
        }
        drop(i.machine.borrow_mut().take());
        Promise::resolve(&JsValue::UNDEFINED)
    }

    /// The machine's state (an ArrayBuffer), between slices
    pub fn save_state(&self) -> Promise {
        let i = self.inner.clone();
        wasm_bindgen_futures::future_to_promise(async move {
            loop {
                let state = i.machine.borrow().as_ref().ok_or("no machine")?.save_state();
                if let Some(state) = state {
                    return Ok(state.buffer().slice_with_end(state.byte_offset(), state.byte_offset() + state.length()).into());
                }
                sleep(0.0).await;
            }
        })
    }

    /// A state from save_state, or one the JavaScript emulator saved (maybe zstd-compressed)
    pub fn restore_state(&self, state: JsValue) -> Promise {
        let i = self.inner.clone();
        wasm_bindgen_futures::future_to_promise(async move {
            while i.machine.borrow().as_ref().ok_or("no machine")?.jit_busy() {
                sleep(0.0).await;
            }
            let bytes = Uint8Array::new(&state).to_vec();
            let mut m = i.machine.borrow_mut();
            let m = m.as_mut().ok_or("no machine")?;
            if bytes.starts_with(b"v86r") { m.restore_state(&bytes)?; } else { m.restore_js_state(&bytes)?; }
            Ok(JsValue::UNDEFINED)
        })
    }

    pub fn get_instruction_counter(&self) -> f64 {
        match self.inner.machine.borrow().as_ref() {
            Some(m) => js_sys::Uint32Array::new_with_byte_offset_and_length(&get(&m.core_memory(), "buffer"), INSTRUCTION_COUNTER, 1).get_index(0) as f64,
            None => 0.0,
        }
    }

    pub fn get_instruction_stats(&self) -> String { String::new() }

    /// (for tests) the SB16 mixer's settings as applied to the WebAudio graph, or undefined when there is no sound
    pub fn audio_mixer_state(&self) -> Option<String> {
        self.inner.audio.borrow().as_ref().map(|a| a.mixer_state.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","))
    }

    // --- disks ---

    pub fn set_fda(&self, file: JsValue) -> Promise { self.set_floppy(0, file) }
    pub fn set_fdb(&self, file: JsValue) -> Promise { self.set_floppy(1, file) }
    pub fn eject_fda(&self) { if let Some(m) = self.inner.machine.borrow().as_ref() { m.eject_floppy(0); } }
    pub fn eject_fdb(&self) { if let Some(m) = self.inner.machine.borrow().as_ref() { m.eject_floppy(1); } }
    pub fn get_disk_fda(&self) -> JsValue { self.floppy(0) }
    pub fn get_disk_fdb(&self) -> JsValue { self.floppy(1) }

    /// A CD-ROM put in: { url (with async or use_parts: read as the guest needs it) } or { buffer }
    pub fn set_cdrom(&self, file: JsValue) -> Promise {
        let i = self.inner.clone();
        wasm_bindgen_futures::future_to_promise(async move {
            let image = if present(&get(&file, "url")) && (present(&get(&file, "async")) || present(&get(&file, "use_parts"))) {
                remote(&file).await?
            }
            else {
                load(&i, &file, "cdrom", 0, 1).await?.ok_or("cdrom: no image")?.into()
            };
            // (the machine stays borrowed while its image is set up: only reads of it meanwhile)
            let machine = i.machine.borrow();
            let m = machine.as_ref().ok_or("no machine")?;
            m.set_cdrom(image).await?;
            Ok(JsValue::UNDEFINED)
        })
    }

    pub fn eject_cdrom(&self) { if let Some(m) = self.inner.machine.borrow().as_ref() { m.eject_cdrom(); } }

    // --- keyboard, mouse, serial ---

    pub fn keyboard_send_scancodes(&self, codes: Vec<u8>) {
        if let Some(m) = self.inner.machine.borrow().as_ref() { m.send_scancodes(&codes); }
    }

    /// Keys pressed and released by their scancodes (src/browser/keyboard.js simulate_press)
    pub fn keyboard_send_keys(&self, codes: Vec<u32>) {
        let mut bytes = vec![];
        for &c in &codes {
            if c > 0xFF { bytes.push((c >> 8) as u8); }
            bytes.push(c as u8);
        }
        for &c in codes.iter().rev() {
            if c > 0xFF { bytes.push((c >> 8) as u8); }
            bytes.push(c as u8 | 0x80);
        }
        if let Some(m) = self.inner.machine.borrow().as_ref() { m.send_scancodes(&bytes); }
    }

    pub fn keyboard_send_text(&self, text: &str) {
        if let Some(m) = self.inner.machine.borrow_mut().as_mut() { m.send_text(text); }
    }

    pub fn keyboard_set_enabled(&self, enabled: bool) { self.inner.keyboard_enabled.set(enabled); }
    pub fn keyboard_set_status(&self, enabled: bool) { self.keyboard_set_enabled(enabled); }
    pub fn mouse_set_enabled(&self, enabled: bool) { self.inner.mouse_enabled.set(enabled); }
    pub fn mouse_set_status(&self, enabled: bool) { self.mouse_set_enabled(enabled); }

    pub fn lock_mouse(&self) {
        if let Some(c) = self.inner.screen.borrow().container.as_ref() {
            let _ = invoke(c, "requestPointerLock", &[]);
        }
    }

    pub fn serial0_send(&self, text: &str) {
        if let Some(m) = self.inner.machine.borrow().as_ref() { m.serial_send(text.as_bytes()); }
    }

    /// Bytes to a serial port (only the first one, COM1, is wired to the page here)
    pub fn serial_send_bytes(&self, serial: u32, data: Vec<u8>) {
        if serial == 0 {
            if let Some(m) = self.inner.machine.borrow().as_ref() { m.serial_send(&data); }
        }
    }

    // (the modem lines: the front end's UART keeps them as a line without a modem)
    pub fn serial_set_carrier_detect(&self, _serial: u32, _status: bool) {}
    pub fn serial_set_ring_indicator(&self, _serial: u32, _status: bool) {}
    pub fn serial_set_data_set_ready(&self, _serial: u32, _status: bool) {}
    pub fn serial_set_clear_to_send(&self, _serial: u32, _status: bool) {}
    pub fn set_serial_container_xtermjs(&self, _element: JsValue) {}
    pub fn set_virtio_console_container_xtermjs(&self, _element: JsValue) {}

    // --- the screen ---

    pub fn screen_set_scale(&self, x: f64, y: f64) {
        let mut s = self.inner.screen.borrow_mut();
        s.scale = (x, y);
        for element in [s.text.clone(), s.canvas.clone()].into_iter().flatten() {
            let style = get(&element, "style");
            set(&style, "transform", &format!("scale({}, {})", x, y).into());
            set(&style, "transformOrigin", &"top left".into());
        }
    }

    pub fn screen_go_fullscreen(&self) {
        let element = self.inner.screen.borrow().container.clone().unwrap_or_else(|| get(&get(&global(), "document"), "body"));
        let _ = invoke(&element, "requestFullscreen", &[]);
    }

    /// An image of the screen (the canvas, or the text drawn into one)
    pub fn screen_make_screenshot(&self) -> Result<JsValue, JsValue> {
        let image = construct("Image", &[])?;
        let s = self.inner.screen.borrow();
        let machine = self.inner.machine.borrow();
        let graphical = machine.as_ref().map_or(false, |m| m.screen_graphical());
        if let (true, Some(canvas)) = (graphical, s.canvas.as_ref()) {
            set(&image, "src", &invoke(canvas, "toDataURL", &[])?);
        }
        else {
            let rows = machine.as_ref().map(|m| m.screen_text()).unwrap_or_default();
            let canvas = invoke(&get(&global(), "document"), "createElement", &["canvas".into()])?;
            set(&canvas, "width", &num(8.0 * 80.0));
            set(&canvas, "height", &num(16.0 * rows.len() as f64));
            let c = invoke(&canvas, "getContext", &["2d".into()])?;
            set(&c, "fillStyle", &"#000".into());
            invoke(&c, "fillRect", &[num(0.0), num(0.0), num(640.0), num(16.0 * rows.len() as f64)])?;
            set(&c, "fillStyle", &"#ccc".into());
            set(&c, "font", &"14px monospace".into());
            for (k, row) in rows.iter().enumerate() {
                invoke(&c, "fillText", &[row.into(), num(0.0), num(16.0 * k as f64 + 13.0)])?;
            }
            set(&image, "src", &invoke(&canvas, "toDataURL", &[])?);
        }
        Ok(image)
    }

    /// Resolves when the text screen has `text` (a string, or a list of lines: each where it is on the screen, from
    /// the top or with { from_bottom })
    pub fn wait_until_vga_screen_contains(&self, text: JsValue, options: JsValue) -> Promise {
        let i = self.inner.clone();
        let timeout = get(&options, "timeout_msec").as_f64();
        let from_bottom = present(&get(&options, "from_bottom"));
        wasm_bindgen_futures::future_to_promise(async move {
            let t0 = js_sys::Date::now();
            loop {
                let screen = i.machine.borrow().as_ref().map(|m| m.screen_text()).unwrap_or_default();
                let found = if let Some(t) = text.as_string() {
                    screen.iter().any(|line| line.contains(&t))
                }
                else {
                    let lines: Vec<String> = Array::from(&text).iter().map(|l| l.as_string().unwrap_or_default()).collect();
                    let screen: Vec<String> = screen.iter().map(|l| l.trim_end().to_string()).collect();
                    let n = screen.len();
                    let rows: Vec<&String> = if from_bottom {
                        let mut s: Vec<&String> = screen.iter().rev().skip_while(|l| l.is_empty()).collect();
                        s.reverse();
                        s.into_iter().rev().take(lines.len()).collect::<Vec<_>>().into_iter().rev().collect()
                    } else { screen.iter().take(lines.len().min(n)).collect() };
                    rows.len() == lines.len() && rows.iter().zip(&lines).all(|(a, b)| a.starts_with(b.as_str()))
                };
                if found {
                    return Ok(JsValue::TRUE);
                }
                if timeout.map_or(false, |t| js_sys::Date::now() - t0 > t) {
                    return Ok(JsValue::FALSE);
                }
                sleep(100.0).await;
            }
        })
    }

    // --- memory and files ---

    /// `length` bytes of the guest's memory at `offset`
    pub fn read_memory(&self, offset: u32, length: u32) -> Result<Uint8Array, JsValue> {
        let machine = self.inner.machine.borrow();
        let m = machine.as_ref().ok_or("no machine")?;
        let base = m.core_call("guest_memory_offset", Array::new()).as_f64().unwrap_or(0.0) as u32;
        Ok(Uint8Array::new_with_byte_offset_and_length(&get(&m.core_memory(), "buffer"), base + offset, length).slice(0, length))
    }

    /// Bytes into the guest's memory at `offset`
    pub fn write_memory(&self, data: Vec<u8>, offset: u32) -> Result<(), JsValue> {
        let machine = self.inner.machine.borrow();
        let m = machine.as_ref().ok_or("no machine")?;
        let base = m.core_call("guest_memory_offset", Array::new()).as_f64().unwrap_or(0.0) as u32;
        Uint8Array::new_with_byte_offset_and_length(&get(&m.core_memory(), "buffer"), base + offset, data.len() as u32).copy_from(&data);
        Ok(())
    }

    /// A file into the 9p filesystem (the guest's /mnt)
    pub fn create_file(&self, file: String, data: JsValue) -> Promise {
        let ok = self.inner.machine.borrow().as_ref().map_or(false, |m| m.create_file(&file, &Uint8Array::new(&data).to_vec()));
        if ok { Promise::resolve(&JsValue::UNDEFINED) } else { Promise::reject(&JsValue::from(js_sys::Error::new("File not found"))) }
    }

    /// A file of the 9p filesystem (fetched from its baseurl first when it is still there)
    pub fn read_file(&self, file: String) -> Promise {
        let i = self.inner.clone();
        wasm_bindgen_futures::future_to_promise(async move {
            let load = i.machine.borrow().as_ref().ok_or("no machine")?.load_file(&file);
            JsFuture::from(load).await?;
            let data = i.machine.borrow().as_ref().ok_or("no machine")?.read_file(&file);
            data.map(JsValue::from).ok_or_else(|| js_sys::Error::new("File not found").into())
        })
    }
}

impl V86 {
    fn set_floppy(&self, drive: usize, file: JsValue) -> Promise {
        let i = self.inner.clone();
        wasm_bindgen_futures::future_to_promise(async move {
            let name = if drive == 0 { "fda" } else { "fdb" };
            let bytes = load(&i, &file, name, 0, 1).await?.ok_or_else(|| format!("{}: no image", name))?;
            let ok = i.machine.borrow().as_ref().ok_or("no machine")?.set_floppy(drive, &bytes.to_vec());
            if !ok {
                return Err(format!("{}: no floppy format fits {} bytes", name, bytes.length()).into());
            }
            Ok(JsValue::UNDEFINED)
        })
    }

    fn floppy(&self, drive: usize) -> JsValue {
        self.inner.machine.borrow().as_ref().and_then(|m| m.floppy_disk(drive)).map_or(JsValue::NULL, |d| Uint8Array::from(&d[..]).into())
    }
}

async fn sleep(ms: f64) {
    let p = Promise::new(&mut |resolve, _| { set_timeout(&resolve, ms); });
    let _ = JsFuture::from(p).await;
}

fn emit(i: &Inner, name: &str, value: &JsValue) {
    let listeners: Vec<Function> = i.listeners.borrow().iter().filter(|(n, _)| n == name).map(|(_, f)| f.clone()).collect();
    for f in listeners {
        if let Err(e) = f.call1(&JsValue::NULL, value) {
            console_error(&format!("v86: a listener of {}: {:?}", name, e));
        }
    }
}

/// A remote image for the machine: { url, size, use_parts, fixed_chunk_size } (the size from a HEAD request)
async fn remote(file: &JsValue) -> Result<JsValue, JsValue> {
    let url = get(file, "url").as_string().unwrap_or_default();
    let href = get(&construct("URL", &[url.clone().into(), get(&get(&global(), "location"), "href")])?, "href");
    let mut size = get(file, "size").as_f64().unwrap_or(0.0);
    if size == 0.0 {
        if present(&get(file, "use_parts")) {
            return Err(format!("{}: an image in parts needs its size", url).into());
        }
        let response = wait(invoke(&global(), "fetch", &[href.clone(), object(&[("method", "HEAD".into())])])?).await?;
        size = invoke(&get(&response, "headers"), "get", &["content-length".into()])?.as_string().and_then(|s| s.parse().ok()).unwrap_or(0.0);
        if !super::truthy(&get(&response, "ok")) || size == 0.0 {
            return Err(format!("{}: no size: give it as the image's size", url).into());
        }
    }
    Ok(object(&[("url", href), ("size", num(size)), ("use_parts", present(&get(file, "use_parts")).into()),
        ("fixed_chunk_size", num(get(file, "fixed_chunk_size").as_f64().unwrap_or(0.0)))]))
}

/// A file of the options: { buffer } (an ArrayBuffer or a File) or { url } (fetched, its progress reported)
async fn load(i: &Inner, file: &JsValue, name: &str, index: usize, count: usize) -> Result<Option<Uint8Array>, JsValue> {
    if !present(file) {
        return Ok(None);
    }
    let buffer = get(file, "buffer");
    if buffer.is_instance_of::<js_sys::ArrayBuffer>() {
        return Ok(Some(Uint8Array::new(&buffer)));
    }
    if present(&buffer) && get(&buffer, "arrayBuffer").is_function() {
        return Ok(Some(Uint8Array::new(&wait(invoke(&buffer, "arrayBuffer", &[])?).await?)));
    }
    let Some(url) = get(file, "url").as_string() else { return Ok(None) };
    if present(&get(file, "use_parts")) {
        return Err(format!("{}: images in parts are read remotely: only for hda, hdb and cdrom", name).into());
    }
    let response = wait(invoke(&global(), "fetch", &[url.clone().into()])?).await?;
    if !super::truthy(&get(&response, "ok")) {
        return Err(format!("{}: {}", url, get(&response, "status").as_f64().unwrap_or(0.0)).into());
    }
    let total = invoke(&get(&response, "headers"), "get", &["content-length".into()])?.as_string().and_then(|s| s.parse().ok())
        .or_else(|| get(file, "size").as_f64()).unwrap_or(0.0);
    let reader = invoke(&get(&response, "body"), "getReader", &[])?;
    let mut bytes = Vec::new();
    loop {
        let part = wait(invoke(&reader, "read", &[])?).await?;
        if super::truthy(&get(&part, "done")) {
            break;
        }
        bytes.extend(Uint8Array::new(&get(&part, "value")).to_vec());
        emit(i, "download-progress", &object(&[("file_index", num(index as f64)), ("file_count", num(count as f64)),
            ("file_name", url.clone().into()), ("lengthComputable", (total > 0.0).into()), ("total", num(total)),
            ("loaded", num(bytes.len() as f64))]));
    }
    Ok(Some(Uint8Array::from(&bytes[..])))
}

async fn init(i: &Rc<Inner>) -> Result<(), JsValue> {
    let o = i.options.clone();
    let names = ["bios", "vga_bios", "fda", "fdb", "hda", "hdb", "cdrom", "bzimage", "initrd", "multiboot"];
    let wanted: Vec<&str> = names.iter().copied().filter(|n| present(&get(&o, n))).collect();
    let count = wanted.len() + 1;
    let config: JsValue = Object::new().into();
    for (k, name) in wanted.iter().enumerate() {
        let file = get(&o, name);
        if present(&get(&file, "url")) && (present(&get(&file, "async")) || present(&get(&file, "use_parts")))
            && matches!(*name, "hda" | "hdb" | "cdrom")
        {
            set(&config, name, &remote(&file).await?);
            continue;
        }
        if let Some(bytes) = load(i, &file, name, k, count).await? {
            set(&config, name, &bytes);
        }
    }
    let initial_state = load(i, &get(&o, "initial_state"), "initial_state", wanted.len(), count).await?;
    let wasm_path = get(&o, "wasm_path").as_string().unwrap_or_else(|| "build/v86.wasm".into());
    let core = load(i, &object(&[("url", wasm_path.into())]), "wasm", wanted.len(), count).await?.ok_or("no core")?;

    let net = get(&o, "net_device");
    let relay = get(&net, "relay_url").as_string().or_else(|| get(&o, "network_relay_url").as_string());
    let wisp = relay.clone().filter(|r| r.starts_with("wisp://") || r.starts_with("wisps://"));
    let relay_socket = relay.clone().filter(|r| r.starts_with("ws://") || r.starts_with("wss://"));
    let fs = get(&o, "filesystem");
    let filesystem = if present(&get(&fs, "basefs")) || present(&get(&fs, "baseurl")) {
        object(&[("basefs", get(&fs, "basefs")), ("baseurl", get(&fs, "baseurl"))])
    } else { present(&fs).into() };
    for (k, v) in [
        ("memory_size", num(get(&o, "memory_size").as_f64().unwrap_or((64 << 20) as f64))),
        ("boot_order", get(&o, "boot_order")),
        ("cmdline", get(&o, "cmdline")),
        ("disable_jit", present(&get(&o, "disable_jit")).into()),
        ("filesystem", filesystem),
        ("net", relay.is_some().into()),
        ("net_relay", relay_socket.is_some().into()),
        ("wisp_url", wisp.map_or(JsValue::UNDEFINED, JsValue::from)),
        ("net_device", (if get(&net, "type").as_string().as_deref() == Some("virtio") { "virtio" } else { "ne2k" }).into()),
        ("virtio_console", present(&get(&o, "virtio_console")).into()),
        ("acpi", present(&get(&o, "acpi")).into()),
        ("cpu_cores", num(get(&o, "cpu_cores").as_f64().unwrap_or(1.0))),
        ("cpuid_level", get(&o, "cpuid_level")),
        // (a saved state has its kernel in memory)
        ("bzimage_initrd_from_filesystem", (present(&get(&o, "bzimage_initrd_from_filesystem")) && initial_state.is_none()).into()),
    ] {
        set(&config, k, &v);
    }
    let mut machine = Machine::create(core, config).await?;
    if let Some(state) = initial_state {
        machine.restore_js_state(&state.to_vec())?;
    }
    *i.machine.borrow_mut() = Some(machine);
    if let Some(url) = relay_socket {
        connect_relay(i, url);
    }
    setup_screen(i, &get(&get(&o, "screen"), "container"));
    setup_input(i);
    emit(i, "emulator-loaded", &JsValue::UNDEFINED);
    emit(i, "emulator-ready", &JsValue::UNDEFINED);
    if present(&get(&o, "autostart")) {
        run(i);
    }
    Ok(())
}

fn run(i: &Rc<Inner>) {
    if i.machine.borrow().is_none() || i.running.get() {
        return;
    }
    i.running.set(true);
    start_sound(i);
    if let Some(a) = i.audio.borrow().as_ref() {
        let _ = invoke(&a.context, "resume", &[]);
    }
    emit(i, "emulator-started", &JsValue::UNDEFINED);
    if i.timer.get() == 0.0 {
        run_slice(i);
    }
}

fn run_slice(i: &Rc<Inner>) {
    i.timer.set(0.0);
    if !i.running.get() || i.destroyed.get() {
        return;
    }
    let slice = i.slice.borrow().clone().unwrap();
    let (wait, serial, frames) = {
        // (busy: a CD-ROM being put in holds it; again a little later)
        let Ok(mut machine) = i.machine.try_borrow_mut() else {
            i.timer.set(set_timeout(&slice, 10.0));
            return;
        };
        let Some(m) = machine.as_mut() else { return };
        let wait = m.run_slice();
        (wait, m.take_serial(), m.take_net_frames())
    };
    for byte in serial {
        emit(i, "serial0-output-byte", &num(byte as f64));
    }
    for frame in frames {
        emit(i, "net0-send", &frame);
        if let Some(socket) = i.socket.borrow().as_ref() {
            if get(socket, "readyState").as_f64() == Some(1.0) {
                let _ = invoke(socket, "send", &[frame.into()]);
            }
            else if i.socket_queue.borrow().len() < 64 {
                i.socket_queue.borrow_mut().push(frame);
            }
        }
    }
    if wait > 0.0 {
        i.timer.set(set_timeout(&slice, wait.min(10.0)));
    }
    else if let Some(channel) = i.channel.borrow().as_ref() {
        i.timer.set(-1.0);
        let _ = invoke(&get(channel, "port2"), "postMessage", &[num(0.0)]);
    }
    else {
        i.timer.set(set_timeout(&slice, 0.0));
    }
}

fn connect_relay(i: &Rc<Inner>, url: String) {
    let Ok(socket) = construct("WebSocket", &[url.clone().into()]) else { return };
    set(&socket, "binaryType", &"arraybuffer".into());
    let weak = Rc::downgrade(i);
    set(&socket, "onopen", &closure(move |_| {
        let Some(i) = weak.upgrade() else { return };
        let queued: Vec<Uint8Array> = i.socket_queue.borrow_mut().drain(..).collect();
        if let Some(s) = i.socket.borrow().as_ref() {
            for f in queued { let _ = invoke(s, "send", &[f.into()]); }
        };
    }));
    let weak = Rc::downgrade(i);
    set(&socket, "onmessage", &closure(move |e| {
        let Some(i) = weak.upgrade() else { return };
        if let Some(m) = i.machine.borrow().as_ref() { m.net_receive(&Uint8Array::new(&get(&e, "data")).to_vec()); };
    }));
    let weak = Rc::downgrade(i);
    set(&socket, "onclose", &closure(move |_| {
        let Some(i) = weak.upgrade() else { return };
        if i.destroyed.get() { return; }
        let weak = Rc::downgrade(&i);
        let url = url.clone();
        let again = Closure::once_into_js(move || { if let Some(i) = weak.upgrade() { connect_relay(&i, url); } });
        set_timeout(&again.unchecked_into(), 10000.0);
    }));
    *i.socket.borrow_mut() = Some(socket);
}

// --- the screen ---

fn setup_screen(i: &Rc<Inner>, container: &JsValue) {
    if !present(container) {
        return;
    }
    let text = invoke(container, "querySelector", &["div".into()]).ok().filter(present);
    let canvas = invoke(container, "querySelector", &["canvas".into()]).ok().filter(present);
    let context = canvas.as_ref().and_then(|c| invoke(c, "getContext", &["2d".into()]).ok());
    set(&get(container, "style"), "display", &"block".into());
    {
        let mut s = i.screen.borrow_mut();
        s.container = Some(container.clone());
        s.text = text;
        s.canvas = canvas;
        s.context = context;
    }
    // drawn on each of the browser's frames
    let weak = Rc::downgrade(i);
    let draw: Rc<RefCell<Option<Function>>> = Rc::new(RefCell::new(None));
    let again = draw.clone();
    *draw.borrow_mut() = Some(closure(move |_| {
        let Some(i) = weak.upgrade() else { return };
        if i.destroyed.get() { return; }
        if let Some(f) = again.borrow().as_ref() {
            let request = invoke(&global(), "requestAnimationFrame", &[f.clone().into()]).ok().and_then(|x| x.as_f64()).unwrap_or(0.0);
            i.screen.borrow_mut().frame_request = request;
        }
        draw_screen(&i);
    }));
    let f = draw.borrow().clone().unwrap();
    let request = invoke(&global(), "requestAnimationFrame", &[f.into()]).ok().and_then(|x| x.as_f64()).unwrap_or(0.0);
    i.screen.borrow_mut().frame_request = request;
}

fn draw_screen(i: &Rc<Inner>) {
    let (graphical, width, height) = {
        let Ok(machine) = i.machine.try_borrow() else { return };
        let Some(m) = machine.as_ref() else { return };
        let size = m.screen_size();
        (m.screen_graphical(), size[0] as f64, size[1] as f64)
    };
    let size = [width, height, if graphical { 8.0 } else { 0.0 }];
    if size != i.screen.borrow().size {
        i.screen.borrow_mut().size = size;
        emit(i, "screen-set-size", &size.iter().map(|&x| num(x)).collect::<Array>());
    }
    let s = i.screen.borrow();
    if let Some(t) = &s.text { set(&get(t, "style"), "display", &(if graphical { "none" } else { "block" }).into()); }
    if let Some(c) = &s.canvas { set(&get(c, "style"), "display", &(if graphical { "block" } else { "none" }).into()); }
    if graphical {
        let (Some(canvas), Some(context)) = (s.canvas.clone(), s.context.clone()) else { return };
        drop(s);
        let frame = i.machine.try_borrow_mut().ok().and_then(|mut m| m.as_mut().map(|m| m.render_frame())).unwrap_or_default();
        if frame.is_empty() {
            return;
        }
        if get(&canvas, "width").as_f64() != Some(width) || get(&canvas, "height").as_f64() != Some(height) {
            set(&canvas, "width", &num(width));
            set(&canvas, "height", &num(height));
        }
        let pixels = js_sys::Uint8ClampedArray::from(&frame[..]);
        if let Ok(image) = construct("ImageData", &[pixels.into(), num(width), num(height)]) {
            let _ = invoke(&context, "putImageData", &[image, num(0.0), num(0.0)]);
        }
    }
    else if let Some(t) = s.text.clone() {
        drop(s);
        let text = i.machine.borrow().as_ref().map(|m| m.screen_text().join("\n")).unwrap_or_default();
        let mut s = i.screen.borrow_mut();
        if text != s.last_text {
            set(&t, "textContent", &text.clone().into());
            s.last_text = text;
        }
    }
}

// --- input ---

fn listen(i: &Rc<Inner>, target: &JsValue, kind: &str, f: Function, options: JsValue) {
    let _ = invoke(target, "addEventListener", &[kind.into(), f.clone().into(), options]);
    i.dom_listeners.borrow_mut().push((target.clone(), kind.to_string(), f));
}

fn setup_input(i: &Rc<Inner>) {
    let window = global();
    let document = get(&window, "document");
    if !present(&document) {
        return;
    }
    let typing = |e: &JsValue| {
        let target = get(e, "target");
        present(&target) && TYPING_TARGETS.contains(&get(&target, "nodeName").as_string().unwrap_or_default().as_str())
            && !invoke(&get(&target, "classList"), "contains", &["phone_keyboard".into()]).map_or(false, |x| x.as_bool() == Some(true))
    };
    for down in [true, false] {
        let weak = Rc::downgrade(i);
        listen(i, &window, if down { "keydown" } else { "keyup" }, closure(move |e| {
            let Some(i) = weak.upgrade() else { return };
            if !i.running.get() || !i.keyboard_enabled.get() || typing(&e) { return; }
            let code = get(&e, "code").as_string().unwrap_or_default();
            let handled = i.machine.try_borrow_mut().ok().map_or(false, |mut m| m.as_mut().map_or(false, |m| m.key_event(&code, down)));
            if handled { let _ = invoke(&e, "preventDefault", &[]); }
        }), JsValue::FALSE);
    }
    let weak = Rc::downgrade(i);
    listen(i, &window, "blur", closure(move |_| {
        if let Some(i) = weak.upgrade() { if let Ok(mut m) = i.machine.try_borrow_mut() { if let Some(m) = m.as_mut() { m.release_keys(); } } }
    }), JsValue::FALSE);
    let locked = |i: &Inner| {
        let container = i.screen.borrow().container.clone();
        container.map_or(false, |c| get(&get(&global(), "document"), "pointerLockElement") == c)
    };
    let weak = Rc::downgrade(i);
    listen(i, &document, "mousemove", closure(move |e| {
        let Some(i) = weak.upgrade() else { return };
        if !i.mouse_enabled.get() || !locked(&i) { return; }
        let (dx, dy) = (get(&e, "movementX").as_f64().unwrap_or(0.0), get(&e, "movementY").as_f64().unwrap_or(0.0));
        if let Ok(mut m) = i.machine.try_borrow_mut() { if let Some(m) = m.as_mut() { m.mouse_move(dx, -dy); } };
    }), JsValue::FALSE);
    for kind in ["mousedown", "mouseup"] {
        let weak = Rc::downgrade(i);
        listen(i, &document, kind, closure(move |e| {
            let Some(i) = weak.upgrade() else { return };
            if !i.mouse_enabled.get() || !locked(&i) { return; }
            let b = get(&e, "buttons").as_f64().unwrap_or(0.0) as u32;
            if let Some(m) = i.machine.borrow().as_ref() { m.mouse_buttons(b & 1 != 0, b & 4 != 0, b & 2 != 0); };
        }), JsValue::FALSE);
    }
    let weak = Rc::downgrade(i);
    listen(i, &document, "wheel", closure(move |e| {
        let Some(i) = weak.upgrade() else { return };
        if !i.mouse_enabled.get() || !locked(&i) { return; }
        let dy = get(&e, "deltaY").as_f64().unwrap_or(0.0);
        if let Some(m) = i.machine.borrow().as_ref() { m.mouse_wheel(-dy.signum(), 0.0); }
        let _ = invoke(&e, "preventDefault", &[]);
    }), object(&[("passive", JsValue::FALSE)]));
    if let Some(container) = i.screen.borrow().container.clone() {
        let weak = Rc::downgrade(i);
        listen(i, &container, "click", closure(move |_| {
            let Some(i) = weak.upgrade() else { return };
            let graphical = i.machine.borrow().as_ref().map_or(false, |m| m.screen_graphical());
            if i.mouse_enabled.get() && graphical {
                if let Some(c) = i.screen.borrow().container.as_ref() { let _ = invoke(c, "requestPointerLock", &[]); }
            }
        }), JsValue::FALSE);
    }
}

// --- sound ---

fn start_sound(i: &Rc<Inner>) {
    if i.audio.borrow().is_some() || present(&get(&i.options, "disable_speaker")) {
        return;
    }
    let make = || -> Result<Audio, JsValue> {
        let w = global();
        let name = if get(&w, "AudioContext").is_function() { "AudioContext" } else if get(&w, "webkitAudioContext").is_function() { "webkitAudioContext" } else { return Err("no audio".into()) };
        let context = construct(name, &[])?;
        let merger = invoke(&context, "createChannelMerger", &[num(2.0)])?;
        invoke(&merger, "connect", &[get(&context, "destination")])?;
        let dac = invoke(&context, "createChannelSplitter", &[num(2.0)])?;
        let mut gains = vec![];
        for channel in 0..2 {
            let treble = invoke(&context, "createBiquadFilter", &[])?;
            let bass = invoke(&context, "createBiquadFilter", &[])?;
            let master = invoke(&context, "createGain", &[])?;
            set(&treble, "type", &"highshelf".into());
            set(&get(&treble, "frequency"), "value", &num(2000.0));
            set(&bass, "type", &"lowshelf".into());
            set(&get(&bass, "frequency"), "value", &num(200.0));
            let dac_gain = invoke(&context, "createGain", &[])?;
            let speaker = invoke(&context, "createGain", &[])?;
            invoke(&dac, "connect", &[dac_gain.clone(), num(channel as f64)])?;
            invoke(&dac_gain, "connect", &[treble.clone()])?;
            invoke(&speaker, "connect", &[treble.clone()])?;
            invoke(&treble, "connect", &[bass.clone()])?;
            invoke(&bass, "connect", &[master.clone()])?;
            invoke(&master, "connect", &[merger.clone(), num(0.0), num(channel as f64)])?;
            gains.push([master, dac_gain, speaker, treble, bass]);
        }
        let beep = invoke(&context, "createGain", &[])?;
        set(&get(&beep, "gain"), "value", &num(0.0));
        invoke(&beep, "connect", &[gains[0][2].clone()])?;
        invoke(&beep, "connect", &[gains[1][2].clone()])?;
        let oscillator = invoke(&context, "createOscillator", &[])?;
        set(&oscillator, "type", &"square".into());
        invoke(&oscillator, "connect", &[beep.clone()])?;
        invoke(&oscillator, "start", &[])?;
        Ok(Audio { context, dac, gains, beep, oscillator, next_time: 0.0, tone: -1.0, mixer_state: vec![], timer: 0.0 })
    };
    let Ok(mut audio) = make() else { return };
    let weak = Rc::downgrade(i);
    let tick = closure(move |_| { if let Some(i) = weak.upgrade() { play_sound(&i); } });
    audio.timer = invoke(&global(), "setInterval", &[tick.into(), num(10.0)]).ok().and_then(|x| x.as_f64()).unwrap_or(0.0);
    *i.audio.borrow_mut() = Some(audio);
}

fn play_sound(i: &Rc<Inner>) {
    if !i.running.get() {
        return;
    }
    let (state, mixer) = {
        let Ok(machine) = i.machine.try_borrow() else { return };
        let Some(m) = machine.as_ref() else { return };
        (m.sound_state(), m.mixer_state())
    };
    let mut a = i.audio.borrow_mut();
    let Some(a) = a.as_mut() else { return };
    let now = get(&a.context, "currentTime").as_f64().unwrap_or(0.0);
    let set_at = |param: &JsValue, v: f64| { let _ = invoke(param, "setValueAtTime", &[num(v), num(now)]); };
    if mixer != a.mixer_state {
        for channel in 0..2 {
            for (k, node) in a.gains[channel].iter().enumerate() {
                if let Some(&v) = mixer.get(2 * k + channel) { set_at(&get(node, "gain"), v); }
            }
        }
        a.mixer_state = mixer;
    }
    let (tone, rate) = (state.first().copied().unwrap_or(0.0), state.get(2).copied().unwrap_or(0.0));
    if tone != a.tone {
        a.tone = tone;
        let frequency = get(&a.oscillator, "frequency");
        if tone > 0.0 { set_at(&frequency, tone.min(get(&frequency, "maxValue").as_f64().unwrap_or(24000.0))); }
        set_at(&get(&a.beep, "gain"), if tone > 0.0 { 0.25 } else { 0.0 });
    }
    // the SB16's samples, one buffer after another (at most 200 ms ahead)
    if a.next_time - now > 0.2 {
        return;
    }
    let samples = i.machine.try_borrow().ok().and_then(|m| m.as_ref().map(|m| m.dac_take()));
    let Some(samples) = samples else { return };
    let n = samples.length() / 2;
    if n == 0 || !(rate > 0.0) {
        return;
    }
    let start = a.next_time.max(now + 0.02);
    let buffer = invoke(&a.context, "createBuffer", &[num(2.0), num(n as f64), num(rate)]);
    if let Ok(buffer) = buffer {
        let _ = invoke(&buffer, "copyToChannel", &[samples.subarray(0, n).into(), num(0.0)]);
        let _ = invoke(&buffer, "copyToChannel", &[samples.subarray(n, 2 * n).into(), num(1.0)]);
        if let Ok(source) = invoke(&a.context, "createBufferSource", &[]) {
            set(&source, "buffer", &buffer);
            let _ = invoke(&source, "connect", &[a.dac.clone()]);
            let _ = invoke(&source, "start", &[num(start)]);
        }
    }
    a.next_time = start + n as f64 / rate;
}
