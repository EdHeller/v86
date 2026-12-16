// The ACPI tables of the v86 platform, installed by SeaBIOS through the fw_cfg files etc/table-loader,
// etc/acpi/tables and etc/acpi/rsdp (the QEMU "linker/loader" interface, SeaBIOS src/fw/romfile_loader.h). Was
// src/acpi_tables.js, which still takes the platform's description (src/platform.js) and calls acpi_tables_build.
//
// AML encoding: ACPI 6.6, chapter 20. Table layouts: ACPI 6.6, chapter 5; the FADT is revision 3 (ACPI 2.0) and the
// DSDT uses 32-bit integers (revision 1), which Windows 2000/XP accept. Every byte as src/acpi_tables.js built it
// (its arrays went through Uint8Array.from: values are taken modulo 256 here too).

type B = Vec<u8>;

const OEM_ID: &str = "V86   ";
const CREATOR_ID: &str = "V86 ";
const TPM_LOG_SIZE: u32 = 0x10000;
/// The TPM2 table's log area address (LASA), which the table loader fills in
const TPM2_LASA: u32 = 68;

const ZERO_OP: u8 = 0x00;
const ONE_OP: u8 = 0x01;
const NAME_OP: u8 = 0x08;
const BYTE_PREFIX: u8 = 0x0A;
const WORD_PREFIX: u8 = 0x0B;
const DWORD_PREFIX: u8 = 0x0C;
const SCOPE_OP: u8 = 0x10;
const BUFFER_OP: u8 = 0x11;
const PACKAGE_OP: u8 = 0x12;
const METHOD_OP: u8 = 0x14;
const DUAL_NAME_PREFIX: u8 = 0x2E;
const MULTI_NAME_PREFIX: u8 = 0x2F;
const EXT_OP: u8 = 0x5B;
const OP_REGION_OP: u8 = 0x80;
const FIELD_OP: u8 = 0x81;
const DEVICE_OP: u8 = 0x82;
const PROCESSOR_OP: u8 = 0x83;
const LOCAL0_OP: u8 = 0x60;
const ARG0_OP: u8 = 0x68;
const STORE_OP: u8 = 0x70;
const AND_OP: u8 = 0x7B;
const OR_OP: u8 = 0x7D;
const CREATE_DWORD_FIELD_OP: u8 = 0x8A;
const LNOT_OP: u8 = 0x92;
const LEQUAL_OP: u8 = 0x93;
const LLESS_OP: u8 = 0x95;
const IF_OP: u8 = 0xA0;
const ELSE_OP: u8 = 0xA1;
const RETURN_OP: u8 = 0xA4;
const NOOP_OP: u8 = 0xA3;

const REGION_SYSTEM_IO: u8 = 0x01;
const REGION_PCI_CONFIG: u8 = 0x02;
const FIELD_BYTE_ACC: u8 = 0x01;
const FIELD_PRESERVE: u8 = 0x00;

/// The platform, as src/acpi_tables.js passes it (src/platform.js's description and constants)
struct Platform {
    pm_base: u32,
    q35: bool,
    qemu_compatible: bool,
    tpm: bool,
    hpet: bool,
    ecam: Option<(f64, f64)>,
    pm_length: u32,
    acpi_enable: u32,
    acpi_disable: u32,
    gpe0_base: u32,
    gpe0_length: u32,
    sci_irq: u32,
    smi_cmd_port: u32,
    fw_cfg_port: u32,
    rcba_address: u32,
    rcba_size: u32,
    ioapic_address: u32,
    ioapic_id: u32,
    lapic_address: u32,
    reset_port: u32,
    reset_value: u32,
    tpm_crb_base: u32,
    tpm_crb_size: u32,
    cmos_century: u32,
    hpet_address: u32,
    hpet_block_id: u32,
    hpet_size: u32,
    link_irqs: Vec<u32>,
    uarts: Vec<(u32, u32, u32)>,
    parallel_ports: Vec<(u32, u32, u32)>,
    sleep_states: Vec<(u32, u32)>,
    apic_ids: Vec<u32>,
    memory_windows: Vec<(f64, f64)>,
}

fn cat(parts: &[&[u8]]) -> B { parts.concat() }
fn flat(terms: &[B]) -> B { terms.concat() }

/// ToUint32 of a JavaScript number
fn u32_of(x: f64) -> u32 {
    if !x.is_finite() {
        return 0;
    }
    (x.trunc().rem_euclid(4294967296.0)) as u32
}

/// Little-endian bytes of a number up to 2**53
fn le(value: f64, size: usize) -> B {
    (0..size)
        .map(|i| {
            if i < 4 {
                (u32_of(value) >> (8 * i) & 0xFF) as u8
            }
            else {
                ((value / 2f64.powi(8 * i as i32)).floor() as i64 & 0xFF) as u8
            }
        })
        .collect()
}
fn le32(value: u32, size: usize) -> B { le(value as f64, size) }

/// A length as encoded in PkgLength and in field lists (not including itself)
fn aml_length(value: u32) -> B {
    if value < 0x40 {
        return vec![value as u8];
    }
    let follow = if value < 1 << 12 { 1 } else if value < 1 << 20 { 2 } else { 3 };
    let mut bytes = vec![(follow << 6 | value & 0xF) as u8];
    for i in 0..follow {
        bytes.push((value >> (4 + 8 * i) & 0xFF) as u8);
    }
    bytes
}

/// PkgLength followed by the contents; PkgLength counts its own bytes
fn with_pkg_length(contents: B) -> B {
    for size in 1..=4 {
        let encoded = aml_length(contents.len() as u32 + size);
        if encoded.len() == size as usize {
            return cat(&[&encoded, &contents]);
        }
    }
    panic!("AML package too large");
}

fn name_seg(seg: &str) -> B {
    let mut bytes: B = seg.bytes().collect();
    while bytes.len() < 4 {
        bytes.push(b'_');
    }
    bytes
}

/// NameString: "\\_SB.PCI0", "^PRQ0", "_HID"
fn aml_name(path: &str) -> B {
    let mut prefix = B::new();
    let mut path = path;
    while path.starts_with('\\') || path.starts_with('^') {
        prefix.push(path.as_bytes()[0]);
        path = &path[1..];
    }
    let segments: Vec<&str> = if path.is_empty() { vec![] } else { path.split('.').collect() };
    let body = match segments.len() {
        0 => vec![0x00],
        1 => name_seg(segments[0]),
        2 => cat(&[&[DUAL_NAME_PREFIX], &name_seg(segments[0]), &name_seg(segments[1])]),
        n => {
            let mut b = vec![MULTI_NAME_PREFIX, n as u8];
            for s in &segments {
                b.extend(name_seg(s));
            }
            b
        },
    };
    cat(&[&prefix, &body])
}

