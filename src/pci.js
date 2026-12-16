import { LOG_PCI } from "./const.js";
import { Q35 } from "./q35.js";
import { h, view } from "./lib.js";
import { dbg_assert, dbg_log } from "./log.js";

// For Types Only
import { CPU } from "./cpu.js";

// http://wiki.osdev.org/PCI

export const PCI_CONFIG_ADDRESS = 0xCF8;
export const PCI_CONFIG_DATA = 0xCFC;

/**
 * @constructor
 * @param {CPU} cpu
 */
export function PCI(cpu, machine_type)
{
    /** the Q35 chipset (src/q35.js), or null: the i440FX */
    this.q35 = null;

    // The configuration spaces and the address and data registers are in the core (struct Pci in
    // src/rust/cpu/pci.rs), which answers ports 0xCF8 and 0xCFC and plain configuration writes. Kept views of the
    // module's memory go through view() (src/lib.js): the memory grows when the core's heap does, which detaches
    // a plain typed array.
    cpu.pci_init();
    const memory = cpu.wasm_memory, base = cpu.get_pci_addr();
    this.memory = memory;
    this.space_base = base;
    this.pci_addr = view(Uint8Array, memory, base + 65536, 4);
    this.pci_value = new Uint8Array(4);
    this.pci_response = view(Uint8Array, memory, base + 65540, 4);
    this.pci_status = view(Uint8Array, memory, base + 65544, 4);

    this.pci_addr32 = view(Int32Array, memory, base + 65536, 1);
    this.pci_value32 = new Int32Array(this.pci_value.buffer);

    this.device_spaces = [];
    this.devices = [];

    /** @const @type {CPU} */
    this.cpu = cpu;

    for(var i = 0; i < 256; i++)
    {
        this.device_spaces[i] = undefined;
        this.devices[i] = undefined;
    }

    this.io = cpu.io;

    cpu.io.register_write(PCI_CONFIG_DATA, this,
        function(value)
        {
            this.pci_write8(this.pci_addr32[0], value);
        },
        function(value)
        {
            this.pci_write16(this.pci_addr32[0], value);
        },
        function(value)
        {
            this.pci_write32(this.pci_addr32[0], value);
        });

    cpu.io.register_write(PCI_CONFIG_DATA + 1, this,
        function(value)
        {
            this.pci_write8(this.pci_addr32[0] + 1 | 0, value);
        });

    cpu.io.register_write(PCI_CONFIG_DATA + 2, this,
        function(value)
        {
            this.pci_write8(this.pci_addr32[0] + 2 | 0, value);
        },
        function(value)
        {
            this.pci_write16(this.pci_addr32[0] + 2 | 0, value);
        });

    cpu.io.register_write(PCI_CONFIG_DATA + 3, this,
        function(value)
        {
            this.pci_write8(this.pci_addr32[0] + 3 | 0, value);
        });

    cpu.io.register_read_consecutive(PCI_CONFIG_DATA, this,
        function()
        {
            return this.pci_response[0];
        },
        function()
        {
            return this.pci_response[1];
        },
        function()
        {
            return this.pci_response[2];
        },
        function()
        {
            return this.pci_response[3];
        }
    );

    cpu.io.register_read_consecutive(PCI_CONFIG_ADDRESS, this,
        function()
        {
            return this.pci_status[0];
        },
        function()
        {
            return this.pci_status[1];
        },
        function()
        {
            return this.pci_status[2];
        },
        function()
        {
            return this.pci_status[3];
        }
    );

    cpu.io.register_write_consecutive(PCI_CONFIG_ADDRESS, this,
        function(out_byte)
        {
            this.pci_addr[0] = out_byte & 0xFC;
        },
        function(out_byte)
        {
            if((this.pci_addr[1] & 0x06) === 0x02 && (out_byte & 0x06) === 0x06)
            {
                dbg_log("CPU reboot via PCI");
                cpu.reboot_internal();
                return;
            }

            this.pci_addr[1] = out_byte;
        },
        function(out_byte)
        {
            this.pci_addr[2] = out_byte;
        },
        function(out_byte)
        {
            this.pci_addr[3] = out_byte;
            this.pci_query();
        }
    );


    // Some experimental PCI devices taken from my PC:

    // 00:00.0 Host bridge: Intel Corporation 4 Series Chipset DRAM Controller (rev 02)
    //var host_bridge = {
    //    pci_id: 0,
    //    pci_space: [
    //        0x86, 0x80, 0x20, 0x2e, 0x06, 0x00, 0x90, 0x20, 0x02, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00,
    //        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    //        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x43, 0x10, 0xd3, 0x82,
    //        0x00, 0x00, 0x00, 0x00, 0xe0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    //    ],
    //    pci_bars: [],
    //};

    cpu.pci_set_q35(machine_type === "q35");
    if(machine_type === "q35")
    {
        this.q35 = new Q35(cpu, this);
        this.isa_bridge_space = this.q35.lpc_space;
        this.isa_bridge_space8 = this.q35.lpc_space8;
        return;
    }

    // This needs to be set in order for seabios to not execute code outside of
    // mapped memory. While we map the BIOS into high memory, we don't allow
    // executing code there, which enables optimisations in read_imm8.
    // See [make_bios_writable_intel] in src/fw/shadow.c in seabios for details
    const PAM0 = 0x10;

    var host_bridge = {
        pci_id: 0,
        pci_space: [
            // 00:00.0 Host bridge: Intel Corporation 440FX - 82441FX PMC [Natoma] (rev 02)
            0x86, 0x80, 0x37, 0x12, 0x00, 0x00, 0x00, 0x00,  0x02, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,  0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,  0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,  0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,  0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,  0x00, PAM0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ],
        pci_bars: [],
        name: "82441FX PMC",
    };
    this.register_device(host_bridge);

    this.isa_bridge = {
        pci_id: 1 << 3,
        pci_space: [
            // 00:01.0 ISA bridge: Intel Corporation 82371SB PIIX3 ISA [Natoma/Triton II]
            0x86, 0x80, 0x00, 0x70, 0x07, 0x00, 0x00, 0x02, 0x00, 0x00, 0x01, 0x06, 0x00, 0x00, 0x80, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ],
        pci_bars: [],
        name: "82371SB PIIX3 ISA",
    };
    this.isa_bridge_space = this.register_device(this.isa_bridge);
    this.isa_bridge_space8 = this.space8(this.isa_bridge.pci_id);

    // 00:1e.0 PCI bridge: Intel Corporation 82801 PCI Bridge (rev 90)
    //this.register_device([
    //    0x86, 0x80, 0x4e, 0x24, 0x07, 0x01, 0x10, 0x00, 0x90, 0x01, 0x04, 0x06, 0x00, 0x00, 0x01, 0x00,
    //    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x05, 0x20, 0xe0, 0xe0, 0x80, 0x22,
    //    0xb0, 0xfe, 0xb0, 0xfe, 0xf1, 0xff, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    //    0x00, 0x00, 0x00, 0x00, 0x50, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x00, 0x02, 0x00,
    //], 0x1e << 3);
}

