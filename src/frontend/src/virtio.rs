// The virtio devices of the Rust front end. The transport is the core's (src/rust/cpu/virtio_pci.rs: the common
// configuration, notifications, the ISR, the queues' fields) and so are the device models (src/rust/cpu/virtio_*.rs);
// what src/virtio.js still does around them is here: the function's configuration space with its capabilities (one
// I/O BAR each: common configuration, notifications, ISR, device-specific configuration), the transport's fields
// filled in, a reset (a 0 written to the device status) and the device-specific configuration's fields.
// Devices: virtio-console (src/virtio_console.js: four ports, port 0 the console), virtio-rng, virtio-net (the
// network's card instead of the NE2000: src/frontend/src/net.rs), virtio-blk (its image here), virtio-9p
// (src/frontend/src/fs9p.rs).

use super::{num, Core, Machine};
use js_sys::{Int32Array, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

const VIRTIO_PCI_VENDOR_ID: u16 = 0x1AF4;
const VIRTIO_F_VERSION_1: u32 = 32;
const VIRTIO_PCI_CAP_VENDOR: u8 = 9;
const VIRTIO_PCI_CAP_LENGTH: usize = 16;
const VIRTIO_PCI_CAP_PCI_CFG: u8 = 5;
/// src/rust/cpu/virtio_pci.rs's fields (CORE_* of src/virtio.js)
const F_DEV_FSEL: u32 = 0;
const F_DRV_FSEL: u32 = 1;
const F_DEV_FEAT: u32 = 2;
const F_DRV_FEAT: u32 = 6;
const F_FEATURES_OK: u32 = 10;
const F_STATUS: u32 = 11;
const F_CFG_CHANGED: u32 = 12;
const F_CFG_GEN: u32 = 13;
const F_QSEL: u32 = 14;
const F_ISR: u32 = 15;
const F_NUM_QUEUES: u32 = 16;
const F_BDF: u32 = 17;
const F_NOTIFY_LEN: u32 = 18;
const F_DEVCFG_LEN: u32 = 19;
const F_IRQ_LEVEL: u32 = 21;
const DEVICE_FIELDS: u32 = 32;
const QUEUE_FIELDS: u32 = 10;
const FIELDS: u32 = DEVICE_FIELDS + QUEUE_FIELDS * 16;
/// js::virtio_event's kinds
const EVENT_NOTIFY: i32 = 0;
const EVENT_RESET: i32 = 1;

/// src/virtio_blk.js
const SECTOR: u64 = 512;
const BLK_QUEUE_SIZE: u32 = 256;
const BLK_ID_BYTES: u32 = 20;

/// The common configuration's bytes (src/virtio.js create_common_capability)
const COMMON_BYTES: u32 = 56;

/// What a device is (its model in the core) and what its configuration holds
pub(crate) enum Kind {
    Console { ports: u32, cols: u32, rows: u32 },
    Rng,
    Net { mac: [u8; 6], mtu: u32 },
    Blk { image: Vec<u8>, sectors: u64 },
    /// virtio-9p (src/frontend/src/fs9p.rs): its mount tag
    P9 { tag: Vec<u8> },
    /// virtio-input (src/virtio_input.js): the configuration by (select, subsel) and the selected entry
    Input { config: Vec<((u8, u8), Vec<u8>)>, select: u8, subsel: u8 },
    /// virtio-balloon (src/virtio_balloon.js): its counts are the core model's; the last statistics and the bytes
    /// zeroed by the last free page hinting, as they came
    Balloon { stats: Option<Vec<(u16, f64)>>, zeroed: Option<i32> },
    /// virtio-snd (src/virtio_snd.js): one output stream, the core's model; its samples go to Core::snd
    Snd,
}

/// What virtio-snd played, for the page (src/frontend/src/sound.rs dac_take): its rate, and the samples not yet
/// taken (at most two seconds' worth: older ones go)
#[derive(Default)]
pub(crate) struct SndOutput {
    pub rate: f64,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

pub(crate) struct Device {
    /// the core's index of its transport
    core: i32,
    kind: Kind,
    /// the device-specific configuration's fields' sizes in bytes
    devcfg: Vec<u32>,
    /// each queue's size and notification offset
    pub queues: Vec<(u32, u32)>,
    features: [u32; 4],
}

/// What src/virtio.js's VirtIO takes for a device with I/O BARs
pub(crate) struct Options {
    pub pci_id: u32,
    pub device_id: u16,
    pub subsystem_device_id: u16,
    /// the I/O ports of the common configuration, the notifications, the ISR, the device-specific configuration
    pub ports: [u32; 4],
    pub features: Vec<u32>,
    /// the queues' sizes and notification offsets
    pub queues: Vec<(u32, u32)>,
    pub notify_handlers: u32,
    /// the class, subclass and programming interface (0x000200 as src/virtio.js's default)
    pub class_code: u32,
    /// every queue notifies at the same address
    pub single_handler: bool,
    /// the device-specific configuration's fields (None: no such capability)
    pub devcfg: Option<Vec<u32>>,
}

/// A BAR's size for `bytes`: a power of two, at least 16
fn bar_size(bytes: u32) -> u32 { bytes.max(16).next_power_of_two() }

impl Device {
    /// A field of the device-specific configuration
    fn devcfg_read(&self, field: usize) -> i32 {
        match self.kind {
            Kind::Console { ports, cols, rows } => match field {
                0 => cols as i32,
                1 => rows as i32,
                2 => ports as i32,
                _ => 0,
            },
            Kind::Rng | Kind::Balloon { .. } => 0,
            // jacks, streams, channel maps
            Kind::Snd => match field { 1 | 2 => 1, _ => 0 },
            // select, subsel, the selected entry's size, reserved, its bytes as 32 dwords
            Kind::Input { ref config, select, subsel } => {
                let entry = config.iter().find(|(key, _)| *key == (select, subsel)).map(|(_, v)| &v[..]).unwrap_or(&[]);
                match field {
                    0 => select as i32,
                    1 => subsel as i32,
                    2 => entry.len() as i32,
                    3 | 4 => 0,
                    _ => {
                        let at = 4 * (field - 5);
                        (0..4).map(|i| (entry.get(at + i).copied().unwrap_or(0) as i32) << (8 * i)).fold(0, |a, b| a | b)
                    },
                }
            },
            // the tag's length, its bytes
            Kind::P9 { ref tag } => if field == 0 { tag.len() as i32 } else { tag.get(field - 1).copied().unwrap_or(0) as i32 },
            // capacity (two dwords), size_max, seg_max, the geometry (none), blk_size
            Kind::Blk { sectors, .. } => match field {
                0 => sectors as u32 as i32,
                1 => (sectors >> 32) as i32,
                3 => BLK_QUEUE_SIZE as i32 - 2,
                7 => SECTOR as i32,
                _ => 0,
            },
            // the MAC, status (link up), the queue pairs, the MTU
            Kind::Net { mac, mtu } => match field {
                0..=5 => mac[field] as i32,
                6 | 7 => 1,
                8 => mtu as i32,
                _ => 0,
            },
        }
    }
}

impl Core {
    fn fields(&self, d: i32) -> Int32Array {
        let at = self.call("virtio_pci_fields", &[num(d as f64)]).as_f64().unwrap_or(0.0) as u32;
        Int32Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, FIELDS)
    }

    /// A device as src/virtio.js's VirtIO makes one: its function's configuration space, the transport's fields, a reset
    pub(crate) fn virtio_add(&self, o: Options, kind: Kind) -> Result<i32, String> {
        let d = self.call("virtio_pci_new", &[]).as_f64().unwrap_or(-1.0) as i32;
        if d < 0 {
            return Err("the core's virtio transport has no room for another device".into());
        }
        let mut space = [0u8; 256];
        let [vl, vh] = VIRTIO_PCI_VENDOR_ID.to_le_bytes();
        let [dl, dh] = o.device_id.to_le_bytes();
        let [sl, sh] = o.subsystem_device_id.to_le_bytes();
        // vendor, device, command (I/O, memory, bus master; no INTx disable), status (a capabilities list), revision 1,
        // class 00 02 00 (as src/virtio.js), subsystem, the capabilities at 0x40, interrupt pin A
        let [prog, sub, class, _] = o.class_code.to_le_bytes();
        space[..12].copy_from_slice(&[vl, vh, dl, dh, 0x07, 0x05, 0x10, 0x00, 0x01, prog, sub, class]);
        space[0x2C..0x30].copy_from_slice(&[vl, vh, sl, sh]);
        space[0x34] = 0x40;
        space[0x3D] = 0x01;

        let notify_bytes = 2 * o.notify_handlers;
        let devcfg_bytes: u32 = o.devcfg.iter().flatten().sum();
        let multiplier: u32 = if o.single_handler { 0 } else { 2 };
        // (type, BAR, its port, its bytes, extra: the notification multiplier)
        let mut caps: Vec<(u8, u8, u32, u32, Vec<u8>)> = vec![
            (1, 0, o.ports[0], COMMON_BYTES, vec![]),
            (2, 1, o.ports[1], notify_bytes, multiplier.to_le_bytes().to_vec()),
            (3, 2, o.ports[2], 1, vec![]),
        ];
        if o.devcfg.is_some() {
            caps.push((4, 3, o.ports[3], devcfg_bytes, vec![]));
        }
        let mut next = 0x40usize;
        let mut bars = vec![];
        for (ty, bar, port, bytes, extra) in caps {
            let at = next;
            let len = VIRTIO_PCI_CAP_LENGTH + extra.len();
            next = at + len;
            let size = bar_size(bytes);
            space[at..at + 5].copy_from_slice(&[VIRTIO_PCI_CAP_VENDOR, next as u8, len as u8, ty, bar]);
            // offset 0 in the BAR, the whole BAR its length
            space[at + 12..at + 16].copy_from_slice(&size.to_le_bytes());
            space[at + 16..at + 16 + extra.len()].copy_from_slice(&extra);
            let bar_at = 0x10 + 4 * bar as usize;
            space[bar_at..bar_at + 4].copy_from_slice(&(port & 0xFFFE | 1).to_le_bytes());
            bars.push((bar, size));
        }
        // the PCI configuration access capability ends the list
        space[next..next + 4].copy_from_slice(&[VIRTIO_PCI_CAP_VENDOR, 0, (VIRTIO_PCI_CAP_LENGTH + 4) as u8, VIRTIO_PCI_CAP_PCI_CFG]);

        // the transport's fields (src/virtio.js use_core)
        let f = self.fields(d);
        f.fill(0, 0, FIELDS);
        let mut features = [0u32; 4];
        for &bit in &o.features {
            features[bit as usize >> 5] |= 1 << (bit & 31);
        }
        f.set_index(F_BDF, o.pci_id as i32);
        f.set_index(F_NUM_QUEUES, o.queues.len() as i32);
        f.set_index(F_NOTIFY_LEN, notify_bytes as i32);
        f.set_index(F_DEVCFG_LEN, devcfg_bytes as i32);
        for i in 0..4 {
            f.set_index(F_DEV_FEAT + i, features[i as usize] as i32);
            f.set_index(F_DRV_FEAT + i, features[i as usize] as i32);
        }
        let device = Device { core: d, kind, devcfg: o.devcfg.unwrap_or_default(), queues: o.queues, features };
        // (the space through the core's memory)
        let at = self.bytes_to_core(&space);
        self.call("pci_add_function", &[num(o.pci_id as f64), num(at)]);
        self.call("v86_free", &[num(at)]);
        for (bar, size) in bars {
            self.call("pci_set_bar", &[num(o.pci_id as f64), num(bar as f64), num(size as f64), JsValue::from_bool(false)]);
        }
        self.virtio_reset(&device);
        self.call("virtio_pci_activate", &[num(d as f64)]);
        self.virtio.borrow_mut().push(device);
        Ok(d)
    }

    /// src/virtio.js VirtIO.reset: the feature selections, the driver's features (all offered), the status, the
    /// queues (disabled, no rings, their supported sizes), the configuration's change; the interrupt lowered
    fn virtio_reset(&self, device: &Device) {
        let f = self.fields(device.core);
        for i in [F_DEV_FSEL, F_DRV_FSEL, F_STATUS, F_QSEL, F_CFG_CHANGED, F_CFG_GEN] {
            f.set_index(i, 0);
        }
        for i in 0..4 {
            f.set_index(F_DRV_FEAT + i, device.features[i as usize] as i32);
        }
        f.set_index(F_FEATURES_OK, 1);
        for (i, &(size, notify_offset)) in device.queues.iter().enumerate() {
            let base = DEVICE_FIELDS + QUEUE_FIELDS * i as u32;
            f.fill(0, base, base + QUEUE_FIELDS);
            f.set_index(base, size as i32);
            f.set_index(base + 1, size as i32);
            f.set_index(base + 3, notify_offset as i32);
        }
        self.call("virtio_pci_lower_irq", &[num(device.core as f64)]);
    }

    /// The core's transport: a reset (the driver wrote 0 to the status); notifications and DRIVER_OK are the core's
    /// models'
    pub(crate) fn virtio_event(&self, d: i32, kind: i32, _value: i32) {
        let is_9p = matches!(self.virtio.borrow().iter().find(|x| x.core == d).map(|x| &x.kind), Some(Kind::P9 { .. }));
        let is_snd = matches!(self.virtio.borrow().iter().find(|x| x.core == d).map(|x| &x.kind), Some(Kind::Snd));
        if kind == EVENT_RESET && is_snd {
            self.call("virtio_snd_reset", &[]);
        }
        if kind == EVENT_RESET {
            if is_9p {
                self.fs9p_reset();
            }
            let devices = self.virtio.borrow();
            if let Some(device) = devices.iter().find(|x| x.core == d) {
                self.virtio_reset(device);
            }
        }
        else if kind == EVENT_NOTIFY && is_9p {
            self.fs9p_notify();
        }
    }

    /// The device-specific configuration: a read of `size` bits at `offset` (a narrower one its part of the field, a
    /// wider one the whole field), or a write (its fields are read-only here)
    pub(crate) fn virtio_config(&self, d: i32, offset: i32, size: i32, write: bool, value: i32) -> i32 {
        // (virtio-input's select and subsel, its writable fields)
        if write {
            if let Some(Kind::Input { select, subsel, .. }) = self.virtio.borrow_mut().iter_mut().find(|x| x.core == d).map(|x| &mut x.kind) {
                match offset {
                    0 => *select = value as u8,
                    1 => *subsel = value as u8,
                    _ => {},
                }
            }
            return 0;
        }
        let devices = self.virtio.borrow();
        let device = match devices.iter().find(|x| x.core == d) {
            Some(device) => device,
            None => return 0,
        };
        // (virtio-balloon: num_pages, actual, free_page_hint_cmd_id from the core's model)
        if let Kind::Balloon { .. } = device.kind {
            let field = offset as u32 / 4;
            return if field < 3 { self.balloon_state(d).get_index(field) } else { 0 };
        }
        let size = size & 0xFF;
        let mut start = 0;
        for (i, &bytes) in device.devcfg.iter().enumerate() {
            let offset = offset as u32;
            if offset >= start && offset < start + bytes {
                if write {
                    return 0;
                }
                let v = device.devcfg_read(i);
                if size as u32 >= 8 * bytes {
                    return v;
                }
                return v >> ((offset - start) << 3) & ((1i64 << size) - 1) as i32;
            }
            start += bytes;
        }
        if write { 0 } else if size == 32 { -1 } else { (1 << size) - 1 }
    }

    /// From a device model: a console port's output; virtio-net's frame to send (0) or the driver's MAC address (1)
    pub(crate) fn virtio_model_event(&self, d: i32, kind: i32, data: u32, length: i32) {
        let bytes = || Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), data, length.max(0) as u32).to_vec();
        let mut devices = self.virtio.borrow_mut();
        match devices.iter_mut().find(|x| x.core == d).map(|x| &mut x.kind) {
            Some(Kind::Console { .. }) => {
                let mut out = self.console_output.borrow_mut();
                if let Some(port) = out.get_mut(kind as usize) {
                    port.extend_from_slice(&bytes());
                }
            },
            // statistics (tag and value pairs, 10 bytes each), the end of free page hinting (the bytes zeroed)
            Some(Kind::Balloon { stats, zeroed }) => {
                let data = bytes();
                if kind == 0 {
                    *stats = Some(data.chunks_exact(10).map(|c| {
                        (u16::from_le_bytes([c[0], c[1]]), u64::from_le_bytes(c[2..10].try_into().unwrap()) as f64)
                    }).collect());
                }
                else if kind == 1 && data.len() >= 4 {
                    *zeroed = Some(i32::from_le_bytes(data[..4].try_into().unwrap()));
                }
            },
            // the stream started (odd kinds: its rate), or samples (even: kind >> 1 is the format: bit 0 S32, bits
            // 1-3 the channels, bits 4 on the rate)
            Some(Kind::Snd) => {
                let data = bytes();
                let mut out = self.snd.borrow_mut();
                if kind & 1 != 0 {
                    if data.len() >= 4 {
                        out.rate = u32::from_le_bytes(data[..4].try_into().unwrap()) as f64;
                    }
                    return;
                }
                let k = kind as u32 >> 1;
                let (s32, channels) = (k & 1 != 0, (k >> 1 & 7).max(1) as usize);
                out.rate = (k >> 4) as f64;
                let width = if s32 { 4 } else { 2 };
                for frame in data.chunks_exact(width * channels) {
                    let sample = |at: usize| if s32 {
                        i32::from_le_bytes(frame[at..at + 4].try_into().unwrap()) as f32 / 2147483648.0
                    }
                    else {
                        i16::from_le_bytes([frame[at], frame[at + 1]]) as f32 / 32768.0
                    };
                    let l = sample(0);
                    out.left.push(l);
                    out.right.push(if channels == 1 { l } else { sample(width) });
                }
                let keep = (2.0 * out.rate.max(8000.0)) as usize;
                if out.left.len() > keep {
                    let drop = out.left.len() - keep;
                    out.left.drain(..drop);
                    out.right.drain(..drop);
                }
            },
            Some(Kind::Net { mac, .. }) => {
                if kind == 1 && length >= 6 {
                    mac.copy_from_slice(&bytes()[..6]);
                }
                else if kind == 0 {
                    drop(devices);
                    self.net_send(data, length);
                }
            },
            _ => {},
        }
    }

    /// virtio-input as src/virtio_input.js makes it (00:10.0, ports 0x6800...: an event and a status queue), a keyboard
    /// or a tablet with QEMU's configuration, its model the core's: the core's index of its transport
    pub(crate) fn virtio_input_setup(&self, keyboard: bool) -> Result<i32, String> {
        const CFG_ID_NAME: u8 = 0x01;
        const CFG_ID_DEVIDS: u8 = 0x03;
        const CFG_EV_BITS: u8 = 0x11;
        const CFG_ABS_INFO: u8 = 0x12;
        const EV_KEY: u8 = 1;
        const EV_REL: u8 = 2;
        const EV_ABS: u8 = 3;
        const EV_LED: u8 = 0x11;
        const EV_REP: u8 = 0x14;
        const ABS_MAX: u32 = 0x7FFF;
        // (src/virtio_input.js EXTENDED_KEYS' key codes, KEY_PAUSE)
        const EXTENDED: [u16; 29] = [165, 163, 96, 97, 113, 164, 166, 114, 115, 98, 99, 100, 102, 103, 104, 105, 106, 107,
            108, 109, 110, 111, 125, 126, 127, 116, 142, 143, 119];
        let bitmap = |bits: &[u16]| {
            let mut bytes = vec![0u8; bits.iter().max().map_or(0, |&m| (m as usize >> 3) + 1)];
            for &bit in bits {
                bytes[bit as usize >> 3] |= 1 << (bit & 7);
            }
            bytes
        };
        let u16s = |words: &[u16]| words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
        let axis = |max: u32| [0, max, 0, 0, 0].iter().flat_map(|w: &u32| w.to_le_bytes()).collect::<Vec<u8>>();
        let name = if keyboard { "QEMU Virtio Keyboard\0" } else { "QEMU Virtio Tablet\0" };
        let mut config = vec![
            ((CFG_ID_NAME, 0), name.as_bytes().to_vec()),
            ((CFG_ID_DEVIDS, 0), u16s(&[6, 0x0627, if keyboard { 1 } else { 3 }, if keyboard { 1 } else { 2 }])),
        ];
        if keyboard {
            let mut keys: Vec<u16> = (1..=0x58).filter(|&c| c != 0x54 && c != 0x55).collect();
            keys.extend_from_slice(&EXTENDED);
            config.push(((CFG_EV_BITS, EV_KEY), bitmap(&keys)));
            config.push(((CFG_EV_BITS, EV_REP), vec![0]));
            config.push(((CFG_EV_BITS, EV_LED), bitmap(&[0, 1, 2])));
        }
        else {
            // BTN_LEFT, _RIGHT, _MIDDLE, _SIDE, _EXTRA, BTN_TOUCH, BTN_GEAR_DOWN, _UP; ABS_X, ABS_Y; REL_WHEEL
            config.push(((CFG_EV_BITS, EV_KEY), bitmap(&[0x110, 0x111, 0x112, 0x113, 0x114, 0x14A, 0x150, 0x151])));
            config.push(((CFG_EV_BITS, EV_ABS), bitmap(&[0, 1])));
            config.push(((CFG_EV_BITS, EV_REL), vec![0, 1]));
            config.push(((CFG_ABS_INFO, 0), axis(ABS_MAX)));
            config.push(((CFG_ABS_INFO, 1), axis(ABS_MAX)));
        }
        let mut devcfg = vec![1, 1, 1, 1, 4];
        devcfg.extend(std::iter::repeat(4).take(32));
        let d = self.virtio_add(Options {
            pci_id: 0x10 << 3,
            device_id: 0x1052,
            subsystem_device_id: 18,
            ports: [0x6800, 0x6900, 0x6700, 0x6600],
            features: vec![VIRTIO_F_VERSION_1],
            queues: vec![(64, 0), (64, 1)],
            notify_handlers: 2,
            class_code: if keyboard { 0x090000 } else { 0x098000 },
            single_handler: false,
            devcfg: Some(devcfg),
        }, Kind::Input { config, select: 0, subsel: 0 })?;
        self.call("virtio_input_attach", &[num(d as f64)]);
        Ok(d)
    }

    /// virtio-snd as src/virtio_snd.js makes it (00:0f.0, ports 0x7800...: control, event, transmit and receive
    /// queues), its model the core's
    pub(crate) fn virtio_snd_setup(&self) -> Result<(), String> {
        let d = self.virtio_add(Options {
            pci_id: 0x0F << 3,
            device_id: 0x1059,
            subsystem_device_id: 25,
            ports: [0x7800, 0x7900, 0x7700, 0x7600],
            features: vec![VIRTIO_F_VERSION_1],
            queues: vec![(64, 0), (64, 1), (64, 2), (64, 3)],
            notify_handlers: 4,
            class_code: 0x040100,
            single_handler: false,
            devcfg: Some(vec![4, 4, 4]),
        }, Kind::Snd)?;
        self.call("virtio_snd_attach", &[num(d as f64)]);
        Ok(())
    }

    /// The core's virtio-balloon counts: num_pages, actual, free_page_hint_cmd_id, bytes zeroed
    pub(crate) fn balloon_state(&self, d: i32) -> Int32Array {
        let at = self.call("virtio_balloon_state", &[num(d as f64)]).as_f64().unwrap_or(0.0) as u32;
        Int32Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, 4)
    }

    /// virtio-balloon as src/virtio_balloon.js makes it (00:0b.0, ports 0xD800...: inflate, deflate, statistics,
    /// free page hints), its model the core's: the core's index of its transport
    pub(crate) fn virtio_balloon_setup(&self) -> Result<i32, String> {
        // VIRTIO_BALLOON_F_STATS_VQ, _FREE_PAGE_HINT
        let d = self.virtio_add(Options {
            pci_id: 0x0B << 3,
            device_id: 0x1045,
            subsystem_device_id: 5,
            ports: [0xD800, 0xD900, 0xD700, 0xD600],
            features: vec![1, 3, VIRTIO_F_VERSION_1],
            queues: vec![(32, 0), (32, 0), (2, 1), (64, 2)],
            notify_handlers: 3,
            class_code: 0x000200,
            single_handler: false,
            devcfg: Some(vec![4, 4, 4]),
        }, Kind::Balloon { stats: None, zeroed: None })?;
        self.call("virtio_balloon_attach", &[num(d as f64)]);
        Ok(d)
    }

    /// virtio-rng as src/virtio_rng.js makes it (00:0d.0, ports 0xE800...), its model the core's with a key from the
    /// host's randomness
    pub(crate) fn virtio_rng_setup(&self) -> Result<(), String> {
        let d = self.virtio_add(Options {
            pci_id: 0x0D << 3,
            device_id: 0x1044,
            subsystem_device_id: 4,
            ports: [0xE800, 0xE900, 0xE700, 0xE600],
            features: vec![VIRTIO_F_VERSION_1],
            queues: vec![(64, 0)],
            notify_handlers: 1,
            class_code: 0x000200,
            single_handler: true,
            devcfg: Some(vec![]),
        }, Kind::Rng)?;
        let mut key = vec![num(d as f64)];
        let crypto = super::get(&js_sys::global(), "crypto");
        let words = js_sys::Uint32Array::new_with_length(8);
        if let Ok(f) = super::get(&crypto, "getRandomValues").dyn_into::<js_sys::Function>() {
            let _ = f.call1(&crypto, &words);
        }
        for i in 0..8 {
            // (without crypto: Math.random)
            let w = words.get_index(i);
            key.push(num(if w != 0 { w as f64 } else { (js_sys::Math::random() * 4294967296.0).floor() }));
        }
        self.call("virtio_rng_attach", &key);
        Ok(())
    }

    /// virtio-net as src/virtio_net.js makes it (00:0a.0, ports 0xC800..., one queue pair and the control queue, a MAC
    /// address 00:22:15:xx:xx:xx, MTU 1500), its model the core's: the core's index of its transport
    pub(crate) fn virtio_net_setup(&self) -> Result<i32, String> {
        let random = || (js_sys::Math::random() * 255.0) as u8;
        let mac = [0x00, 0x22, 0x15, random(), random(), random()];
        // VIRTIO_NET_F_MAC, _STATUS, _MQ, _MTU, _CTRL_VQ, _CTRL_MAC_ADDR
        let d = self.virtio_add(Options {
            pci_id: 0x0A << 3,
            device_id: 0x1041,
            subsystem_device_id: 1,
            ports: [0xC800, 0xC900, 0xC700, 0xC600],
            features: vec![5, 16, 22, 3, 17, 23, VIRTIO_F_VERSION_1],
            queues: vec![(1024, 0), (1024, 1), (16, 2)],
            notify_handlers: 3,
            class_code: 0x000200,
            single_handler: false,
            devcfg: Some(vec![1, 1, 1, 1, 1, 1, 2, 2, 2]),
        }, Kind::Net { mac, mtu: 1500 })?;
        self.call("virtio_net_attach", &[num(d as f64)]);
        Ok(d)
    }

    /// virtio-console as src/virtio_console.js makes it (00:0c.0, ports 0xB800..., four ports), its model the core's
    pub(crate) fn virtio_console_setup(&self) -> Result<(), String> {
        const PORTS: u32 = 4;
        let mut queues = vec![(16, 0), (16, 1), (16, 2), (16, 3)];
        for _ in 1..PORTS {
            queues.push((16, 0));
            queues.push((8, 1));
        }
        let d = self.virtio_add(Options {
            pci_id: 0x0C << 3,
            device_id: 0x1043,
            subsystem_device_id: 3,
            ports: [0xB800, 0xB900, 0xB700, 0xB600],
            // VIRTIO_CONSOLE_F_SIZE, VIRTIO_CONSOLE_F_MULTIPORT
            features: vec![0, 1, VIRTIO_F_VERSION_1],
            queues,
            notify_handlers: 4,
            class_code: 0x000200,
            single_handler: false,
            devcfg: Some(vec![2, 2, 4, 4]),
        }, Kind::Console { ports: PORTS, cols: 80, rows: 25 })?;
        self.call("virtio_console_attach", &[num(d as f64), num(PORTS as f64)]);
        self.call("virtio_console_set_size", &[num(d as f64), num(80.0), num(25.0)]);
        *self.console_output.borrow_mut() = vec![Vec::new(); PORTS as usize];
        Ok(())
    }

    /// virtio-blk as src/virtio_blk.js makes it (00:0e.0, ports 0xF800..., one queue of 256), its model the core's
    /// and its image here
    pub(crate) fn virtio_blk_setup(&self, image: Vec<u8>, readonly: bool) -> Result<(), String> {
        let sectors = image.len() as u64 / SECTOR;
        // VIRTIO_BLK_F_SEG_MAX, _BLK_SIZE, _FLUSH (and _RO)
        let mut features = vec![2, 6, 9, VIRTIO_F_VERSION_1];
        if readonly {
            features.push(5);
        }
        let d = self.virtio_add(Options {
            pci_id: 0x0E << 3,
            device_id: 0x1042,
            subsystem_device_id: 2,
            ports: [0xF800, 0xF900, 0xF700, 0xF600],
            features,
            queues: vec![(BLK_QUEUE_SIZE, 0)],
            notify_handlers: 1,
            class_code: 0x000200,
            single_handler: true,
            devcfg: Some(vec![4, 4, 4, 4, 2, 1, 1, 4]),
        }, Kind::Blk { image, sectors })?;
        self.call("virtio_blk_attach", &[num(d as f64), num(sectors as f64), JsValue::from_bool(readonly)]);
        // (an empty ID)
        let at = self.call("virtio_blk_id", &[num(d as f64)]).as_f64().unwrap_or(0.0) as u32;
        Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, BLK_ID_BYTES).fill(0, 0, BLK_ID_BYTES);
        Ok(())
    }

    /// From the core's virtio-blk: read or write `length` bytes of the image at `offset` for request `id` (at once)
    pub(crate) fn virtio_blk_io(&self, d: i32, id: i32, write: bool, offset: f64, length: i32) {
        let status = {
            let mut devices = self.virtio.borrow_mut();
            match devices.iter_mut().find(|x| x.core == d).map(|x| &mut x.kind) {
                Some(Kind::Blk { image, .. }) => {
                    let (start, length) = (offset as usize, length.max(0) as usize);
                    let at = self.call("virtio_blk_buffer", &[num(id as f64)]).as_f64().unwrap_or(0.0) as u32;
                    let view = Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, length as u32);
                    match image.get_mut(start..start + length) {
                        Some(part) if write => { view.copy_to(part); 0 },
                        Some(part) => { view.copy_from(part); 0 },
                        None => 1,
                    }
                },
                _ => 1,
            }
        };
        self.call("virtio_blk_done", &[num(id as f64), num(status as f64)]);
    }

    /// virtio-blk's image (for a state, and the page)
    pub(crate) fn virtio_blk_image(&self) -> Option<Vec<u8>> {
        self.virtio.borrow().iter().find_map(|x| match &x.kind { Kind::Blk { image, .. } => Some(image.clone()), _ => None })
    }

    /// The core's index of the device of this kind ("console", "rng", "net", "blk", "9p", "input", "balloon", "snd")
    pub(crate) fn virtio_find(&self, kind: &str) -> Option<i32> {
        self.virtio.borrow().iter().find(|x| kind == match x.kind {
            Kind::Console { .. } => "console",
            Kind::Rng => "rng",
            Kind::Net { .. } => "net",
            Kind::Blk { .. } => "blk",
            Kind::P9 { .. } => "9p",
            Kind::Input { .. } => "input",
            Kind::Balloon { .. } => "balloon",
            Kind::Snd => "snd",
        }).map(|x| x.core)
    }

    /// src/virtio.js VirtIO.set_state on the core's transport: the feature selections, the device's and the driver's
    /// features, features_ok, the status, the configuration's change and generation, the ISR, the selected queue
    /// (`words`: those six in that order), then each queue's ten numbers (VirtQueue.set_state)
    pub(crate) fn virtio_set_transport(&self, d: i32, select: [f64; 2], device_feature: &[u32], driver_feature: &[u32],
        words: [f64; 6], queues: &[[f64; 10]]) -> Result<(), String>
    {
        let expected = self.virtio.borrow().iter().find(|x| x.core == d).map(|x| x.queues.len()).unwrap_or(0);
        if queues.len() != expected {
            return Err(format!("the state's virtio device has {} queues, this machine's {}", queues.len(), expected));
        }
        let f = self.fields(d);
        let int = |x: f64| x as i64 as i32;
        f.set_index(F_DEV_FSEL, int(select[0]));
        f.set_index(F_DRV_FSEL, int(select[1]));
        for i in 0..4 {
            if let Some(&w) = device_feature.get(i as usize) { f.set_index(F_DEV_FEAT + i, w as i32); }
            if let Some(&w) = driver_feature.get(i as usize) { f.set_index(F_DRV_FEAT + i, w as i32); }
        }
        let [features_ok, status, changed, generation, isr, qsel] = words.map(int);
        f.set_index(F_FEATURES_OK, features_ok);
        f.set_index(F_STATUS, status);
        f.set_index(F_CFG_CHANGED, changed);
        f.set_index(F_CFG_GEN, generation);
        f.set_index(F_ISR, isr);
        // (the interrupt's line is the interrupt controllers' state, restored with them)
        f.set_index(F_IRQ_LEVEL, (isr != 0) as i32);
        f.set_index(F_QSEL, qsel);
        for (i, q) in queues.iter().enumerate() {
            let base = DEVICE_FIELDS + QUEUE_FIELDS * i as u32;
            for k in 0..9 {
                f.set_index(base + k, int(q[k as usize]));
            }
            // the used ring's index as virtio.js before its wrapping fix (a state without the marker 1)
            f.set_index(base + 9, (q[9] != 1.0) as i32);
        }
        Ok(())
    }

    /// virtio-console's size from a state (src/virtio_console.js set_state)
    pub(crate) fn virtio_console_size(&self, d: i32, cols: u32, rows: u32) {
        for device in self.virtio.borrow_mut().iter_mut().filter(|x| x.core == d) {
            if let Kind::Console { cols: c, rows: r, .. } = &mut device.kind {
                (*c, *r) = (cols, rows);
            }
        }
        self.call("virtio_console_set_size", &[num(d as f64), num(cols as f64), num(rows as f64)]);
    }

    /// virtio-input's selected configuration entry from a state (src/virtio_input.js set_state)
    pub(crate) fn virtio_input_select(&self, d: i32, select: u8, subsel: u8) {
        for device in self.virtio.borrow_mut().iter_mut().filter(|x| x.core == d) {
            if let Kind::Input { select: s, subsel: u, .. } = &mut device.kind {
                (*s, *u) = (select, subsel);
            }
        }
    }

    pub(crate) fn set_virtio_blk_image(&self, new: Vec<u8>) {
        for device in self.virtio.borrow_mut().iter_mut() {
            if let Kind::Blk { image, .. } = &mut device.kind {
                if image.len() == new.len() {
                    *image = new;
                    return;
                }
            }
        }
    }

    fn console(&self) -> Option<i32> {
        self.virtio.borrow().iter().find(|x| matches!(x.kind, Kind::Console { .. })).map(|x| x.core)
    }
}

