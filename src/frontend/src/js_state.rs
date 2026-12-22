// A state saved by the JavaScript emulator (src/state.js save_state; the site's profiles boot from such states,
// .bin.zst) restored into the Rust front end's machine. The file: the core's 16-byte header (src/rust/state_file.rs),
// a JSON block (the state tree of src/cpu.js get_state, typed arrays as references to buffers) and the buffers; the
// whole file can be zstd-compressed. Every device the JavaScript emulator restores keeps its fields in the core's
// memory, so restoring is writing each saved value where the JavaScript emulator's set_state puts it (the offsets
// are those of the views in src/cpu.js, src/vga.js, src/ide.js, ...).

use super::{get, num, Core, Machine};
use js_sys::{Array, Reflect, Uint8Array};
use wasm_bindgen::prelude::*;

const ZSTD_MAGIC: u32 = 0xFD2FB528;
const HEADER: usize = 16;
const ZSTD_CHUNK: usize = 1 << 20;
/// src/vga.js
const VGA_LFB_ADDRESS: f64 = 0xE0000000u32 as f64;
const VGA_CORE_MEMORY: u32 = 72 + 4096;
const VGA_BANK_SIZE: u32 = 64 * 1024;
const VGA_PIXEL_BUFFER_SIZE: u32 = 8 * VGA_BANK_SIZE;
/// the display's events (src/vga.js VGA_EVENT_*): everything but SVGA_OFF and SVGA_SIZE, or the SVGA ones
const VGA_EVENTS_TEXT_OR_VGA: i32 = 1023;
const VGA_EVENTS_SVGA: i32 = 1 | 64 | 2048;
/// src/parallel.js
const NOT_LATCHED: f64 = 256.0;

/// The state tree and its buffers
struct Tree {
    buffers: Vec<(usize, usize)>,
    data: Vec<u8>,
}

impl Tree {
    /// v[i]
    fn at(&self, v: &JsValue, i: u32) -> JsValue { Reflect::get_u32(v, i).unwrap_or(JsValue::UNDEFINED) }
    /// v[i] as a number (booleans 0 or 1; missing: 0)
    fn n(&self, v: &JsValue, i: u32) -> f64 { value_number(&self.at(v, i)) }
    fn has(&self, v: &JsValue, i: u32) -> bool {
        let x = self.at(v, i);
        !x.is_undefined() && !x.is_null()
    }
    /// The bytes of a typed array reference ({ __state_type__, buffer_id })
    fn bytes(&self, v: &JsValue) -> Option<&[u8]> {
        let id = get(v, "buffer_id").as_f64()? as usize;
        let &(at, len) = self.buffers.get(id)?;
        self.data.get(at..at + len)
    }
    fn b(&self, v: &JsValue, i: u32) -> Option<&[u8]> { self.bytes(&self.at(v, i)) }
    fn u32s(&self, v: &JsValue, i: u32) -> Vec<u32> {
        self.b(v, i).map(|b| b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()).unwrap_or_default()
    }
    /// a list of numbers: a typed array's (as u32) or a plain list's
    fn nums(&self, v: &JsValue, i: u32) -> Vec<u32> {
        let x = self.at(v, i);
        if Array::is_array(&x) {
            return Array::from(&x).iter().map(|e| value_number(&e) as i64 as u32).collect();
        }
        self.u32s(v, i)
    }
}

fn value_number(x: &JsValue) -> f64 {
    if let Some(b) = x.as_bool() {
        return b as u32 as f64;
    }
    x.as_f64().unwrap_or(0.0)
}

impl Core {
    fn buffer(&self) -> js_sys::ArrayBuffer { self.memory.buffer().unchecked_into() }
    fn put(&self, at: u32, bytes: &[u8]) { Uint8Array::new_with_byte_offset_and_length(&self.buffer(), at, bytes.len() as u32).copy_from(bytes); }
    fn put_i32(&self, at: u32, v: f64) { self.put(at, &(v as i64 as i32).to_le_bytes()); }
    fn put_u16(&self, at: u32, v: f64) { self.put(at, &(v as i64 as u16).to_le_bytes()); }
    fn put_u8(&self, at: u32, v: f64) { self.put(at, &[v as i64 as u8]); }
    fn put_f64(&self, at: u32, v: f64) { self.put(at, &v.to_le_bytes()); }
    fn addr(&self, name: &str, args: &[JsValue]) -> u32 { self.call(name, args).as_f64().unwrap_or(0.0) as u32 }
    fn read_u32(&self, at: u32) -> u32 { js_sys::Uint32Array::new_with_byte_offset_and_length(&self.buffer(), at, 1).get_index(0) }

    /// `n` bytes of a zstd stream (src/state.js reads it so: the core keeps its context)
    fn zstd_take(&self, ctx: &JsValue, n: usize, out: &mut Vec<u8>) {
        let ptr = self.call("zstd_read", &[ctx.clone(), num(n as f64)]);
        let p = ptr.as_f64().unwrap_or(0.0) as u32;
        let at = out.len();
        out.resize(at + n, 0);
        Uint8Array::new_with_byte_offset_and_length(&self.buffer(), p, n as u32).copy_to(&mut out[at..]);
        self.call("zstd_read_free", &[ptr, num(n as f64)]);
    }

