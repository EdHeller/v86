// The SCSI commands of the USB disks (src/usb/mass_storage.js): the transparent command set (SPC-3, SBC-3) of one
// LUN of 512-byte sectors, removable. mass_storage.js hands a command block and the disk's state here
// (usb_scsi_input), and acts on what comes back (usb_scsi_output, usb_scsi_reply): data to the host, a data stage
// from it, the image's reads and writes, a flush, the medium ejected. The transport (CBW, data stage, CSW) and the
// block backend stay there.

const SECTOR_SIZE: u64 = 512;

// sense data: [sense key, additional sense code, its qualifier]
type Sense = [u8; 3];
const NO_SENSE: Sense = [0, 0, 0];
const NOT_PRESENT: Sense = [2, 0x3A, 0];
const INVALID_OPCODE: Sense = [5, 0x20, 0];
const OUT_OF_RANGE: Sense = [5, 0x21, 0];
const INVALID_FIELD: Sense = [5, 0x24, 0];
const NO_SAVING: Sense = [5, 0x39, 0];
const REMOVAL_PREVENTED: Sense = [5, 0x53, 0x02];
const MEDIUM_CHANGED: Sense = [6, 0x28, 0];
const WRITE_PROTECTED: Sense = [7, 0x27, 0];

// SCSI operation codes
const TEST_UNIT_READY: u8 = 0x00;
const REQUEST_SENSE: u8 = 0x03;
const READ_6: u8 = 0x08;
const WRITE_6: u8 = 0x0A;
const INQUIRY: u8 = 0x12;
const MODE_SELECT_6: u8 = 0x15;
const MODE_SENSE_6: u8 = 0x1A;
const START_STOP_UNIT: u8 = 0x1B;
const PREVENT_ALLOW: u8 = 0x1E;
const READ_FORMAT_CAPACITIES: u8 = 0x23;
const READ_CAPACITY_10: u8 = 0x25;
const READ_10: u8 = 0x28;
const WRITE_10: u8 = 0x2A;
const VERIFY_10: u8 = 0x2F;
const SYNCHRONIZE_CACHE_10: u8 = 0x35;
const MODE_SELECT_10: u8 = 0x55;
const MODE_SENSE_10: u8 = 0x5A;
const READ_16: u8 = 0x88;
const WRITE_16: u8 = 0x8A;
const VERIFY_16: u8 = 0x8F;
const SYNCHRONIZE_CACHE_16: u8 = 0x91;
const SERVICE_ACTION_IN: u8 = 0x9E;
const REPORT_LUNS: u8 = 0xA0;
const READ_12: u8 = 0xA8;
const WRITE_12: u8 = 0xAA;
const VERIFY_12: u8 = 0xAF;
const READ_CAPACITY_16: u8 = 0x10;

/// What mass_storage.js does next (usb_scsi_output's first number)
const ACT_NONE: u32 = 0;
/// the command failed (its sense in the output)
const ACT_FAIL: u32 = 1;
/// data to the host: usb_scsi_reply's first `length` bytes
const ACT_REPLY: u32 = 2;
/// a data stage from the host of `length` bytes, taken and ignored
const ACT_DATA_OUT: u32 = 3;
/// read `count` sectors from `lba` to the host
const ACT_READ: u32 = 4;
/// write `count` sectors at `lba` from the host
const ACT_WRITE: u32 = 5;
/// flush the image's writes
const ACT_FLUSH: u32 = 6;
/// the medium was ejected
const ACT_EJECT: u32 = 7;

/// the input: the command block (16 bytes), its length, the sectors, the medium, a unit attention pending, removal
/// prevented, read-only, the sense (3), the serial number's length and bytes
const IN_CB: usize = 0;
const IN_CB_LENGTH: usize = 16;
const IN_SECTORS: usize = 17;
const IN_MEDIUM: usize = 18;
const IN_UNIT_ATTENTION: usize = 19;
const IN_PREVENT: usize = 20;
const IN_READ_ONLY: usize = 21;
const IN_SENSE: usize = 22;
const IN_SERIAL_LENGTH: usize = 25;
const IN_SERIAL: usize = 26;
const SERIAL_MAX: usize = 32;
const INPUT: usize = IN_SERIAL + SERIAL_MAX;

/// the output: the action, the sense (3), the medium, a unit attention pending, removal prevented, then the
/// action's numbers (a reply's or data stage's length; a read's or write's lba and count)
const OUTPUT: usize = 9;