impl Machine {
    /// With the core and virtio-balloon's index, if there is one
    fn balloon(&self, f: impl FnOnce(&Core, i32)) {
        let core = self.core.borrow();
        let core = core.as_ref().unwrap();
        if let Some(d) = core.virtio_balloon.get() {
            f(core, d);
        }
    }
}

#[wasm_bindgen]
impl Machine {
    /// virtio-blk's image as it is now (undefined without one)
    pub fn virtio_blk_image(&self) -> Option<Uint8Array> {
        self.core.borrow().as_ref().unwrap().virtio_blk_image().map(|i| Uint8Array::from(&i[..]))
    }

    /// virtio-balloon (src/virtio_balloon.js Inflate, Deflate): the balloon's target grows or shrinks by `pages`
    /// (4 KB each); the driver gives pages up or takes them back
    pub fn balloon_inflate(&self, pages: i32) { self.balloon(|core, d| {
        let state = core.balloon_state(d);
        state.set_index(0, state.get_index(0) + pages);
        core.call("virtio_balloon_config_changed", &[num(d as f64)]);
    }); }

    pub fn balloon_deflate(&self, pages: i32) { self.balloon_inflate(-pages) }

    /// The balloon's target and the pages the driver gave up: [num_pages, actual] (empty: no balloon)
    pub fn balloon_pages(&self) -> Vec<i32> {
        let mut out = vec![];
        self.balloon(|core, d| { let s = core.balloon_state(d); out = vec![s.get_index(0), s.get_index(1)]; });
        out
    }

