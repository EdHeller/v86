// PCI configuration mechanism #1 (ports 0xCF8 and 0xCFC) and the configuration spaces of every function, the BARs
// (sizing, I/O moves) and the ROM address, also for the writes that come through JavaScript (pci_config_write). Was
// src/pci.js, which keeps registering devices, the moves of
// relocatable memory BARs (their devices' on_move), the PAM registers,
// the hooks of plugin devices, the reset sequence of 0xCF9, interrupt routing and the snapshot format; it works on
// the spaces in this module's memory. http://wiki.osdev.org/PCI

// (the layout is read by src/pci.js)
#[repr(C)]
pub struct Pci {
    /// the 256 functions of bus 0, 64 dwords each
    spaces: [[i32; 64]; 256], // 0
    addr: [u8; 4],            // 65536
    response: [u8; 4],        // 65540
    status: [u8; 4],          // 65544
    /// per function: 1 present, 2 its configuration writes go through JavaScript
    flags: [u8; 256], // 65548
    present: u32,     // 65804
}

/// (debugging: every access through JavaScript)
pub static mut PCI_JS_ONLY: bool = false;
pub const FLAG_PRESENT: u8 = 1;
pub const FLAG_JS_WRITES: u8 = 2;

static mut PCI: Pci = Pci { spaces: [[0; 64]; 256], addr: [0; 4], response: [0; 4], status: [0; 4], flags: [0; 256], present: 0 };

#[allow(static_mut_refs)]
fn pci() -> &'static mut Pci { unsafe { &mut PCI } }

#[no_mangle]
pub fn get_pci_addr() -> u32 { &raw mut PCI as u32 }

#[no_mangle]
pub unsafe fn pci_init() {
    let p = pci();
    p.spaces = [[0; 64]; 256];
    p.addr = [0; 4];
    p.response = [0; 4];
    p.status = [0; 4];
    p.flags = [0; 256];
    p.present = 1;
}

#[no_mangle]
pub unsafe fn pci_set_flags(bdf: i32, flags: i32) { pci().flags[bdf as usize & 0xFF] = flags as u8; }

/// A function with no BARs, no ROM and its configuration writes the core's, from the first 64 bytes of its space
unsafe fn add_plain_function(bdf: usize, header: &[u8; 64]) {
    let space = &mut pci().spaces[bdf];
    *space = [0; 64];
    for (i, word) in header.chunks(4).enumerate() {
        space[i] = i32::from_le_bytes([word[0], word[1], word[2], word[3]]);
    }
    pci().flags[bdf] = 1;
    for nr in 0..6 {
        pci_set_bar(bdf as i32, nr, 0, false);
    }
    pci_set_rom(bdf as i32, 0, 0);
}

/// BAR kinds (Bars::kind): 1 fixed, 2 moved by its device in JavaScript (on_move), 3 moved by the core
const KIND_CORE_MOVES: u8 = 3;

/// The VGA's function as src/vga.js registers it (00:12.0, BAR0 its linear frame buffer of `vga_memory_size` bytes
/// at VGA_LFB_ADDRESS, the VGA BIOS as its expansion ROM), for a host without src/vga.js (the Rust front end,
/// src/frontend): the core moves the frame buffer when the guest moves BAR0
#[no_mangle]
pub unsafe fn pci_add_vga_function(vga_memory_size: u32) {
    const BDF: usize = 0x12 << 3;
    let lfb = super::memory::VGA_LFB_ADDRESS;
    let mut space = [0u8; 64];
    space[..16].copy_from_slice(&[0x34, 0x12, 0x11, 0x11, 0x03, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00]);
    space[16..32].copy_from_slice(&[0x08, (lfb >> 8) as u8, (lfb >> 16) as u8, (lfb >> 24) as u8,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xbf, 0xfe, 0x00, 0x00, 0x00, 0x00]);
    space[44..48].copy_from_slice(&[0xf4, 0x1a, 0x00, 0x11]);
    space[48..52].copy_from_slice(&[0x00, 0x00, 0xbe, 0xfe]);
    add_plain_function(BDF, &space);
    pci_set_bar(BDF as i32, 0, vga_memory_size as i32, false);
    bars().kind[BDF][0] = KIND_CORE_MOVES;
    pci_set_rom(BDF as i32, 0x10000, 0xFEB00000u32 as i32);
}

