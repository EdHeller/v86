// Multiboot kernels (were src/cpu.js's load_multiboot_option_rom; https://www.gnu.org/software/grub/manual/multiboot/):
// multiboot_prepare finds the header in the first 8 KB and keeps the image, the initrd (one module) and the command
// line; it gives the option ROM that SeaBIOS runs after its initialisation, whose `in eax, 0xF4` loads the kernel
// here (or, without a BIOS, the host calls multiboot_load itself). The load writes the multiboot information at
// 0x7C00 (command line, memory map, module), copies the image (its own address fields, or an ELF's program headers)
// and starts it in flat 32-bit protected mode with EBX pointing at the information; the read returns the
// bootloader's magic, which ends up in EAX. Reads of 0xF4 of 8 and 16 bits give 0, as before. The writes to 0xF4
// and 0x2000-0x200F (kvm-unit-tests' exit and interrupt lines) stay the host's.

use crate::cpu::cpu::*;
use crate::cpu::global_pointers::*;
use crate::cpu::memory::{in_mapped_range, mem8};

const ELF_MAGIC: u32 = 0x464C457F;
const MULTIBOOT_HEADER_MAGIC: u32 = 0x1BADB002;
const MULTIBOOT_HEADER_MEMORY_INFO: u32 = 0x2;
const MULTIBOOT_HEADER_ADDRESS: u32 = 0x10000;
const MULTIBOOT_BOOTLOADER_MAGIC: i32 = 0x2BADB002;
const MULTIBOOT_SEARCH_BYTES: usize = 8192;
const MULTIBOOT_INFO_STRUCT_LEN: u32 = 116;
const MULTIBOOT_INFO_CMDLINE: u32 = 0x4;
const MULTIBOOT_INFO_MODS: u32 = 0x8;
const MULTIBOOT_INFO_MEM_MAP: u32 = 0x40;
const MULTIBOOT_INFO_ADDR: u32 = 0x7C00;
const MMAP_BLOCK_SIZE: u64 = 1 << 17;
const MMAP_MAX: u64 = 1 << 32;
pub const PORT: i32 = 0xF4;
const ROM_SIZE: usize = 0x200;

struct Kernel {
    image: Vec<u8>,
    initrd: Option<Vec<u8>>,
    cmdline: Vec<u8>,
    /// the header's offset in the image and its flags
    offset: usize,
    flags: u32,
}

static mut KERNEL: Option<Kernel> = None;
static mut ROM: [u8; ROM_SIZE] = [0; ROM_SIZE];

unsafe fn bytes<'a>(ptr: u32, len: u32) -> &'a [u8] {
    if len == 0 { &[] } else { std::slice::from_raw_parts(ptr as *const u8, len as usize) }
}

fn rd32(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |s| u32::from_le_bytes(s.try_into().unwrap()))
}

/// (src/cpu.js's cpu.write32: the core's)
unsafe fn write32(addr: u32, value: u32) { crate::cpu::memory::write32(addr, value as i32) }

/// (src/cpu.js write_blob: the JIT's code there dirtied, then the bytes)
unsafe fn write_blob(data: &[u8], addr: u32) {
    if !data.is_empty() {
        dbg_assert!(!in_mapped_range(addr) && !in_mapped_range(addr + data.len() as u32 - 1));
        crate::jit::jit_dirty_cache(addr, addr + data.len() as u32);
        std::ptr::copy_nonoverlapping(data.as_ptr(), mem8.add(addr as usize), data.len());
    }
}