    /// The driver's memory statistics asked for (src/virtio_balloon.js GetStats); they come in a later slice:
    /// balloon_take_stats
    pub fn balloon_get_stats(&self) { self.balloon(|core, d| { core.call("virtio_balloon_get_stats", &[num(d as f64)]); }); }

    /// The statistics that came since the last call: { MEMFREE: bytes, ... } (src/virtio_balloon.js STAT_NAMES), or
    /// undefined
    pub fn balloon_take_stats(&self) -> JsValue {
        const NAMES: [&str; 10] = ["SWAP_IN", "SWAP_OUT", "MAJFLT", "MINFLT", "MEMFREE", "MEMTOT", "AVAIL", "CACHES",
            "HTLB_PGALLOC", "HTLB_PGFAIL"];
        let core = self.core.borrow();
        let mut devices = core.as_ref().unwrap().virtio.borrow_mut();
        for device in devices.iter_mut() {
            if let Kind::Balloon { stats, .. } = &mut device.kind {
                if let Some(stats) = stats.take() {
                    let o = js_sys::Object::new();
                    for (tag, value) in stats {
                        if let Some(name) = NAMES.get(tag as usize) {
                            let _ = js_sys::Reflect::set(&o, &JsValue::from_str(name), &num(value));
                        }
                    }
                    return o.into();
                }
            }
        }
        JsValue::UNDEFINED
    }

