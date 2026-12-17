// The 9p filesystem of the Rust front end (lib/9p.js's Virtio9p and lib/filesystem.js's FS, one filesystem without
// mounts or a file storage). The protocol is the core's (src/rust/p9.rs: fids, parsing, replies), and so are the
// inodes, directories and their metadata (src/rust/fs9p.rs); the file contents are here, in memory, so every step of a
// request that the core hands out (open, close, a size change, read, write, rename, a directory's offsets) is done at
// once and a request is answered in its notification. The virtqueue through the core's host-model exports
// (src/rust/cpu/virtio_dev.rs virtio_host_*).

use super::{num, Core, Machine};
use js_sys::Uint8Array;
use std::collections::HashMap;
use wasm_bindgen::prelude::*;

/// src/rust/p9.rs p9_step's actions
const P9_DONE: i32 = 0;
const P9_SEND: i32 = 1;
const P9_THROW: i32 = 2;
const P9_ASSERT: i32 = 3;
const P9_OPEN: i32 = 4;
const P9_CLOSE: i32 = 5;
const P9_CHANGE_SIZE: i32 = 6;
const P9_READ: i32 = 7;
const P9_WRITE: i32 = 8;
const P9_RENAME: i32 = 9;
const P9_ROUND: i32 = 10;
const P9_BUS: i32 = 11;
/// the bus event after a read's reply is made (9p-read-end): the data goes into the reply then
const BUS_READ_END: f64 = 2.0;
/// inode fields (lib/filesystem.js INODE_FIELDS) and states
const FIELD_STATUS: i32 = 0;
const FIELD_SIZE: i32 = 1;
const FIELD_MODE: i32 = 10;
const STATUS_INVALID: f64 = -1.0;
const STATUS_UNLINKED: f64 = 4.0;
const S_IFMT: i32 = 0xF000;
const S_IFDIR: i32 = 0x4000;
const ENOENT: f64 = 2.0;

/// The filesystem: the core's filesystem and 9p device, and the files' contents by inode
#[derive(Default)]
pub(crate) struct Fs {
    pub fs: i32,
    pub dev: i32,
    /// the virtio device (the core's transport index)
    pub virtio: i32,
    pub data: HashMap<u64, Vec<u8>>,
}

impl Core {
    fn f(&self, name: &str, args: &[JsValue]) -> f64 { self.call(name, args).as_f64().unwrap_or(f64::NAN) }

