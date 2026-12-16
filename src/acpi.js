// http://www.uefi.org/sites/default/files/resources/ACPI_6_1.pdf

import { v86 } from "./main.js";

// For Types Only
import { CPU } from "./cpu.js";

/**
 * @constructor
 * @param {CPU} cpu
 */
export function ACPI(cpu)
{
    /** @type {CPU} */
    this.cpu = cpu;


    var acpi = {
        pci_id: 0x07 << 3,
        pci_space: [
            0x86, 0x80, 0x13, 0x71, 0x07, 0x00, 0x80, 0x02, 0x08, 0x00, 0x80, 0x06, 0x00, 0x00, 0x80, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09, 0x01, 0x00, 0x00,
        ],
        pci_bars: [],
        name: "acpi",
    };

    this.acpi_pci = acpi;

    // the registers and the timer are in the core (src/rust/cpu/acpi.rs)
    cpu.acpi_init(v86.microtick());

    // the PM I/O block: at 0xB000 (the tables SeaBIOS builds for v86); with
    // the UEFI firmware where it puts PMBA, as PIIX4's at 00:01.3
    if(cpu.machine_type === "q35")
    {
        // ICH9: the LPC decodes the PM block at PMBASE (src/q35.js); no PCI function
        acpi = null;
    }
    else if(cpu.firmware)
    {
        // PIIX4's 00:01.3: the core follows PMBA (src/rust/cpu/acpi.rs update_pm_base)
        acpi.pci_id = 0x01 << 3 | 3;
    }
    else
    {
        cpu.acpi_set_pm_base(0xB000);
    }

    // 00:07.0 Bridge: Intel Corporation 82371AB/EB/MB PIIX4 ACPI (rev 08)
    this.pci_space = acpi ? cpu.devices.pci.register_device(acpi) : null;
    if(acpi && cpu.firmware) cpu.acpi_set_pci(acpi.pci_id);

    // (the PM block, the GPE registers and the PCI hotplug registers are the core's ports, also for the workers'
    // CPUs: src/parallel/machine.js forwards their accesses to the core's dispatch)
}

/**
 * The PM registers (PM1 status, enable, control, the timer) at `base` (-1: unmapped), as Q35's LPC decodes PMBASE
 * @param {number} base
 */
ACPI.prototype.register_pm = function(base)
{
    this.cpu.acpi_set_pm_base(base);
};

ACPI.prototype.timer = function(now)
{
    return this.cpu.acpi_timer(now);
};

// struct Acpi in src/rust/cpu/acpi.rs: status, pm1_status, pm1_enable at 16, the GPE bytes at 36
ACPI.prototype.fields = function()
{
    const buffer = this.cpu.wasm_memory.buffer, at = this.cpu.get_acpi_addr();
    return { registers: new Uint32Array(buffer, at + 16, 3), gpe: new Uint8Array(buffer, at + 36, 4) };
};

ACPI.prototype.get_state = function()
{
    const f = this.fields();
    var state = [];
    state[0] = f.registers[0];
    state[1] = f.registers[1];
    state[2] = f.registers[2];
    state[3] = new Uint8Array(f.gpe);
    return state;
};

ACPI.prototype.set_state = function(state)
{
    const f = this.fields();
    f.registers[0] = state[0];
    f.registers[1] = state[1];
    f.registers[2] = state[2];
    f.gpe.set(state[3]);
};