    /// A whole compressed state: the header first (its total length), then the rest in chunks
    fn zstd_state(&self, src: &[u8]) -> Result<Vec<u8>, String> {
        let ctx = self.call("zstd_create_ctx", &[num(src.len() as f64)]);
        let at = self.addr("zstd_get_src_ptr", &[ctx.clone()]);
        self.put(at, src);
        let mut out = Vec::new();
        self.zstd_take(&ctx, HEADER, &mut out);
        let total = i32::from_le_bytes([out[8], out[9], out[10], out[11]]);
        if total < HEADER as i32 {
            self.call("zstd_free_ctx", &[ctx]);
            return Err(format!("invalid length in the header: {}", total));
        }
        let mut left = total as usize - HEADER;
        out.reserve(left);
        while left > 0 {
            let n = left.min(ZSTD_CHUNK);
            self.zstd_take(&ctx, n, &mut out);
            left -= n;
        }
        self.call("zstd_free_ctx", &[ctx]);
        Ok(out)
    }
}

impl Machine {
    /// A JavaScript emulator's state into this machine (src/state.js restore_state, src/cpu.js set_state)
    fn restore_js(&mut self, state: &[u8]) -> Result<(), String> {
        let guard = self.core.borrow();
        let core = guard.as_ref().unwrap();
        if core.jit_in_flight.get() != 0 {
            return Err("the JIT has modules compiling (wait while jit_busy())".into());
        }
        let data = if state.len() >= 4 && u32::from_le_bytes([state[0], state[1], state[2], state[3]]) == ZSTD_MAGIC {
            core.zstd_state(state)?
        }
        else {
            state.to_vec()
        };
        // the header (the core checks it: src/rust/state_file.rs)
        if data.len() < HEADER {
            return Err(format!("Invalid length: {}", data.len()));
        }
        let header_at = core.addr("state_header_ptr", &[]);
        core.put(header_at, &data[..HEADER]);
        match core.addr("state_header_check", &[num(data.len() as f64), JsValue::TRUE]) {
            0 => {},
            1 => return Err(format!("Invalid length: {}", data.len())),
            2 => return Err("not a v86 state (its header)".into()),
            3 => return Err(format!("a state of version {} (this core reads {})",
                core.call("state_header_field", &[num(1.0)]).as_f64().unwrap_or(0.0), core.call("state_version", &[]).as_f64().unwrap_or(0.0))),
            _ => return Err("the length doesn't match the header".into()),
        }
        let info_len = core.call("state_header_field", &[num(3.0)]).as_f64().unwrap_or(0.0);
        if !super::truthy(&core.call("state_info_len_valid", &[num(info_len), num(data.len() as f64)])) {
            return Err(format!("Invalid info block length: {}", info_len));
        }
        let info_len = info_len as usize;
        let info = std::str::from_utf8(&data[HEADER..HEADER + info_len]).map_err(|_| "the info block is not text")?;
        let info = js_sys::JSON::parse(info).map_err(|_| "the info block is not JSON")?;
        let block_start = core.call("state_buffer_block_start", &[num(info_len as f64)]).as_f64().unwrap_or(0.0) as usize;
        let mut buffers = vec![];
        for b in Array::from(&get(&info, "buffer_infos")).iter() {
            let (offset, length) = (get(&b, "offset").as_f64().unwrap_or(0.0) as usize, get(&b, "length").as_f64().unwrap_or(0.0) as usize);
            if block_start + offset + length > data.len() {
                return Err("a buffer past the end of the state".into());
            }
            buffers.push((block_start + offset, length));
        }
        let s = get(&info, "state");
        let t = Tree { buffers, data };
        restore_cpu(core, &t, &s, self.sound_present)?;
        restore_virtio(core, &t, &s)?;
        if t.has(&s, 45) {
            restore_9p(core, &t, &t.at(&s, 45))?;
        }
        let svga = restore_vga(core, &t, &t.at(&s, 52), self.display.svga_memory);
        core.call("update_state_flags", &[]);
        core.call("full_clear_tlb", &[]);
        core.call("jit_clear_cache_js", &[]);
        core.network.borrow_mut().reset();
        drop(guard);

        // the screen from the restored registers: the display's events as a mode change makes them
        let regs = self.call("get_vga_regs_addr", &[]).as_f64().unwrap_or(0.0) as u32;
        self.core.borrow().as_ref().unwrap().put_i32(regs + 4 * 32, if svga { VGA_EVENTS_SVGA } else { VGA_EVENTS_TEXT_OR_VGA } as f64);
        self.serial.clear();
        self.keys_down.clear();
        self.mouse_pending = false;
        self.typing.clear();
        self.next_key = 0.0;
        if self.sound_present {
            self.sound.mixer = Default::default();
            self.drain_events();
        }
        self.complete_replot();
        self.complete_redraw();
        Ok(())
    }
}

/// The virtio devices of a state: its index in src/cpu.js's state, the kind (Core::virtio_find), the name
const VIRTIO: &[(u32, &str, &str)] = &[(82, "console", "virtio-console"), (83, "net", "virtio-net"), (84, "balloon", "virtio-balloon"),
    (97, "rng", "virtio-rng"), (98, "blk", "virtio-blk"), (99, "snd", "virtio-sound"), (100, "input", "virtio-input")];