fn aml_int(value: u32) -> B {
    match value {
        0 => vec![ZERO_OP],
        1 => vec![ONE_OP],
        2..=0xFF => vec![BYTE_PREFIX, value as u8],
        0x100..=0xFFFF => vec![WORD_PREFIX, value as u8, (value >> 8) as u8],
        _ => cat(&[&[DWORD_PREFIX], &le32(value, 4)]),
    }
}

/// Compressed EISA id, e.g. "PNP0A03"
fn aml_eisa_id(id: &str) -> B {
    let b = id.as_bytes();
    let c = |i: usize| (b[i] - 0x40) as u32;
    let product = u32::from_str_radix(&id[3..], 16).unwrap_or(0);
    let bytes = [c(0) << 2 | c(1) >> 3, (c(1) & 7) << 5 | c(2), product >> 8, product & 0xFF];
    // (as JavaScript's `|` of these: the first two may exceed a byte)
    aml_int(bytes[0] | bytes[1] << 8 | bytes[2] << 16 | bytes[3] << 24)
}

fn aml_arg(n: u8) -> B { vec![ARG0_OP + n] }
fn aml_local(n: u8) -> B { vec![LOCAL0_OP + n] }
fn aml_name_decl(path: &str, value: B) -> B { cat(&[&[NAME_OP], &aml_name(path), &value]) }
fn aml_scope(path: &str, terms: &[B]) -> B { cat(&[&[SCOPE_OP], &with_pkg_length(cat(&[&aml_name(path), &flat(terms)]))]) }
fn aml_device(path: &str, terms: &[B]) -> B {
    cat(&[&[EXT_OP, DEVICE_OP], &with_pkg_length(cat(&[&aml_name(path), &flat(terms)]))])
}
fn aml_package(elements: &[B]) -> B {
    cat(&[&[PACKAGE_OP], &with_pkg_length(cat(&[&[elements.len() as u8], &flat(elements)]))])
}
fn aml_buffer(bytes: &[u8]) -> B {
    cat(&[&[BUFFER_OP], &with_pkg_length(cat(&[&aml_int(bytes.len() as u32), bytes]))])
}
fn aml_return(value: B) -> B { cat(&[&[RETURN_OP], &value]) }
fn aml_store(source: B, target: B) -> B { cat(&[&[STORE_OP], &source, &target]) }
fn aml_and(a: B, b: B, target: B) -> B { cat(&[&[AND_OP], &a, &b, &target]) }
fn aml_or(a: B, b: B, target: B) -> B { cat(&[&[OR_OP], &a, &b, &target]) }
fn aml_lless(a: B, b: B) -> B { cat(&[&[LLESS_OP], &a, &b]) }
fn aml_lequal(a: B, b: B) -> B { cat(&[&[LEQUAL_OP], &a, &b]) }
fn aml_lnot(a: B) -> B { cat(&[&[LNOT_OP], &a]) }
fn aml_if(predicate: B, terms: &[B]) -> B { cat(&[&[IF_OP], &with_pkg_length(cat(&[&predicate, &flat(terms)]))]) }
fn aml_else(terms: &[B]) -> B { cat(&[&[ELSE_OP], &with_pkg_length(flat(terms))]) }
fn aml_create_dword_field(buffer: B, index: u32, name: &str) -> B {
    cat(&[&[CREATE_DWORD_FIELD_OP], &buffer, &aml_int(index), &aml_name(name)])
}
fn aml_method(path: &str, arg_count: u8, serialized: bool, terms: &[B]) -> B {
    cat(&[
        &[METHOD_OP],
        &with_pkg_length(cat(&[&aml_name(path), &[arg_count | if serialized { 8 } else { 0 }], &flat(terms)])),
    ])
}
/// Processor object (no P_BLK: C2/C3 are not supported)
fn aml_processor(path: &str, id: u32) -> B {
    cat(&[&[EXT_OP, PROCESSOR_OP], &with_pkg_length(cat(&[&aml_name(path), &[id as u8], &le32(0, 4), &[0]]))])
}
fn aml_op_region(path: &str, space: u8, offset: u32, length: u32) -> B {
    cat(&[&[EXT_OP, OP_REGION_OP], &aml_name(path), &[space], &aml_int(offset), &aml_int(length)])
}
/// fields: unnamed entries are reserved space
fn aml_field(region: &str, flags: u8, fields: &[(Option<&str>, u32)]) -> B {
    let mut list = B::new();
    for (name, bits) in fields {
        list.extend(match name {
            Some(n) => name_seg(n),
            None => vec![0x00],
        });
        list.extend(aml_length(*bits));
    }
    cat(&[&[EXT_OP, FIELD_OP], &with_pkg_length(cat(&[&aml_name(region), &[flags], &list]))])
}

// Resource descriptors (ACPI 6.6, section 6.4)

/// Fixed 16-bit decoded I/O range
fn res_io(base: u32, length: u32) -> B {
    vec![0x47, 0x01, base as u8, (base >> 8) as u8, base as u8, (base >> 8) as u8, 0x01, length as u8]
}
fn res_irq_noflags(irqs: &[u32]) -> B {
    let mask = irqs.iter().fold(0u32, |m, irq| m | 1u32.wrapping_shl(*irq));
    vec![0x22, mask as u8, (mask >> 8) as u8]
}
/// 8-bit ISA compatibility DMA, not a bus master
fn res_dma(channels: &[u32]) -> B { vec![0x2A, channels.iter().fold(0u32, |m, c| m | 1 << c) as u8, 0x00] }
/// Level-triggered, active-high, shared interrupt consumer; the first IRQ is at byte 5
fn res_interrupt_shared_level(irqs: &[u32]) -> B {
    let mut b = cat(&[&[0x89], &le32(2 + 4 * irqs.len() as u32, 2), &[0x09, irqs.len() as u8]]);
    for irq in irqs {
        b.extend(le32(*irq, 4));
    }
    b
}
/// Word address space producer with fixed min/max; type 1 = I/O, 2 = bus numbers
fn res_word_space(kind: u8, type_flags: u8, min: f64, max: f64) -> B {
    cat(&[&[0x88, 13, 0, kind, 0x0C, type_flags], &le(0.0, 2), &le(min, 2), &le(max, 2), &le(0.0, 2), &le(max - min + 1.0, 2)])
}
fn res_word_bus(min: f64, max: f64) -> B { res_word_space(2, 0, min, max) }
fn res_word_io(min: f64, max: f64) -> B { res_word_space(1, 0x03, min, max) }
/// 32-bit fixed memory range, read/write (reserved by a motherboard device)
fn res_memory32_fixed(base: f64, length: f64) -> B { cat(&[&[0x86, 9, 0, 1], &le(base, 4), &le(length, 4)]) }
/// A string: StringPrefix, ASCII, NUL
fn aml_string(text: &str) -> B { cat(&[&[0x0D], text.as_bytes(), &[0]]) }
/// Cacheable read/write memory window
fn res_dword_memory(min: f64, max: f64) -> B {
    cat(&[
        &[0x87, 23, 0, 0, 0x0C, 0x03],
        &le(0.0, 4),
        &le(min, 4),
        &le(max, 4),
        &le(0.0, 4),
        &le(u32_of(max - min + 1.0) as f64, 4),
    ])
}
fn aml_resources(descriptors: &[B]) -> B { aml_buffer(&cat(&[&flat(descriptors), &[0x79, 0x00]])) }