/// The PIIX3 IDE function as src/ide.js registers it (00:1e.0, the legacy channels' ports in BAR0-3 for the
/// channels there are, the bus master registers at `bus_master_base` in BAR4), for a host without src/ide.js (the
/// Rust front end, src/frontend)
#[no_mangle]
pub unsafe fn pci_add_ide_function(has_primary: bool, has_secondary: bool, bus_master_base: i32) {
    const BDF: usize = 0x1E << 3;
    let (c0, k0) = if has_primary { (0x1F0, 0x3F6) } else { (0, 0) };
    let (c1, k1) = if has_secondary { (0x170, 0x376) } else { (0, 0) };
    let mut space = [0u8; 64];
    // 8086:7010, I/O and bus master on, class 01.01 prog-if 0x80
    space[..12].copy_from_slice(&[0x86, 0x80, 0x10, 0x70, 0x05, 0x00, 0xA0, 0x02, 0x00, 0x80, 0x01, 0x01]);
    for (i, base) in [c0, k0, c1, k1, bus_master_base].into_iter().enumerate() {
        let bar = (base as u32 & 0xFFFF | 1).to_le_bytes();
        space[0x10 + 4 * i..0x14 + 4 * i].copy_from_slice(&bar);
    }
    space[0x2C..0x30].copy_from_slice(&[0x43, 0x10, 0xD4, 0x82]);
    space[0x3D] = 0x01;
    add_plain_function(BDF, &space);
    // 0x40: IDETIM, both channels' decode enabled (as PIIX3 resets it)
    pci().spaces[BDF][0x40 >> 2] = 0x8000_8000u32 as i32;
    for (nr, (present, size)) in [(has_primary, 8), (has_primary, 1), (has_secondary, 8), (has_secondary, 1), (true, 16)].into_iter().enumerate() {
        pci_set_bar(BDF as i32, nr as i32, if present { size } else { 0 }, false);
    }
}

/// A function from its whole configuration space (256 bytes at `space`), its configuration writes the core's; its
/// BARs are set with pci_set_bar (for a host without src/pci.js's register_device: the Rust front end's virtio devices)
#[no_mangle]
pub unsafe fn pci_add_function(bdf: i32, space: *const u8) {
    let bdf = bdf as usize & 0xFF;
    let bytes = std::slice::from_raw_parts(space, 256);
    for (i, word) in bytes.chunks(4).enumerate() {
        pci().spaces[bdf][i] = i32::from_le_bytes([word[0], word[1], word[2], word[3]]);
    }
    pci().flags[bdf] = 1;
    for nr in 0..6 {
        pci_set_bar(bdf as i32, nr, 0, false);
    }
    pci_set_rom(bdf as i32, 0, 0);
}

/// The NE2000 card's function as src/ne2k.js registers it (ne2k_add)
pub unsafe fn pci_add_ne2k_function(port: i32, bdf: i32) {
    let mut space = [0u8; 64];
    space[..12].copy_from_slice(&[0xec, 0x10, 0x29, 0x80, 0x03, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02]);
    space[0x10..0x14].copy_from_slice(&(port as u32 & 0xFFFF | 1).to_le_bytes());
    space[0x2C..0x30].copy_from_slice(&[0xf4, 0x1a, 0x00, 0x11]);
    space[0x32] = 0xb8;
    space[0x33] = 0xfe;
    space[0x3D] = 0x01;
    add_plain_function(bdf as usize & 0xFF, &space);
    pci_set_bar(bdf, 0, 32, false);
}