/// The virtio devices (src/virtio_*.js set_state), after the memory: virtio-snd reads its queued periods from it
fn restore_virtio(core: &Core, t: &Tree, s: &JsValue) -> Result<(), String> {
    for &(i, kind, _) in VIRTIO {
        if !t.has(s, i) {
            continue;
        }
        let d = core.virtio_find(kind).ok_or("no such device")?;
        let dev = t.at(s, i);
        set_transport(core, t, d, &t.at(&dev, 0))?;
        match i {
            // rows, cols, ports
            82 => core.virtio_console_size(d, t.n(&dev, 2) as u32, t.n(&dev, 1) as u32),
            // num_pages, actual
            84 => {
                let counts = core.balloon_state(d);
                counts.set_index(0, t.n(&dev, 1) as i32);
                counts.set_index(1, t.n(&dev, 2) as i32);
            },
            // a writable image's bytes (SyncBuffer.get_state: its length and bytes)
            98 => {
                let b = t.at(&dev, 1);
                if let Some(bytes) = t.b(&b, 1) {
                    core.set_virtio_blk_image(bytes.to_vec());
                }
            },
            // the stream (params or null, prepared, running, started, played, the queued periods' heads), as the
            // core's virtio_snd_load takes it
            99 => {
                let params = t.at(&dev, 1);
                let mut w = vec![t.has(&dev, 1) as u32 as f64];
                w.extend((0..5).map(|k| t.n(&params, k)));
                w.extend([t.n(&dev, 2), t.n(&dev, 3), t.n(&dev, 4), t.n(&dev, 5)]);
                let heads = t.at(&dev, 6);
                if Array::is_array(&heads) {
                    w.extend(Array::from(&heads).iter().map(|x| value_number(&x)));
                }
                let bytes: Vec<u8> = w.iter().flat_map(|x| x.to_le_bytes()).collect();
                let at = core.addr("virtio_scratch", &[num(bytes.len() as f64)]);
                core.put(at, &bytes);
                core.call("virtio_snd_load", &[num(w.len() as f64)]);
            },
            // select, subsel, the pending events (flat triples)
            100 => {
                core.virtio_input_select(d, t.n(&dev, 1) as u8, t.n(&dev, 2) as u8);
                let flat = t.at(&dev, 3);
                let mut events: Vec<i32> = if Array::is_array(&flat) {
                    Array::from(&flat).iter().map(|x| value_number(&x) as i64 as i32).collect()
                }
                else {
                    vec![]
                };
                events.truncate(events.len() / 3 * 3);
                let bytes: Vec<u8> = events.iter().flat_map(|x| x.to_le_bytes()).collect();
                let at = core.addr("virtio_scratch", &[num(bytes.len() as f64)]);
                core.put(at, &bytes);
                core.call("virtio_input_load", &[num(d as f64), num((events.len() / 3) as f64)]);
            },
            _ => {},
        }
    }
    Ok(())
}

/// src/virtio.js VirtIO.get_state (ten fields, then the queues) on the core's transport `d`
fn set_transport(core: &Core, t: &Tree, d: i32, v: &JsValue) -> Result<(), String> {
    let length = Array::from(v).length();
    let queues: Vec<[f64; 10]> = (10..length).map(|k| {
        let q = t.at(v, k);
        std::array::from_fn(|j| t.n(&q, j as u32))
    }).collect();
    core.virtio_set_transport(d, [t.n(v, 0), t.n(v, 1)], &t.u32s(v, 2), &t.u32s(v, 3),
        [t.n(v, 4), t.n(v, 5), t.n(v, 6), t.n(v, 7), t.n(v, 8), t.n(v, 9)], &queues)
}