// DSDT

fn isa_device(name: &str, hid: &str, resources: B, uid: Option<u32>) -> B {
    aml_device(name, &[
        aml_name_decl("_HID", aml_eisa_id(hid)),
        match uid {
            None => vec![],
            Some(u) => aml_name_decl("_UID", aml_int(u)),
        },
        aml_name_decl("_CRS", resources),
    ])
}

/// The devices behind the ISA (PIIX3) or LPC (ICH9) bridge
fn isa_devices_of(p: &Platform) -> Vec<B> {
    let mut d = vec![
        isa_device("RTC", "PNP0B00", aml_resources(&[res_io(0x70, 2), res_irq_noflags(&[8])]), None),
        // SeaBIOS looks for PNP0303 to enable its PS/2 support
        isa_device("KBD", "PNP0303", aml_resources(&[res_io(0x60, 1), res_io(0x64, 1), res_irq_noflags(&[1])]), None),
        isa_device("MOU", "PNP0F13", aml_resources(&[res_irq_noflags(&[12])]), None),
        isa_device(
            "FDC0",
            "PNP0700",
            aml_resources(&[res_io(0x3F2, 4), res_io(0x3F7, 1), res_irq_noflags(&[6]), res_dma(&[2])]),
            None,
        ),
    ];
    // (QEMU's PC does not describe these: with platform.qemu_compatible a guest installed there sees no new devices)
    if !p.qemu_compatible {
        d.push(isa_device(
            "PIC",
            "PNP0000",
            aml_resources(&[res_io(0x20, 2), res_io(0xA0, 2), res_io(0x4D0, 2), res_irq_noflags(&[2])]),
            None,
        ));
        d.push(isa_device("TMR", "PNP0100", aml_resources(&[res_io(0x40, 4), res_irq_noflags(&[0])]), None));
        d.push(isa_device(
            "DMAC",
            "PNP0200",
            aml_resources(&[res_io(0x00, 0x10), res_io(0x80, 0x10), res_io(0xC0, 0x20), res_dma(&[4])]),
            None,
        ));
        d.push(isa_device("SPKR", "PNP0800", aml_resources(&[res_io(0x61, 1)]), None));
        d.push(isa_device("FPU", "PNP0C04", aml_resources(&[res_io(0xF0, 0x10), res_irq_noflags(&[13])]), None));
    }
    for &(index, port, irq) in &p.uarts {
        d.push(isa_device(
            &format!("COM{}", index + 1),
            "PNP0501",
            aml_resources(&[res_io(port, 8), res_irq_noflags(&[irq])]),
            Some(index + 1),
        ));
    }
    for &(index, port, irq) in &p.parallel_ports {
        let name = if index == 0 { "LPT".to_string() } else { format!("LPT{}", index + 1) };
        d.push(isa_device(&name, "PNP0400", aml_resources(&[res_io(port, 8), res_irq_noflags(&[irq])]), Some(index + 1)));
    }
    d
}

/// The TPM's device, when the machine has one (docs/tpm.md): MSFT0101, which Windows' tpm.inf and Linux's tpm_crb bind
fn tpm_devices(p: &Platform) -> Vec<B> {
    if !p.tpm {
        return vec![];
    }
    vec![aml_device("TPM", &[
        aml_name_decl("_HID", aml_string("MSFT0101")),
        aml_name_decl("_STA", aml_int(0x0F)),
        aml_name_decl("_CRS", aml_resources(&[res_memory32_fixed(p.tpm_crb_base as f64, p.tpm_crb_size as f64)])),
    ])]
}

/// \_Sx packages of the sleep states the machine advertises
fn sleep_state_packages(p: &Platform) -> Vec<B> {
    p.sleep_states
        .iter()
        .map(|&(state, slp_typ)| {
            aml_name_decl(
                &format!("\\_S{}", state),
                aml_package(&[aml_int(slp_typ), aml_int(slp_typ), aml_int(0), aml_int(0)]),
            )
        })
        .collect()
}

fn processors(p: &Platform) -> Vec<B> {
    (0..p.apic_ids.len()).map(|i| aml_processor(&format!("CP{:02X}", i), i as u32)).collect()
}

fn pci_windows(p: &Platform) -> Vec<B> { p.memory_windows.iter().map(|&(a, b)| res_dword_memory(a, b)).collect() }

/// The four methods of a PIC-mode link over the route register field
fn link_methods(field: &str) -> Vec<B> {
    vec![
        aml_method("_STA", 0, false, &[aml_return(cat(&[&aml_name("IQST"), &aml_name(field)]))]),
        aml_method("_DIS", 0, false, &[aml_or(aml_name(field), aml_int(0x80), aml_name(field))]),
        aml_method("_CRS", 0, false, &[aml_return(cat(&[&aml_name("IQCR"), &aml_name(field)]))]),
        aml_method("_SRS", 1, false, &[
            aml_create_dword_field(aml_arg(0), 5, "PRRI"),
            aml_store(aml_name("PRRI"), aml_name(field)),
        ]),
    ]
}

