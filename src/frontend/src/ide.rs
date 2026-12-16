// The IDE drives of the Rust front end: the controller, its registers, commands and DMA are the core's
// (src/rust/cpu/ide.rs, which answers the ports); here, as in src/ide.js, the channels' and drives' set-up, the
// images (kept here: hard disk images and CD-ROMs) and the core's reads and writes of them.

use super::{num, Core};
use js_sys::{Float64Array, Int32Array, Uint8Array};
use wasm_bindgen::JsValue;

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
    pub image: Option<Vec<u8>>,
}

impl Core {
    fn ide_int(&self, name: &str, args: &[JsValue]) -> u32 { self.call(name, args).as_f64().unwrap_or(0.0) as u32 }

    /// The controller as src/cpu.js makes it: the primary channel with hda (and hdb) when there is a hard disk, the
    /// secondary channel's master a CD-ROM drive (with `cdrom` or empty) (src/ide.js IDEController)
    pub(crate) fn ide_setup(&self, hda: Option<Vec<u8>>, hdb: Option<Vec<u8>>, cdrom: Option<Vec<u8>>) {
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
            (d.is_cd, image.map(|i| i.len()), image.filter(|i| i.len() >= 512 && !d.is_cd).map(|i| i[..512].to_vec()))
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

    /// The core asks for `length` bytes of the image at `start` (read `id`) (src/ide.js core_read)
    pub(crate) fn ide_read(&self, channel: i32, drive: i32, id: i32, start: f64, length: f64) {
        let bytes = {
            let drives = self.ide_drives.borrow();
            let Some(image) = drives[channel as usize & 1][drive as usize & 1].image.as_ref() else { return };
            let end = ((start + length) as usize).min(image.len());
            let start = (start as usize).min(end);
            image[start..end].to_vec()
        };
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
            let end = (start as usize + length.max(0) as usize).min(image.len());
            let start = (start as usize).min(end);
            Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), data, (end - start) as u32).copy_to(&mut image[start..end]);
        }
        if notify {
            self.call("ide_write_done", &[num(channel as f64), num(drive as f64), num(id as f64)]);
        }
    }

    /// The core tells about a drive: 0 the guest ejected the medium
    pub(crate) fn ide_event(&self, channel: i32, drive: i32, kind: i32) {
        if kind == 0 {
            self.ide_drives.borrow_mut()[channel as usize & 1][drive as usize & 1].image = None;
        }
    }
}