/// virtio-9p and its filesystem (lib/9p.js Virtio9p.set_state, lib/filesystem.js FS.set_state and Inode.set_state):
/// the transport, the protocol's version, msize, reply and fids, every inode (its directory entries, sha256 or symlink
/// and lock regions), the qid counter, the files' contents (those still at baseurl are fetched when read)
fn restore_9p(core: &Core, t: &Tree, p: &JsValue) -> Result<(), String> {
    let Some((fs, dev, d)) = core.fs9p.borrow().as_ref().map(|f| (f.fs as f64, f.dev as f64, f.virtio)) else {
        return Err("the state has a virtio-9p device and this machine has none (start it with filesystem)".into());
    };
    let text = |v: JsValue| v.as_string().unwrap_or_default().into_bytes();
    let p9_input = |bytes: &[u8]| {
        let at = core.addr("p9_in", &[num(bytes.len() as f64)]);
        core.put(at, bytes);
    };
    let fs_str = |slot: f64, bytes: &[u8]| {
        let at = core.addr("fs9p_str", &[num(slot), num(bytes.len() as f64)]);
        core.put(at, bytes);
    };
    let f = t.at(p, 9);
    if Array::from(&f).length() > 5 {
        return Err("the state's 9p filesystem has mounts, which this front end does not have".into());
    }
    set_transport(core, t, d, &t.at(p, 2))?;
    let version = text(t.at(p, 3));
    p9_input(&version);
    core.call("p9_version", &[num(dev), JsValue::TRUE, num(version.len() as f64)]);
    core.call("p9_set", &[num(dev), num(1.0), num(t.n(p, 4))]);
    core.call("p9_set", &[num(dev), num(0.0), num(t.n(p, 5))]);
    let reply = t.b(p, 6).unwrap_or(&[]).to_vec();
    core.call("p9_set_reply_length", &[num(dev), num(reply.len() as f64)]);
    core.put(core.addr("p9_reply", &[num(dev)]), &reply);
    core.call("p9_set", &[num(dev), num(2.0), num(t.n(p, 7))]);
    core.call("p9_clear_fids", &[num(dev)]);
    let fids = t.at(p, 8);
    for fid in 0..Array::from(&fids).length() {
        if !t.has(&fids, fid) {
            continue;
        }
        let x = t.at(&fids, fid);
        p9_input(&text(t.at(&x, 3)));
        core.call("p9_set_fid", &[num(dev), num(fid as f64), num(t.n(&x, 0)), num(t.n(&x, 1)), num(t.n(&x, 2))]);
    }

    // the inodes
    core.call("fs9p_clear", &[num(fs)]);
    let set = |id: f64, field: u32, v: &JsValue| {
        let value = if v.is_undefined() || v.is_null() { -1.0 } else { value_number(v) };
        core.call("fs9p_set", &[num(fs), num(id), num(field as f64), num(value)]);
    };
    for inode in Array::from(&t.at(&f, 0)).iter() {
        let id = core.call("fs9p_push_blank", &[num(fs)]).as_f64().unwrap_or(0.0);
        let mode = t.n(&inode, 0);
        set(id, 10, &num(mode));
        let what = t.at(&inode, 1);
        match mode as i32 & 0xF000 {
            // the directory's entries: [name, id] pairs
            0x4000 => {
                let mut bytes = vec![];
                for e in Array::from(&what).iter() {
                    let name = e.dyn_ref::<Array>().map(|a| a.get(0)).unwrap_or_default();
                    let name = name.as_string().unwrap_or_else(|| value_number(&name).to_string()).into_bytes();
                    bytes.extend_from_slice(&t.n(&e, 1).to_le_bytes());
                    bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
                    bytes.extend_from_slice(&name);
                }
                fs_str(0.0, &bytes);
                core.call("fs9p_set_dir", &[num(fs), num(id)]);
            },
            0x8000 => {
                fs_str(0.0, &text(what));
                core.call("fs9p_set_str", &[num(fs), num(id), num(1.0), JsValue::FALSE]);
            },
            0xA000 => {
                fs_str(0.0, &text(what));
                core.call("fs9p_set_str", &[num(fs), num(id), num(0.0), JsValue::FALSE]);
            },
            0xC000 => {
                set(id, 9, &t.at(&what, 0));
                set(id, 8, &t.at(&what, 1));
            },
            _ => {},
        }
        // status, size, uid, gid, fid, ctime, atime, mtime (fields 0-7)
        for k in 0..8 {
            set(id, k, &t.at(&inode, 3 + k));
        }
        set(id, 11, &num(((mode as i64 & 0xF000) >> 8) as f64));
        set(id, 12, &t.at(&inode, 11));
        set(id, 13, &t.at(&inode, 12));
        set(id, 14, &t.at(&inode, 13));
        // the lock regions: [type, start, length (0: to the end), proc_id, client_id]
        let locks = t.at(&inode, 2);
        if Array::from(&locks).length() > 0 {
            let list = core.call("fs_lock_new", &[]).as_f64().unwrap_or(-1.0);
            for l in Array::from(&locks).iter() {
                let client = text(t.at(&l, 4));
                core.put(core.addr("fs_lock_client", &[num(client.len() as f64)]), &client);
                let length = if t.n(&l, 2) == 0.0 { f64::INFINITY } else { t.n(&l, 2) };
                core.call("fs_lock_push", &[num(list), num(t.n(&l, 0)), num(t.n(&l, 1)), num(length), num(t.n(&l, 3))]);
            }
            set(id, 15, &num(list));
        }
        else {
            set(id, 15, &num(-1.0));
        }
    }
    let counter = core.call("fs9p_counter", &[num(fs)]);
    core.call("fs9p_counter_set", &[counter, num(t.n(&f, 1))]);
    let mut files = std::collections::HashMap::new();
    for e in Array::from(&t.at(&f, 2)).iter() {
        let key = t.at(&e, 0);
        let id = key.as_string().and_then(|k| k.parse::<f64>().ok()).unwrap_or_else(|| value_number(&key));
        files.insert(id as u64, t.b(&e, 1).unwrap_or(&[]).to_vec());
    }
    core.call("fs9p_set_sizes", &[num(fs), num(t.n(&f, 3)), num(t.n(&f, 4))]);
    let mut f9 = core.fs9p.borrow_mut();
    let f9 = f9.as_mut().unwrap();
    f9.data = files;
    f9.waiting.clear();
    core.call("virtio_host_drop_held", &[]);
    Ok(())
}