    /// Free page hinting (src/virtio_balloon.js Cleanup): the pages the guest hints free are zeroed (a smaller
    /// state); its end comes in a later slice: balloon_take_zeroed
    pub fn balloon_cleanup(&self) { self.balloon(|core, d| { core.call("virtio_balloon_cleanup", &[num(d as f64)]); }); }

    /// The bytes the last free page hinting zeroed, once it ended (since the last call), or undefined
    pub fn balloon_take_zeroed(&self) -> Option<i32> {
        let core = self.core.borrow();
        let mut devices = core.as_ref().unwrap().virtio.borrow_mut();
        devices.iter_mut().find_map(|device| match &mut device.kind {
            Kind::Balloon { zeroed, .. } => zeroed.take(),
            _ => None,
        })
    }

    /// What the guest wrote to a virtio-console port since the last call (/dev/hvc0 is port 0)
    pub fn take_console(&self, port: u32) -> Vec<u8> {
        let core = self.core.borrow();
        let mut out = core.as_ref().unwrap().console_output.borrow_mut();
        out.get_mut(port as usize).map(std::mem::take).unwrap_or_default()
    }

    /// Bytes for a virtio-console port's reader (taken when the driver has a buffer for them, else dropped, as
    /// src/virtio_console.js)
    pub fn console_send(&self, port: u32, bytes: &[u8]) {
        let core = self.core.borrow();
        let core = core.as_ref().unwrap();
        if let Some(d) = core.console() {
            let at = core.call("virtio_scratch", &[num(bytes.len() as f64)]).as_f64().unwrap_or(0.0) as u32;
            Uint8Array::new_with_byte_offset_and_length(&core.memory.buffer(), at, bytes.len() as u32).copy_from(bytes);
            core.call("virtio_console_input", &[num(d as f64), num(port as f64), num(bytes.len() as f64)]);
        }
    }
}
