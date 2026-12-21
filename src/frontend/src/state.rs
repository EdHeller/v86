// Saving and restoring the machine in the Rust front end. Every device of the core keeps its state in the core's
// linear memory (src/rust), so a snapshot is that memory (its zero pages left out) and what the front end keeps
// beside it: the screen as it follows it, the writable disks' images, and the clock (microtick), which continues
// from the saved time after a restore. The core's only global, its stack pointer, is at its base between slices.
// The JIT's modules are not in memory: a snapshot is taken only while none is compiling (then the core's JIT has no
// module in flight), and after a restore the JIT's cache is cleared (the table's modules are the old machine's).
// A snapshot restores into a machine made from the same core (build/v86.wasm, by its hash) and settings.

use super::Machine;
use js_sys::Uint8Array;
use wasm_bindgen::prelude::*;

const MAGIC: &[u8; 4] = b"v86r";
const VERSION: u32 = 4;
const PAGE: usize = 4096;
const WASM_PAGE: u32 = 65536;

/// FNV-1a: the core's bytes, to tell its builds apart
pub(crate) fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

pub(crate) struct Writer(pub Vec<u8>);

impl Writer {
    pub fn u8(&mut self, v: u8) { self.0.push(v); }
    pub fn u32(&mut self, v: u32) { self.0.extend_from_slice(&v.to_le_bytes()); }
    pub fn i32(&mut self, v: i32) { self.0.extend_from_slice(&v.to_le_bytes()); }
    pub fn u64(&mut self, v: u64) { self.0.extend_from_slice(&v.to_le_bytes()); }
    pub fn f64(&mut self, v: f64) { self.0.extend_from_slice(&v.to_le_bytes()); }

    /// Bytes without their zero pages: the length, a bit per page (set: the page follows), the pages
    pub fn pages(&mut self, bytes: &[u8]) {
        self.u32(bytes.len() as u32);
        let pages: Vec<&[u8]> = bytes.chunks(PAGE).collect();
        let mut bits = vec![0u8; (pages.len() + 7) / 8];
        for (i, page) in pages.iter().enumerate() {
            if page.iter().any(|&b| b != 0) {
                bits[i / 8] |= 1 << (i % 8);
            }
        }
        self.0.extend_from_slice(&bits);
        for (i, page) in pages.iter().enumerate() {
            if bits[i / 8] & 1 << (i % 8) != 0 {
                self.0.extend_from_slice(page);
            }
        }
    }

    pub fn option_pages(&mut self, bytes: Option<&[u8]>) {
        self.u8(bytes.is_some() as u8);
        if let Some(bytes) = bytes {
            self.pages(bytes);
        }
    }
}

pub(crate) struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.data.len()).ok_or("the state is cut short")?;
        let bytes = &self.data[self.at..end];
        self.at = end;
        Ok(bytes)
    }
    pub fn u8(&mut self) -> Result<u8, String> { Ok(self.take(1)?[0]) }
    pub fn u32(&mut self) -> Result<u32, String> { Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap())) }
    pub fn i32(&mut self) -> Result<i32, String> { Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap())) }
    pub fn u64(&mut self) -> Result<u64, String> { Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap())) }
    pub fn f64(&mut self) -> Result<f64, String> { Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap())) }
}

impl<'a> Reader<'a> {
    /// What Writer::pages wrote
    pub fn pages_vec(&mut self) -> Result<Vec<u8>, String> {
        let length = self.u32()? as usize;
        let mut out = vec![0u8; length];
        let count = (length + PAGE - 1) / PAGE;
        let bits = self.take((count + 7) / 8)?.to_vec();
        for i in 0..count {
            if bits[i / 8] & 1 << (i % 8) != 0 {
                let size = PAGE.min(length - i * PAGE);
                out[i * PAGE..i * PAGE + size].copy_from_slice(self.take(size)?);
            }
        }
        Ok(out)
    }

    pub fn option_pages(&mut self) -> Result<Option<Vec<u8>>, String> {
        Ok(if self.u8()? != 0 { Some(self.pages_vec()?) } else { None })
    }
}

#[wasm_bindgen]
impl Machine {
    /// Whether the JIT has modules compiling (save_state and restore_state wait for none: the page runs no slices
    /// and lets the event loop finish them)
    pub fn jit_busy(&self) -> bool { self.core.borrow().as_ref().unwrap().jit_in_flight.get() != 0 }