fn link_device(name: &str, uid: u32, field: &str, p: &Platform) -> B {
    let mut terms = vec![
        aml_name_decl("_HID", aml_eisa_id("PNP0C0F")),
        aml_name_decl("_UID", aml_int(uid)),
        aml_name_decl("_PRS", aml_resources(&[res_interrupt_shared_level(&p.link_irqs)])),
    ];
    terms.extend(link_methods(field));
    aml_device(name, &terms)
}

/// IQST (_STA of a link: disabled, bit 7 set, or enabled) and IQCR (_CRS of a link: its current IRQ, or none)
fn link_helpers() -> Vec<B> {
    vec![
        aml_method("IQST", 1, false, &[
            aml_if(aml_and(aml_int(0x80), aml_arg(0), vec![0]), &[aml_return(aml_int(0x09))]),
            aml_return(aml_int(0x0B)),
        ]),
        aml_method("IQCR", 1, true, &[
            aml_name_decl("PRR0", aml_resources(&[res_interrupt_shared_level(&[0])])),
            aml_create_dword_field(aml_name("PRR0"), 5, "PRRI"),
            aml_if(aml_lless(aml_arg(0), aml_int(0x80)), &[aml_store(aml_arg(0), aml_name("PRRI"))]),
            aml_return(aml_name("PRR0")),
        ]),
    ]
}

fn build_dsdt_body(p: &Platform) -> B {
    if p.q35 {
        return build_q35_dsdt_body(p);
    }
    const LINKS: [&str; 4] = ["LNKA", "LNKB", "LNKC", "LNKD"];
    const PIRQ_FIELDS: [&str; 4] = ["PRQ0", "PRQ1", "PRQ2", "PRQ3"];

    // Interrupt pin p (0 = INTA) of slot s reaches PIRQ (s + p - 1) & 3; the same swizzle as PCI.prototype.get_irq_line
    let mut prt = vec![];
    for slot in 0..32u32 {
        for pin in 0..4u32 {
            prt.push(aml_package(&[
                aml_int(slot << 16 | 0xFFFF),
                aml_int(pin),
                aml_name(LINKS[((slot + pin).wrapping_sub(1) & 3) as usize]),
                aml_int(0),
            ]));
        }
    }
    let links: Vec<B> = (0..4).map(|i| link_device(LINKS[i], i as u32, PIRQ_FIELDS[i], p)).collect();

    // Ports that belong to the chipset but no device above: ACPI PM and GPE blocks, SMI_CMD/APM, fw_cfg, port 0x92 and
    // the PIIX reset register
    let motherboard = aml_device("MBRS", &[
        aml_name_decl("_HID", aml_eisa_id("PNP0C02")),
        aml_name_decl("_UID", aml_int(1)),
        aml_name_decl(
            "_CRS",
            aml_resources(&[
                res_io(p.pm_base, p.pm_length),
                res_io(p.gpe0_base, p.gpe0_length),
                res_io(p.smi_cmd_port, 2),
                res_io(p.fw_cfg_port, 2),
                res_io(0x92, 1),
            ]),
        ),
    ]);

    let mut crs = vec![
        res_word_bus(0.0, 255.0),
        res_io(0xCF8, 8),
        res_word_io(0.0, 0x0CF7 as f64),
        res_word_io(0x0D00 as f64, 0xFFFF as f64),
        res_dword_memory(0xA0000 as f64, 0xBFFFF as f64),
    ];
    crs.extend(pci_windows(p));
    let pci_crs = aml_resources(&crs);

    let mut isa = vec![aml_name_decl("_ADR", aml_int(0x00010000)), aml_op_region("P40C", REGION_PCI_CONFIG, 0x60, 4)];
    isa.extend(isa_devices_of(p));
    isa.push(motherboard);

    let mut sb = vec![
        aml_device("PCI0", &[
            aml_name_decl("_HID", aml_eisa_id("PNP0A03")),
            // (QEMU's PC: 0; the instance ids of all devices below derive from it)
            aml_name_decl("_UID", aml_int(if p.qemu_compatible { 0 } else { 1 })),
            aml_name_decl("_CRS", pci_crs),
            aml_name_decl("_PRT", aml_package(&prt)),
            aml_device("ISA", &isa),
        ]),
        aml_field(
            "PCI0.ISA.P40C",
            FIELD_BYTE_ACC | FIELD_PRESERVE,
            &PIRQ_FIELDS.iter().map(|n| (Some(*n), 8)).collect::<Vec<_>>(),
        ),
    ];
    sb.extend(link_helpers());
    sb.extend(links);
    sb.extend(tpm_devices(p));
    sb.extend(processors(p));

    let mut out = vec![aml_scope("\\_SB", &sb)];
    out.extend(sleep_state_packages(p));
    flat(&out)
}

/// _OSC of the PCI Express host bridge (PCI Firmware Specification 3.0, 4.5), as QEMU's Q35 has it with native hot
/// plug: the OS gets the control it asks for among native PCI Express hot plug, SHPC hot plug, PME, AER and the PCI
/// Express capability structure; other control bits are masked (and reported so). An unknown UUID or revision is
/// reported in the first dword too.
fn pci_host_bridge_osc() -> B {
    // ToUUID ("33db4d5b-1ff7-401c-9657-7441c03dd766"), the PCI host bridge
    const UUID: [u8; 16] = [0x5B, 0x4D, 0xDB, 0x33, 0xF7, 0x1F, 0x1C, 0x40, 0x96, 0x57, 0x74, 0x41, 0xC0, 0x3D, 0xD7, 0x66];
    const OSC_UNRECOGNIZED_UUID: u32 = 0x04;
    const OSC_UNRECOGNIZED_REVISION: u32 = 0x08;
    const OSC_CAPABILITIES_MASKED: u32 = 0x10;
    const GRANTED: u32 = 0x1F;
    let cdw1 = || aml_name("CDW1");
    let cdw3 = || aml_name("CDW3");
    let local0 = || aml_local(0);
    aml_method("_OSC", 4, false, &[
        aml_create_dword_field(aml_arg(3), 0, "CDW1"),
        aml_if(aml_lequal(aml_arg(0), aml_buffer(&UUID)), &[
            aml_create_dword_field(aml_arg(3), 4, "CDW2"),
            aml_create_dword_field(aml_arg(3), 8, "CDW3"),
            aml_store(cdw3(), local0()),
            aml_and(local0(), aml_int(GRANTED), local0()),
            aml_if(aml_lnot(aml_lequal(aml_arg(1), aml_int(1))), &[aml_or(
                cdw1(),
                aml_int(OSC_UNRECOGNIZED_REVISION),
                cdw1(),
            )]),
            aml_if(aml_lnot(aml_lequal(cdw3(), local0())), &[aml_or(cdw1(), aml_int(OSC_CAPABILITIES_MASKED), cdw1())]),
            aml_store(local0(), cdw3()),
        ]),
        aml_else(&[aml_or(cdw1(), aml_int(OSC_UNRECOGNIZED_UUID), cdw1())]),
        aml_return(aml_arg(3)),
    ])
}