    /// The core's string slots 0 (and 1) (lib/filesystem.js strings)
    fn fs_strings(&self, a: &str, b: Option<&str>) {
        for (slot, s) in [(0, Some(a)), (1, b)] {
            if let Some(s) = s {
                let at = self.f("fs9p_str", &[num(slot as f64), num(s.len() as f64)]) as u32;
                Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, s.len() as u32).copy_from(s.as_bytes());
            }
        }
    }

    fn fs_now(&self) { self.call("fs9p_now", &[num((js_sys::Date::now() / 1000.0).round())]); }

    fn fs_get(&self, fs: i32, id: f64, field: i32) -> f64 { self.f("fs9p_get", &[num(fs as f64), num(id), num(field as f64)]) }
    fn fs_set(&self, fs: i32, id: f64, field: i32, value: f64) {
        self.call("fs9p_set", &[num(fs as f64), num(id), num(field as f64), num(value)]);
    }

    /// The core's last output (fs9p_out / p9_out) of `length` bytes
    fn out(&self, export: &str, length: i32) -> Vec<u8> {
        let at = self.f(export, &[]) as u32;
        Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, length.max(0) as u32).to_vec()
    }

    /// virtio-9p as lib/9p.js makes it (00:06.0, ports 0xA800..., the mount tag "host9p") with an empty filesystem
    pub(crate) fn fs9p_setup(&self) -> Result<(), String> {
        let fs = self.f("fs9p_new", &[num(-1.0), num(0.0)]) as i32;
        // the root directory
        self.fs_now();
        self.fs_strings("", Some(""));
        self.call("fs9p_create", &[num(fs as f64), num(0.0), num(-1.0), num(0.0), num(0.0)]);
        let dev = self.f("p9_new", &[num(fs as f64)]) as i32;
        let mut devcfg = vec![2];
        devcfg.extend(std::iter::repeat(1).take(254));
        // VIRTIO_9P_F_MOUNT_TAG, VIRTIO_F_VERSION_1, _RING_EVENT_IDX, _RING_INDIRECT_DESC
        let virtio = self.virtio_add(super::virtio::Options {
            pci_id: 0x06 << 3,
            device_id: 0x1049,
            subsystem_device_id: 9,
            ports: [0xA800, 0xA900, 0xA700, 0xA600],
            features: vec![0, 32, 29, 28],
            queues: vec![(32, 0)],
            notify_handlers: 1,
            class_code: 0x000200,
            single_handler: false,
            devcfg: Some(devcfg),
        }, super::virtio::Kind::P9 { tag: b"host9p".to_vec() })?;
        *self.fs9p.borrow_mut() = Some(Fs { fs, dev, virtio, data: HashMap::new() });
        Ok(())
    }

    /// The device was reset: its fids are gone (lib/9p.js reset)
    pub(crate) fn fs9p_reset(&self) {
        if let Some(fs) = self.fs9p.borrow().as_ref() {
            self.call("p9_clear_fids", &[num(fs.dev as f64)]);
        }
    }

    /// The driver queued requests: each answered (lib/9p.js ReceiveRequest), then asked to notify again
    pub(crate) fn fs9p_notify(&self) {
        let (fs, dev, virtio) = match self.fs9p.borrow().as_ref() {
            Some(f) => (f.fs, f.dev, f.virtio),
            None => return,
        };
        loop {
            let length = self.f("virtio_host_pop", &[num(virtio as f64), num(0.0)]) as i32;
            if length < 0 {
                break;
            }
            let at = self.f("virtio_host_request", &[]) as u32;
            let request = Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, length as u32).to_vec();
            self.fs9p_request(fs, dev, &request);
        }
        self.call("virtio_host_notify_me_after", &[num(virtio as f64), num(0.0), num(0.0)]);
    }

    fn fs9p_request(&self, fs: i32, dev: i32, request: &[u8]) {
        let at = self.f("p9_in", &[num(request.len() as f64)]) as u32;
        Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, request.len() as u32).copy_from(request);
        let req = self.f("p9_request", &[num(dev as f64)]);
        let arg = |i: i32| self.f("p9_arg", &[num(req), num(i as f64)]);
        let string = |i: i32| {
            let length = self.f("p9_arg_str", &[num(req), num(i as f64)]) as i32;
            String::from_utf8_lossy(&self.out("p9_out", length)).into_owned()
        };
        let mut input = 0.0;
        let mut read: Option<Vec<u8>> = None;
        for _ in 0..1_000_000 {
            let action = self.f("p9_step", &[num(req), num(input), num(js_sys::Date::now())]) as i32;
            input = 0.0;
            match action {
                P9_DONE => break,
                P9_SEND => {
                    let reply = self.f("p9_reply", &[num(dev as f64)]);
                    let size = self.f("p9_reply_size", &[num(dev as f64)]);
                    self.call("virtio_host_reply", &[num(reply), num(size)]);
                },
                P9_THROW | P9_ASSERT => super::console_error(&format!("9p: {}", string(0))),
                P9_OPEN => {
                    let id = arg(0);
                    if self.fs_get(fs, id, FIELD_MODE) as i32 & S_IFMT == S_IFDIR {
                        self.fill_directory(fs, id);
                    }
                },
                P9_CLOSE => {
                    let id = arg(0);
                    if self.fs_get(fs, id, FIELD_STATUS) == STATUS_UNLINKED {
                        self.fs_set(fs, id, FIELD_STATUS, STATUS_INVALID);
                        self.delete_data(fs, id);
                    }
                },
                P9_CHANGE_SIZE => self.change_size(fs, arg(0), arg(1)),
                P9_READ => {
                    let (id, offset, count) = (arg(0), arg(1) as usize, arg(2) as usize);
                    read = self.fs9p.borrow().as_ref().unwrap().data.get(&(id as u64))
                        .map(|d| d[offset.min(d.len())..(offset + count).min(d.len())].to_vec());
                },
                P9_WRITE => {
                    let (id, offset, count, from) = (arg(0), arg(1) as usize, arg(2) as usize, arg(3) as usize);
                    let bytes = request.get(from..).unwrap_or(&[]);
                    self.write(fs, id, offset, count, bytes);
                },
                P9_RENAME => {
                    let (olddir, oldname, newdir, newname) = (arg(0), string(0), arg(1), string(1));
                    input = self.rename(fs, olddir, &oldname, newdir, &newname);
                },
                P9_ROUND => input = self.round_to_direntry(arg(0), arg(1)),
                P9_BUS => {
                    if arg(0) == BUS_READ_END {
                        if let Some(read) = &read {
                            let at = self.f("p9_reply", &[num(dev as f64)]) as u32;
                            let length = self.f("p9_reply_length", &[num(dev as f64)]) as u32;
                            let n = (read.len() as u32).min(length.saturating_sub(11));
                            Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at + 11, n).copy_from(&read[..n as usize]);
                        }
                    }
                },
                _ => {
                    super::console_error(&format!("9p: unknown action {}", action));
                    break;
                },
            }
        }
        self.call("p9_free", &[num(req)]);
    }

    /// A directory's entries as the guest reads them (lib/filesystem.js FillDirectory)
    fn fill_directory(&self, fs: i32, id: f64) {
        self.fs_now();
        let resolved = self.f("fs9p_resolve", &[num(fs as f64), num(id)]);
        let length = self.f("fs9p_fill_directory", &[num(fs as f64), num(id)]) as i32;
        let bytes = self.out("fs9p_out", length);
        self.fs9p.borrow_mut().as_mut().unwrap().data.insert(resolved as u64, bytes);
    }

    fn delete_data(&self, fs: i32, id: f64) {
        self.fs_set(fs, id, FIELD_SIZE, 0.0);
        self.fs9p.borrow_mut().as_mut().unwrap().data.remove(&(id as u64));
    }

    /// lib/filesystem.js ChangeSize: the contents cut or padded with zeros
    fn change_size(&self, fs: i32, id: f64, size: f64) {
        let current = self.fs_get(fs, id, FIELD_SIZE);
        if size == current {
            return;
        }
        let mut f = self.fs9p.borrow_mut();
        let data = &mut f.as_mut().unwrap().data;
        let old = data.remove(&(id as u64));
        let mut new = vec![0u8; size.max(0.0) as usize];
        if let Some(old) = old {
            let n = old.len().min(current as usize).min(new.len());
            new[..n].copy_from_slice(&old[..n]);
        }
        data.insert(id as u64, new);
        drop(f);
        self.fs_set(fs, id, FIELD_SIZE, size);
    }

    /// lib/filesystem.js Write: the buffer grows by half again when it is too small
    fn write(&self, fs: i32, id: f64, offset: usize, count: usize, bytes: &[u8]) {
        let size = self.fs_get(fs, id, FIELD_SIZE) as usize;
        let have = self.fs9p.borrow().as_ref().unwrap().data.get(&(id as u64)).map(|d| d.len());
        if have.map_or(true, |len| len < offset + count) {
            self.change_size(fs, id, ((offset + count) * 3 / 2) as f64);
            self.fs_set(fs, id, FIELD_SIZE, (offset + count) as f64);
        }
        else if size < offset + count {
            self.fs_set(fs, id, FIELD_SIZE, (offset + count) as f64);
        }
        let mut f = self.fs9p.borrow_mut();
        let data = f.as_mut().unwrap().data.entry(id as u64).or_default();
        let n = count.min(bytes.len());
        if data.len() < offset + n {
            data.resize(offset + n, 0);
        }
        data[offset..offset + n].copy_from_slice(&bytes[..n]);
    }

    /// lib/filesystem.js Rename within one filesystem: 0, or -errno
    fn rename(&self, fs: i32, olddir: f64, oldname: &str, newdir: f64, newname: &str) -> f64 {
        if olddir == newdir && oldname == newname {
            return 0.0;
        }
        self.fs_now();
        self.fs_strings(oldname, None);
        let oldid = self.f("fs9p_search", &[num(fs as f64), num(olddir)]);
        if oldid == -1.0 {
            return -ENOENT;
        }
        self.fs_now();
        self.fs_strings(newname, None);
        if self.f("fs9p_search", &[num(fs as f64), num(newdir)]) != -1.0 {
            self.fs_now();
            self.fs_strings(newname, None);
            let ret = self.f("fs9p_unlink", &[num(fs as f64), num(newdir)]);
            if ret < 0.0 {
                return ret;
            }
        }
        self.fs_strings(oldname, Some(newname));
        self.call("fs9p_move", &[num(fs as f64), num(olddir), num(newdir), num(oldid)]);
        0.0
    }

    /// lib/filesystem.js RoundToDirentry: the offset of the entry at or before `target` in a directory's entries
    fn round_to_direntry(&self, dirid: f64, target: f64) -> f64 {
        let f = self.fs9p.borrow();
        let data = match f.as_ref().unwrap().data.get(&(dirid as u64)) {
            Some(data) => data,
            None => return 0.0,
        };
        if target >= data.len() as f64 {
            return data.len() as f64;
        }
        // (each entry: qid (13), its next offset (8), type, name)
        let mut offset = 0usize;
        loop {
            let at = offset + 13;
            let next = match data.get(at..at + 8) {
                Some(b) => u64::from_le_bytes(b.try_into().unwrap()) as usize,
                None => break,
            };
            if next as f64 > target || next <= offset {
                break;
            }
            offset = next;
        }
        offset as f64
    }

    /// A path's inode and its parent's (lib/filesystem.js SearchPath)
    fn search_path(&self, fs: i32, path: &str) -> (f64, f64) {
        self.fs_now();
        self.fs_strings(path, None);
        let id = self.f("fs9p_search_path", &[num(fs as f64)]);
        (id, self.f("fs9p_path_parent", &[]))
    }
}

