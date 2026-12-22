/* global MessageChannel */
// The V86 API (src/browser/starter.js) over the Rust front end (src/frontend, build/frontend/v86_front.js): what
// src/browser/main.js (index.html) uses of it, for index.html?engine=rust. The machine, its screen, its input and its
// devices are Rust; this file loads the files, runs the slices, passes the browser's events on and puts what the
// machine draws in the page.
//
// Sound: the PC speaker as a square wave and the SB16's samples, played with WebAudio (unless disable_speaker).
//
// Saved states of the JavaScript emulator (initial_state, restore_state) are restored too, for the devices
// src/frontend/src/js_state.rs knows (not yet: virtio devices, 9p, USB, HD audio, TPM).

import { SerialAdapterXtermJS } from "./serial.js";

/** @const */
const FRONT_END = "build/frontend/v86_front.js";
const TYPING_TARGETS = ["INPUT", "TEXTAREA", "SELECT"];

/**
 * (an import Closure Compiler leaves alone: the front end is wasm-bindgen's module)
 * @param {string} path
 * @return {!Promise<!Object>}
 */
const import_module = path => (new Function("p", "return import(p)"))(path);

/**
 * @constructor
 * @param {Object} options as V86's
 */
export function RustV86(options)
{
    this.options = options;
    this.listeners = new Map();
    this.machine = null;
    this.running = false;
    this.timer = 0;
    this.destroyed = false;
    this.mouse_enabled = true;
    this.screen_size = [0, 0, 0];
    this.scale = [1, 1];
    // (what main.js reads of the JavaScript emulator's internals: nothing of them is there)
    this.v86 = { cpu: { wm: { exports: { "profiler_is_enabled": () => false } }, devices: {} } };
    this.speaker_adapter = null;
    this.emulator_bus = { register: () => {}, send: () => {} };
    this.channel = new MessageChannel();
    this.channel.port1.onmessage = () => this.run_slice();
    this.init().catch(e => {
        console.error(e);
        this.emit("download-error", { file_name: String(e && e.message || e) });
    });
}

/**
 * @param {string} name
 * @param {*=} value
 */
RustV86.prototype.emit = function(name, value)
{
    for(const f of this.listeners.get(name) || []) f(value);
};

RustV86.prototype.add_listener = function(name, f)
{
    if(!this.listeners.has(name)) this.listeners.set(name, []);
    this.listeners.get(name).push(f);
};

RustV86.prototype.remove_listener = function(name, f)
{
    const list = this.listeners.get(name);
    if(list) this.listeners.set(name, list.filter(g => g !== f));
};

/**
 * A remote image's size: its HEAD request's Content-Length
 * @param {string} url
 * @return {!Promise<number>}
 */
RustV86.prototype.remote_size = async function(url)
{
    const response = await fetch(url, { method: "HEAD" });
    const size = +response.headers.get("content-length");
    if(!response.ok || !size) throw new Error(`${url}: no size (${response.status}): give it as the image's size`);
    return size;
};

/**
 * A file of the settings: { url } (fetched, its progress reported), { buffer } (an ArrayBuffer or a File)
 * @param {Object|undefined} file
 * @param {string} name
 * @param {number} index
 * @param {number} count
 * @return {!Promise<Uint8Array|undefined>}
 */
RustV86.prototype.load = async function(file, name, index, count)
{
    if(!file) return undefined;
    if(file.buffer instanceof ArrayBuffer) return new Uint8Array(file.buffer);
    if(file.buffer && typeof file.buffer.arrayBuffer === "function") return new Uint8Array(await file.buffer.arrayBuffer());
    if(!file.url) return undefined;
    if(file.use_parts) throw new Error(name + ": images in parts are read remotely: only for hda, hdb and cdrom");
    const response = await fetch(file.url);
    if(!response.ok) throw new Error(`${file.url}: ${response.status}`);
    const total = +response.headers.get("content-length") || file.size || 0;
    const reader = response.body.getReader();
    const parts = [];
    let loaded = 0;
    for(;;)
    {
        const { done, value } = await reader.read();
        if(done) break;
        parts.push(value);
        loaded += value.length;
        this.emit("download-progress", { file_index: index, file_count: count, file_name: file.url,
            lengthComputable: !!total, total, loaded });
    }
    const bytes = new Uint8Array(loaded);
    let at = 0;
    for(const part of parts) { bytes.set(part, at); at += part.length; }
    return bytes;
};