static mut INPUT_VALUES: [f64; INPUT] = [0.0; INPUT];
static mut OUTPUT_VALUES: [f64; OUTPUT] = [0.0; OUTPUT];
static mut REPLY: [u8; 64] = [0; 64];

#[no_mangle]
pub fn usb_scsi_input() -> *mut f64 { (&raw mut INPUT_VALUES).cast::<f64>() }
#[no_mangle]
pub fn usb_scsi_output() -> *const f64 { (&raw const OUTPUT_VALUES).cast::<f64>() }
#[no_mangle]
pub fn usb_scsi_reply() -> *const u8 { (&raw const REPLY).cast::<u8>() }

struct Disk<'a> {
    sectors: u64,
    medium: bool,
    unit_attention: bool,
    prevent: bool,
    read_only: bool,
    sense: Sense,
    serial: &'a [u8],
}

enum Outcome {
    None,
    Fail(Sense),
    /// the data and the command's allocation length
    Reply(Vec<u8>, u64),
    DataOut(u64),
    Read(u64, u64),
    Write(u64, u64),
    Flush,
    Eject,
}

fn be32(cb: &[u8], at: usize) -> u64 {
    (cb[at] as u64) << 24 | (cb[at + 1] as u64) << 16 | (cb[at + 2] as u64) << 8 | cb[at + 3] as u64
}

fn put_be32(bytes: &mut [u8], at: usize, value: u32) { bytes[at..at + 4].copy_from_slice(&value.to_be_bytes()); }

/// A read's, write's or verify's first sector and sector count
fn lba_and_count(cb: &[u8]) -> (u64, u64) {
    match cb[0] {
        // (0 sectors means 256)
        READ_6 | WRITE_6 => (
            ((cb[1] & 0x1F) as u64) << 16 | (cb[2] as u64) << 8 | cb[3] as u64,
            if cb[4] == 0 { 256 } else { cb[4] as u64 },
        ),
        READ_12 | WRITE_12 | VERIFY_12 => (be32(cb, 2), be32(cb, 6)),
        READ_16 | WRITE_16 | VERIFY_16 | SYNCHRONIZE_CACHE_16 => (be32(cb, 2) << 32 | be32(cb, 6), be32(cb, 10)),
        _ => (be32(cb, 2), (cb[7] as u64) << 8 | cb[8] as u64),
    }
}

fn beyond(disk: &Disk, lba: u64, count: u64) -> bool { lba as u128 + count as u128 > disk.sectors as u128 }

fn needs_medium(op: u8) -> bool {
    matches!(
        op,
        READ_6 | READ_10 | READ_12 | READ_16 | WRITE_6 | WRITE_10 | WRITE_12 | WRITE_16 | VERIFY_10 | VERIFY_12 | VERIFY_16
            | READ_CAPACITY_10 | SERVICE_ACTION_IN | SYNCHRONIZE_CACHE_10 | SYNCHRONIZE_CACHE_16 | MODE_SENSE_6
            | MODE_SENSE_10 | TEST_UNIT_READY
    )
}

