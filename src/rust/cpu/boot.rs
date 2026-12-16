// The machine's boot setup in the core (was src/cpu.js and src/kernel.js): the files the firmware reads through
// QEMU's fw_cfg (option ROMs, the machine's tables), the items it selects at port 0x510, and a Linux kernel loaded
// the way SeaBIOS runs it (an option ROM that jumps into the kernel's real-mode setup code).
//
// Buffers come in through v86_malloc'd memory (JavaScript, or the Rust front end); the functions here copy what
// they keep.

use crate::cpu::fw_cfg;
use crate::cpu::global_pointers::memory_size;
use crate::cpu::memory::mem8;

const FW_CFG_SIGNATURE: u16 = 0x00;
const FW_CFG_ID: u16 = 0x01;
const FW_CFG_RAM_SIZE: u16 = 0x03;
const FW_CFG_NB_CPUS: u16 = 0x05;
const FW_CFG_NUMA: u16 = 0x0D;
const FW_CFG_BOOT_MENU: u16 = 0x0E;
const FW_CFG_MAX_CPUS: u16 = 0x0F;
const FW_CFG_FILE_DIR: u16 = 0x19;
const FW_CFG_CUSTOM_START: u16 = 0x8000;
const FW_CFG_FILE_START: u16 = 0xC000;
const FW_CFG_SIGNATURE_QEMU: u32 = 0x554D4551;

/// A file of the fw_cfg directory: its name (< 56 bytes) and contents
struct OptionRom {
    name: String,
    data: Vec<u8>,
}

/// The parts of a kernel that the UEFI firmware loads itself (QEMU's -kernel items)
#[derive(Default)]
struct FirmwareKernel {
    setup: Vec<u8>,
    kernel: Vec<u8>,
    initrd: Vec<u8>,
    cmdline: Vec<u8>,
}

static mut OPTION_ROMS: Vec<OptionRom> = Vec::new();
static mut FIRMWARE_KERNEL: Option<FirmwareKernel> = None;
/// a UEFI firmware runs (fw_cfg ID 1: the traditional interface), else SeaBIOS (ID 0)
static mut UEFI: bool = false;
static mut BOOT_MENU: bool = false;
/// fw_cfg's selector is the core's (set by boot_setup; until then src/cpu.js could still answer it)
static mut ACTIVE: bool = false;

unsafe fn bytes<'a>(ptr: u32, len: u32) -> &'a [u8] {
    if len == 0 {
        &[]
    }
    else {
        std::slice::from_raw_parts(ptr as *const u8, len as usize)
    }
}

/// A new machine: no files, the fw_cfg settings
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn boot_setup(uefi: bool, boot_menu: bool) {
    OPTION_ROMS.clear();
    FIRMWARE_KERNEL = None;
    UEFI = uefi;
    BOOT_MENU = boot_menu;
    ACTIVE = true;
}

/// Adds a file to the fw_cfg directory (or replaces the one of that name)
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn option_rom_add(name_ptr: u32, name_len: u32, data_ptr: u32, data_len: u32) {
    let name = String::from_utf8_lossy(bytes(name_ptr, name_len)).into_owned();
    let data = bytes(data_ptr, data_len).to_vec();
    dbg_assert!(name.len() < 64 - 8);
    match OPTION_ROMS.iter_mut().find(|r| r.name == name) {
        Some(r) => r.data = data,
        None => OPTION_ROMS.push(OptionRom { name, data }),
    }
}

/// Whether the fw_cfg directory has a file of this name
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn option_rom_has(name_ptr: u32, name_len: u32) -> bool {
    let name = bytes(name_ptr, name_len);
    OPTION_ROMS.iter().any(|r| r.name.as_bytes() == name)
}

pub fn ports_served(port: i32) -> bool { port == 0x510 && unsafe { ACTIVE && !super::parallel::WORKER } }