/// The i440FX's own functions (src/pci.js registers them as its devices 0 and 8): 00:00.0 the 82441FX PMC host
/// bridge, with PAM0 0x10 (the BIOS at 0xF0000 readable from RAM: SeaBIOS's make_bios_writable_intel), and 00:01.0 the
/// 82371SB PIIX3 ISA bridge
#[no_mangle]
pub unsafe fn pci_add_i440fx_functions() {
    const PAM0: u8 = 0x10;
    let mut host = [0u8; 64];
    host[..12].copy_from_slice(&[0x86, 0x80, 0x37, 0x12, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x06]);
    add_plain_function(0, &host);
    // PAM0, byte 0x59
    pci().spaces[0][0x58 >> 2] = (PAM0 as i32) << 8;
    let mut isa = [0u8; 64];
    isa[..16].copy_from_slice(&[0x86, 0x80, 0x00, 0x70, 0x07, 0x00, 0x00, 0x02, 0x00, 0x00, 0x01, 0x06, 0x00, 0x00, 0x80, 0x00]);
    add_plain_function(1 << 3, &isa);
}

impl Pci {
    fn query(&mut self) {
        // Bit | .31                     .0
        // Fmt | EBBBBBBBBDDDDDFFFRRRRRR00
        let bdf = (self.addr[2] as usize) << 8 | self.addr[1] as usize;
        let offset = (self.addr[0] & 0xFC) as usize;
        if bdf < 256 && self.flags[bdf] & FLAG_PRESENT != 0 {
            self.status = 0x80000000u32.to_le_bytes();
            self.response = self.spaces[bdf][offset >> 2].to_le_bytes();
        }
        else {
            self.response = [0xFF; 4];
            self.status = [0; 4];
        }
    }

    fn address(&self) -> u32 { u32::from_le_bytes(self.addr) }

    /// a byte of the address register (0xCF8 + i)
    fn write_addr_byte(&mut self, i: usize, value: u8) {
        match i {
            0 => self.addr[0] = value & 0xFC,
            3 => {
                self.addr[3] = value;
                self.query();
            },
            _ => self.addr[i] = value,
        }
    }
}

/// Whether the core answers this access itself
#[inline]
pub unsafe fn serves(port: i32, size: i32, value: i32, write: bool) -> bool {
    let p = pci();
    if PCI_JS_ONLY || p.present == 0 || super::parallel::WORKER || !(0xCF8..=0xCFF).contains(&port) {
        return false;
    }
    let off = port & 3;
    // (the consecutive registers: 16-bit accesses at 0 and 2, 32-bit ones at 0)
    if size == 16 && off & 1 != 0 || size == 32 && off != 0 {
        return false;
    }
    if !write {
        return true;
    }
    if port < 0xCFC {
        // the reset sequence through 0xCF9 is JavaScript's
        let touches_cf9 = off == 1 || off == 0 && size >= 16;
        if touches_cf9 {
            let new = if off == 1 { value } else { value >> 8 } as u8;
            if p.addr[1] & 0x06 == 0x02 && new & 0x06 == 0x06 {
                return false;
            }
        }
        return true;
    }
    // a data write: plain configuration bytes of a function without hooks
    let address = p.address().wrapping_add(off as u32);
    let bdf = (address >> 8 & 0xFFFF) as usize;
    let offset = address & 0xFF;
    if bdf >= 256 || p.flags[bdf] & FLAG_PRESENT == 0 {
        // (no function there: the write does nothing, as in JavaScript)
        return true;
    }
    if p.flags[bdf] & FLAG_JS_WRITES != 0 {
        return false;
    }
    if (0x10..0x34).contains(&offset) || offset < 0x10 && offset + (size as u32 / 8) > 0x10 {
        // the BARs and the ROM address: whole dwords here, but a relocatable memory BAR's move is its device's
        return size == 32 && offset & 3 == 0 && !relocation(bdf, offset as usize, value);
    }
    true
}

/// Per function: its BARs (size, the value registered, kind) and ROM, as src/pci.js registered them
struct Bars {
    size: [[u32; 6]; 256],
    original: [[i32; 6]; 256],
    /// 0 none, 1 a BAR, 2 a memory BAR its device moves (on_move in JavaScript)
    kind: [[u8; 6]; 256],
    rom_size: [i32; 256],
    rom_address: [i32; 256],
}
static mut BARS: Bars =
    Bars { size: [[0; 6]; 256], original: [[0; 6]; 256], kind: [[0; 6]; 256], rom_size: [0; 256], rom_address: [0; 256] };

#[allow(static_mut_refs)]
fn bars() -> &'static mut Bars { unsafe { &mut BARS } }

