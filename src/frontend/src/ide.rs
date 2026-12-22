// The IDE drives of the Rust front end: the controller, its registers, commands and DMA are the core's
// (src/rust/cpu/ide.rs, which answers the ports); here, as in src/ide.js, the channels' and drives' set-up, the
// images (kept here: hard disk images and CD-ROMs) and the core's reads and writes of them.
// An image is its bytes, or (config { url, size }: src/buffer.js AsyncXHRBuffer) fetched as the guest reads it, in
// HTTP range requests of 256-byte blocks that are kept; the guest's writes stay in those blocks (and in a state).
// With use_parts (src/buffer.js AsyncXHRPartfileBuffer) the image is files of its parts instead: name-start-end.ext
// for the range read, or with fixed_chunk_size the chunks that hold it (.zst: compressed, the core decompresses).

use super::{console_error, get, num, Core, Shared};
use js_sys::{Float64Array, Function, Int32Array, Object, Promise, Reflect, Uint8Array};
use std::collections::{HashMap, HashSet};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

/// src/buffer.js BLOCK_SIZE: the blocks of a remote image
pub(crate) const BLOCK_SIZE: u64 = 256;
/// How many times a range request is tried
const FETCH_TRIES: u32 = 3;
/// A split image read in order: how many of its next parts are fetched ahead (at once, as the guest reads them)
const READ_AHEAD: u64 = 4;

/// src/ide.js: where the bus master registers start (BAR4)
const BUS_MASTER_BASE: i32 = 0xB400;
/// struct Channel: the interfaces' fields (44 bytes each, IFACE_FIELDS), then the channel's
const IFACE_SIZE: u32 = 44;
const IFACE_STATUS: u32 = 0;
const IFACE_ERROR: u32 = 1;
const IFACE_DRIVE_CONNECTED: u32 = 10;
const CHANNEL_CURRENT: u32 = 22;
const CHANNEL_DEVICE_CONTROL: u32 = 23;
/// struct DriveFields (DRIVE_FIELDS, DRIVE_DOUBLES in src/ide.js)
const DRIVE_HAS_DISK: u32 = 1;
const DRIVE_MEDIUM_CHANGED: u32 = 14;
const MEDIUM_CHANGED_NOT_PRESENT: i32 = 2;
const DRIVE_DISK_BYTES: u32 = 80;

const ATA_SR_COND: i32 = 0x01;
const ATA_SR_DRQ: i32 = 0x08;
const ATA_SR_DSC: i32 = 0x10;
const ATA_SR_DRDY: i32 = 0x40;
const ATA_CR_NIEN: i32 = 0x02;
const ATAPI_SK_UNIT_ATTENTION: i32 = 6;

/// A drive: whether there is one, a CD-ROM drive or a hard disk, its image
#[derive(Default)]
pub(crate) struct Drive {
    pub is_cd: bool,
    pub image: Option<Image>,
}

/// A drive's image: all of its bytes, or a remote one
pub(crate) enum Image {
    Bytes(Vec<u8>),
    Remote(Remote),
}

/// An image at a URL, of `size` bytes (src/buffer.js AsyncXHRBuffer): the blocks fetched or written so far
pub(crate) struct Remote {
    pub url: String,
    pub size: u64,
    pub blocks: HashMap<u64, Vec<u8>>,
    /// the blocks the guest wrote (kept in a state; a fetch doesn't replace them)
    pub written: HashSet<u64>,
    /// files of its parts instead of range requests
    pub parts: Option<Parts>,
    /// the parts being fetched (by where they start: a read that needs one waits for it), and the part after the last
    /// one a read needed (a read starting there reads in order: the next parts are fetched ahead)
    pub in_flight: HashMap<u64, Promise>,
    pub next_part: u64,
}

/// A split image's files: basename + "start-end" + extension (src/buffer.js AsyncXHRPartfileBuffer)
#[derive(Clone)]
pub(crate) struct Parts {
    basename: String,
    extension: String,
    /// the parts' size: those holding a read are fetched whole (else the read's range is)
    chunk: Option<u64>,
    zstd: bool,
}