/// The kernel for the UEFI firmware (QEMU's -kernel: OVMF loads the setup, kernel, initrd and command line items)
#[no_mangle]
pub unsafe fn boot_firmware_kernel(bz_ptr: u32, bz_len: u32, initrd_ptr: u32, initrd_len: u32, cmd_ptr: u32, cmd_len: u32) {
    let image = bytes(bz_ptr, bz_len);
    let setup_sects = image.get(0x1F1).copied().filter(|&s| s != 0).unwrap_or(4) as usize;
    let setup_size = ((setup_sects + 1) * 512).min(image.len());
    let mut cmdline = bytes(cmd_ptr, cmd_len).to_vec();
    cmdline.push(0);
    FIRMWARE_KERNEL = Some(FirmwareKernel {
        setup: image[..setup_size].to_vec(),
        kernel: image[setup_size..].to_vec(),
        initrd: bytes(initrd_ptr, initrd_len).to_vec(),
        cmdline,
    });
}

/// Port 0x510 (a 16-bit write): selects the fw_cfg item whose bytes port 0x511 then reads
#[allow(static_mut_refs)]
pub unsafe fn fw_cfg_select_item(value: u16) {
    let i32b = |x: u32| x.to_le_bytes().to_vec();
    let item: Vec<u8> = match value {
        FW_CFG_SIGNATURE => i32b(FW_CFG_SIGNATURE_QEMU),
        0x07 | 0x08 | 0x11 | 0x0A | 0x0B | 0x12 | 0x13 | 0x14 | 0x15 | 0x16 | 0x17 | 0x18
            if FIRMWARE_KERNEL.is_some() =>
        {
            let k = FIRMWARE_KERNEL.as_ref().unwrap();
            let (part, what) = match value {
                0x07 => (&k.kernel, 0),
                0x08 => (&k.kernel, 1),
                0x11 => (&k.kernel, 2),
                0x0A => (&k.initrd, 0),
                0x0B => (&k.initrd, 1),
                0x12 => (&k.initrd, 2),
                0x13 => (&k.cmdline, 0),
                0x14 => (&k.cmdline, 1),
                0x15 => (&k.cmdline, 2),
                0x16 => (&k.setup, 0),
                0x17 => (&k.setup, 1),
                _ => (&k.setup, 2),
            };
            match what {
                0 => i32b(0),
                1 => i32b(part.len() as u32),
                _ => part.clone(),
            }
        },
        FW_CFG_ID => i32b(UEFI as u32),
        FW_CFG_RAM_SIZE => {
            let mut v = i32b(*memory_size);
            v.extend_from_slice(&[0; 4]);
            v
        },
        FW_CFG_NB_CPUS | FW_CFG_MAX_CPUS => i32b(1),
        FW_CFG_BOOT_MENU => i32b(BOOT_MENU as u32),
        FW_CFG_NUMA => vec![0; 16],
        FW_CFG_FILE_DIR => {
            // count (big endian), then per file: size (BE32), select (BE16), reserved (16), name (56)
            let mut v = Vec::with_capacity(4 + 64 * OPTION_ROMS.len());
            v.extend_from_slice(&(OPTION_ROMS.len() as u32).to_be_bytes());
            for (i, rom) in OPTION_ROMS.iter().enumerate() {
                dbg_assert!(FW_CFG_FILE_START as usize + i < 0x10000);
                let mut entry = [0u8; 64];
                entry[0..4].copy_from_slice(&(rom.data.len() as u32).to_be_bytes());
                entry[4..6].copy_from_slice(&(FW_CFG_FILE_START + i as u16).to_be_bytes());
                let n = rom.name.len().min(64 - 8 - 1);
                entry[8..8 + n].copy_from_slice(&rom.name.as_bytes()[..n]);
                v.extend_from_slice(&entry);
            }
            v
        },
        _ if value >= FW_CFG_CUSTOM_START && value < FW_CFG_FILE_START => i32b(0),
        _ if value >= FW_CFG_FILE_START && ((value - FW_CFG_FILE_START) as usize) < OPTION_ROMS.len() => {
            OPTION_ROMS[(value - FW_CFG_FILE_START) as usize].data.clone()
        },
        _ => {
            dbg_log!("Warning: Unimplemented fw index: {:x}", value);
            i32b(0)
        },
    };
    let at = fw_cfg::fw_cfg_select(item.len() as u32) as *mut u8;
    std::ptr::copy_nonoverlapping(item.as_ptr(), at, item.len());
}