/// Q35: the PCI Express root bridge with the devices of the ICH9 LPC bridge, the eight PIRQ links in PIC mode and
/// their GSIs 16-23 in APIC mode (the wiring of src/q35.js, which is QEMU's)
fn build_q35_dsdt_body(p: &Platform) -> B {
    const PIRQS: [&str; 8] = ["A", "B", "C", "D", "E", "F", "G", "H"];
    let fields: Vec<String> = PIRQS.iter().map(|x| format!("PRQ{}", x)).collect();

    // PIRQ of interrupt pin p (0 = INTA) of device d on bus 0; the defaults of the device 25-31 route registers
    let pirq_of = |d: u32, pin: u32| -> usize {
        (if d <= 24 { 4 + (d + pin) % 4 } else if d == 30 { 4 + pin } else { pin }) as usize
    };
    let routing_table = |prefix: &str| {
        let mut entries = vec![];
        for d in 0..32u32 {
            for pin in 0..4u32 {
                entries.push(aml_package(&[
                    aml_int(d << 16 | 0xFFFF),
                    aml_int(pin),
                    aml_name(&format!("{}{}", prefix, PIRQS[pirq_of(d, pin)])),
                    aml_int(0),
                ]));
            }
        }
        aml_package(&entries)
    };

    // PIC mode: link devices over the LPC's PIRQ route registers
    let links: Vec<B> = (0..8).map(|i| link_device(&format!("LNK{}", PIRQS[i]), i as u32, &fields[i], p)).collect();

    // APIC mode: PIRQx is IOAPIC input 16 + x, always connected
    let gsi_links: Vec<B> = (0..8)
        .map(|i| {
            let resources = aml_resources(&[res_interrupt_shared_level(&[16 + i as u32])]);
            aml_device(&format!("GSI{}", PIRQS[i]), &[
                aml_name_decl("_HID", aml_eisa_id("PNP0C0F")),
                aml_name_decl("_UID", aml_int(8 + i as u32)),
                aml_name_decl("_PRS", resources.clone()),
                aml_name_decl("_CRS", resources),
                aml_method("_STA", 0, false, &[aml_return(aml_int(0x0B))]),
                aml_method("_DIS", 0, false, &[vec![NOOP_OP]]),
                aml_method("_SRS", 1, false, &[vec![NOOP_OP]]),
            ])
        })
        .collect();

    // Chipset resources no device above claims: the PM block (GPE0 is part of it), SMI_CMD/APM, fw_cfg, port 0x92,
    // and the root complex register block
    let motherboard = aml_device("MBRS", &[
        aml_name_decl("_HID", aml_eisa_id("PNP0C02")),
        aml_name_decl("_UID", aml_int(1)),
        aml_name_decl(
            "_CRS",
            aml_resources(&[
                res_io(p.pm_base, p.pm_length),
                res_io(p.smi_cmd_port, 2),
                res_io(p.fw_cfg_port, 2),
                res_io(0x92, 1),
                res_memory32_fixed(p.rcba_address as f64, p.rcba_size as f64),
            ]),
        ),
    ]);

    let (ecam_base, ecam_size) = p.ecam.unwrap_or((0.0, 0.0));
    let mut crs = vec![
        res_word_bus(0.0, ecam_size / 0x100000 as f64 - 1.0),
        res_io(0xCF8, 8),
        res_word_io(0.0, 0x0CF7 as f64),
        res_word_io(0x0D00 as f64, 0xFFFF as f64),
        res_dword_memory(0xA0000 as f64, 0xBFFFF as f64),
    ];
    // (without the ECAM window: above it with SeaBIOS, around it with OVMF)
    crs.extend(pci_windows(p));
    let pci_crs = aml_resources(&crs);

    let mut isa = vec![
        aml_name_decl("_ADR", aml_int(0x001F0000)),
        // ICH9 PIRQ route control registers (PIRQA..D, SIRQ_CNTL and reserved, PIRQE..H)
        aml_op_region("PIRQ", REGION_PCI_CONFIG, 0x60, 0x0C),
    ];
    isa.extend(isa_devices_of(p));
    if p.hpet {
        isa.push(aml_device("HPET", &[
            aml_name_decl("_HID", aml_eisa_id("PNP0103")),
            aml_name_decl("_UID", aml_int(0)),
            aml_name_decl("_CRS", aml_resources(&[res_memory32_fixed(p.hpet_address as f64, p.hpet_size as f64)])),
        ]));
    }
    isa.push(motherboard);

    let mut field_list: Vec<(Option<&str>, u32)> = fields[..4].iter().map(|n| (Some(n.as_str()), 8)).collect();
    field_list.push((None, 32));
    field_list.extend(fields[4..].iter().map(|n| (Some(n.as_str()), 8)));

    let mut sb = vec![
        aml_device("PCI0", &[
            aml_name_decl("_HID", aml_eisa_id("PNP0A08")),
            aml_name_decl("_CID", aml_eisa_id("PNP0A03")),
            aml_name_decl("_UID", aml_int(0)),
            aml_name_decl("_SEG", aml_int(0)),
            aml_name_decl("_BBN", aml_int(0)),
            aml_name_decl("_CRS", pci_crs),
            aml_name_decl("PRTP", routing_table("LNK")),
            aml_name_decl("PRTA", routing_table("GSI")),
            aml_method("_PRT", 0, false, &[
                aml_if(aml_name("\\PICF"), &[aml_return(aml_name("PRTA"))]),
                aml_return(aml_name("PRTP")),
            ]),
            pci_host_bridge_osc(),
            aml_device("ISA", &isa),
        ]),
        aml_field("PCI0.ISA.PIRQ", FIELD_BYTE_ACC | FIELD_PRESERVE, &field_list),
    ];
    sb.extend(link_helpers());
    sb.extend(links);
    sb.extend(gsi_links);
    // the ECAM window, which the root bridge's _CRS leaves out (PCI Firmware 3.3, 4.1.2: reserved by a motherboard
    // resource; QEMU's DRAC)
    sb.push(aml_device("DRAC", &[
        aml_name_decl("_HID", aml_eisa_id("PNP0C01")),
        aml_name_decl("_UID", aml_int(2)),
        aml_name_decl("_CRS", aml_resources(&[res_memory32_fixed(ecam_base, ecam_size)])),
    ]));
    sb.extend(tpm_devices(p));
    sb.extend(processors(p));

    let mut out = vec![
        // OSPM tells the interrupt model through \_PIC: 0 PIC, 1 APIC
        aml_name_decl("\\PICF", aml_int(0)),
        aml_method("\\_PIC", 1, false, &[aml_store(aml_arg(0), aml_name("\\PICF"))]),
        aml_scope("\\_SB", &sb),
    ];
    out.extend(sleep_state_packages(p));
    flat(&out)
}