impl Parts {
    pub(crate) fn new(url: &str, chunk: Option<u64>) -> Parts {
        // the extension: the last one, with .zst the one before it too (image.img.zst)
        let name_start = url.rfind('/').map_or(0, |i| i + 1);
        let name = &url[name_start..];
        let ext_len = match name.strip_suffix(".zst").and_then(|n| n.rfind('.')) {
            Some(dot) => name.len() - dot,
            None => name.rfind('.').map_or(0, |dot| name.len() - dot),
        };
        let (basename, extension) = url.split_at(url.len() - ext_len);
        let mut basename = basename.to_string();
        if !basename.ends_with('/') {
            basename.push('-');
        }
        Parts { zstd: extension.ends_with(".zst"), basename, extension: extension.to_string(), chunk }
    }

    fn url(&self, start: u64, end: u64) -> String { format!("{}{}-{}{}", self.basename, start, end, self.extension) }
}

impl Image {
    pub fn len(&self) -> u64 {
        match self {
            Image::Bytes(bytes) => bytes.len() as u64,
            Image::Remote(remote) => remote.size,
        }
    }

    /// All of its bytes, when they are here
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Image::Bytes(bytes) => Some(bytes),
            Image::Remote(_) => None,
        }
    }
}

impl Remote {
    /// `[start, end)` when every block of it is here
    fn read(&self, start: u64, end: u64) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity((end - start) as usize);
        let mut at = start;
        while at < end {
            let block = self.blocks.get(&(at / BLOCK_SIZE))?;
            let from = (at % BLOCK_SIZE) as usize;
            let n = (BLOCK_SIZE - at % BLOCK_SIZE).min(end - at) as usize;
            out.extend_from_slice(&block[from..from + n]);
            at += n as u64;
        }
        Some(out)
    }

    /// The bytes of a range request starting at block `first` (fetched blocks don't replace written ones)
    fn insert(&mut self, first: u64, bytes: &[u8]) {
        for (i, chunk) in bytes.chunks(BLOCK_SIZE as usize).enumerate() {
            let index = first + i as u64;
            if self.written.contains(&index) {
                continue;
            }
            let mut block = chunk.to_vec();
            block.resize(BLOCK_SIZE as usize, 0);
            self.blocks.insert(index, block);
        }
    }

    /// The guest's bytes at `start` (a block not yet fetched that is written only in part: zeros for the rest)
    fn write(&mut self, start: u64, data: &[u8]) {
        let mut at = start;
        let mut from = 0;
        while from < data.len() {
            let index = at / BLOCK_SIZE;
            let offset = (at % BLOCK_SIZE) as usize;
            let n = (BLOCK_SIZE as usize - offset).min(data.len() - from);
            let block = self.blocks.entry(index).or_insert_with(|| vec![0; BLOCK_SIZE as usize]);
            block[offset..offset + n].copy_from_slice(&data[from..from + n]);
            self.written.insert(index);
            at += n as u64;
            from += n;
        }
    }
}

/// `[start, end)` of `url` (an HTTP range request through the page's fetch). A server that ignores the range
/// answers with all of it: the range is taken from that
pub(crate) async fn fetch_range(url: &str, start: u64, end: u64) -> Result<Vec<u8>, JsValue> {
    let headers = Object::new();
    Reflect::set(&headers, &"Range".into(), &format!("bytes={}-{}", start, end - 1).into())?;
    let init = Object::new();
    Reflect::set(&init, &"headers".into(), &headers)?;
    let fetch: Function = get(&js_sys::global(), "fetch").dyn_into()?;
    let response = JsFuture::from(fetch.call2(&JsValue::NULL, &url.into(), &init)?.dyn_into::<Promise>()?).await?;
    let status = get(&response, "status").as_f64().unwrap_or(0.0) as u32;
    if status != 200 && status != 206 {
        return Err(format!("{} {}", url, status).into());
    }
    let array_buffer: Function = get(&response, "arrayBuffer").dyn_into()?;
    let bytes = Uint8Array::new(&JsFuture::from(array_buffer.call0(&response)?.dyn_into::<Promise>()?).await?).to_vec();
    if status == 200 {
        let to = end.min(bytes.len() as u64);
        return Ok(bytes[start.min(to) as usize..to as usize].to_vec());
    }
    Ok(bytes)
}