// ── Linux: https://www.kernel.org/doc/Documentation/x86/boot.txt ──

const HDR_SETUP_SECTS: usize = 0x1F1;
const HDR_VIDMODE: usize = 0x1FA;
const HDR_BOOT_FLAG: usize = 0x1FE;
const HDR_HEADER: usize = 0x202;
const HDR_VERSION: usize = 0x206;
const HDR_TYPE_OF_LOADER: usize = 0x210;
const HDR_LOADFLAGS: usize = 0x211;
const HDR_RAMDISK_IMAGE: usize = 0x218;
const HDR_RAMDISK_SIZE: usize = 0x21C;
const HDR_HEAP_END_PTR: usize = 0x224;
const HDR_CMD_LINE_PTR: usize = 0x228;
const HDR_CMDLINE_SIZE: usize = 0x238;

const LOADFLAGS_LOADED_HIGH: u8 = 1 << 0;
const LOADFLAGS_QUIET_FLAG: u8 = 1 << 5;
const LOADFLAGS_KEEP_SEGMENTS: u8 = 1 << 6;
const LOADFLAGS_CAN_USE_HEAPS: u8 = 1 << 7;

const KERNEL_HIGH_ADDRESS: usize = 0x100000;
/// The initrd at the 64 MB boundary: the memory size is at least 64 MB plus the initrd (set too low, the kernel
/// may fail with "invalid magic at start of compressed archive")
const INITRD_ADDRESS: usize = 64 << 20;
const REAL_MODE_SEGMENT: u16 = 0x8000;
const HEAP_END: u16 = 0xE000;

fn rd16(b: &[u8], at: usize) -> u16 { u16::from_le_bytes([b[at], b[at + 1]]) }
fn rd32(b: &[u8], at: usize) -> u32 { u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) }
fn wr16(b: &mut [u8], at: usize, v: u16) { b[at..at + 2].copy_from_slice(&v.to_le_bytes()) }
fn wr32(b: &mut [u8], at: usize, v: u32) { b[at..at + 4].copy_from_slice(&v.to_le_bytes()) }