/// src/cpu.js set_state: the registers, the memory, and the devices in its order
fn restore_cpu(core: &Core, t: &Tree, s: &JsValue, sound: bool) -> Result<(), String> {
    // the devices this front end has no restore for yet
    for (i, name) in [(95, "USB"), (96, "HD audio"), (101, "TPM")] {
        if t.has(s, i) {
            return Err(format!("the state has a {} device, which this front end cannot restore from a JavaScript state yet", name));
        }
    }
    for &(i, kind, name) in VIRTIO {
        if t.has(s, i) && core.virtio_find(kind).is_none() {
            return Err(format!("the state has a {} device and this machine has none (start it with one)", name));
        }
    }
    if t.has(s, 45) && core.fs9p.borrow().is_none() {
        return Err("the state has a virtio-9p device and this machine has none (start it with filesystem)".into());
    }
    let memory_size = core.read_u32(812);
    let state_size = t.n(s, 0) as u32;
    if state_size > memory_size {
        return Err(format!("the state's memory is {} MB, this machine's {} MB (memory_size)", state_size >> 20, memory_size >> 20));
    }
    if state_size != memory_size {
        // (a smaller one: the guest sees the state's size, as src/cpu.js set_state)
        super::console_error(&format!("Note: Memory size mismatch. we={} state={}", memory_size, state_size));
        core.put_i32(812, state_size as f64);
    }
    let seg = t.b(s, 1).ok_or("no segments in the state")?;
    if seg.len() == 16 {
        core.put(724, &seg[..8]);
        core.put(512, &seg[8..]);
    }
    else {
        core.put(724, seg);
        core.put(512, &[0x80 | 3 << 5 | 0x10 | 0x02; 8]);
        core.put_u8(512 + 1, (0x80 | 3 << 5 | 0x10 | 0x08 | 0x02) as f64);
    }
    for (i, at) in [(2, 736), (3, 768), (10, 580), (39, 64), (40, 668), (41, 684), (66, 1536), (67, 1152)] {
        core.put(at, t.b(s, i).ok_or(format!("no state[{}]", i))?);
    }
    for (i, at) in [(4, 800), (5, 568), (6, 564), (7, 576), (8, 572), (13, 804), (16, 808), (18, 620), (19, 624), (22, 636), (23, 644), (24, 640),
        (25, 648), (26, 120), (27, 100), (28, 104), (30, 96), (37, 556), (38, 560), (64, 1128), (71, 1048), (72, 1052), (73, 1056), (74, 1060), (75, 1044)]
    {
        core.put_i32(at, t.n(s, i));
    }
    core.put_u8(612, t.n(s, 11));
    core.put_u8(616, t.n(s, 17));
    core.put_u8(816, t.n(s, 68));
    core.put_u8(1032, t.n(s, 69));
    core.put_u16(1036, t.n(s, 70));
    if let Some(b) = t.b(s, 42) {
        core.put(968, b);
    }
    core.put(1288, &[6, 4, 7, 0, 6, 4, 7, 0]);
    if let Some(b) = t.b(s, 93) {
        core.put(1288, b);
    }
    core.put(1280, &[0; 8]);
    if let Some(b) = t.b(s, 92) {
        core.put(1280, b);
    }
    core.put(1344, &[0; 192]);
    if let Some(b) = t.b(s, 94) {
        core.put(1344, b);
    }
    // (xcr0 of states saved before it was part of the state)
    if core.read_u32(1344 + 4 * 46) & 1 == 0 {
        core.put_i32(1344 + 4 * 46, 1.0);
    }
    for (i, at) in [(86, 112), (87, 1040), (88, 824)] {
        if let Some(b) = t.b(s, i) {
            core.put(at, b);
        }
    }
    let tsc = t.u32s(s, 43);
    if tsc.len() >= 2 {
        core.call("set_tsc", &[num(tsc[0] as f64), num(tsc[1] as f64)]);
    }

    // the interrupt controllers
    if let Some(b) = t.b(s, 46) {
        core.put(core.addr("get_apic_addr", &[]), b);
    }
    else if t.has(s, 46) {
        // (an older v86's state: the APIC as a list of its fields; as src/cpu.js set_state_apic)
        let a = t.at(s, 46);
        let at = core.addr("get_apic_addr", &[]);
        for (k, i) in [(0, 0), (1, 1), (2, 2), (3, 3), (4, 4), (8, 6), (9, 7), (10, 8), (11, 9), (12, 10), (13, 11), (14, 12), (15, 13),
            (40, 17), (41, 18), (42, 19), (43, 20), (44, 21)]
        {
            core.put_i32(at + 4 * k, t.n(&a, i));
        }
        // (irr and isr both from [15], tmr from [16]: as src/cpu.js)
        for (k, i) in [(16, 15), (24, 15), (32, 16)] {
            for (j, v) in t.nums(&a, i).iter().take(8).enumerate() {
                core.put_i32(at + 4 * (k + j as u32), *v as f64);
            }
        }
        let thermal = t.n(&a, 22);
        core.put_i32(at + 4 * 45, if thermal != 0.0 { thermal } else { (1 << 16) as f64 });
    }
    if let Some(b) = t.b(s, 63) {
        core.put(core.addr("get_ioapic_addr", &[]), b);
    }
    else if t.has(s, 63) {
        // (an older v86's state: the I/O APIC as a list; as src/cpu.js set_state_ioapic)
        let a = t.at(s, 63);
        let at = core.addr("get_ioapic_addr", &[]);
        for (k, i) in [(0, 0), (24, 1)] {
            for (j, v) in t.nums(&a, i).iter().take(24).enumerate() {
                core.put_i32(at + 4 * (k + j as u32), *v as f64);
            }
        }
        for (k, i) in [(48, 2), (49, 3), (50, 4), (51, 5)] {
            core.put_i32(at + 4 * k, t.n(&a, i));
        }
    }

    // RTC (src/rtc.js)
    let rtc = t.at(s, 47);
    if !rtc.is_undefined() && !rtc.is_null() {
        let at = core.addr("get_rtc_addr", &[]);
        core.put_u8(at + 176, t.n(&rtc, 0));
        if let Some(b) = t.b(&rtc, 1) {
            core.put(at + 48, b);
        }
        for (k, i) in [2, 3, 4, 5, 7, 13].into_iter().enumerate() {
            core.put_f64(at + 8 * k as u32, t.n(&rtc, i));
        }
        for (k, i) in [(5, 6), (1, 8), (2, 9), (3, 10), (4, 11), (6, 12), (7, 14)] {
            core.put_u8(at + 176 + k, t.n(&rtc, i));
        }
        core.call("timers_changed", &[]);
    }
    // DMA (src/dma.js)
    let dma = t.at(s, 49);
    if !dma.is_undefined() && !dma.is_null() {
        let at = core.addr("get_dma_addr", &[]);
        for (i, offset) in [(0, 64), (1, 72), (2, 0), (3, 16), (4, 32), (5, 48), (6, 80), (7, 88)] {
            if let Some(b) = t.b(&dma, i) {
                core.put(at + offset, b);
            }
        }
        core.put_u8(at + 96, t.n(&dma, 8));
    }
    // ACPI (src/acpi.js), when this machine has it
    let acpi = t.at(s, 50);
    if !acpi.is_undefined() && !acpi.is_null() && core.read_u32(552) & 0xFF != 0 {
        let at = core.addr("get_acpi_addr", &[]);
        for i in 0..3 {
            core.put_i32(at + 16 + 4 * i, t.n(&acpi, i));
        }
        if let Some(b) = t.b(&acpi, 3) {
            core.put(at + 36, b);
        }
    }
    restore_ps2(core, t, &t.at(s, 53));
    for (com, i) in [(0, 54), (1, 79), (2, 80), (3, 81)] {
        let uart = t.at(s, i);
        if uart.is_undefined() || uart.is_null() {
            continue;
        }
        let at = core.addr("get_uart_addr", &[num(com as f64)]);
        for r in 0..11 {
            core.put_i32(at + 4 * r, t.n(&uart, r));
        }
    }
    restore_fdc(core, t, &t.at(s, 55));
    let ide = t.at(s, 85);
    if t.has(s, 56) || t.has(s, 57) {
        // (an older v86's state: only the primary channel, in today's channel format; state[56] when its master was
        // the CD drive, state[57] a hard disk. As src/cpu.js: that drive becomes the primary master)
        let cd = t.has(s, 56);
        {
            let mut drives = core.ide_drives.borrow_mut();
            let found = (0..2).flat_map(|c| (0..2).map(move |d| (c, d))).find(|&(c, d)| drives[c][d].image.is_some() && drives[c][d].is_cd == cd);
            if let Some((c, d)) = found {
                if (c, d) != (0, 0) {
                    let image = drives[c][d].image.take();
                    drives[0][0].image = image;
                    drives[0][0].is_cd = cd;
                }
            }
        }
        restore_ide_channel(core, t, 0, &t.at(s, if cd { 56 } else { 57 }));
    }
    else if !ide.is_undefined() && !ide.is_null() {
        for channel in 0..2 {
            restore_ide_channel(core, t, channel, &t.at(&ide, channel));
        }
    }
    restore_pci(core, t, &t.at(s, 48));
    // PIT (src/pit.js)
    let pit = t.at(s, 58);
    if !pit.is_undefined() && !pit.is_null() {
        let at = core.addr("get_pit_addr", &[]);
        for (i, offset) in [(0, 42), (1, 46), (2, 50), (3, 54), (4, 58), (5, 30), (6, 36), (7, 0), (8, 24)] {
            if let Some(b) = t.b(&pit, i) {
                core.put(at + offset, b);
            }
        }
        core.call("timers_changed", &[]);
    }
    // NE2000 (src/ne2k.js): its registers (the MAC address and the buffer are this machine's, as there by default)
    let ne2k = t.at(s, 59);
    if !ne2k.is_undefined() && !ne2k.is_null() && core.network.borrow().has_ne2k() {
        let at = core.addr("get_ne2k_addr", &[]);
        for i in 0..15 {
            core.put_i32(at + 4 * i, t.n(&ne2k, i));
        }
    }
    // PIC (src/cpu.js set_state_pic)
    let pic = t.at(s, 60);
    if !pic.is_undefined() && !pic.is_null() {
        let slave = t.at(&pic, 5);
        for (state, name) in [(&pic, "get_pic_addr_master"), (&slave, "get_pic_addr_slave")] {
            let at = core.addr(name, &[]);
            for i in [0, 1, 2, 3, 4, 6, 7, 8, 9, 10, 11, 12] {
                core.put_u8(at + i, t.n(state, i));
            }
        }
    }
    if sound {
        restore_sb16(core, t, &t.at(s, 61));
    }
    // vmware's mouse and the parallel ports
    let vmware = t.at(s, 89);
    if !vmware.is_undefined() && !vmware.is_null() {
        core.call("vmware_set_state", &[JsValue::from_bool(t.n(&vmware, 0) != 0.0), JsValue::from_bool(t.n(&vmware, 1) != 0.0)]);
    }
    for (lpt, i) in [(0, 90), (1, 91)] {
        let p = t.at(s, i);
        if p.is_undefined() || p.is_null() {
            continue;
        }
        let at = core.addr("get_lpt_addr", &[num(lpt as f64)]);
        core.put_i32(at + 12, t.n(&p, 0));
        core.put_i32(at + 16, t.n(&p, 1));
        core.put_i32(at + 20, t.n(&p, 2));
        core.put_i32(at + 24, if t.has(&p, 3) { t.n(&p, 3) } else { NOT_LATCHED });
    }
    // the selected fw_cfg item (read again from its start)
    if let Some(item) = t.b(s, 62) {
        let at = core.addr("fw_cfg_select", &[num(item.len() as f64)]);
        core.put(at, item);
    }

    // the memory: the pages of the bitmap, packed
    let bitmap = t.b(s, 78).ok_or("no memory bitmap in the state")?;
    let packed = t.b(s, 77).ok_or("no memory in the state")?;
    core.call("zero_memory", &[num(0.0), num(memory_size as f64)]);
    let base = core.addr("guest_memory_offset", &[]);
    let mut packed_page = 0usize;
    for page in 0..(memory_size >> 12) as usize {
        if bitmap.get(page >> 3).is_some_and(|b| b >> (page & 7) & 1 != 0) {
            let from = packed_page << 12;
            let bytes = packed.get(from..from + 4096).ok_or("the packed memory is shorter than its bitmap")?;
            core.put(base + (page << 12) as u32, bytes);
            packed_page += 1;
        }
    }
    Ok(())
}