/**
 * A remote image for the front end: { url, size, use_parts, fixed_chunk_size }
 * @param {Object} file
 * @return {!Promise<Object>}
 */
RustV86.prototype.remote = async function(file)
{
    if(file.use_parts && !file.size) throw new Error(file.url + ": an image in parts needs its size");
    return { "url": new URL(file.url, location.href).href, "size": file.size || await this.remote_size(file.url),
        "use_parts": !!file.use_parts, "fixed_chunk_size": file.fixed_chunk_size || 0 };
};

RustV86.prototype.init = async function()
{
    const o = this.options;
    const front = await import_module(new URL(FRONT_END, location.href).href);
    await front["default"]();
    // (named in full: the compiled page, build/v86_all.js, renames the options' properties)
    const given = { "bios": o.bios, "vga_bios": o.vga_bios, "fda": o.fda, "fdb": o.fdb, "hda": o.hda, "hdb": o.hdb,
        "cdrom": o.cdrom, "bzimage": o.bzimage, "initrd": o.initrd, "multiboot": o.multiboot };
    const files = {};
    const wanted = Object.keys(given).filter(name => given[name]);
    for(let i = 0; i < wanted.length; i++)
    {
        const name = wanted[i];
        const file = given[name];
        if(file.url && (file.async || file.use_parts) && (name === "hda" || name === "hdb" || name === "cdrom"))
        {
            // read as the guest needs it, with range requests or the files of its parts (src/frontend/src/ide.rs;
            // src/buffer.js AsyncXHRBuffer, AsyncXHRPartfileBuffer)
            files[name] = await this.remote(file);
            continue;
        }
        files[name] = await this.load(file, name, i, wanted.length + 1);
        if(file.url && /\.zst$/.test(file.url))
        {
            // (decompressed by the front end, to this size: src/browser/starter.js)
            if(!file.size) throw new Error(file.url + ": a compressed image needs its size");
            files[name + "_zst_size"] = file.size;
        }
    }
    // (a state saved by the JavaScript emulator, as the site's profiles have: src/frontend/src/js_state.rs)
    const initial_state = o.initial_state ? await this.load(o.initial_state, "initial_state", wanted.length, wanted.length + 1) : undefined;
    // (x86_64 runs on the 64-bit core: v86*.wasm -> v64*.wasm beside it, as src/browser/starter.js)
    let wasm_path = o.wasm_path || "build/v86.wasm";
    // (the built page adds a version query: build/v86.wasm?<hash>)
    if(o.cpu_type === "x86_64") wasm_path = wasm_path.replace(/(^|\/)v86((?:-[\w-]+)?\.wasm)(\?.*)?$/, "$1v64$2$3");
    const core = await this.load({ url: wasm_path }, "wasm", wanted.length, wanted.length + 1);

    const net = o.net_device || {};
    const relay = net.relay_url || o.network_relay_url;
    // (a wisp server: the TCP connections as its streams, src/frontend/src/wisp.rs)
    const wisp = relay && /^wisps?:/.test(relay) ? relay : undefined;
    const relay_socket = relay && /^wss?:/.test(relay);
    this.machine = await front["Machine"]["create"](core, {
        "memory_size": o.memory_size || 64 << 20,
        "boot_order": o.boot_order,
        ...files,
        "cmdline": o.cmdline,
        "disable_jit": !!o.disable_jit,
        "filesystem": o.filesystem && (o.filesystem.basefs || o.filesystem.baseurl) ?
            { "basefs": o.filesystem.basefs, "baseurl": o.filesystem.baseurl } : !!o.filesystem,
        "net": !!relay,
        "net_relay": !!relay_socket,
        "wisp_url": wisp,
        "net_device": net.type === "virtio" ? "virtio" : "ne2k",
        "virtio_console": !!o.virtio_console,
        "acpi": !!o.acpi,
        "cpu_cores": o.cpu_cores || 1,
        "cpuid_level": o.cpuid_level,
        "cpu_type": o.cpu_type || "x86",
        // (a saved state has its kernel in memory)
        "bzimage_initrd_from_filesystem": !!o.bzimage_initrd_from_filesystem && !initial_state,
    });
    if(initial_state) this.machine["restore_js_state"](initial_state);
    if(relay_socket) this.connect_relay(relay);
    if(o.filesystem) this.fs9p = {};
    if(files.cdrom) this.v86.cpu.devices.cdrom = { has_disk: () => true, buffer: null };
    // (webgpu: "offscreen" for tests: src/frontend/src/gpu.rs)
    this.setup_screen(o.screen && o.screen.container, !!o.webgpu && front["GpuScreen"], o.webgpu === "offscreen");
    this.setup_input();
    this.emit("emulator-loaded");
    this.emit("emulator-ready");
    if(o.autostart) this.run();
};