/// (`cb` is 16 bytes, those past the command block's length 0)
fn execute(disk: &mut Disk, cb: &[u8]) -> Outcome {
    let op = cb[0];
    if op != REQUEST_SENSE {
        disk.sense = NO_SENSE;
    }
    if disk.unit_attention && op != INQUIRY && op != REQUEST_SENSE {
        disk.unit_attention = false;
        return Outcome::Fail(MEDIUM_CHANGED);
    }
    if !disk.medium && needs_medium(op) {
        return Outcome::Fail(NOT_PRESENT);
    }
    match op {
        TEST_UNIT_READY => Outcome::None,
        REQUEST_SENSE => {
            // (fixed format; the sense is the last command's, and then gone)
            let mut sense = vec![0; 18];
            sense[0] = 0x70;
            sense[2] = disk.sense[0];
            sense[7] = 10;
            sense[12] = disk.sense[1];
            sense[13] = disk.sense[2];
            disk.sense = NO_SENSE;
            Outcome::Reply(sense, cb[4] as u64)
        },
        INQUIRY => inquiry(disk, cb),
        MODE_SENSE_6 | MODE_SENSE_10 => mode_sense(disk, cb),
        // (the parameters are taken and ignored: nothing is changeable)
        MODE_SELECT_6 => Outcome::DataOut(cb[4] as u64),
        MODE_SELECT_10 => Outcome::DataOut((cb[7] as u64) << 8 | cb[8] as u64),
        START_STOP_UNIT => {
            // LoEj: Start 0 ejects the medium, 1 loads it again
            if cb[4] & 2 != 0 {
                if cb[4] & 1 == 0 {
                    if disk.prevent {
                        return Outcome::Fail(REMOVAL_PREVENTED);
                    }
                    if disk.medium {
                        disk.medium = false;
                        return Outcome::Eject;
                    }
                }
                else if !disk.medium {
                    disk.medium = true;
                    disk.unit_attention = true;
                }
            }
            Outcome::None
        },
        PREVENT_ALLOW => {
            disk.prevent = cb[4] & 3 != 0;
            Outcome::None
        },
        READ_FORMAT_CAPACITIES => {
            let mut list = vec![0; 12];
            list[3] = 8;
            put_be32(&mut list, 4, if disk.medium { disk.sectors.min(0xFFFF_FFFF) as u32 } else { 0xFFFF_FFFF });
            // (2: formatted media, 3: no media)
            list[8] = if disk.medium { 2 } else { 3 };
            list[10] = (SECTOR_SIZE >> 8) as u8;
            list[11] = SECTOR_SIZE as u8;
            Outcome::Reply(list, (cb[7] as u64) << 8 | cb[8] as u64)
        },
        READ_CAPACITY_10 => {
            let mut capacity = vec![0; 8];
            // (a disk too large for it says so: READ CAPACITY(16) then; an empty one -1)
            put_be32(&mut capacity, 0, (disk.sectors as i64 - 1).min(0xFFFF_FFFF) as u32);
            put_be32(&mut capacity, 4, SECTOR_SIZE as u32);
            Outcome::Reply(capacity, 8)
        },
        SERVICE_ACTION_IN => {
            if cb[1] & 0x1F != READ_CAPACITY_16 {
                return Outcome::Fail(INVALID_OPCODE);
            }
            let mut capacity = vec![0; 32];
            let last = disk.sectors as i64 - 1;
            put_be32(&mut capacity, 0, last.div_euclid(1 << 32) as u32);
            put_be32(&mut capacity, 4, last.rem_euclid(1 << 32) as u32);
            put_be32(&mut capacity, 8, SECTOR_SIZE as u32);
            Outcome::Reply(capacity, be32(cb, 10))
        },
        READ_6 | READ_10 | READ_12 | READ_16 => {
            let (lba, count) = lba_and_count(cb);
            if beyond(disk, lba, count) {
                return Outcome::Fail(OUT_OF_RANGE);
            }
            Outcome::Read(lba, count)
        },
        WRITE_6 | WRITE_10 | WRITE_12 | WRITE_16 => {
            let (lba, count) = lba_and_count(cb);
            if disk.read_only {
                return Outcome::Fail(WRITE_PROTECTED);
            }
            if beyond(disk, lba, count) {
                return Outcome::Fail(OUT_OF_RANGE);
            }
            Outcome::Write(lba, count)
        },
        VERIFY_10 | VERIFY_12 | VERIFY_16 => {
            let (lba, count) = lba_and_count(cb);
            if beyond(disk, lba, count) {
                return Outcome::Fail(OUT_OF_RANGE);
            }
            // (BYTCHK: the host's data, taken and not compared)
            if cb[1] & 2 != 0 { Outcome::DataOut(count * SECTOR_SIZE) } else { Outcome::None }
        },
        SYNCHRONIZE_CACHE_10 | SYNCHRONIZE_CACHE_16 => Outcome::Flush,
        REPORT_LUNS => {
            let mut luns = vec![0; 16];
            luns[3] = 8;
            Outcome::Reply(luns, be32(cb, 6))
        },
        _ => Outcome::Fail(INVALID_OPCODE),
    }
}

fn inquiry(disk: &Disk, cb: &[u8]) -> Outcome {
    let allocation = (cb[3] as u64) << 8 | cb[4] as u64;
    if cb[1] & 1 != 0 {
        // vital product data: the pages there are, the serial number
        return match cb[2] {
            0x00 => Outcome::Reply(vec![0, 0x00, 0, 2, 0x00, 0x80], allocation),
            0x80 => {
                let mut page = vec![0; 4];
                page[1] = 0x80;
                page[3] = disk.serial.len() as u8;
                page.extend_from_slice(disk.serial);
                Outcome::Reply(page, allocation)
            },
            _ => Outcome::Fail(INVALID_FIELD),
        };
    }
    if cb[2] != 0 {
        return Outcome::Fail(INVALID_FIELD);
    }
    let mut data = vec![0; 36];
    // a direct access block device, removable; SPC-3; response data format 2
    data[1] = 0x80;
    data[2] = 0x05;
    data[3] = 0x02;
    data[4] = 36 - 5;
    data[8..16].copy_from_slice(b"v86     ");
    data[16..32].copy_from_slice(b"USB Disk        ");
    data[32..36].copy_from_slice(b"1.0 ");
    Outcome::Reply(data, allocation)
}