/// PS/2 (src/ps2.js set_state)
fn restore_ps2(core: &Core, t: &Tree, p: &JsValue) {
    if p.is_undefined() || p.is_null() {
        return;
    }
    let at = core.addr("get_ps2_addr", &[]);
    core.put_f64(at, t.n(p, 3));
    core.put_f64(at + 8, t.n(p, 4));
    // [field, state index]
    for (f, i) in [(0, 0), (1, 1), (2, 2), (3, 5), (4, 6), (5, 7), (6, 8), (7, 9), (8, 10), (9, 11), (10, 12), (11, 13), (12, 15), (13, 16),
        (14, 17), (15, 18), (16, 20), (17, 21), (18, 22), (19, 23), (20, 24), (21, 25), (22, 26), (23, 27)]
    {
        core.put_i32(at + 16 + 4 * f, t.n(p, i));
    }
    core.call("ps2_state_restored", &[]);
}

/// The floppy controller and its drives (src/floppy.js set_state)
fn restore_fdc(core: &Core, t: &Tree, f: &JsValue) {
    if f.is_undefined() || f.is_null() || !t.has(f, 19) {
        return;
    }
    let at = core.addr("get_fdc_addr", &[]);
    // the 32-bit fields: [field, state index]
    for (k, i) in [(0, 19), (1, 20), (2, 21), (3, 22), (4, 23), (5, 24), (6, 25), (7, 26), (8, 27), (9, 29), (10, 30), (11, 32), (12, 33),
        (13, 34), (14, 35), (15, 36), (16, 37), (17, 38), (18, 39), (19, 40), (20, 41), (21, 42), (22, 43)]
    {
        core.put_i32(at + 4 * k, t.n(f, i));
    }
    if let Some(b) = t.b(f, 28) {
        core.put(at + 112, &b[..b.len().min(17)]);
    }
    if let Some(b) = t.b(f, 31) {
        core.put(at + 129, &b[..b.len().min(15)]);
    }
    for drive in 0..2u32 {
        let d = t.at(f, 44 + drive);
        if d.is_undefined() || d.is_null() {
            continue;
        }
        let base = at + 144 + drive * 44;
        for k in 0..10 {
            core.put_i32(base + 4 * k, t.n(&d, k));
        }
        // the disk: a SyncBuffer's state [length, bytes]
        let image = t.at(&d, 10);
        let bytes = if image.is_undefined() || image.is_null() { None } else { t.b(&image, 1).map(|b| b.to_vec()) };
        core.put_i32(base + 40, bytes.is_some() as u32 as f64);
        core.call("fdc_image_size", &[num(drive as f64), num(bytes.as_ref().map_or(0, |b| b.len()) as f64)]);
        core.floppies.borrow_mut()[drive as usize] = bytes.unwrap_or_default();
    }
}

