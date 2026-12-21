// The floppy drives of the Rust front end: the controller is the core's (src/rust/cpu/floppy.rs); here, as in
// src/floppy.js, the drives' set-up, the disk images (kept here) and the core's requests for their bytes.

use super::{num, Core};
use js_sys::Uint8Array;

/// struct Fdc: where the two struct Drive are, and their size (src/floppy.js FDC_DRIVES, FDC_DRIVE_SIZE)
const FDC_DRIVES: u32 = 144;
const FDC_DRIVE_SIZE: u32 = 44;
/// struct Drive's 32-bit fields
const DRIVE_TYPE: u32 = 0;
const MAX_TRACK: u32 = 1;
const MAX_HEAD: u32 = 2;
const MAX_SECT: u32 = 3;
const CURR_SECT: u32 = 6;
const READ_ONLY: u32 = 8;
const MEDIA_CHANGED: u32 = 9;
const HAS_MEDIA: u32 = 10;
/// CMOS: 1.44 MB 3.5" drives (src/floppy.js: the type of a drive without a disk or a format)
const CMOS_FDD_TYPE_1440: i32 = 4;
const CMOS_FLOPPY_DRIVE_TYPE: i32 = 0x10;
const SECTOR_SIZE: usize = 512;

impl Core {
    fn drive(&self, drive: usize) -> js_sys::Int32Array {
        let base = self.call("get_fdc_addr", &[]).as_f64().unwrap() as u32;
        js_sys::Int32Array::new_with_byte_offset_and_length(&self.memory.buffer(), base + FDC_DRIVES + drive as u32 * FDC_DRIVE_SIZE, 11)
    }

    /// The controller and its two drives (src/floppy.js FloppyController), the disks of `images` inserted
    pub(crate) fn floppy_setup(&self, images: [Option<Vec<u8>>; 2]) {
        self.call("fdc_init", &[]);
        let mut types = [0; 2];
        for (i, image) in images.into_iter().enumerate() {
            let d = self.drive(i);
            d.set_index(CURR_SECT, 1);
            d.set_index(MEDIA_CHANGED, 1);
            types[i] = match image {
                Some(image) => self.insert_disk(i, image, false).unwrap_or(CMOS_FDD_TYPE_1440),
                None => CMOS_FDD_TYPE_1440,
            };
            d.set_index(DRIVE_TYPE, types[i]);
        }
        self.call("cmos_write", &[num(CMOS_FLOPPY_DRIVE_TYPE as f64), num((types[0] << 4 | types[1]) as f64)]);
    }

    /// A disk into a drive (src/floppy.js insert_disk): its format the core's choice, a smaller image padded to it.
    /// The drive type the format wants, or None when no format fits.
    pub(crate) fn insert_disk(&self, drive: usize, mut image: Vec<u8>, read_only: bool) -> Option<i32> {
        let d = self.drive(drive);
        let format = self.call("fdc_find_format", &[num(image.len() as f64), num(d.get_index(DRIVE_TYPE) as f64)]).as_f64()? as i32;
        if format == -1 {
            return None;
        }
        let (sectors, tracks, heads) = (format >> 16 & 0xFF, format >> 8 & 0xFF, format & 0xFF);
        let size = sectors as usize * tracks as usize * heads as usize * SECTOR_SIZE;
        if image.len() < size {
            image.resize(size, 0);
        }
        d.set_index(MAX_TRACK, tracks);
        d.set_index(MAX_HEAD, heads);
        d.set_index(MAX_SECT, sectors);
        d.set_index(READ_ONLY, read_only as i32);
        d.set_index(MEDIA_CHANGED, 1);
        d.set_index(HAS_MEDIA, 1);
        self.call("fdc_image_size", &[num(drive as f64), num(image.len() as f64)]);
        self.floppies.borrow_mut()[drive] = image;
        Some((format as u32 >> 24) as i32)
    }

    /// The disk out of a drive (src/floppy.js eject_disk)
    pub(crate) fn eject_disk(&self, drive: usize) {
        let d = self.drive(drive);
        d.set_index(MAX_TRACK, 0);
        d.set_index(MAX_HEAD, 0);
        d.set_index(MAX_SECT, 0);
        d.set_index(MEDIA_CHANGED, 1);
        d.set_index(HAS_MEDIA, 0);
        self.call("fdc_image_size", &[num(drive as f64), num(0.0)]);
        self.floppies.borrow_mut()[drive] = Vec::new();
    }

    /// The disk in a drive (src/floppy.js get_buffer), or None when it is empty
    pub(crate) fn disk(&self, drive: usize) -> Option<Vec<u8>> {
        if self.drive(drive).get_index(HAS_MEDIA) == 0 {
            return None;
        }
        Some(self.floppies.borrow()[drive].clone())
    }

    /// The core's READ (kind 0: the bytes at offset, to it) or WRITE (kind 1: bytes at data to the image)
    /// (src/floppy.js core_io)
    pub(crate) fn floppy_io(&self, kind: i32, drive: i32, offset: f64, data: u32, length: i32) {
        let (offset, length) = (offset as usize, length.max(0) as usize);
        let mut images = self.floppies.borrow_mut();
        let image = &mut images[drive as usize & 1];
        let end = (offset + length).min(image.len());
        let start = offset.min(end);
        if kind == 0 {
            let bytes = &image[start..end];
            let at = self.call("fdc_io_buffer", &[num(bytes.len() as f64)]).as_f64().unwrap() as u32;
            Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, bytes.len() as u32).copy_from(bytes);
            drop(images);
            self.call("fdc_read_done", &[]);
        }
        else {
            Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), data, (end - start) as u32).copy_to(&mut image[start..end]);
            drop(images);
            self.call("fdc_write_done", &[]);
        }
    }
}