/** @param {string} url */
RustV86.prototype.connect_relay = function(url)
{
    this.socket_queue = [];
    const socket = this.socket = new WebSocket(url);
    socket.binaryType = "arraybuffer";
    socket.onopen = () => { for(const f of this.socket_queue) socket.send(f); this.socket_queue = []; };
    socket.onmessage = e => this.machine && this.machine["net_receive"](new Uint8Array(e.data));
    socket.onclose = () => { if(!this.destroyed) setTimeout(() => this.connect_relay(url), 10000); };
};

RustV86.prototype.run_slice = function()
{
    this.timer = 0;
    if(!this.running || this.destroyed) return;
    const m = this.machine;
    const wait = m["run_slice"]();
    const serial = m["take_serial"]();
    if(serial.length)
    {
        for(const byte of serial) this.emit("serial0-output-byte", byte);
    }
    for(const frame of m["take_net_frames"]())
    {
        this.emit("net0-send", frame);
        if(this.socket)
        {
            if(this.socket.readyState === WebSocket.OPEN) this.socket.send(frame);
            else if(this.socket_queue.length < 64) this.socket_queue.push(frame);
        }
    }
    // (another slice at once after the browser's other work, or when the machine wants to run again)
    if(wait > 0) this.timer = setTimeout(() => this.run_slice(), Math.min(wait, 10));
    else { this.timer = -1; this.channel.port2.postMessage(0); }
};

// --- sound ---

/** (on the first run: browsers start audio only after the user did something, as the start button) */
/**
 * The SB16 mixer's graph (src/browser/speaker.js SpeakerMixer): per channel the DAC's and the PC speaker's volumes,
 * then the treble (2000 Hz high shelf), the bass (200 Hz low shelf) and the master volume
 * @param {!AudioContext} context
 */
function create_mixer(context)
{
    const merger = context.createChannelMerger(2);
    merger.connect(context.destination);
    const dac = context.createChannelSplitter(2);
    const mixer = { dac, dac_gain: [], speaker: [], treble: [], bass: [], master: [] };
    for(let channel = 0; channel < 2; channel++)
    {
        const treble = context.createBiquadFilter(), bass = context.createBiquadFilter(), master = context.createGain();
        treble.type = "highshelf";
        treble.frequency.value = 2000;
        bass.type = "lowshelf";
        bass.frequency.value = 200;
        const dac_gain = context.createGain(), speaker = context.createGain();
        dac.connect(dac_gain, channel);
        dac_gain.connect(treble);
        speaker.connect(treble);
        treble.connect(bass);
        bass.connect(master);
        master.connect(merger, 0, channel);
        mixer.dac_gain.push(dac_gain);
        mixer.speaker.push(speaker);
        mixer.treble.push(treble);
        mixer.bass.push(bass);
        mixer.master.push(master);
    }
    return mixer;
}