/// A BAR of a function registered (its value as registered is in the configuration space now)
#[no_mangle]
pub unsafe fn pci_set_bar(bdf: i32, nr: i32, size: i32, relocatable: bool) {
    let (bdf, nr) = (bdf as usize & 0xFF, nr as usize);
    if nr >= 6 {
        return;
    }
    let b = bars();
    b.size[bdf][nr] = size as u32;
    b.original[bdf][nr] = pci().spaces[bdf][4 + nr];
    b.kind[bdf][nr] = if size == 0 { 0 } else if relocatable { 2 } else { 1 };
}

/// A function's expansion ROM (size 0: none)
#[no_mangle]
pub unsafe fn pci_set_rom(bdf: i32, size: i32, address: i32) {
    let b = bars();
    b.rom_size[bdf as usize & 0xFF] = size;
    b.rom_address[bdf as usize & 0xFF] = address;
}

/// Whether this dword write moves a relocatable memory BAR (left to JavaScript: its device's on_move)
unsafe fn relocation(bdf: usize, offset: usize, written: i32) -> bool {
    if !(0x10..0x28).contains(&offset) {
        return false;
    }
    let nr = (offset - 0x10) >> 2;
    let b = bars();
    b.kind[bdf][nr] == 2 && pci().spaces[bdf][offset >> 2] & 1 == 0 && (written | 3 | (b.size[bdf][nr] - 1) as i32) != -1
}

/// A dword written to a BAR or the ROM address (src/pci.js pci_write32_raw's)
unsafe fn bar_write(bdf: usize, offset: usize, mut written: i32) {
    let space = &mut pci().spaces[bdf];
    let b = bars();
    if (0x10..0x28).contains(&offset) {
        let nr = (offset - 0x10) >> 2;
        let at = offset >> 2;
        if b.kind[bdf][nr] == 0 {
            space[at] = 0;
            return;
        }
        let size = b.size[bdf][nr];
        let io = space[at] & 1;
        if (written | 3 | (size - 1) as i32) == -1 {
            // sizing
            written = !((size - 1) as i32) | io;
            if io == 0 {
                space[at] = written;
            }
        }
        else if io == 0 && b.kind[bdf][nr] == KIND_CORE_MOVES {
            // a memory BAR whose device is the core's: moved here (the VGA's frame buffer, pci_add_vga_function)
            let base = written & !0xF;
            space[at] = base | space[at] & 0xF;
            super::memory::svga_move_lfb(base as u32);
        }
        else if io == 0 {
            // a memory BAR stays where it was registered
            space[at] = b.original[bdf][nr];
        }
        if io == 1 {
            let from = space[at] & !1 & 0xFFFF;
            let to = written & !1 & 0xFFFF;
            super::ports::io_ports_move(b.original[bdf][nr] & !1 & 0xFFFF, size as i32, from, to);
            space[at] = written | 1;
        }
    }
    else if offset == 0x30 {
        space[offset >> 2] = if b.rom_size[bdf] != 0 {
            if (written | 0x7FF) == -1 { -b.rom_size[bdf] } else { b.rom_address[bdf] }
        }
        else {
            0
        };
    }
    else {
        // 0x28, 0x2C: plain
        space[offset >> 2] = written;
    }
}

/// The ports of the I/O BARs as a snapshot's configuration spaces have them (after they were restored)
#[no_mangle]
pub unsafe fn pci_restore_io_bars() {
    super::acpi::update_pm_base();
    super::ports::map_reset();
    let b = bars();
    for bdf in 0..256 {
        for nr in 0..6 {
            let value = pci().spaces[bdf][4 + nr];
            if b.kind[bdf][nr] != 0 && value & 1 != 0 {
                super::ports::io_ports_move(
                    b.original[bdf][nr] & !1 & 0xFFFF,
                    b.size[bdf][nr] as i32,
                    b.original[bdf][nr] & !1 & 0xFFFF,
                    value & !1 & 0xFFFF,
                );
            }
        }
    }
}

#[no_mangle]
pub unsafe fn pci_port_read(port: i32, size: i32) -> i32 {
    let p = pci();
    let reg = if port < 0xCFC { p.status } else { p.response };
    let off = (port & 3) as usize;
    match size {
        8 => reg[off] as i32,
        16 => reg[off] as i32 | (reg[off + 1] as i32) << 8,
        _ => i32::from_le_bytes(reg),
    }
}