// Tables

/// A table with its header: length set, checksum 0
fn table(signature: &str, revision: u8, table_id: &str, body: &[u8]) -> B {
    let length = 36 + body.len() as u32;
    let mut id = table_id.to_string();
    while id.len() < 8 {
        id.push(' ');
    }
    cat(&[
        signature.as_bytes(),
        &le32(length, 4),
        &[revision, 0],
        OEM_ID.as_bytes(),
        id.as_bytes(),
        &le32(1, 4),
        CREATOR_ID.as_bytes(),
        &le32(1, 4),
        body,
    ])
}

/// Generic address structure (12 bytes); space 1 = system I/O
fn gas_io(address: u32, bits: u32) -> B { cat(&[&[REGION_SYSTEM_IO, bits as u8, 0, 0], &le32(address, 8)]) }
const GAS_NONE: [u8; 12] = [0; 12];

fn build_facs() -> B {
    let mut facs = vec![0u8; 64];
    facs[..4].copy_from_slice(b"FACS");
    facs[4..8].copy_from_slice(&le32(64, 4));
    facs[32] = 1; // version
    facs
}

// FADT field offsets (ACPI 6.6, table 5.9)
const FADT_FIRMWARE_CTRL: u32 = 36;
const FADT_DSDT: u32 = 40;
const FADT_X_FIRMWARE_CTRL: u32 = 132;
const FADT_X_DSDT: u32 = 140;

// FADT flags
const WBINVD: u32 = 1 << 0;
const PROC_C1: u32 = 1 << 2;
const SLP_BUTTON: u32 = 1 << 5; // no sleep button
const FIX_RTC: u32 = 1 << 6; // RTC wake status is not in the fixed registers
const RESET_REG_SUP: u32 = 1 << 10;
const USE_PLATFORM_CLOCK: u32 = 1 << 15;
// IAPC_BOOT_ARCH
const LEGACY_DEVICES: u32 = 1 << 0;
const HAS_8042: u32 = 1 << 1;

fn build_fadt(p: &Platform) -> B {
    let pm = p.pm_base;
    let body = cat(&[
        &le32(0, 4), // FIRMWARE_CTRL (patched by the loader)
        &le32(0, 4), // DSDT (patched by the loader)
        &[0],        // reserved (INT_MODEL in ACPI 1.0)
        &[0],        // Preferred_PM_Profile: unspecified
        &le32(p.sci_irq, 2),
        &le32(p.smi_cmd_port, 4),
        &[p.acpi_enable as u8, p.acpi_disable as u8, 0, 0], // S4BIOS_REQ, PSTATE_CNT
        &le32(pm, 4),
        &le32(0, 4), // PM1a/b_EVT_BLK
        &le32(pm + 4, 4),
        &le32(0, 4),     // PM1a/b_CNT_BLK
        &le32(0, 4),     // PM2_CNT_BLK
        &le32(pm + 8, 4), // PM_TMR_BLK
        &le32(p.gpe0_base, 4),
        &le32(0, 4), // GPE0/1_BLK
        &[4, 2, 0, 4, p.gpe0_length as u8, 0, 0, 0], // lengths, GPE1_BASE, CST_CNT
        &le32(101, 2),  // P_LVL2_LAT > 100: no C2
        &le32(1001, 2), // P_LVL3_LAT > 1000: no C3
        &le32(0, 4),    // FLUSH_SIZE, FLUSH_STRIDE
        &[0, 0],        // DUTY_OFFSET, DUTY_WIDTH
        &[0, 0, p.cmos_century as u8], // DAY_ALRM, MON_ALRM (not supported), CENTURY
        &le32(LEGACY_DEVICES | HAS_8042, 2),
        &[0], // reserved
        &le32(WBINVD | PROC_C1 | SLP_BUTTON | FIX_RTC | RESET_REG_SUP | USE_PLATFORM_CLOCK, 4),
        &gas_io(p.reset_port, 8),
        &[p.reset_value as u8, 0, 0, 0],
        &le32(0, 8), // X_FIRMWARE_CTRL (patched)
        &le32(0, 8), // X_DSDT (patched)
        &gas_io(pm, 32),
        &GAS_NONE, // X_PM1a/b_EVT_BLK
        &gas_io(pm + 4, 16),
        &GAS_NONE, // X_PM1a/b_CNT_BLK
        &GAS_NONE, // X_PM2_CNT_BLK
        &gas_io(pm + 8, 32), // X_PM_TMR_BLK
        &gas_io(p.gpe0_base, p.gpe0_length * 8),
        &GAS_NONE, // X_GPE0/1_BLK
    ]);
    table("FACP", 3, "V86FACP", &body)
}

fn build_madt(p: &Platform) -> B {
    const PCAT_COMPAT: u32 = 1;
    const LEVEL_ACTIVE_HIGH: u32 = 0x0D; // polarity active high (1), trigger level (3 << 2)
    let mut entries = B::new();
    for (i, &apic_id) in p.apic_ids.iter().enumerate() {
        entries.extend(cat(&[&[0, 8, i as u8, apic_id as u8], &le32(1, 4)])); // processor local APIC, enabled
    }
    entries.extend(cat(&[&[1, 12, p.ioapic_id as u8, 0], &le32(p.ioapic_address, 4), &le32(0, 4)]));
    // The SCI and the PCI interrupt links are level-triggered, active high. Other ISA IRQs keep the default.
    let mut irqs = vec![p.sci_irq];
    irqs.extend(&p.link_irqs);
    for irq in irqs {
        entries.extend(cat(&[&[2, 10, 0, irq as u8], &le32(irq, 4), &le32(LEVEL_ACTIVE_HIGH, 2)]));
    }
    entries.extend([4, 6, 0xFF, 0, 0, 1]); // local APIC NMI on LINT1 of every processor
    table("APIC", 1, "V86APIC", &cat(&[&le32(p.lapic_address, 4), &le32(PCAT_COMPAT, 4), &entries]))
}