/** Machine.mixer_state's numbers (src/frontend/src/sound.rs) on the graph */
function apply_mixer(mixer, state, time)
{
    for(let channel = 0; channel < 2; channel++)
    {
        mixer.master[channel].gain.setValueAtTime(state[channel], time);
        mixer.dac_gain[channel].gain.setValueAtTime(state[2 + channel], time);
        mixer.speaker[channel].gain.setValueAtTime(state[4 + channel], time);
        mixer.treble[channel].gain.setValueAtTime(state[6 + channel], time);
        mixer.bass[channel].gain.setValueAtTime(state[8 + channel], time);
    }
}

RustV86.prototype.start_sound = function()
{
    const AudioContext = window.AudioContext || window["webkitAudioContext"];
    if(this.audio || this.options.disable_speaker || !AudioContext) return;
    const context = new AudioContext();
    const mixer = create_mixer(context);
    const beep = context.createGain();
    beep.gain.value = 0;
    beep.connect(mixer.speaker[0]);
    beep.connect(mixer.speaker[1]);
    const oscillator = context.createOscillator();
    oscillator.type = "square";
    oscillator.connect(beep);
    oscillator.start();
    this.audio = { context, mixer, beep, oscillator, next_time: 0, tone: -1, mixer_state: "" };
    this.audio_timer = setInterval(() => this.play_sound(), 10);
};

RustV86.prototype.play_sound = function()
{
    const a = this.audio, m = this.machine;
    if(!a || !m || !this.running) return;
    const [tone, , rate] = m["sound_state"]();
    const mixer_state = m["mixer_state"]();
    if(String(mixer_state) !== a.mixer_state)
    {
        a.mixer_state = String(mixer_state);
        apply_mixer(a.mixer, mixer_state, a.context.currentTime);
    }
    if(tone !== a.tone)
    {
        a.tone = tone;
        if(tone > 0) a.oscillator.frequency.setValueAtTime(Math.min(tone, a.oscillator.frequency.maxValue), a.context.currentTime);
        a.beep.gain.setValueAtTime(tone > 0 ? 0.25 : 0, a.context.currentTime);
    }
    // the SB16's samples, one buffer after another (at most 200 ms ahead)
    if(a.next_time - a.context.currentTime > 0.2) return;
    const samples = m["dac_take"]();
    const n = samples.length / 2;
    if(!n || !(rate > 0)) return;
    const buffer = a.context.createBuffer(2, n, rate);
    buffer.copyToChannel(samples.subarray(0, n), 0);
    buffer.copyToChannel(samples.subarray(n), 1);
    const source = a.context.createBufferSource();
    source.buffer = buffer;
    source.connect(a.mixer.dac);
    a.next_time = Math.max(a.next_time, a.context.currentTime + 0.02);
    source.start(a.next_time);
    a.next_time += n / rate;
};

RustV86.prototype.run = async function()
{
    if(!this.machine || this.running) return;
    this.running = true;
    this.start_sound();
    if(this.audio) this.audio.context.resume();
    this.emit("emulator-started");
    if(!this.timer) this.run_slice();
};

RustV86.prototype.stop = async function()
{
    if(!this.running) return;
    this.running = false;
    if(this.audio) this.audio.context.suspend();
    this.emit("emulator-stopped");
};

RustV86.prototype.is_running = function() { return this.running; };
RustV86.prototype.restart = function() { this.machine && this.machine["reset"](); };

RustV86.prototype.destroy = async function()
{
    this.running = false;
    this.destroyed = true;
    if(this.socket) this.socket.close();
    if(this.audio) { clearInterval(this.audio_timer); this.audio.context.close(); }
    for(const [target, type, f, opts] of this.dom_listeners || []) target.removeEventListener(type, f, opts);
    if(this.frame_request) cancelAnimationFrame(this.frame_request);
};

// --- the screen: the text in the container's first div, graphics in its canvas ---

