// ACPI tables of the v86 platform, installed by SeaBIOS through the fw_cfg
// files etc/table-loader, etc/acpi/tables and etc/acpi/rsdp (the QEMU
// "linker/loader" interface, SeaBIOS src/fw/romfile_loader.h).
//
// The tables are built by the core (src/rust/acpi_tables.rs: the AML, the
// tables and the loader script); here the platform's description
// (src/platform.js) goes to it as numbers.

import {
    ACPI_SCI_IRQ, ACPI_SMI_CMD_PORT, FW_CFG_PORT, ICH9_RCBA_ADDRESS, ICH9_RCBA_SIZE,
    IOAPIC_ADDRESS, IOAPIC_ID, LAPIC_ADDRESS, PCI_LINK_IRQS, RESET_PORT, RESET_VALUE, TPM_CRB_BASE, TPM_CRB_SIZE,
    gpe0_block, pci_memory_windows,
} from "./platform.js";
import { CMOS_CENTURY, HPET_ADDRESS, HPET_BLOCK_ID, HPET_SIZE } from "./platform.js";

// For Types Only
import { Platform } from "./platform.js";

export const ACPI_TABLES_FILE = "etc/acpi/tables";
export const ACPI_RSDP_FILE = "etc/acpi/rsdp";
export const ACPI_LOADER_FILE = "etc/table-loader";
/** The TPM's event log area (QEMU's name and size): the TPM2 table points to it */
export const TPM_LOG_FILE = "etc/tpm/log";
const TPM_LOG_SIZE = 0x10000;

export const ZONE_HIGH = 1;
export const ZONE_FSEG = 2;

/**
 * Build all tables (in the core). Pointers inside the files hold offsets into
 * etc/acpi/tables; the loader script turns them into addresses and fills in
 * the checksums.
 * @param {Platform} platform
 * @param {number} pm_base PM I/O base as programmed in PMBA
 * @param {!Object} core the module's exports
 * @return {{ tables: !Uint8Array, rsdp: !Uint8Array, loader: !Uint8Array, tpm_log: ?Uint8Array }}
 */
export function build_acpi_tables(platform, pm_base, core)
{
    const gpe0 = gpe0_block(platform, pm_base);
    const ecam = platform.ecam;
    const sleep_states = platform.sleep_states.filter(s => s.supported);
    const windows = pci_memory_windows(platform);
    const input = [
        pm_base, platform.machine === "q35" ? 1 : 0, platform.qemu_compatible ? 1 : 0, platform.tpm ? 1 : 0,
        platform.hpet ? 1 : 0, ecam ? 1 : 0, ecam ? ecam.base : 0, ecam ? ecam.size : 0,
        platform.pm.length, platform.pm.acpi_enable, platform.pm.acpi_disable, gpe0.base, gpe0.length,
        ACPI_SCI_IRQ, ACPI_SMI_CMD_PORT, FW_CFG_PORT, ICH9_RCBA_ADDRESS, ICH9_RCBA_SIZE,
        IOAPIC_ADDRESS, IOAPIC_ID, LAPIC_ADDRESS, RESET_PORT, RESET_VALUE, TPM_CRB_BASE, TPM_CRB_SIZE,
        CMOS_CENTURY, HPET_ADDRESS, HPET_BLOCK_ID, HPET_SIZE,
        PCI_LINK_IRQS.length, ...PCI_LINK_IRQS,
        platform.uarts.length, ...platform.uarts.flatMap(u => [u.index, u.port, u.irq]),
        platform.parallel_ports.length, ...platform.parallel_ports.flatMap(u => [u.index, u.port, u.irq]),
        sleep_states.length, ...sleep_states.flatMap(s => [s.state, s.slp_typ]),
        platform.apic_ids.length, ...platform.apic_ids,
        windows.length, ...windows.flatMap(([first, last]) => [first, last]),
    ];
    new Float64Array(core.memory.buffer, core["acpi_tables_input"](input.length) >>> 0, input.length).set(input);
    const size = core["acpi_tables_build"]();
    const output = new Uint8Array(core.memory.buffer, core["acpi_tables_output"]() >>> 0, size).slice();
    const lengths = new Uint32Array(output.buffer, 0, 3);
    const tables = output.slice(12, 12 + lengths[0]);
    const rsdp = output.slice(12 + lengths[0], 12 + lengths[0] + lengths[1]);
    const loader = output.slice(12 + lengths[0] + lengths[1], 12 + lengths[0] + lengths[1] + lengths[2]);
    return { tables, rsdp, loader, tpm_log: platform.tpm ? new Uint8Array(TPM_LOG_SIZE) : null };
}

/**
 * Find the ACPI tables in guest memory the way an OS does (RSDP in the BIOS
 * area, then XSDT or RSDT), for diagnostics and tests
 * @param {!Uint8Array} mem8
 * @return {?{rsdp: number, revision: number, oem_id: string,
 *            tables: !Array<{signature: string, address: number, length: number, checksum_ok: boolean}>}}
 */
export function locate_acpi_tables(mem8)
{
    const u32 = a => (mem8[a] | mem8[a + 1] << 8 | mem8[a + 2] << 16 | mem8[a + 3] << 24) >>> 0;
    const text = (a, n) => String.fromCharCode(...mem8.subarray(a, a + n));
    const sum = (a, n) => mem8.subarray(a, a + n).reduce((x, y) => x + y, 0) & 0xFF;
    const in_ram = (a, n) => a + n <= mem8.length;

    let rsdp = -1;
    for(let a = 0xE0000; a < 0x100000; a += 16)
    {
        if(text(a, 8) === "RSD PTR " && sum(a, 20) === 0)
        {
            rsdp = a;
            break;
        }
    }
    if(rsdp === -1)
    {
        return null;
    }

    const revision = mem8[rsdp + 15];
    const table = address => {
        if(!in_ram(address, 36)) return { signature: "????", address, length: 0, checksum_ok: false };
        const length = u32(address + 4);
        const signature = text(address, 4);
        const checksum_ok = signature === "FACS" || in_ram(address, length) && sum(address, length) === 0;
        return { signature, address, length, checksum_ok };
    };

    // XSDT entries above 4 GiB can't be in v86's RAM; use the low half
    const use_xsdt = revision >= 2 && u32(rsdp + 28) === 0 && u32(rsdp + 24) !== 0;
    const root = table(use_xsdt ? u32(rsdp + 24) : u32(rsdp + 16));
    const entry_size = use_xsdt ? 8 : 4;
    const tables = [root];
    for(let p = root.address + 36; p + entry_size <= root.address + root.length && in_ram(p, entry_size); p += entry_size)
    {
        const t = table(u32(p));
        tables.push(t);
        if(t.signature === "FACP" && t.length >= 44)
        {
            tables.push(table(u32(t.address + 36)), table(u32(t.address + 40))); // FACS, DSDT
        }
    }

    return { rsdp, revision, oem_id: text(rsdp + 9, 6), tables };
}