/// The whole file at `url`
pub(crate) async fn fetch_all(url: &str) -> Result<Vec<u8>, JsValue> {
    let fetch: Function = get(&js_sys::global(), "fetch").dyn_into()?;
    let response = JsFuture::from(fetch.call1(&JsValue::NULL, &url.into())?.dyn_into::<Promise>()?).await?;
    let status = get(&response, "status").as_f64().unwrap_or(0.0) as u32;
    if status != 200 {
        return Err(format!("{} {}", url, status).into());
    }
    let array_buffer: Function = get(&response, "arrayBuffer").dyn_into()?;
    Ok(Uint8Array::new(&JsFuture::from(array_buffer.call0(&response)?.dyn_into::<Promise>()?).await?).to_vec())
}

/// At least `[start, end)` of a remote image (start a multiple of BLOCK_SIZE): where what came starts, and its bytes.
/// Range requests, or the parts' files (whole chunks, decompressed by the core's zstd when they are .zst)
async fn fetch_span(shared: &Shared, url: &str, parts: Option<&Parts>, size: u64, start: u64, end: u64) -> Result<(u64, Vec<u8>), JsValue> {
    let Some(parts) = parts else { return Ok((start, fetch_range(url, start, end).await?)) };
    let Some(chunk) = parts.chunk else {
        let bytes = fetch_all(&parts.url(start, end)).await?;
        return Ok((start, bytes));
    };
    let first = start / chunk * chunk;
    let mut out = Vec::new();
    let mut at = first;
    while at < end {
        let mut bytes = fetch_all(&parts.url(at, at + chunk)).await?;
        if parts.zstd {
            let guard = shared.borrow();
            let core = guard.as_ref().ok_or_else(|| JsValue::from_str("no machine"))?;
            bytes = core.zstd_decompress(chunk as usize, &bytes);
        }
        bytes.resize(chunk as usize, 0);
        out.extend_from_slice(&bytes);
        at += chunk;
    }
    // (compared as u64: usize is 32 bits here, and images can be 4 GB and more)
    out.truncate((size.max(first) - first).min(out.len() as u64) as usize);
    Ok((first, out))
}

/// A remote image (config { url, size, use_parts, fixed_chunk_size }) with its first blocks (the MBR, for the
/// geometry) fetched
pub(crate) async fn remote_image(shared: &Shared, url: String, size: u64, parts: Option<Parts>) -> Result<Image, JsValue> {
    let mut remote = Remote { url, size, blocks: HashMap::new(), written: HashSet::new(), parts, in_flight: HashMap::new(), next_part: u64::MAX };
    let end = size.min(2 * BLOCK_SIZE);
    if end > 0 {
        let fetched = fetch_span(shared, &remote.url, remote.parts.as_ref(), size, 0, end).await;
        match fetched {
            Ok((first, bytes)) => remote.insert(first / BLOCK_SIZE, &bytes),
            // (a split image's first part need not exist as a range of its own: read later)
            Err(e) if remote.parts.is_some() => console_error(&format!("v86 front end: {:?}", e)),
            Err(e) => return Err(e),
        }
    }
    Ok(Image::Remote(remote))
}

/// The image of a config entry: bytes (a Uint8Array), or { url, size, use_parts, fixed_chunk_size } read remotely
pub(crate) async fn image_from_config(shared: &Shared, name: &str, v: &JsValue) -> Result<Image, JsValue> {
    let Some(url) = get(v, "url").as_string() else { return Ok(Image::Bytes(Uint8Array::new(v).to_vec())) };
    let size = get(v, "size").as_f64().ok_or_else(|| JsValue::from_str(&format!("{}: a url needs its size", name)))? as u64;
    let parts = get(v, "use_parts").as_bool().unwrap_or(false).then(|| {
        Parts::new(&url, get(v, "fixed_chunk_size").as_f64().filter(|&c| c > 0.0).map(|c| c as u64))
    });
    if let Some(Parts { chunk: Some(chunk), .. }) = &parts {
        if chunk % BLOCK_SIZE != 0 {
            return Err(format!("{}: fixed_chunk_size {} is not a multiple of {}", name, chunk, BLOCK_SIZE).into());
        }
    }
    remote_image(shared, url, size, parts).await
}