/** @param {Element|undefined} container */
RustV86.prototype.setup_screen = function(container, gpu_screen, offscreen)
{
    this.container = container || null;
    if(!container) return;
    this.text_element = container.querySelector("div");
    this.canvas = container.querySelector("canvas");
    // (webgpu: the graphical screen drawn by WebGPU, src/frontend/src/gpu.rs; where it fails, the 2D canvas)
    if(gpu_screen && this.canvas)
    {
        this.context = null;
        gpu_screen["create"](this.canvas, !!offscreen).then(gpu => { this.gpu = gpu; this.emit("screen-webgpu", true); }, e => {
            console.warn("WebGPU not used: " + e);
            // (a canvas that has a WebGPU context gets no 2D one)
            const canvas = document.createElement("canvas");
            canvas.style.cssText = this.canvas.style.cssText;
            canvas.className = this.canvas.className;
            this.canvas.replaceWith(canvas);
            this.canvas = canvas;
            this.context = canvas.getContext("2d");
            this.machine && this.machine["screen_refresh"]();
            this.emit("screen-webgpu", false);
        });
    }
    else
    {
        this.context = this.canvas && this.canvas.getContext("2d");
    }
    container.style.display = "block";
    const draw = () => {
        this.frame_request = requestAnimationFrame(draw);
        this.draw();
    };
    this.frame_request = requestAnimationFrame(draw);
};

RustV86.prototype.draw = function()
{
    const m = this.machine;
    if(!m || !this.container) return;
    const graphical = m["screen_graphical"]();
    const [width, height] = m["screen_size"]();
    const size = [width, height, graphical ? 8 : 0];
    if(size.some((x, i) => x !== this.screen_size[i]))
    {
        this.screen_size = size;
        this.emit("screen-set-size", size);
    }
    // (back to graphics: the canvas drawn again whole, render_frame skips unchanged frames)
    if(graphical && !this.was_graphical) m["screen_refresh"]();
    this.was_graphical = graphical;
    if(this.text_element) this.text_element.style.display = graphical ? "none" : "block";
    if(this.canvas) this.canvas.style.display = graphical ? "block" : "none";
    if(graphical && this.gpu)
    {
        m["gpu_draw"](this.gpu, this.canvas);
    }
    else if(graphical && this.context)
    {
        const frame = m["render_frame"]();
        if(!frame.length) return;
        if(this.canvas.width !== width || this.canvas.height !== height) { this.canvas.width = width; this.canvas.height = height; }
        this.context.putImageData(new ImageData(new Uint8ClampedArray(frame.buffer, frame.byteOffset, frame.length), width, height), 0, 0);
    }
    else if(!graphical && this.text_element)
    {
        // (the rows only when the text screen changed)
        const version = m["screen_text_version"]();
        if(version === this.text_version) return;
        this.text_version = version;
        const text = m["screen_text"]().join("\n");
        if(text !== this.last_text) this.text_element.textContent = this.last_text = text;
    }
};

RustV86.prototype.screen_set_scale = function(x, y)
{
    this.scale = [x, y];
    for(const element of [this.text_element, this.canvas])
    {
        if(!element) continue;
        element.style.transform = `scale(${x}, ${y})`;
        element.style.transformOrigin = "top left";
    }
};

RustV86.prototype.screen_go_fullscreen = function()
{
    const element = this.container || document.body;
    if(element.requestFullscreen) element.requestFullscreen();
};

RustV86.prototype.screen_make_screenshot = function()
{
    const image = new Image();
    if(this.machine && this.machine["screen_graphical"]() && this.gpu)
    {
        // (a WebGPU canvas's picture is gone after it was shown: the frame drawn again on the CPU)
        this.machine["screen_refresh"]();
        const [width, height] = this.machine["screen_size"]();
        const frame = this.machine["render_frame"]();
        const canvas = document.createElement("canvas");
        canvas.width = width;
        canvas.height = height;
        if(frame.length) canvas.getContext("2d").putImageData(new ImageData(new Uint8ClampedArray(frame.buffer, frame.byteOffset, frame.length), width, height), 0, 0);
        image.src = canvas.toDataURL();
    }
    else if(this.machine && this.machine["screen_graphical"]() && this.canvas)
    {
        image.src = this.canvas.toDataURL();
    }
    else
    {
        const rows = this.machine ? this.machine["screen_text"]() : [];
        const canvas = document.createElement("canvas");
        canvas.width = 8 * 80;
        canvas.height = 16 * rows.length;
        const c = canvas.getContext("2d");
        c.fillStyle = "#000";
        c.fillRect(0, 0, canvas.width, canvas.height);
        c.fillStyle = "#ccc";
        c.font = "14px monospace";
        rows.forEach((row, i) => c.fillText(row, 0, 16 * i + 13));
        image.src = canvas.toDataURL();
    }
    return image;
};