/// An IDE channel and its two drives (src/ide.js IDEChannel and IDEInterface set_state)
fn restore_ide_channel(core: &Core, t: &Tree, channel: u32, c: &JsValue) {
    if c.is_undefined() || c.is_null() {
        return;
    }
    let at = core.addr("get_ide_addr", &[num(channel as f64)]);
    if at == 0 {
        return;
    }
    for drive in 0..2u32 {
        let d = t.at(c, drive);
        if d.is_undefined() || d.is_null() {
            continue;
        }
        let iface = at + 44 * drive;
        for (k, i) in [(0, 23), (1, 10), (2, 0), (3, 18), (4, 3), (5, 2), (6, 9), (7, 15), (8, 14), (9, 11)] {
            core.put_i32(iface + 4 * k, t.n(&d, i));
        }
        let fields = core.addr("ide_drive_fields", &[num(channel as f64), num(drive as f64)]);
        let is_atapi = t.n(&d, 13) != 0.0;
        core.put_i32(fields, is_atapi as u32 as f64);
        for (k, i) in [(2, 20), (3, 21), (4, 12), (5, 22), (6, 1), (7, 4), (8, 17), (9, 26), (10, 25), (11, 27)] {
            core.put_i32(fields + 4 * k, t.n(&d, i));
        }
        core.put_i32(fields + 4 * 14, 0.0);
        core.put_f64(fields + 64, t.n(&d, 19));
        core.put_f64(fields + 72, t.n(&d, 24));
        if let Some(data) = t.b(&d, 16) {
            let to = core.addr("ide_data", &[num(channel as f64), num(drive as f64), num(data.len() as f64)]);
            core.put(to, data);
        }
        // the image: a SyncBuffer's state [length, bytes] replaces this machine's (an async one's is kept)
        let mut drives = core.ide_drives.borrow_mut();
        let entry = &mut drives[channel as usize][drive as usize];
        let buffer = t.at(&d, 28);
        if !buffer.is_undefined() && !buffer.is_null() {
            if let Some(bytes) = t.b(&buffer, 1) {
                if t.at(&buffer, 0).as_f64().is_some() && !matches!(entry.image, Some(super::ide::Image::Remote(_))) {
                    entry.image = Some(super::ide::Image::Bytes(bytes.to_vec()));
                }
            }
        }
        entry.is_cd = is_atapi;
        let length = entry.image.as_ref().map(|i| i.len());
        drop(drives);
        core.put_i32(fields + 4, length.is_some() as u32 as f64);
        core.put_f64(fields + 80, length.unwrap_or(0) as f64);
        core.put_i32(iface + 40, (is_atapi || length.is_some()) as u32 as f64);
    }
    core.put_i32(at + 4 * 23, t.n(c, 8));
    core.put_i32(at + 4 * 28, t.n(c, 9));
    core.put_i32(at + 4 * 29, t.n(c, 10));
    core.put_i32(at + 4 * 30, t.n(c, 12));
    core.put_i32(at + 4 * 22, if t.n(c, 11) != 0.0 { 0.0 } else { 1.0 });
}