#[no_mangle]
pub unsafe fn pci_port_write(port: i32, size: i32, value: i32) {
    let p = pci();
    let off = (port & 3) as usize;
    let bytes = (size / 8) as usize;
    if port < 0xCFC {
        for i in 0..bytes {
            p.write_addr_byte(off + i, (value >> (8 * i)) as u8);
        }
        return;
    }
    let address = p.address().wrapping_add(off as u32);
    let bdf = (address >> 8 & 0xFFFF) as usize;
    if bdf >= 256 || p.flags[bdf] & FLAG_PRESENT == 0 {
        return;
    }
    let offset = (address & 0xFF) as usize;
    if (0x10..0x34).contains(&offset) {
        // (serves let only whole dwords through)
        bar_write(bdf, offset, value);
        return;
    }
    let space = &mut p.spaces[bdf];
    for i in 0..bytes {
        let at = offset + i;
        if at >= 256 {
            break;
        }
        let shift = (at & 3) * 8;
        let dword = &mut space[at >> 2];
        *dword = *dword & !(0xFF << shift) | ((value >> (8 * i)) & 0xFF) << shift;
    }
    // the host bridge's programmable attribute map
    let pam = if Q35 { 0x90 } else { 0x59 };
    if bdf == 0 && offset + bytes > pam - 1 && offset < pam + 7 {
        pci_update_pam();
    }
    super::acpi::config_written(bdf);
}

/// The address register's query (src/pci.js's fallback for byte 3 of 0xCF8)
#[no_mangle]
pub unsafe fn pci_query() { pci().query() }

/// A configuration write that comes through JavaScript (a function with hooks, the Q35 chipset's, ECAM, the
/// workers' and debugging accesses), by the rules src/pci.js's pci_write8/16/32_raw had: 8-bit writes are plain
/// bytes, 16-bit ones skip the BARs, 32-bit ones size and move the BARs and the ROM address and leave the
/// command/status dword alone. src/pci.js runs the device's hooks after it.
/// Returns 1 + the BAR's number when a relocatable memory BAR was moved (its device's on_move: the new base is in
/// the configuration space), else 0.
#[no_mangle]
pub unsafe fn pci_config_write(address: i32, size: i32, written: i32) -> i32 {
    let bdf = (address >> 8 & 0xFFFF) as usize;
    let offset = (address & 0xFF) as usize;
    if bdf >= 256 || pci().flags[bdf] & FLAG_PRESENT == 0 {
        return 0;
    }
    let space = &mut pci().spaces[bdf];
    let i440fx_pam = |offset: usize| bdf == 0 && !Q35 && (0x58..=0x5F).contains(&offset);
    match size {
        8 => {
            let shift = (offset & 3) * 8;
            space[offset >> 2] = space[offset >> 2] & !(0xFF << shift) | (written & 0xFF) << shift;
            if bdf == 0 && (0x59..=0x5F).contains(&offset) {
                pci_update_pam();
            }
        },
        16 => {
            if (0x10..0x2C).contains(&offset) {
                // (the Bochs BIOS's)
                return 0;
            }
            let shift = (offset & 2) * 8;
            space[offset >> 2] = space[offset >> 2] & !(0xFFFF << shift) | (written & 0xFFFF) << shift;
            if i440fx_pam(offset) {
                pci_update_pam();
            }
        },
        _ => {
            let at = offset >> 2;
            if (0x10..0x28).contains(&offset) {
                if relocation(bdf, offset, written) {
                    let base = written & !0xF;
                    space[at] = base | space[at] & 0xF;
                    return 1 + ((offset - 0x10) >> 2) as i32;
                }
                bar_write(bdf, offset, written);
            }
            else if offset == 0x30 {
                bar_write(bdf, offset, written);
            }
            else if offset != 0x04 {
                space[at] = written;
                if i440fx_pam(offset) {
                    pci_update_pam();
                }
            }
        },
    }
    0
}