/// Loads a bzImage (and an initrd) into memory for SeaBIOS: the setup code at 0x80000, the protected-mode
/// kernel at 1 MB, the initrd at 64 MB, the command line after the setup heap, and the option ROM
/// genroms/kernel.bin that starts it. The bzImage's buffer is changed (its boot header). Returns whether it is
/// a kernel this can load (boot protocol 2.02 or newer, loaded high).
#[no_mangle]
pub unsafe fn boot_load_kernel(bz_ptr: u32, bz_len: u32, initrd_ptr: u32, initrd_len: u32, cmd_ptr: u32, cmd_len: u32) -> bool {
    if bz_len < 0x400 {
        return false;
    }
    let image = std::slice::from_raw_parts_mut(bz_ptr as *mut u8, bz_len as usize);
    dbg_log!("Trying to load kernel of size {}", bz_len);

    if rd16(image, HDR_BOOT_FLAG) != 0xAA55 {
        dbg_log!("Bad checksum1: {:x}", rd16(image, HDR_BOOT_FLAG));
        return false;
    }
    if rd32(image, HDR_HEADER) != 0x53726448 {
        dbg_log!("Bad checksum2: {:x}", rd32(image, HDR_HEADER));
        return false;
    }
    let protocol = rd16(image, HDR_VERSION);
    dbg_assert!(protocol >= 0x202); // older not supported by us
    let flags = image[HDR_LOADFLAGS];
    dbg_assert!(flags & LOADFLAGS_LOADED_HIGH != 0); // low kernels not supported by us

    let setup_sects = if image[HDR_SETUP_SECTS] == 0 { 4 } else { image[HDR_SETUP_SECTS] as usize };
    let cmdline_size = if protocol >= 0x206 { rd32(image, HDR_CMDLINE_SIZE) as usize } else { 255 };

    let base_ptr = (REAL_MODE_SEGMENT as usize) << 4;
    let heap_end_ptr = HEAP_END - 0x200;

    // the boot header: what the kernel needs to know
    image[HDR_TYPE_OF_LOADER] = 0xFF; // not assigned
    image[HDR_LOADFLAGS] = (flags & !LOADFLAGS_QUIET_FLAG) & !LOADFLAGS_KEEP_SEGMENTS | LOADFLAGS_CAN_USE_HEAPS;
    wr16(image, HDR_HEAP_END_PTR, heap_end_ptr);
    wr16(image, HDR_VIDMODE, 0xFFFF); // normal (vga= on the command line is not parsed)

    let cmdline = bytes(cmd_ptr, cmd_len);
    dbg_assert!(cmdline.len() + 1 < cmdline_size);
    let cmd_line_ptr = base_ptr + HEAP_END as usize;
    wr32(image, HDR_CMD_LINE_PTR, cmd_line_ptr as u32);
    std::ptr::copy_nonoverlapping(cmdline.as_ptr(), mem8.add(cmd_line_ptr), cmdline.len());
    *mem8.add(cmd_line_ptr + cmdline.len()) = 0;

    let prot_mode_kernel_start = ((setup_sects + 1) * 512).min(image.len());

    let (ramdisk_address, ramdisk_size) = if initrd_len > 0 {
        dbg_assert!(KERNEL_HIGH_ADDRESS + image.len() - prot_mode_kernel_start < INITRD_ADDRESS);
        std::ptr::copy_nonoverlapping(initrd_ptr as *const u8, mem8.add(INITRD_ADDRESS), initrd_len as usize);
        (INITRD_ADDRESS as u32, initrd_len)
    }
    else {
        (0, 0)
    };
    wr32(image, HDR_RAMDISK_IMAGE, ramdisk_address);
    wr32(image, HDR_RAMDISK_SIZE, ramdisk_size);

    dbg_assert!(base_ptr + prot_mode_kernel_start < 0xA0000);
    std::ptr::copy_nonoverlapping(image.as_ptr(), mem8.add(base_ptr), prot_mode_kernel_start);
    std::ptr::copy_nonoverlapping(
        image.as_ptr().add(prot_mode_kernel_start),
        mem8.add(KERNEL_HIGH_ADDRESS),
        image.len() - prot_mode_kernel_start,
    );

    let rom = linux_boot_rom(REAL_MODE_SEGMENT, HEAP_END);
    let name = "genroms/kernel.bin";
    option_rom_add(name.as_ptr() as u32, name.len() as u32, rom.as_ptr() as u32, rom.len() as u32);
    true
}

/// Run by SeaBIOS after its initialisation: sets up the segment registers and the stack, then jumps to the
/// kernel's real-mode entry point
fn linux_boot_rom(real_mode_segment: u16, heap_end: u16) -> Vec<u8> {
    const SIZE: usize = 0x200;
    let mut d = vec![0u8; SIZE];
    wr16(&mut d, 0, 0xAA55);
    d[2] = (SIZE / 0x200) as u8;
    let [seg_lo, seg_hi] = real_mode_segment.to_le_bytes();
    let [heap_lo, heap_hi] = heap_end.to_le_bytes();
    let [entry_lo, entry_hi] = (real_mode_segment + 0x20).to_le_bytes();
    let code = [
        0xFA, // cli
        0xB8, seg_lo, seg_hi, // mov ax, real_mode_segment
        0x8E, 0xC0, // mov es, ax
        0x8E, 0xD8, // mov ds, ax
        0x8E, 0xE0, // mov fs, ax
        0x8E, 0xE8, // mov gs, ax
        0x8E, 0xD0, // mov ss, ax
        0xBC, heap_lo, heap_hi, // mov sp, heap_end
        0xEA, 0x00, 0x00, entry_lo, entry_hi, // jmp (real_mode_segment+0x20):0x0
    ];
    d[3..3 + code.len()].copy_from_slice(&code);
    let checksum_index = 3 + code.len();
    let sum = d.iter().fold(0u8, |a, &b| a.wrapping_add(b));
    d[checksum_index] = 0u8.wrapping_sub(sum);
    d
}