#[wasm_bindgen]
impl Machine {
    /// A file in the 9p filesystem (the guest's /mnt) with these contents (V86's create_file); false when its
    /// directory is not there
    pub fn create_file(&self, path: &str, data: &[u8]) -> bool {
        let core = self.core.borrow();
        let core = core.as_ref().unwrap();
        let fs = match core.fs9p.borrow().as_ref() { Some(f) => f.fs, None => return false };
        let name = path.rsplit('/').next().unwrap_or("");
        let (_, parent) = core.search_path(fs, path);
        if name.is_empty() || parent == -1.0 {
            return false;
        }
        core.fs_now();
        core.fs_strings(name, Some(""));
        let id = core.f("fs9p_create", &[num(fs as f64), num(1.0), num(parent), num(0.0), num(0.0)]);
        core.fs9p.borrow_mut().as_mut().unwrap().data.insert(id as u64, data.to_vec());
        core.fs_set(fs, id, FIELD_SIZE, data.len() as f64);
        true
    }

    /// A file of the 9p filesystem (V86's read_file); undefined when there is none
    pub fn read_file(&self, path: &str) -> Option<Uint8Array> {
        let core = self.core.borrow();
        let core = core.as_ref().unwrap();
        let fs = core.fs9p.borrow().as_ref()?.fs;
        let (id, _) = core.search_path(fs, path);
        if id == -1.0 {
            return None;
        }
        let size = core.fs_get(fs, id, FIELD_SIZE) as usize;
        let f = core.fs9p.borrow();
        let data = f.as_ref()?.data.get(&(id as u64)).map_or(&[][..], |d| &d[..size.min(d.len())]);
        Some(Uint8Array::from(data))
    }
}