/// The host bridge's programmable attribute map (the i440FX's PAM0-PAM6 at config 0x59-0x5F, the Q35 MCH's at
/// 0x90-0x96): a region set to read-only (01) reads RAM and drops writes. PAM0 bits 5:4 are F0000-FFFFF, then two
/// regions per byte (bits 1:0 and 5:4) from C0000 in steps of 16 KB up to EFFFF.
#[no_mangle]
pub unsafe fn pci_update_pam() {
    let space = &pci().spaces[0];
    let byte = |at: usize| (space[at >> 2] >> (8 * (at & 3))) as u8;
    let pam = if Q35 { 0x90 } else { 0x59 };
    let (mut lo, mut hi) = (0u32, 0u32);
    let mut set_region = |address: u32, attr: u8| {
        if attr == 1 {
            let pages = if address == 0xF0000 { 16 } else { 4 };
            for page in address >> 12..(address >> 12) + pages {
                let bit = page - 0xC0;
                if bit < 32 {
                    lo |= 1 << bit;
                }
                else {
                    hi |= 1 << (bit - 32);
                }
            }
        }
    };
    set_region(0xF0000, byte(pam) >> 4 & 3);
    for i in 0..6 {
        set_region(0xC0000 + i * 0x8000, byte(pam + 1 + i as usize) & 3);
        set_region(0xC0000 + i * 0x8000 + 0x4000, byte(pam + 1 + i as usize) >> 4 & 3);
    }
    super::memory::set_pam_read_only(lo, hi);
    // (pages 0xF0 to 0xFF, the BIOS's segment: bits 48 to 63)
    if hi >> 16 != 0 {
        hide_mp_table();
    }
}

/// Without ACPI the machine has no local APIC or I/O APIC (CPUID says so), but SeaBIOS writes an MP table with an
/// I/O APIC all the same: an OS that trusts it (OpenBSD's mpbios) finds no I/O APIC there ("version 0, 1 pins") and
/// panics routing interrupts. So once the BIOS's segment is made read-only (the end of its setup, the table
/// written) its floating pointer is hidden, as on a machine without an APIC
unsafe fn hide_mp_table() {
    if *super::global_pointers::acpi_enabled {
        return;
    }
    let mem = super::memory::mem8;
    for (start, end) in [(0xF0000u32, 0x100000u32), (0x9FC00, 0xA0000)] {
        if end > *super::global_pointers::memory_size {
            continue;
        }
        let mut at = start;
        while at < end {
            let p = mem.offset(at as isize);
            if *p == b'_' && *p.offset(1) == b'M' && *p.offset(2) == b'P' && *p.offset(3) == b'_' {
                *p.offset(1) = b'X';
                dbg_log!("no APIC: the BIOS's MP table at {:x} hidden", at);
            }
            at += 16;
        }
    }
}

/// The Q35 chipset routes PCI interrupts in JavaScript (src/q35.js): devices in the core leave theirs to it
static mut Q35: bool = false;

#[no_mangle]
pub unsafe fn pci_set_q35(q35: bool) {
    Q35 = q35;
    Q35_RCBA = [0; RCBA_SIZE];
    Q35_LEVELS = [-1; 256];
}

// Q35's interrupt routing (was src/q35.js irq_route/set_intx/reroute): devices 0-24 rotate their pins over PIRQE-H,
// devices 25-31 go through the root complex register block's route registers (default INTA-D to PIRQA-D); PIRQn
// is IOAPIC input 16 + n, and the ISA IRQ in its route register (the LPC bridge's 0x60-0x63, 0x68-0x6B) at the PIC.

const RCBA_SIZE: usize = 0x4000;
const LPC_BDF: usize = 0x1F << 3;
const LPC_PIRQA_ROUT: usize = 0x60;
const LPC_PIRQE_ROUT: usize = 0x68;
const LPC_PIRQ_ROUT_DISABLED: u8 = 0x80;
/// the root complex register block (src/q35.js maps it and writes it)
static mut Q35_RCBA: [u8; RCBA_SIZE] = [0; RCBA_SIZE];
/// the pin each function asserts, or -1
static mut Q35_LEVELS: [i8; 256] = [-1; 256];

#[no_mangle]
pub fn pci_q35_rcba_addr() -> u32 { &raw mut Q35_RCBA as u32 }

