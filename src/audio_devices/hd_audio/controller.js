// audio_device "hd_audio": an Intel High Definition Audio controller, ICH6's
// (8086:2668) on i440FX, ICH9's (8086:293E) on Q35, as QEMU's intel-hda and
// ich9-intel-hda; Windows binds hdaudbus.inf by its class (PCI\CC_0403),
// Linux snd-hda-intel by both IDs. One codec and one output stream; INTA.
// See the High Definition Audio Specification 1.0a, chapters 3 (registers)
// and 4 (programming model).
//
// The controller and its codec are the core's (src/rust/cpu/hda.rs): the
// registers, the CORB and RIRB, the output stream played on the machine
// clock, the samples through the codec's DAC. Here: the PCI function
// (identity, BAR0, the power management capability), what the core plays to
// the speaker, and the snapshot format.

import { AudioMachine } from "../machine.js";

const MMIO_SIZE = 0x4000;

// PCI identity: (device, revision) per machine
const IDENTITY = { "i440fx": [0x2668, 0x01], "q35": [0x293E, 0x03] };
const PCI_VENDOR = 0x8086;
// (QEMU's subsystem)
const PCI_SUBSYSTEM_VENDOR = 0x1AF4, PCI_SUBSYSTEM = 0x1100;
const PM_CAP = 0x50;
const PM_PMC = 0xC842;

const STREAMS = 1;

/**
 * @constructor
 * @param {!Object} handle the machine handle (src/device_plugin.js)
 */
export function HDAController(handle)
{
    const machine = new AudioMachine(handle);
    /** @const @type {AudioMachine} */
    this.machine = machine;
    this.name = "hd_audio";

    this.bar0 = 0;
    /** Where BAR0 is decoded, or -1 */
    this.mmio = -1;

    /** The core's controller (src/rust/cpu/hda.rs) */
    this.core = machine.core_hda();

    const [device, revision] = IDENTITY[machine.machine_type] || IDENTITY["i440fx"];
    machine.register_pci({
        pci_space: create_pci_space(device, revision),
        pci_bars: [{ size: MMIO_SIZE, on_move: base => { this.bar0 = base; this.update_decode(); } }],
        on_command_change: () => { this.update_decode(); this.core["update_irq"](); },
        on_config_restore: () => this.update_decode(),
        on_upstream_change: () => this.update_decode(),
        on_config_write: (offset, size) => this.config_written(offset, size),
    });
    // the core plays the streams on its timer pass; what it plays comes here
    this.core["on_event"]((kind, a) => this.core_event(kind, a));
    this.core["init"](machine.pci_id());
}

/** What the core's controller tells (EV_* in src/rust/cpu/hda.rs) */
HDAController.prototype.core_event = function(kind, a)
{
    switch(kind)
    {
        case 0:
        {
            const out = this.core["output"](a);
            this.machine.output(out.left, out.right, { "stream": out.stream, "format": out.format, "tag": out.tag, "chunks": [out.pcm] });
            break;
        }
        case 1: this.machine.set_sampling_rate(a); break;
        case 2: this.machine.enable_output(); break;
        case 3: this.machine.disable_output(); break;
    }
};

/**
 * @param {number} device
 * @param {number} revision
 * @return {!Array<number>}
 */
function create_pci_space(device, revision)
{
    const space = new Array(256).fill(0);
    const put16 = (offset, value) => { space[offset] = value & 0xFF; space[offset + 1] = value >> 8 & 0xFF; };
    put16(0x00, PCI_VENDOR);
    put16(0x02, device);
    // status: a capabilities list
    put16(0x06, 0x0010);
    space[0x08] = revision;
    // class 04/03/00: an HD Audio controller
    space[0x0A] = 0x03;
    space[0x0B] = 0x04;
    put16(0x2C, PCI_SUBSYSTEM_VENDOR);
    put16(0x2E, PCI_SUBSYSTEM);
    space[0x34] = PM_CAP;
    space[0x3D] = 1;
    // HDCTL: HD Audio, not AC '97
    space[0x40] = 0x01;
    space[PM_CAP] = 0x01;
    put16(PM_CAP + 2, PM_PMC);
    return space;
}

/** The power management capability keeps its read-only bytes */
HDAController.prototype.config_written = function(offset, size)
{
    if(offset + size <= PM_CAP || offset >= PM_CAP + 8) return;
    const space = this.machine.pci_config();
    const pmcsr = (space[PM_CAP + 4] | space[PM_CAP + 5] << 8) & 0x0103;
    space.set([0x01, 0x00, PM_PMC & 0xFF, PM_PMC >> 8, pmcsr & 0xFF, pmcsr >> 8, 0, 0], PM_CAP);
};

HDAController.prototype.update_decode = function()
{
    const base = this.bar0 && this.machine.memory_decoded(this.bar0, MMIO_SIZE) ? this.bar0 : -1;
    if(base === this.mmio) return;
    if(this.mmio !== -1) this.machine.mmap_unregister_range(this.mmio, MMIO_SIZE);
    this.mmio = base;
    // (the core answers the accesses; these for those that come through JavaScript)
    this.core["set_mmio"](base);
    const core = this.core;
    if(base !== -1)
    {
        this.machine.mmap_register_range(base, MMIO_SIZE,
            address => core["read"](address - this.mmio, 1),
            (address, value) => core["write"](address - this.mmio, 1, value),
            address => core["read"](address - this.mmio, 4),
            (address, value) => core["write"](address - this.mmio, 4, value),
            (address, value) => core["write"](address - this.mmio, 2, value));
    }
};

/** A machine reset (PCIRST#) */
HDAController.prototype.reset = function()
{
    this.core["reset"]();
    this.update_decode();
};

// snapshots: [registers (GCTL .. DPUBASE, BAR0, the interrupt line, the speaker's rate), the wall clock, the
// streams, the codec], the format of the JavaScript controller this was

HDAController.prototype.get_state = function()
{
    // the core's numbers (hda_save) in this format
    const v = this.core["save"]();
    const registers = new Int32Array(28);
    for(let i = 0; i < 25; i++) registers[i] = v[i];
    registers[25] = this.bar0;
    registers[26] = v[26];
    registers[27] = v[27];
    const streams = [];
    let at = 29;
    for(let i = 0; i < STREAMS; i++, at += 14) streams.push(Array.from(v.subarray(at, at + 14)));
    const c = Array.from(v.subarray(at, at + 17));
    const codec = [c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7], c[8], c[9], c[10], c.slice(11, 15), c[15], c[16]];
    return [registers, v[28], streams, codec];
};

HDAController.prototype.set_state = function(state)
{
    const r = state[0], c = state[3];
    const v = [...Array.from(r).slice(0, 25), -1, r[26], r[27], state[1]];
    for(const s of state[2]) v.push(...s.map(Number));
    v.push(c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7], c[8], c[9], c[10], ...c[11], c[12], c[13]);
    this.bar0 = r[25] >>> 0;
    this.core["load"](new Float64Array(v));
    this.update_decode();
};