/// The core asks for `length` bytes of the image at `start` (read `id`) (src/ide.js core_read): from the bytes, or
/// from the blocks fetched, or after a range request for the missing ones
pub(crate) fn read(shared: &Shared, channel: i32, drive: i32, id: i32, start: f64, length: f64) {
    let (channel, drive) = (channel as usize & 1, drive as usize & 1);
    let missing = {
        let guard = shared.borrow();
        let Some(core) = guard.as_ref() else { return };
        let drives = core.ide_drives.borrow();
        let Some(image) = drives[channel][drive].image.as_ref() else { return };
        let end = ((start + length) as u64).min(image.len());
        let start = (start as u64).min(end);
        let bytes = match image {
            Image::Bytes(bytes) => Some(bytes[start as usize..end as usize].to_vec()),
            Image::Remote(remote) => remote.read(start, end),
        };
        match bytes {
            Some(bytes) => {
                drop(drives);
                core.ide_serve(channel, drive, id, &bytes);
                return;
            },
            None => {
                let Image::Remote(remote) = image else { unreachable!() };
                // the blocks from the first missing one to the last missing one, in one request
                let blocks: Vec<u64> = (start / BLOCK_SIZE..end.div_ceil(BLOCK_SIZE)).filter(|b| !remote.blocks.contains_key(b)).collect();
                let (first, last) = (blocks[0], *blocks.last().unwrap());
                (remote.url.clone(), remote.parts.clone(), remote.size, first, ((last + 1) * BLOCK_SIZE).min(remote.size), start, end)
            },
        }
    };
    // (the guest's clock stops after this slice until the bytes are there: as a disk, it answers at once)
    if let Some(core) = shared.borrow().as_ref() {
        core.disk_waits.set(core.disk_waits.get() + 1);
    }
    let (url, parts, size, first, fetch_end, start, end) = missing;
    // a split image of fixed parts: the parts it needs, each fetched once (and the next ones ahead when it reads on)
    let waits = match parts.as_ref().and_then(|p| p.chunk) {
        Some(chunk) => Some(part_fetches(shared, channel, drive, chunk, first * BLOCK_SIZE, fetch_end)),
        None => None,
    };
    let shared = shared.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let mut bytes = Err(JsValue::NULL);
        match waits {
            Some(waits) => {
                for wait in waits {
                    let _ = JsFuture::from(wait).await;
                }
                bytes = Ok((0, Vec::new()));
            },
            None => {
                for _ in 0..FETCH_TRIES {
                    bytes = fetch_span(&shared, &url, parts.as_ref(), size, first * BLOCK_SIZE, fetch_end).await;
                    if bytes.is_ok() {
                        break;
                    }
                }
            },
        }
        let guard = shared.borrow();
        let Some(core) = guard.as_ref() else { crate::thaw_clock(); return };
        core.disk_waits.set(core.disk_waits.get().saturating_sub(1));
        if core.disk_waits.get() == 0 {
            crate::thaw_clock();
        }
        let data = {
            let mut drives = core.ide_drives.borrow_mut();
            // (the drive's image may have changed meanwhile: ejected, or another state restored)
            let Some(Image::Remote(remote)) = drives[channel][drive].image.as_mut() else { return };
            if remote.url != url {
                return;
            }
            match &bytes {
                Ok((at, bytes)) if !bytes.is_empty() => remote.insert(at / BLOCK_SIZE, bytes),
                Ok(_) => {},
                Err(e) => console_error(&format!("v86 front end: reading {} failed: {:?}", url, e)),
            }
            // (after a failed fetch: zeros for what is missing)
            remote.read(start, end).unwrap_or_else(|| {
                let mut out = vec![0; (end - start) as usize];
                for (i, byte) in out.iter_mut().enumerate() {
                    let at = start + i as u64;
                    if let Some(block) = remote.blocks.get(&(at / BLOCK_SIZE)) {
                        *byte = block[(at % BLOCK_SIZE) as usize];
                    }
                }
                out
            })
        };
        core.ide_serve(channel, drive, id, &data);
    });
}