fn config_byte(bdf: usize, offset: usize) -> u8 { (pci().spaces[bdf][offset >> 2] >> ((offset & 3) * 8)) as u8 }

/// Where pin (0 to 3) of a function on bus 0 goes: (the PIC's IRQ or -1, the IOAPIC's input)
unsafe fn q35_route(bdf: usize, pin: i32) -> (i32, i32) {
    let slot = (bdf >> 3) as i32;
    let dir = match slot {
        31 => Some(0x3140),
        29 => Some(0x3144),
        28 => Some(0x3146),
        27 => Some(0x3148),
        26 => Some(0x314C),
        25 => Some(0x3150),
        _ => None,
    };
    let pirq = if slot <= 24 {
        4 + (slot + pin) % 4
    }
    else if let Some(offset) = dir {
        (Q35_RCBA[offset] as i32 | (Q35_RCBA[offset + 1] as i32) << 8) >> (pin << 2) & 7
    }
    else {
        4 + pin
    };
    let rout = config_byte(LPC_BDF, if pirq < 4 { LPC_PIRQA_ROUT + pirq as usize } else { LPC_PIRQE_ROUT + pirq as usize - 4 });
    (if rout & LPC_PIRQ_ROUT_DISABLED != 0 { -1 } else { (rout & 0x0F) as i32 }, 16 + pirq)
}

/// The routing changed (the LPC bridge's route registers, the RCBA's): asserted lines go to their new IRQs too
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn pci_q35_reroute() {
    for bdf in 0..256 {
        let pin = Q35_LEVELS[bdf];
        if pin >= 0 {
            let (pic, gsi) = q35_route(bdf, pin as i32);
            super::cpu::device_set_pci_irq(pic, gsi, true);
        }
    }
}

pub unsafe fn is_q35() -> bool { Q35 }

/// A PCI function's interrupt line through the i440FX's PIIX3 routing (PIRQ registers 0x60-0x63 of the ISA bridge,
/// 00:01.0), as PCI.raise_irq / lower_irq in src/pci.js
pub unsafe fn set_irq(bdf: usize, level: bool) {
    let p = pci();
    if Q35 {
        // the interrupt pin register (1 INTA .. 4 INTD)
        let pin = ((p.spaces[bdf][0x3C >> 2] >> 8 & 0xFF) - 1 & 3) as i32;
        Q35_LEVELS[bdf] = if level { pin as i8 } else { -1 };
        let (pic, gsi) = q35_route(bdf, pin);
        super::cpu::device_set_pci_irq(pic, gsi, level);
        return;
    }
    let pin = (p.spaces[bdf][0x3C >> 2] >> 8 & 0xFF) as i32;
    // (raise: (pin - 1) + (device - 1); lower: pin + device - 2: the same)
    let device = (bdf >> 3) as i32;
    let parent_pin = (pin + device - 2) & 3;
    let isa = &p.spaces[1 << 3];
    let irq = (isa[(0x60 + parent_pin as usize) >> 2] >> (8 * ((0x60 + parent_pin) & 3))) as u8;
    if level {
        super::cpu::device_raise_irq(irq);
    }
    else {
        super::cpu::device_lower_irq(irq);
    }
}

/// A PCI function's interrupt line (src/pci.js's raise_irq/lower_irq on the i440FX)
#[no_mangle]
pub unsafe fn pci_set_irq(bdf: i32, level: bool) { set_irq(bdf as usize & 0xFF, level) }

/// a function's configuration space
pub unsafe fn space(bdf: usize) -> &'static mut [i32; 64] { &mut pci().spaces[bdf] }

/// a function's command register (bit 2: bus master)
pub unsafe fn command(bdf: usize) -> i32 { pci().spaces[bdf][1] & 0xFFFF }

/// the I/O base of BAR 0 of a function (bit 0 set: an I/O BAR), or -1
pub unsafe fn io_bar0(bdf: usize) -> i32 { io_bar(bdf, 0) }

/// the I/O base of a BAR of a function, or -1
pub unsafe fn io_bar(bdf: usize, n: usize) -> i32 {
    let bar = pci().spaces[bdf][4 + n];
    if bar & 1 != 0 { bar & !1 & 0xFFFF } else { -1 }
}