// --- input ---

RustV86.prototype.listen = function(target, type, f, opts)
{
    target.addEventListener(type, f, opts);
    (this.dom_listeners = this.dom_listeners || []).push([target, type, f, opts]);
};

RustV86.prototype.setup_input = function()
{
    const typing = e => e.target && TYPING_TARGETS.includes(e.target.nodeName) && !e.target.classList.contains("phone_keyboard");
    const key = down => e => {
        if(!this.machine || !this.running || typing(e)) return;
        if(this.machine["key_event"](e.code, down)) e.preventDefault();
    };
    this.listen(window, "keydown", key(true), false);
    this.listen(window, "keyup", key(false), false);
    this.listen(window, "blur", () => this.machine && this.machine["release_keys"](), false);
    const locked = () => this.container && document.pointerLockElement === this.container;
    this.listen(document, "mousemove", e => {
        if(this.machine && this.mouse_enabled && locked()) this.machine["mouse_move"](e.movementX, -e.movementY);
    }, false);
    const buttons = e => {
        if(this.machine && this.mouse_enabled && locked()) this.machine["mouse_buttons"](!!(e.buttons & 1), !!(e.buttons & 4), !!(e.buttons & 2));
    };
    this.listen(document, "mousedown", buttons, false);
    this.listen(document, "mouseup", buttons, false);
    this.listen(document, "wheel", e => {
        if(this.machine && this.mouse_enabled && locked()) { this.machine["mouse_wheel"](-Math.sign(e.deltaY), 0); e.preventDefault(); }
    }, { passive: false });
    // phones' on-screen keyboards (Android): their keydown has no code (keyCode 229), the text comes as input
    // events on the page's phone_keyboard textarea, as src/browser/keyboard.js handles them
    this.listen(window, "input", e => {
        if(!this.machine || !this.running || typing(e) || !e.inputType) return;
        if(e.inputType === "insertText" && e.data) this.machine["send_text"](e.data);
        else if(e.inputType === "insertLineBreak") this.machine["send_text"]("\n");
        else if(e.inputType === "deleteContentBackward") this.machine["send_text"]("\b");
    }, false);
    // touch: a finger moved over the screen moves the mouse, a tap clicks (Android has no pointer lock; as
    // src/browser/mouse.js, plus the tap)
    if(this.container)
    {
        let touch = null;
        const point = e => e.changedTouches && e.changedTouches[e.changedTouches.length - 1];
        this.listen(this.container, "touchstart", e => {
            const t = point(e);
            if(t) touch = { x: t.clientX, y: t.clientY, start: Date.now(), moved: 0 };
        }, { passive: true });
        this.listen(this.container, "touchmove", e => {
            const t = point(e);
            if(!t || !touch || !this.machine || !this.mouse_enabled || !this.machine["screen_graphical"]()) return;
            const dx = t.clientX - touch.x, dy = t.clientY - touch.y;
            touch.x = t.clientX; touch.y = t.clientY; touch.moved += Math.abs(dx) + Math.abs(dy);
            this.machine["mouse_move"](dx, -dy);
            e.preventDefault();
        }, { passive: false });
        this.listen(this.container, "touchend", () => {
            if(touch && this.machine && this.mouse_enabled && this.machine["screen_graphical"]() &&
                touch.moved < 10 && Date.now() - touch.start < 300)
            {
                this.machine["mouse_buttons"](true, false, false);
                setTimeout(() => this.machine && this.machine["mouse_buttons"](false, false, false), 50);
            }
            touch = null;
        }, false);
    }
    if(this.container)
    {
        this.listen(this.container, "click", () => {
            if(this.mouse_enabled && this.machine && this.machine["screen_graphical"]()) this.lock_mouse();
        }, false);
    }
};

RustV86.prototype.lock_mouse = function()
{
    if(this.container && this.container.requestPointerLock) this.container.requestPointerLock();
};

RustV86.prototype.mouse_set_enabled = function(enabled) { this.mouse_enabled = enabled; };