/// The fetches of the parts holding `[start, end)` of a drive's split image (parts of `chunk` bytes): each part fetched
/// once (a read that needs a part being fetched waits for that fetch), its bytes put in the image when it is there.
/// A read that starts at the part after the last read's also fetches the READ_AHEAD parts after its own.
fn part_fetches(shared: &Shared, channel: usize, drive: usize, chunk: u64, start: u64, end: u64) -> Vec<Promise> {
    let guard = shared.borrow();
    let Some(core) = guard.as_ref() else { return Vec::new() };
    let mut drives = core.ide_drives.borrow_mut();
    let Some(Image::Remote(remote)) = drives[channel][drive].image.as_mut() else { return Vec::new() };
    let (first, last) = (start / chunk * chunk, (end - 1) / chunk * chunk);
    let ahead = if first == remote.next_part || first == remote.next_part - chunk { READ_AHEAD } else { 0 };
    remote.next_part = last + chunk;
    let (url, parts, size) = (remote.url.clone(), remote.parts.clone(), remote.size);
    let mut waits = Vec::new();
    let mut part = first;
    while part <= last + ahead * chunk && part < remote.size {
        let block = part / BLOCK_SIZE;
        let here = (block..(part + chunk).min(remote.size).div_ceil(BLOCK_SIZE)).all(|b| remote.blocks.contains_key(&b));
        if !here {
            let fetch = remote.in_flight.entry(part).or_insert_with(|| part_fetch(shared, channel, drive, &url, &parts, size, part, chunk)).clone();
            if part <= last {
                waits.push(fetch);
            }
        }
        part += chunk;
    }
    waits
}

/// A part of a split image fetched (tried FETCH_TRIES times) and put in the drive's image (if it still has it)
#[allow(clippy::too_many_arguments)]
fn part_fetch(shared: &Shared, channel: usize, drive: usize, url: &str, parts: &Option<Parts>, size: u64, part: u64, chunk: u64) -> Promise {
    let (shared, url, parts) = (shared.clone(), url.to_string(), parts.clone());
    wasm_bindgen_futures::future_to_promise(async move {
        let mut bytes = Err(JsValue::NULL);
        for _ in 0..FETCH_TRIES {
            bytes = fetch_span(&shared, &url, parts.as_ref(), size, part, (part + chunk).min(size)).await;
            if bytes.is_ok() {
                break;
            }
        }
        let guard = shared.borrow();
        let Some(core) = guard.as_ref() else { return Ok(JsValue::UNDEFINED) };
        let mut drives = core.ide_drives.borrow_mut();
        let Some(Image::Remote(remote)) = drives[channel][drive].image.as_mut() else { return Ok(JsValue::UNDEFINED) };
        if remote.url != url {
            return Ok(JsValue::UNDEFINED);
        }
        remote.in_flight.remove(&part);
        match &bytes {
            Ok((at, bytes)) => remote.insert(at / BLOCK_SIZE, bytes),
            Err(e) => console_error(&format!("v86 front end: reading {} failed: {:?}", url, e)),
        }
        Ok(JsValue::UNDEFINED)
    })
}

impl Core {
    fn ide_int(&self, name: &str, args: &[JsValue]) -> u32 { self.call(name, args).as_f64().unwrap_or(0.0) as u32 }

    /// The controller as src/cpu.js makes it: the primary channel with hda (and hdb) when there is a hard disk, the
    /// secondary channel's master a CD-ROM drive (with `cdrom` or empty) (src/ide.js IDEController)
    pub(crate) fn ide_setup(&self, hda: Option<Image>, hdb: Option<Image>, cdrom: Option<Image>) {
        let has_primary = hda.is_some();
        let mut drives = self.ide_drives.borrow_mut();
        drives[0] = [Drive { is_cd: false, image: hda }, Drive { is_cd: false, image: if has_primary { hdb } else { None } }];
        drives[1] = [Drive { is_cd: true, image: cdrom }, Drive { is_cd: false, image: None }];
        drop(drives);
        for (channel, (command_base, control_base, irq)) in [(0x1F0, 0x3F6, 14), (0x170, 0x376, 15)].into_iter().enumerate() {
            if channel == 0 && !has_primary {
                continue;
            }
            self.call("ide_channel_init", &[num(channel as f64), num(command_base as f64), num(control_base as f64), num(irq as f64)]);
            for drive in 0..2 {
                self.ide_drive_setup(channel, drive);
            }
            let base = self.ide_int("get_ide_addr", &[num(channel as f64)]);
            let fields = Int32Array::new_with_byte_offset_and_length(&self.memory.buffer(), base, 31);
            fields.set_index(CHANNEL_CURRENT, 0);
            fields.set_index(CHANNEL_DEVICE_CONTROL, ATA_CR_NIEN);
            for at in 28..31 {
                fields.set_index(at, 0);
            }
        }
        self.call("ide_set_bus_master", &[num(BUS_MASTER_BASE as f64), num((0x1E << 3) as f64)]);
        self.call("pci_add_ide_function", &[JsValue::from_bool(has_primary), JsValue::from_bool(true), num(BUS_MASTER_BASE as f64)]);
    }