/// The HPET description table (IA-PC HPET 1.0a, 3.2.4), QEMU's values
fn build_hpet(p: &Platform) -> B {
    table(
        "HPET",
        1,
        "V86HPET",
        &cat(&[&le32(p.hpet_block_id, 4), &[0, 0, 0, 0], &le32(p.hpet_address, 8), &[0], &le32(0, 2), &[0]]),
    )
}

/// TPM2 (TCG ACPI Specification 1.3, revision 4): started through its CRB (start method 7), the log area's address
/// filled in by the table loader
fn build_tpm2(p: &Platform) -> B {
    let body = cat(&[
        &le32(0, 2),
        &le32(0, 2),
        &le32(p.tpm_crb_base + 0x40, 8),
        &le32(7, 4),
        &[0; 12],
        &le32(TPM_LOG_SIZE, 4),
        &le32(0, 8),
    ]);
    debug_assert!(36 + body.len() as u32 == TPM2_LASA + 8);
    table("TPM2", 4, "V86TPM2", &body)
}

/// PCI Express memory-mapped configuration space (PCI Firmware 3.3, 4.1.2): one allocation, segment 0
fn build_mcfg(p: &Platform) -> B {
    let (base, size) = p.ecam.unwrap_or((0.0, 0.0));
    let last_bus = u32_of(size / 0x100000 as f64 - 1.0) as u8;
    table("MCFG", 1, "V86MCFG", &cat(&[&le(0.0, 8), &le(base, 8), &le(0.0, 2), &[0, last_bus], &le(0.0, 4)]))
}

// Linker/loader script (SeaBIOS src/fw/romfile_loader.h)

const LOADER_ENTRY_SIZE: usize = 128;
const LOADER_FILE_NAME_SIZE: usize = 56;
const COMMAND_ALLOCATE: u32 = 1;
const COMMAND_ADD_POINTER: u32 = 2;
const COMMAND_ADD_CHECKSUM: u32 = 3;
const ZONE_HIGH: u8 = 1;
const ZONE_FSEG: u8 = 2;
const ACPI_TABLES_FILE: &str = "etc/acpi/tables";
const ACPI_RSDP_FILE: &str = "etc/acpi/rsdp";
const TPM_LOG_FILE: &str = "etc/tpm/log";

fn loader_name(name: &str) -> B {
    let mut bytes = vec![0u8; LOADER_FILE_NAME_SIZE];
    bytes[..name.len()].copy_from_slice(name.as_bytes());
    bytes
}
fn loader_entry(bytes: B) -> B {
    let mut entry = vec![0u8; LOADER_ENTRY_SIZE];
    entry[..bytes.len()].copy_from_slice(&bytes);
    entry
}
fn loader_allocate(file: &str, align: u32, zone: u8) -> B {
    loader_entry(cat(&[&le32(COMMAND_ALLOCATE, 4), &loader_name(file), &le32(align, 4), &[zone]]))
}
fn loader_add_pointer(dest: &str, src: &str, offset: u32, size: u8) -> B {
    loader_entry(cat(&[&le32(COMMAND_ADD_POINTER, 4), &loader_name(dest), &loader_name(src), &le32(offset, 4), &[size]]))
}
fn loader_add_checksum(file: &str, offset: u32, start: u32, length: u32) -> B {
    loader_entry(cat(&[
        &le32(COMMAND_ADD_CHECKSUM, 4),
        &loader_name(file),
        &le32(offset, 4),
        &le32(start, 4),
        &le32(length, 4),
    ]))
}

/// tables, rsdp, loader (pointers inside the files hold offsets into etc/acpi/tables; the loader script turns them
/// into addresses and fills in the checksums)
fn build(p: &Platform) -> (B, B, B) {
    let mut parts: Vec<(&str, B)> = vec![
        ("FACS", build_facs()),
        ("DSDT", table("DSDT", 1, "V86DSDT", &build_dsdt_body(p))),
        ("FACP", build_fadt(p)),
        ("APIC", build_madt(p)),
    ];
    if p.ecam.is_some() {
        parts.push(("MCFG", build_mcfg(p)));
    }
    if p.hpet {
        parts.push(("HPET", build_hpet(p)));
    }
    if p.tpm {
        parts.push(("TPM2", build_tpm2(p)));
    }

    // RSDT and XSDT list every table except FACS and DSDT (the FADT points to those)
    let mut layout: Vec<(&str, u32, u32)> = vec![];
    let mut offset = 0u32;
    for (name, data) in &parts {
        layout.push((name, offset, data.len() as u32));
        offset += data.len() as u32;
    }
    let at = |layout: &Vec<(&str, u32, u32)>, name: &str| layout.iter().find(|e| e.0 == name).map(|e| e.1).unwrap_or(0);
    let listed: Vec<u32> = layout.iter().filter(|e| e.0 != "FACS" && e.0 != "DSDT").map(|e| e.1).collect();

    let rsdt_offset = offset;
    let rsdt = table("RSDT", 1, "V86RSDT", &flat(&listed.iter().map(|o| le32(*o, 4)).collect::<Vec<_>>()));
    layout.push(("RSDT", rsdt_offset, rsdt.len() as u32));
    let xsdt_offset = rsdt_offset + rsdt.len() as u32;
    let xsdt = table("XSDT", 1, "V86XSDT", &flat(&listed.iter().map(|o| le32(*o, 8)).collect::<Vec<_>>()));
    layout.push(("XSDT", xsdt_offset, xsdt.len() as u32));
    parts.push(("RSDT", rsdt));
    parts.push(("XSDT", xsdt.clone()));

    let mut tables = vec![0u8; (xsdt_offset + xsdt.len() as u32) as usize];
    for (i, (_, data)) in parts.iter().enumerate() {
        let o = layout[i].1 as usize;
        tables[o..o + data.len()].copy_from_slice(data);
    }

    // FADT pointers to FACS and DSDT (32 and 64 bit)
    let fadt = at(&layout, "FACP");
    let facs = at(&layout, "FACS");
    let dsdt = at(&layout, "DSDT");
    let mut put = |o: u32, bytes: B| tables[o as usize..o as usize + bytes.len()].copy_from_slice(&bytes);
    put(fadt + FADT_FIRMWARE_CTRL, le32(facs, 4));
    put(fadt + FADT_DSDT, le32(dsdt, 4));
    put(fadt + FADT_X_FIRMWARE_CTRL, le32(facs, 8));
    put(fadt + FADT_X_DSDT, le32(dsdt, 8));

    let rsdp = cat(&[
        b"RSD PTR ",
        &[0],
        OEM_ID.as_bytes(),
        &[2],
        &le32(rsdt_offset, 4),
        &le32(36, 4),
        &le32(xsdt_offset, 8),
        &[0, 0, 0, 0],
    ]);

    let t = ACPI_TABLES_FILE;
    let mut commands = vec![
        loader_allocate(ACPI_RSDP_FILE, 16, ZONE_FSEG),
        // 64-byte alignment is required by the FACS at offset 0
        loader_allocate(t, 64, ZONE_HIGH),
        loader_add_pointer(t, t, fadt + FADT_FIRMWARE_CTRL, 4),
        loader_add_pointer(t, t, fadt + FADT_DSDT, 4),
        loader_add_pointer(t, t, fadt + FADT_X_FIRMWARE_CTRL, 8),
        loader_add_pointer(t, t, fadt + FADT_X_DSDT, 8),
    ];
    for i in 0..listed.len() as u32 {
        commands.push(loader_add_pointer(t, t, rsdt_offset + 36 + 4 * i, 4));
    }
    for i in 0..listed.len() as u32 {
        commands.push(loader_add_pointer(t, t, xsdt_offset + 36 + 8 * i, 8));
    }
    commands.push(loader_add_pointer(ACPI_RSDP_FILE, t, 16, 4));
    commands.push(loader_add_pointer(ACPI_RSDP_FILE, t, 24, 8));
    if p.tpm {
        // (the TPM's log area, in reserved memory as the tables are)
        commands.push(loader_allocate(TPM_LOG_FILE, 64, ZONE_HIGH));
        commands.push(loader_add_pointer(t, TPM_LOG_FILE, at(&layout, "TPM2") + TPM2_LASA, 8));
    }
    // Checksums last: they cover the patched pointers
    for (name, o, len) in &layout {
        if *name != "FACS" {
            commands.push(loader_add_checksum(t, o + 9, *o, *len));
        }
    }
    commands.push(loader_add_checksum(ACPI_RSDP_FILE, 8, 0, 20));
    commands.push(loader_add_checksum(ACPI_RSDP_FILE, 32, 0, 36));

    (tables, rsdp, flat(&commands))
}