/// The PCI functions' configuration spaces (src/pci.js set_state): those this machine has
fn restore_pci(core: &Core, t: &Tree, p: &JsValue) {
    if p.is_undefined() || p.is_null() {
        return;
    }
    let base = core.addr("get_pci_addr", &[]);
    for i in 0..256u32 {
        let Some(space) = t.b(p, i) else { continue };
        let ids = core.read_u32(base + 256 * i);
        if ids == 0 || ids == u32::MAX {
            continue;
        }
        core.put(base + 256 * i, &space[..space.len().min(256)]);
    }
    core.call("pci_restore_io_bars", &[]);
    for (i, offset) in [(256, 65536), (258, 65540), (259, 65544)] {
        if let Some(b) = t.b(p, i) {
            core.put(base + offset, &b[..b.len().min(4)]);
        }
    }
    core.call("pci_update_pam", &[]);
}

/// The SB16 (src/sb16.js set_state)
fn restore_sb16(core: &Core, t: &Tree, s: &JsValue) {
    if s.is_undefined() || s.is_null() {
        return;
    }
    let at = core.addr("sb16_state", &[]);
    if at == 0 {
        return;
    }
    for (i, offset) in [(2, 8), (3, 12), (4, 16), (5, 20), (7, 24), (8, 28), (9, 32), (10, 36), (11, 40), (12, 44), (15, 48), (16, 52), (17, 56),
        (18, 60), (19, 64), (20, 68), (21, 72), (22, 76), (23, 80), (25, 84), (26, 88), (28, 92), (29, 96), (30, 100), (33, 104), (34, 108)]
    {
        core.put_i32(at + offset, t.n(s, i));
    }
    core.put_f64(at, t.n(s, 27));
    for (i, offset, length) in [(6, 124, 256), (31, 380, 256), (35, 636, 16), (24, 652, 65536)] {
        if let Some(b) = t.b(s, i) {
            core.put(at + offset, &b[..b.len().min(length)]);
        }
    }
    core.call("sb16_mixer_full_update", &[]);
}

/// The VGA (src/vga.js set_state): whether it is in an SVGA mode
fn restore_vga(core: &Core, t: &Tree, v: &JsValue, svga_memory: u32) -> bool {
    if v.is_undefined() || v.is_null() {
        return false;
    }
    let regs = core.addr("get_vga_regs_addr", &[]);
    let legacy = core.addr("get_vga_legacy_addr", &[]);
    let svga = core.addr("get_svga_addr", &[]);
    // struct VgaRegs (src/vga.js VGA_REG_FIELDS): [field, state index]
    for (k, i) in [(0, 41), (1, 54), (2, 55), (3, 56), (4, 57), (5, 58), (6, 35), (7, 26), (8, 59), (11, 24), (12, 23), (13, 7), (14, 38),
        (15, 29), (16, 22), (17, 2), (18, 3), (19, 1), (20, 47), (21, 48), (22, 49), (23, 50), (24, 60), (25, 52), (26, 34), (27, 8), (28, 53),
        (29, 51), (30, 17), (31, 36)]
    {
        core.put_i32(regs + 4 * k, t.n(v, i));
    }
    core.put_i32(regs + 4 * 9, if t.has(v, 63) { t.n(v, 63) } else { 0.0 });
    core.put_i32(regs + 4 * 10, if t.has(v, 62) { t.n(v, 62) } else { 255.0 });
    // struct VgaLegacy (VGA_CORE_FIELDS)
    for (k, i) in [(0, 18), (1, 14), (2, 31), (3, 13), (4, 12), (5, 30), (6, 9), (7, 28), (8, 27), (9, 33), (10, 43), (11, 44), (12, 32), (13, 11)] {
        core.put_i32(legacy + 4 * k, t.n(v, i));
    }
    // struct Svga (VGA_SVGA_FIELDS)
    for (k, i) in [(0, 37), (2, 15), (3, 16), (4, 19), (5, 20), (6, 21), (13, 45), (14, 4), (15, 5)] {
        core.put_i32(svga + 4 * k, t.n(v, i));
    }
    core.put_i32(svga + 4 * 16, if t.has(v, 64) { t.n(v, 64) } else { 0.0 });
    if let Some(b) = t.b(v, 6) {
        core.put(legacy + VGA_CORE_MEMORY, &b[..b.len().min(4 * VGA_BANK_SIZE as usize)]);
    }
    if let Some(b) = t.b(v, 10) {
        core.put(core.addr("vga_palette_addr", &[]), &b[..b.len().min(1024)]);
    }
    if let Some(b) = t.b(v, 25) {
        core.put(core.addr("vga_dac_map_addr", &[]), &b[..b.len().min(16)]);
    }
    if let Some(b) = t.b(v, 46) {
        core.put(regs + 136, &b[..b.len().min(0x19)]);
    }
    if let Some(b) = t.b(v, 39) {
        // (this machine's SVGA memory: 8 MB)
        core.put(svga_memory, &b[..b.len().min(super::VGA_MEMORY_SIZE as usize)]);
    }
    if let Some(b) = t.b(v, 61) {
        core.put(core.addr("vga_pixel_buffer_addr", &[]), &b[..b.len().min(VGA_PIXEL_BUFFER_SIZE as usize)]);
    }
    core.call("svga_move_lfb", &[num(if t.has(v, 65) { t.n(v, 65) } else { VGA_LFB_ADDRESS })]);
    t.n(v, 18) != 0.0 && t.n(v, 9) != 0.0
}

#[wasm_bindgen]
impl Machine {
    /// A state saved by the JavaScript emulator (V86 save_state, also .zst-compressed: the site's profiles' states)
    /// into this machine, made with the same memory size and disks. Err: why it does not fit
    pub fn restore_js_state(&mut self, state: &[u8]) -> Result<(), JsValue> {
        self.restore_js(state).map_err(|e| JsValue::from_str(&e))
    }
}