    /// A drive (src/ide.js IDEInterface and set_disk_buffer)
    fn ide_drive_setup(&self, channel: usize, drive: usize) {
        let (is_cd, length, mbr) = {
            let drives = self.ide_drives.borrow();
            let d = &drives[channel][drive];
            let image = d.image.as_ref();
            let mbr = match image {
                Some(Image::Bytes(bytes)) if bytes.len() >= 512 => Some(bytes[..512].to_vec()),
                Some(Image::Remote(remote)) if remote.size >= 512 => remote.read(0, 512),
                _ => None,
            };
            (d.is_cd, image.map(|i| i.len()), mbr.filter(|_| !d.is_cd))
        };
        let args = [num(channel as f64), num(drive as f64)];
        self.call("ide_drive_init", &[args[0].clone(), args[1].clone(), JsValue::from_bool(is_cd)]);
        let base = self.ide_int("get_ide_addr", &[num(channel as f64)]) + drive as u32 * IFACE_SIZE;
        let iface = Int32Array::new_with_byte_offset_and_length(&self.memory.buffer(), base, 11);
        for at in 0..11 {
            iface.set_index(at, 0);
        }
        iface.set_index(IFACE_STATUS, ATA_SR_DRDY | ATA_SR_DSC);
        iface.set_index(IFACE_DRIVE_CONNECTED, (is_cd || length.is_some()) as i32);
        let Some(length) = length else { return };

        let fields = self.ide_int("ide_drive_fields", &args);
        Int32Array::new_with_byte_offset_and_length(&self.memory.buffer(), fields, 2).set_index(DRIVE_HAS_DISK, 1);
        Float64Array::new_with_byte_offset_and_length(&self.memory.buffer(), fields + DRIVE_DISK_BYTES, 1).set_index(0, length as f64);
        if is_cd {
            iface.set_index(IFACE_STATUS, ATA_SR_DRDY | ATA_SR_DSC | ATA_SR_DRQ | ATA_SR_COND);
            iface.set_index(IFACE_ERROR, ATAPI_SK_UNIT_ATTENTION << 4);
        }
        // the geometry and the CMOS entries are the core's, from the MBR
        if let Some(mbr) = &mbr {
            let at = self.ide_int("ide_mbr_addr", &[]);
            Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, 512).copy_from(mbr);
        }
        self.call("ide_set_geometry", &[args[0].clone(), args[1].clone(), JsValue::from_bool(mbr.is_some())]);
        self.call("ide_push_irq", &[num(channel as f64)]);
    }

    /// A read's bytes to the core (src/ide.js core_read's answer)
    fn ide_serve(&self, channel: usize, drive: usize, id: i32, bytes: &[u8]) {
        let args = [num(channel as f64), num(drive as f64)];
        let at = self.ide_int("ide_io_buffer", &[args[0].clone(), args[1].clone(), num(bytes.len() as f64)]);
        Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, bytes.len() as u32).copy_from(&bytes);
        self.call("ide_read_done", &[args[0].clone(), args[1].clone(), num(id as f64)]);
    }

    /// The core writes `length` bytes at `data` to the image at `start`; notify: tell it when they are there
    pub(crate) fn ide_write(&self, channel: i32, drive: i32, id: i32, start: f64, data: u32, length: i32, notify: bool) {
        {
            let mut drives = self.ide_drives.borrow_mut();
            let Some(image) = drives[channel as usize & 1][drive as usize & 1].image.as_mut() else { return };
            let end = (start as u64 + length.max(0) as u64).min(image.len());
            let start = (start as u64).min(end);
            let bytes = Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), data, (end - start) as u32);
            match image {
                Image::Bytes(image) => bytes.copy_to(&mut image[start as usize..end as usize]),
                Image::Remote(remote) => remote.write(start, &bytes.to_vec()),
            }
        }
        if notify {
            self.call("ide_write_done", &[num(channel as f64), num(drive as f64), num(id as f64)]);
        }
    }

    /// The CD-ROM drive's (the secondary channel's master) fields: the interface's and the drive's
    fn cdrom_fields(&self) -> (Int32Array, u32) {
        let base = self.ide_int("get_ide_addr", &[num(1.0)]);
        let iface = Int32Array::new_with_byte_offset_and_length(&self.memory.buffer(), base, 11);
        (iface, self.ide_int("ide_drive_fields", &[num(1.0), num(0.0)]))
    }

    /// `src` decompressed by the core's zstd (src/rust/zstd.rs; src/browser/starter.js zstd_decompress)
    pub(crate) fn zstd_decompress(&self, size: usize, src: &[u8]) -> Vec<u8> {
        let ctx = self.call("zstd_create_ctx", &[num(src.len() as f64)]);
        let at = self.ide_int("zstd_get_src_ptr", &[ctx.clone()]);
        Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, src.len() as u32).copy_from(src);
        let ptr = self.call("zstd_read", &[ctx.clone(), num(size as f64)]);
        let p = ptr.as_f64().unwrap_or(0.0) as u32;
        let mut out = vec![0; size];
        Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), p, size as u32).copy_to(&mut out);
        self.call("zstd_read_free", &[ptr, num(size as f64)]);
        self.call("zstd_free_ctx", &[ctx]);
        out
    }

    /// The CD out of the drive, as a user pressing its button (src/ide.js eject)
    pub(crate) fn cdrom_eject(&self) {
        if self.ide_drives.borrow_mut()[1][0].image.take().is_none() {
            return;
        }
        let (iface, fields) = self.cdrom_fields();
        let drive = Int32Array::new_with_byte_offset_and_length(&self.memory.buffer(), fields, 16);
        drive.set_index(DRIVE_MEDIUM_CHANGED, MEDIUM_CHANGED_NOT_PRESENT);
        drive.set_index(DRIVE_HAS_DISK, 0);
        Float64Array::new_with_byte_offset_and_length(&self.memory.buffer(), fields + DRIVE_DISK_BYTES, 1).set_index(0, 0.0);
        iface.set_index(IFACE_STATUS, ATA_SR_DRDY | ATA_SR_DSC | ATA_SR_DRQ | ATA_SR_COND);
        self.call("ide_push_irq", &[num(1.0)]);
    }

    /// Another CD into the drive (src/ide.js set_cdrom)
    pub(crate) fn cdrom_set(&self, image: Image) {
        let length = image.len();
        self.ide_drives.borrow_mut()[1][0].image = Some(image);
        let (iface, fields) = self.cdrom_fields();
        let drive = Int32Array::new_with_byte_offset_and_length(&self.memory.buffer(), fields, 16);
        drive.set_index(DRIVE_HAS_DISK, 1);
        Float64Array::new_with_byte_offset_and_length(&self.memory.buffer(), fields + DRIVE_DISK_BYTES, 1).set_index(0, length as f64);
        iface.set_index(IFACE_STATUS, ATA_SR_DRDY | ATA_SR_DSC | ATA_SR_DRQ | ATA_SR_COND);
        iface.set_index(IFACE_ERROR, ATAPI_SK_UNIT_ATTENTION << 4);
        self.call("ide_set_geometry", &[num(1.0), num(0.0), JsValue::from_bool(false)]);
        self.call("ide_push_irq", &[num(1.0)]);
        drive.set_index(DRIVE_MEDIUM_CHANGED, MEDIUM_CHANGED_NOT_PRESENT);
    }

    /// The core tells about a drive: 0 the guest ejected the medium
    pub(crate) fn ide_event(&self, channel: i32, drive: i32, kind: i32) {
        if kind == 0 {
            self.ide_drives.borrow_mut()[channel as usize & 1][drive as usize & 1].image = None;
        }
    }
}