RustV86.prototype.keyboard_send_scancodes = function(codes)
{
    this.machine && this.machine["send_scancodes"](new Uint8Array(codes));
};

RustV86.prototype.keyboard_send_text = function(text) { this.machine && this.machine["send_text"](text); };

RustV86.prototype.serial0_send = function(text)
{
    this.machine && this.machine["serial_send"](new TextEncoder().encode(text));
};

// --- state and files ---

RustV86.prototype.save_state = async function()
{
    let state;
    while(!(state = this.machine["save_state"]())) await new Promise(r => setTimeout(r, 0));
    return state.buffer.slice(state.byteOffset, state.byteOffset + state.length);
};

RustV86.prototype.restore_state = async function(state)
{
    while(this.machine["jit_busy"]()) await new Promise(r => setTimeout(r, 0));
    const bytes = new Uint8Array(state);
    // ("v86r": this front end's own state; else the JavaScript emulator's, maybe zstd-compressed)
    if(bytes[0] === 0x76 && bytes[1] === 0x38 && bytes[2] === 0x36 && bytes[3] === 0x72) this.machine["restore_state"](bytes);
    else this.machine["restore_js_state"](bytes);
};

RustV86.prototype.create_file = async function(file, data)
{
    if(!this.machine["create_file"](file, new Uint8Array(data))) throw new Error("File not found");
};

RustV86.prototype.read_file = async function(file)
{
    await this.machine["load_file"](file);
    const data = this.machine["read_file"](file);
    if(!data) throw new Error("File not found");
    return data;
};

RustV86.prototype.get_instruction_counter = function()
{
    // (the core's instruction_counter, src/rust/cpu/global_pointers.rs)
    return this.machine ? new Uint32Array(this.machine["core_memory"]().buffer, 664, 1)[0] : 0;
};

RustV86.prototype.get_instruction_stats = function() { return ""; };

// changing and ejecting disks at run time (src/frontend/src/floppy.rs, ide.rs)
for(const [drive, name] of ["fda", "fdb"].entries())
{
    RustV86.prototype["get_disk_" + name] = function()
    {
        const disk = this.machine && this.machine["floppy_disk"](drive);
        return disk || null;
    };
    RustV86.prototype["eject_" + name] = function() { if(this.machine) this.machine["eject_floppy"](drive); };
    RustV86.prototype["set_" + name] = async function(file)
    {
        const bytes = await this.load(file, name, 0, 1);
        if(!bytes) throw new Error(name + ": no image");
        if(!this.machine["set_floppy"](drive, bytes)) throw new Error(name + ": no floppy format fits " + bytes.length + " bytes");
    };
}
RustV86.prototype.eject_cdrom = function() { if(this.machine) this.machine["eject_cdrom"](); };
RustV86.prototype.set_cdrom = async function(file)
{
    if(file.url && (file.async || file.use_parts))
    {
        await this.machine["set_cdrom"](await this.remote(file));
        return;
    }
    const bytes = await this.load(file, "cdrom", 0, 1);
    if(!bytes) throw new Error("cdrom: no image");
    await this.machine["set_cdrom"](bytes);
};
/**
 * The serial console in xterm.js (src/browser/serial.js SerialAdapterXtermJS, as the JavaScript emulator's): its
 * bus is this emulator's events (serial0-output-byte) and serial0-input to COM1
 * @param {HTMLElement} element
 * @param {Function=} xterm_lib
 */
RustV86.prototype.set_serial_container_xtermjs = function(element, xterm_lib = window["Terminal"])
{
    if(this.serial_adapter && this.serial_adapter.destroy) this.serial_adapter.destroy();
    const bus = {
        register: (name, f, that) => this.add_listener(name, that ? f.bind(that) : f),
        send: (name, value) => {
            if(name === "serial0-input" && this.machine) this.machine["serial_send"](new Uint8Array([value]));
        },
    };
    this.serial_adapter = new SerialAdapterXtermJS(element, /** @type {?} */ (bus), xterm_lib);
    if(this.serial_adapter && this.serial_adapter.show) this.serial_adapter.show();
};