fn mode_sense(disk: &Disk, cb: &[u8]) -> Outcome {
    let ten = cb[0] == MODE_SENSE_10;
    let control = cb[2] >> 6;
    let code = cb[2] & 0x3F;
    if control == 3 {
        return Outcome::Fail(NO_SAVING);
    }
    // the caching page (write cache enabled: SYNCHRONIZE CACHE flushes the writes before it), informational
    // exceptions control; nothing changeable
    let mut caching = vec![0u8; 20];
    caching[0] = 0x08;
    caching[1] = 0x12;
    caching[2] = if control == 1 { 0 } else { 0x04 };
    let mut exceptions = vec![0u8; 12];
    exceptions[0] = 0x1C;
    exceptions[1] = 0x0A;
    let pages = match code {
        0x08 => caching,
        0x1C => exceptions,
        0x3F => [caching, exceptions].concat(),
        _ => return Outcome::Fail(INVALID_FIELD),
    };
    // (no block descriptors; the write protect bit)
    let protect = if disk.read_only { 0x80 } else { 0 };
    let mut data = if ten { vec![0, 0, 0, protect, 0, 0, 0, 0] } else { vec![0, 0, protect, 0] };
    data.extend_from_slice(&pages);
    let length = data.len();
    if ten {
        data[0] = ((length - 2) >> 8) as u8;
        data[1] = (length - 2) as u8;
        Outcome::Reply(data, (cb[7] as u64) << 8 | cb[8] as u64)
    }
    else {
        data[0] = (length - 1) as u8;
        Outcome::Reply(data, cb[4] as u64)
    }
}

/// The command in usb_scsi_input; the outcome in usb_scsi_output (and usb_scsi_reply)
#[no_mangle]
pub fn usb_scsi_execute() -> u32 {
    let input = unsafe { &*(&raw const INPUT_VALUES) };
    let mut cb = [0u8; 16];
    let cb_length = (input[IN_CB_LENGTH] as usize).clamp(1, 16);
    for i in 0..cb_length {
        cb[i] = input[IN_CB + i] as u8;
    }
    let mut serial = [0u8; SERIAL_MAX];
    let serial_length = (input[IN_SERIAL_LENGTH] as usize).min(SERIAL_MAX);
    for i in 0..serial_length {
        serial[i] = input[IN_SERIAL + i] as u8;
    }
    let mut disk = Disk {
        sectors: input[IN_SECTORS] as u64,
        medium: input[IN_MEDIUM] != 0.0,
        unit_attention: input[IN_UNIT_ATTENTION] != 0.0,
        prevent: input[IN_PREVENT] != 0.0,
        read_only: input[IN_READ_ONLY] != 0.0,
        sense: [input[IN_SENSE] as u8, input[IN_SENSE + 1] as u8, input[IN_SENSE + 2] as u8],
        serial: &serial[..serial_length],
    };
    let outcome = execute(&mut disk, &cb);
    let (action, a, b) = match outcome {
        Outcome::None => (ACT_NONE, 0, 0),
        Outcome::Fail(sense) => {
            disk.sense = sense;
            (ACT_FAIL, 0, 0)
        },
        Outcome::Reply(bytes, allocation) => {
            let length = (bytes.len() as u64).min(allocation) as usize;
            let reply = unsafe { &mut *(&raw mut REPLY) };
            reply[..length].copy_from_slice(&bytes[..length]);
            (ACT_REPLY, length as u64, 0)
        },
        Outcome::DataOut(length) => (ACT_DATA_OUT, length, 0),
        Outcome::Read(lba, count) => (ACT_READ, lba, count),
        Outcome::Write(lba, count) => (ACT_WRITE, lba, count),
        Outcome::Flush => (ACT_FLUSH, 0, 0),
        Outcome::Eject => (ACT_EJECT, 0, 0),
    };
    let output = unsafe { &mut *(&raw mut OUTPUT_VALUES) };
    *output = [
        action as f64,
        disk.sense[0] as f64,
        disk.sense[1] as f64,
        disk.sense[2] as f64,
        disk.medium as u32 as f64,
        disk.unit_attention as u32 as f64,
        disk.prevent as u32 as f64,
        a as f64,
        b as f64,
    ];
    action
}