/// A multiboot kernel, its initrd (initrd_len 0: none) and command line, kept for the load: the option ROM's
/// address (512 bytes, "genroms/multiboot.bin"), or 0 when the image has no valid multiboot header
#[no_mangle]
pub unsafe fn multiboot_prepare(img_ptr: u32, img_len: u32, initrd_ptr: u32, initrd_len: u32, cmd_ptr: u32, cmd_len: u32) -> u32 {
    let image = bytes(img_ptr, img_len);
    dbg_log!("Trying multiboot from buffer of size {}", img_len);
    let mut head = image[..image.len().min(MULTIBOOT_SEARCH_BYTES)].to_vec();
    head.resize(MULTIBOOT_SEARCH_BYTES, 0);
    for offset in (0..MULTIBOOT_SEARCH_BYTES).step_by(4) {
        if rd32(&head, offset) != MULTIBOOT_HEADER_MAGIC {
            continue;
        }
        let header_flags = rd32(&head, offset + 4);
        let checksum = rd32(&head, offset + 8);
        if MULTIBOOT_HEADER_MAGIC.wrapping_add(header_flags).wrapping_add(checksum) != 0 {
            dbg_log!("Multiboot checksum check failed");
            continue;
        }
        dbg_log!("Multiboot magic found, flags: {:08x}", header_flags);
        // bit 0: load modules on page boundaries (may as well, if we load modules); bit 1: a memory map (always)
        dbg_assert!(header_flags & !MULTIBOOT_HEADER_ADDRESS & !3 == 0, "TODO");
        let cmdline = bytes(cmd_ptr, cmd_len).to_vec();
        KERNEL = Some(Kernel {
            image: image.to_vec(),
            initrd: if initrd_len > 0 { Some(bytes(initrd_ptr, initrd_len).to_vec()) } else { None },
            cmdline,
            offset,
            flags: header_flags,
        });
        // the ROM: in eax, 0xF4 (the load), then the checksum byte
        ROM = [0; ROM_SIZE];
        ROM[0] = 0x55;
        ROM[1] = 0xAA;
        ROM[2] = (ROM_SIZE / 0x200) as u8;
        ROM[3..6].copy_from_slice(&[0x66, 0xE5, 0xF4]);
        let sum = ROM.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        ROM[6] = 0u8.wrapping_sub(sum);
        return &raw const ROM as u32;
    }
    dbg_log!("Multiboot header not found");
    0
}

/// Whether the core answers this port: 0xF4 once a kernel is prepared
pub unsafe fn serves(port: i32) -> bool {
    port == PORT && !super::parallel::WORKER && (&raw const KERNEL).as_ref().unwrap().is_some()
}