PCI.prototype.get_state = function()
{
    var state = [];

    for(var i = 0; i < 256; i++)
    {
        // (copies: the spaces are views of the core's memory)
        state[i] = this.device_spaces[i] && this.space32(i).slice();
    }

    const registers = new Uint8Array(this.memory.buffer, this.space_base + 65536, 12);
    state[256] = registers.slice(0, 4);
    state[257] = this.pci_value;
    state[258] = registers.slice(4, 8);
    state[259] = registers.slice(8, 12);

    return state;
};

PCI.prototype.set_state = function(state)
{
    for(var i = 0; i < 256; i++)
    {
        var device = this.devices[i];
        var space = state[i];

        if(!device || !space)
        {
            if(device)
            {
                dbg_log("Warning: While restoring PCI device: Device exists in current " +
                        "configuration but not in snapshot (" + device.name + ")");
            }
            if(space)
            {
                dbg_log("Warning: While restoring PCI device: Device doesn't exist in current " +
                        "configuration but does in snapshot (device " + h(i, 2) + ")");
            }
            continue;
        }

        this.device_spaces[i].set(space);
    }

    // the ports of the I/O BARs as the snapshot has them (memory BARs cannot be changed)
    this.cpu.pci_restore_io_bars();

    this.pci_addr.set(state[256]);
    this.pci_value.set(state[257]);
    this.pci_response.set(state[258]);
    this.pci_status.set(state[259]);

    this.update_pam();
};

PCI.prototype.pci_query = function()
{
    // (the core's: src/rust/cpu/pci.rs)
    this.cpu.wm.exports["pci_query"]();
};

/**
 * A byte of a function's configuration space (ECAM reads), all ones where
 * there is none
 * @param {number} bdf
 * @param {number} offset
 * @return {number}
 */
PCI.prototype.config_read8 = function(bdf, offset)
{
    const space = this.device_spaces[bdf];
    if(!space) return 0xFF;
    if(offset >= 0x100) return 0;
    return space[offset >> 2] >>> ((offset & 3) << 3) & 0xFF;
};

PCI.prototype.update_pam = function()
{
    // (the core's: src/rust/cpu/pci.rs, which also runs it for the writes it handles)
    this.cpu.wm.exports["pci_update_pam"]();
};

/**
 * A configuration write through JavaScript: the core's (src/rust/cpu/pci.rs pci_config_write), then the hooks:
 * a relocatable memory BAR's device moves it, plugin devices hear of the write
 * @param {number} address
 * @param {number} size in bytes
 * @param {number} written
 */