static mut INPUT: Vec<f64> = Vec::new();
static mut OUTPUT: Vec<u8> = Vec::new();

/// Room for the platform's description, n numbers (the layout is src/acpi_tables.js's build_acpi_tables)
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn acpi_tables_input(n: u32) -> *mut f64 {
    INPUT.clear();
    INPUT.resize(n as usize, 0.0);
    INPUT.as_mut_ptr()
}

/// Builds the tables from the input; the output (acpi_tables_output) is the lengths of etc/acpi/tables,
/// etc/acpi/rsdp and etc/table-loader as three little-endian u32s, then their bytes
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn acpi_tables_build() -> u32 {
    let input = &INPUT;
    let mut i = 0;
    let mut next = || {
        let v = input.get(i).copied().unwrap_or(0.0);
        i += 1;
        v
    };
    let mut p = Platform {
        pm_base: next() as u32,
        q35: next() != 0.0,
        qemu_compatible: next() != 0.0,
        tpm: next() != 0.0,
        hpet: next() != 0.0,
        ecam: None,
        pm_length: 0,
        acpi_enable: 0,
        acpi_disable: 0,
        gpe0_base: 0,
        gpe0_length: 0,
        sci_irq: 0,
        smi_cmd_port: 0,
        fw_cfg_port: 0,
        rcba_address: 0,
        rcba_size: 0,
        ioapic_address: 0,
        ioapic_id: 0,
        lapic_address: 0,
        reset_port: 0,
        reset_value: 0,
        tpm_crb_base: 0,
        tpm_crb_size: 0,
        cmos_century: 0,
        hpet_address: 0,
        hpet_block_id: 0,
        hpet_size: 0,
        link_irqs: vec![],
        uarts: vec![],
        parallel_ports: vec![],
        sleep_states: vec![],
        apic_ids: vec![],
        memory_windows: vec![],
    };
    let has_ecam = next() != 0.0;
    let (eb, es) = (next(), next());
    if has_ecam {
        p.ecam = Some((eb, es));
    }
    p.pm_length = u32_of(next());
    p.acpi_enable = u32_of(next());
    p.acpi_disable = u32_of(next());
    p.gpe0_base = u32_of(next());
    p.gpe0_length = u32_of(next());
    p.sci_irq = u32_of(next());
    p.smi_cmd_port = u32_of(next());
    p.fw_cfg_port = u32_of(next());
    p.rcba_address = u32_of(next());
    p.rcba_size = u32_of(next());
    p.ioapic_address = u32_of(next());
    p.ioapic_id = u32_of(next());
    p.lapic_address = u32_of(next());
    p.reset_port = u32_of(next());
    p.reset_value = u32_of(next());
    p.tpm_crb_base = u32_of(next());
    p.tpm_crb_size = u32_of(next());
    p.cmos_century = u32_of(next());
    p.hpet_address = u32_of(next());
    p.hpet_block_id = u32_of(next());
    p.hpet_size = u32_of(next());
    for _ in 0..next() as usize {
        p.link_irqs.push(u32_of(next()));
    }
    for _ in 0..next() as usize {
        p.uarts.push((u32_of(next()), u32_of(next()), u32_of(next())));
    }
    for _ in 0..next() as usize {
        p.parallel_ports.push((u32_of(next()), u32_of(next()), u32_of(next())));
    }
    for _ in 0..next() as usize {
        p.sleep_states.push((u32_of(next()), u32_of(next())));
    }
    for _ in 0..next() as usize {
        p.apic_ids.push(u32_of(next()));
    }
    for _ in 0..next() as usize {
        p.memory_windows.push((next(), next()));
    }

    let (tables, rsdp, loader) = build(&p);
    OUTPUT = cat(&[
        &le32(tables.len() as u32, 4),
        &le32(rsdp.len() as u32, 4),
        &le32(loader.len() as u32, 4),
        &tables,
        &rsdp,
        &loader,
    ]);
    OUTPUT.len() as u32
}

#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn acpi_tables_output() -> *const u8 { OUTPUT.as_ptr() }