/// The kernel loaded and started (see the top): the bootloader's magic, for EAX
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn multiboot_load() -> i32 {
    let k = match KERNEL.as_ref() {
        Some(k) => k,
        None => return 0,
    };
    let (image, header_flags, offset) = (&k.image[..], k.flags, k.offset);
    let mut multiboot_data = MULTIBOOT_INFO_ADDR + MULTIBOOT_INFO_STRUCT_LEN;
    let mut info = 0;

    // the command line
    if !k.cmdline.is_empty() {
        info |= MULTIBOOT_INFO_CMDLINE;
        write32(MULTIBOOT_INFO_ADDR + 16, multiboot_data);
        let mut cmdline = k.cmdline.clone();
        cmdline.push(0);
        write_blob(&cmdline, multiboot_data);
        multiboot_data += cmdline.len() as u32;
    }

    // the memory map: the RAM between the mapped ranges (the traditional BIOS areas are not excluded)
    if header_flags & MULTIBOOT_HEADER_MEMORY_INFO != 0 {
        info |= MULTIBOOT_INFO_MEM_MAP;
        let mut mmap_bytes = 0;
        write32(MULTIBOOT_INFO_ADDR + 44, 0);
        write32(MULTIBOOT_INFO_ADDR + 48, multiboot_data);
        let mut start = 0u64;
        let mut was_memory = false;
        let mut addr = 0u64;
        while addr < MMAP_MAX {
            let mapped = in_mapped_range(addr as u32);
            if was_memory && mapped {
                write32(multiboot_data, 20); // size
                write32(multiboot_data + 4, start as u32); // addr (64-bit)
                write32(multiboot_data + 8, 0);
                write32(multiboot_data + 12, (addr - start) as u32); // len (64-bit)
                write32(multiboot_data + 16, 0);
                write32(multiboot_data + 20, 1); // type: MULTIBOOT_MEMORY_AVAILABLE
                multiboot_data += 24;
                mmap_bytes += 24;
                was_memory = false;
            }
            else if !was_memory && !mapped {
                start = addr;
                was_memory = true;
            }
            addr += MMAP_BLOCK_SIZE;
        }
        dbg_assert!(!was_memory, "top of 4GB shouldn't have memory");
        write32(MULTIBOOT_INFO_ADDR + 44, mmap_bytes);
    }

    let mut entrypoint = 0u32;
    let mut top_of_load = 0u32;
    if header_flags & MULTIBOOT_HEADER_ADDRESS != 0 {
        dbg_log!("Multiboot specifies its own address table");
        let header_addr = rd32(image, offset + 12);
        let load_addr = rd32(image, offset + 16);
        let load_end_addr = rd32(image, offset + 20);
        let bss_end_addr = rd32(image, offset + 24);
        let entry_addr = rd32(image, offset + 28);
        dbg_assert!(load_addr <= header_addr);
        let file_start = offset - (header_addr - load_addr) as usize;
        let end = if load_end_addr == 0 {
            image.len()
        }
        else {
            dbg_assert!(load_end_addr >= load_addr);
            file_start + (load_end_addr - load_addr) as usize
        };
        write_blob(&image[file_start..end.min(image.len())], load_addr);
        entrypoint = entry_addr;
        top_of_load = load_end_addr.max(bss_end_addr);
    }
    else if rd32(image, 0) == ELF_MAGIC {
        dbg_log!("Multiboot image is in elf format");
        dbg_assert!(image[4] == 1, "Unimplemented: 64 bit elf");
        let entry = rd32(image, 24);
        entrypoint = entry;
        let phoff = rd32(image, 28) as usize;
        let phentsize = u16::from_le_bytes([image[42], image[43]]) as usize;
        let phnum = u16::from_le_bytes([image[44], image[45]]) as usize;
        for i in 0..phnum {
            let p = phoff + i * phentsize;
            let (ty, p_offset, vaddr, paddr, filesz, memsz) =
                (rd32(image, p), rd32(image, p + 4), rd32(image, p + 8), rd32(image, p + 12), rd32(image, p + 16), rd32(image, p + 20));
            match ty {
                0 => {},
                1 => {
                    dbg_assert!(filesz <= memsz);
                    if (paddr as u64 + memsz as u64) < *memory_size as u64 {
                        // (the offset may be outside the image when filesz is 0)
                        if filesz != 0 {
                            write_blob(&image[p_offset as usize..(p_offset + filesz) as usize], paddr);
                        }
                        top_of_load = top_of_load.max(paddr + memsz);
                        dbg_log!("prg load {} to {}", paddr, paddr + memsz);
                        // paging is off at the entry, so the image goes to its physical addresses; the entry point is
                        // virtual: moved with its segment
                        if entrypoint == entry && vaddr <= entrypoint && vaddr.wrapping_add(memsz) > entrypoint {
                            entrypoint = entrypoint - vaddr + paddr;
                        }
                    }
                    else {
                        dbg_log!("Warning: Skipped loading section, paddr={:x} memsz={}", paddr, memsz);
                    }
                },
                // dynamic, interp, note, phdr, tls, the GNU ones
                2 | 3 | 4 | 6 | 7 | 0x6474e550 | 0x6474e551 | 0x6474e552 | 0x6474e553 => {
                    dbg_log!("skip load type {} {} to {}", ty, paddr, paddr + memsz);
                },
                _ => dbg_assert!(false, "unimplemented elf section type"),
            }
        }
    }
    else {
        dbg_assert!(false, "Not a bootable multiboot format");
    }

    if let Some(initrd) = &k.initrd {
        info |= MULTIBOOT_INFO_MODS;
        write32(MULTIBOOT_INFO_ADDR + 20, 1); // mods_count
        write32(MULTIBOOT_INFO_ADDR + 24, multiboot_data); // mods_addr
        let mut ramdisk_address = top_of_load;
        if ramdisk_address & 4095 != 0 {
            ramdisk_address = (ramdisk_address & !4095) + 4096;
        }
        dbg_log!("ramdisk address {}", ramdisk_address);
        let ramdisk_top = ramdisk_address + initrd.len() as u32;
        write32(multiboot_data, ramdisk_address); // mod_start
        write32(multiboot_data + 4, ramdisk_top); // mod_end
        write32(multiboot_data + 8, 0); // string
        write32(multiboot_data + 12, 0); // reserved
        dbg_assert!(ramdisk_top < *memory_size);
        write_blob(initrd, ramdisk_address);
    }

    write32(MULTIBOOT_INFO_ADDR, info);

    // the state for multiboot: flat 32-bit protected mode
    *reg32.offset(EBX as isize) = MULTIBOOT_INFO_ADDR as i32;
    *cr = 1;
    *protected_mode = true;
    *flags = FLAGS_DEFAULT;
    *is_32 = true;
    *stack_size_32 = true;
    for i in 0..6 {
        *segment_is_null.offset(i) = false;
        *segment_offsets.offset(i) = 0;
        *segment_limits.offset(i) = 0xFFFFFFFF;
        *sreg.offset(i) = if i == CS as isize { 0x08 } else { 0x10 };
    }
    *instruction_pointer = get_seg_cs().wrapping_add(entrypoint as i32);
    update_state_flags();
    dbg_log!("Starting multiboot kernel at: {:x}", *instruction_pointer);
    MULTIBOOT_BOOTLOADER_MAGIC
}