PCI.prototype.pci_write = function(address, size, written)
{
    const moved = this.cpu.wm.exports["pci_config_write"](address, size * 8, written);
    if(moved)
    {
        const bdf = address >> 8 & 0xFFFF;
        dbg_log("PCI " + h(bdf, 4) + " (" + this.devices[bdf].name + ") BAR" + (moved - 1) + " moved", LOG_PCI);
        this.devices[bdf].pci_bars[moved - 1].on_move((this.space32(bdf)[4 + moved - 1] & ~0xF) >>> 0);
    }
    this.config_written(address, size);
};

PCI.prototype.pci_write8 = function(address, written)
{
    this.pci_write(address, 1, written);
};

PCI.prototype.pci_write16 = function(address, written)
{
    this.pci_write(address, 2, written);
};

PCI.prototype.pci_write32 = function(address, written)
{
    this.pci_write(address, 4, written);
};

/**
 * Hooks of plugin devices (src/device_plugin.js): the command register
 * changed, a configuration byte range was written
 */
PCI.prototype.config_written = function(address, size)
{
    const device = this.devices[address >> 8 & 0xFFFF];
    if(!device) return;
    this.update_flags(address >> 8 & 0xFF);
    const offset = address & 0xFF;
    if(device.on_command_change && offset < 6 && offset + size > 4) device.on_command_change();
    if(device.on_config_write) device.on_config_write(offset, size);
};

PCI.prototype.register_device = function(device)
{
    dbg_assert(device.pci_id !== undefined);
    dbg_assert(device.pci_space !== undefined);
    dbg_assert(device.pci_bars !== undefined);

    var device_id = device.pci_id;

    dbg_log("PCI register bdf=" + h(device_id) + " (" + device.name + ")", LOG_PCI);

    if(this.devices[device_id])
    {
        dbg_log("warning: overwriting device " + this.devices[device_id].name + " with " + device.name, LOG_PCI);
    }
    dbg_assert(device.pci_space.length >= 64);
    dbg_assert(device_id < this.devices.length);

    // convert bytewise notation from lspci to double words, in the core's memory
    dbg_assert(device_id < 256);
    const fresh = this.space32(device_id);
    fresh.fill(0);
    fresh.set(new Int32Array(new Uint8Array(device.pci_space).buffer).subarray(0, 64));
    var space = view(Int32Array, this.memory, this.space_base + device_id * 256, 64);
    this.device_spaces[device_id] = space;
    this.devices[device_id] = device;
    this.update_flags(device_id);

    var bar_space = fresh.slice(4, 10);

    for(var i = 0; i < device.pci_bars.length; i++)
    {
        var bar = device.pci_bars[i];

        if(!bar)
        {
            continue;
        }

        var bar_base = bar_space[i];
        var type = bar_base & 1;
        dbg_log("device "+ device.name +" register bar of size "+bar.size +" at " + h(bar_base), LOG_PCI);

        // (the core sizes and moves it: src/rust/cpu/pci.rs; I/O BARs through its port map)
        this.cpu.pci_set_bar(device_id, i, bar.size, type === 0 && !!bar.on_move);
    }
    for(var i = device.pci_bars.length; i < 6; i++)
    {
        this.cpu.pci_set_bar(device_id, i, 0, false);
    }
    this.cpu.pci_set_rom(device_id, device.pci_rom_size | 0, device.pci_rom_address | 0);

    return space;
};

/**
 * A function's configuration space as a typed array for immediate use (not to be kept: see the constructor)
 * @param {number} bdf
 * @return {!Int32Array}
 */
PCI.prototype.space32 = function(bdf)
{
    return new Int32Array(this.memory.buffer, this.space_base + bdf * 256, 64);
};

/**
 * A function's configuration space by bytes, to be kept
 * @param {number} bdf
 */
PCI.prototype.space8 = function(bdf)
{
    return view(Uint8Array, this.memory, this.space_base + bdf * 256, 256);
};

/**
 * Tells the core which functions exist and which of their configuration writes it must leave to JavaScript: the
 * host bridge's (PAM), and every write of a device with hooks. (Writes to the BARs and the ROM address always come
 * here.) A plugin device may set its hooks after registering: called again from config_written's callers.
 * @param {number} bdf
 */
PCI.prototype.update_flags = function(bdf)
{
    const device = this.devices[bdf];
    // (the host bridge's PAM bytes are the core's too: pci_update_pam)
    const js_writes = !device || this.q35 || device.on_command_change || device.on_config_write;
    this.cpu.pci_set_flags(bdf, device ? 1 | (js_writes ? 2 : 0) : 0);
};

PCI.prototype.raise_irq = function(pci_id)
{
    dbg_assert(this.device_spaces[pci_id]);
    // (the PIIX3's routing through the ISA bridge's PIRQ registers, or Q35's: src/rust/cpu/pci.rs)
    this.cpu.wm.exports["pci_set_irq"](pci_id, true);
};

PCI.prototype.lower_irq = function(pci_id)
{
    dbg_assert(this.device_spaces[pci_id]);
    this.cpu.wm.exports["pci_set_irq"](pci_id, false);
};