    /// The machine's state (between slices), or undefined while the JIT has modules compiling (jit_busy)
    pub fn save_state(&self) -> Option<Uint8Array> {
        let core = self.core.borrow();
        let core = core.as_ref().unwrap();
        if core.jit_in_flight.get() != 0 {
            return None;
        }
        let mut w = Writer(Vec::new());
        w.0.extend_from_slice(MAGIC);
        w.u32(VERSION);
        w.u64(core.core_hash);
        w.f64(super::microtick());
        self.display.save(&mut w);
        {
            let floppies = core.floppies.borrow();
            for image in floppies.iter() {
                w.pages(image);
            }
            let drives = core.ide_drives.borrow();
            for channel in drives.iter() {
                for drive in channel.iter() {
                    // (a CD-ROM's image is read-only: the machine's own)
                    w.option_pages(if drive.is_cd { None } else { drive.image.as_ref().and_then(|i| i.bytes()) });
                }
            }
            // a remote image's written blocks (src/buffer.js AsyncXHRBuffer get_state): index, then the block
            for channel in drives.iter() {
                for drive in channel.iter() {
                    let written: Vec<(u64, &Vec<u8>)> = match &drive.image {
                        Some(super::ide::Image::Remote(remote)) if !drive.is_cd => {
                            let mut indices: Vec<u64> = remote.written.iter().copied().collect();
                            indices.sort_unstable();
                            indices.into_iter().map(|i| (i, &remote.blocks[&i])).collect()
                        },
                        _ => vec![],
                    };
                    w.u32(written.len() as u32);
                    for (index, block) in written {
                        w.u64(index);
                        w.0.extend_from_slice(block);
                    }
                }
            }
        }
        w.option_pages(core.virtio_blk_image().as_deref());
        // the 9p files' contents (their inodes are in the core's memory)
        {
            let fs = core.fs9p.borrow();
            let files: Vec<(&u64, &Vec<u8>)> = fs.as_ref().map_or(vec![], |f| f.data.iter().collect());
            w.u32(files.len() as u32);
            for (id, data) in files {
                w.u64(*id);
                w.pages(data);
            }
        }
        w.pages(&Uint8Array::new(&core.memory.buffer()).to_vec());
        Some(Uint8Array::from(&w.0[..]))
    }

    /// A state from save_state of a machine with the same core and settings (between slices; while jit_busy is
    /// false). Err: why it does not fit
    pub fn restore_state(&mut self, state: &[u8]) -> Result<(), JsValue> {
        self.restore(state).map_err(|e| JsValue::from_str(&e))
    }
}

impl Machine {
    fn restore(&mut self, state: &[u8]) -> Result<(), String> {
        let mut r = Reader { data: state, at: 0 };
        if r.take(4)? != MAGIC {
            return Err("not a state of the Rust front end".into());
        }
        let version = r.u32()?;
        if version != VERSION {
            return Err(format!("a state of version {} (this front end reads {})", version, VERSION));
        }
        {
            let core = self.core.borrow();
            let core = core.as_ref().unwrap();
            if r.u64()? != core.core_hash {
                return Err("a state of another core (build/v86.wasm)".into());
            }
            if core.jit_in_flight.get() != 0 {
                return Err("the JIT has modules compiling (wait while jit_busy())".into());
            }
        }
        let clock = r.f64()?;
        let display = super::screen::Display::load(&mut r)?;
        let floppies = [r.pages_vec()?, r.pages_vec()?];
        let mut images = vec![];
        for _ in 0..4 {
            images.push(r.option_pages()?);
        }
        let mut written = vec![];
        for _ in 0..4 {
            let mut blocks = vec![];
            for _ in 0..r.u32()? {
                let index = r.u64()?;
                blocks.push((index, r.take(super::ide::BLOCK_SIZE as usize)?.to_vec()));
            }
            written.push(blocks);
        }
        let virtio_blk = r.option_pages()?;
        let mut files = std::collections::HashMap::new();
        for _ in 0..r.u32()? {
            let id = r.u64()?;
            files.insert(id, r.pages_vec()?);
        }
        let memory = r.pages_vec()?;
        if r.at != state.len() {
            return Err("the state has bytes after its end".into());
        }

        let guard = self.core.borrow();
        let core = guard.as_ref().unwrap();
        let current = core.memory.buffer().unchecked_into::<js_sys::ArrayBuffer>().byte_length();
        if (memory.len() as u32) > current {
            core.memory.grow((memory.len() as u32 - current + WASM_PAGE - 1) / WASM_PAGE);
        }
        let buffer = core.memory.buffer();
        Uint8Array::new_with_byte_offset_and_length(&buffer, 0, memory.len() as u32).copy_from(&memory);
        let rest = Uint8Array::new(&buffer).subarray(memory.len() as u32, current.max(memory.len() as u32));
        rest.fill(0, 0, rest.length());

        *core.floppies.borrow_mut() = floppies;
        {
            let mut drives = core.ide_drives.borrow_mut();
            for (i, (image, blocks)) in images.into_iter().zip(written).enumerate() {
                let drive = &mut drives[i / 2][i % 2];
                if drive.is_cd {
                    continue;
                }
                match drive.image.as_mut() {
                    // a remote image: its written blocks as they were (the others are fetched again as needed)
                    Some(super::ide::Image::Remote(remote)) => {
                        for index in remote.written.drain() {
                            remote.blocks.remove(&index);
                        }
                        for (index, block) in blocks {
                            remote.blocks.insert(index, block);
                            remote.written.insert(index);
                        }
                    },
                    _ => drive.image = image.map(super::ide::Image::Bytes),
                }
            }
        }
        if let Some(image) = virtio_blk {
            core.set_virtio_blk_image(image);
        }
        if let Some(fs) = core.fs9p.borrow_mut().as_mut() {
            fs.data = files;
        }
        core.network.borrow_mut().reset();
        // (the table's modules are the old machine's)
        core.call("jit_clear_cache_js", &[]);
        drop(guard);

        super::set_clock(clock);
        self.display = display;
        self.serial.clear();
        self.keys_down.clear();
        self.mouse_pending = false;
        self.typing.clear();
        self.next_key = 0.0;
        // the SB16 mixer's settings from its restored registers (src/sb16.js set_state)
        if self.sound_present {
            self.sound.mixer = Default::default();
            self.call("sb16_mixer_full_update", &[]);
            self.drain_events();
        }
        // the whole screen again
        self.complete_replot();
        self.complete_redraw();
        Ok(())
    }
}
