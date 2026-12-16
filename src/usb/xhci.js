// An xHCI USB 3 host controller (eXtensible Host Controller Interface 1.2),
// as QEMU's qemu-xhci (1B36:000D, class 0C/03/30): Windows 8 and later bind
// usbxhci.inf by the class, Linux xhci-pci. Four physical ports, each a USB 3
// root port (1 to 4: a SuperSpeed device) and a USB 2 one (5 to 8: the
// others), 32 device slots, one interrupter (single-vector MSI, or INTA),
// 32-byte contexts, 4 KiB pages, no scratchpad, 64-bit addresses. BAR0 is
// 16 KiB of memory (32-bit: v86's PC host has no 64-bit BARs): the
// capability registers, the operational ones with the ports at 0x400, the
// runtime ones at 0x1000, the doorbells at 0x2000, the extended
// capabilities at 0x3000 (USB legacy support, the two supported protocols).
//
// The driver gives the controller rings of TRBs in guest memory: the
// command ring (doorbell 0, executed at once: slots, contexts, endpoints),
// a transfer ring per endpoint (its doorbell starts it: TDs of Setup, Data,
// Status, Normal and Event Data TRBs, each transaction with the device at
// the slot's port, max packet at a time), and an event ring the controller
// writes (command completions, transfer events, port status changes).
// Transfers a device NAKs are tried again each millisecond of the machine
// clock, as are endpoints with more to do than a doorbell's budget. Not
// emulated: hubs (route strings), streams, isochronous transfers, U1/U2,
// the debug capability, more interrupters, MSI-X.
//
// The controller is the core's (src/rust/cpu/xhci.rs) on both machines: its registers, rings, slots and timer.
// This keeps the devices (the core asks them for transactions), the PCI function and the snapshot format.

import { PID_IN, SPEED_FULL, SPEED_HIGH, SPEED_LOW, SPEED_SUPER, USB_NAK, USB_STALL } from "./usb.js";

const MMIO_SIZE = 0x4000;
/** Physical ports: each a USB 3 root port (1 to 4) and a USB 2 one (5 to 8) */
export const XHCI_PORTS = 4;
const ROOT_PORTS = 2 * XHCI_PORTS;
const MAX_SLOTS = 32;

const PCI_VENDOR = 0x1B36, PCI_DEVICE = 0x000D, PCI_REVISION = 0x01;
const PCI_SUBSYSTEM_VENDOR = 0x1AF4, PCI_SUBSYSTEM = 0x1100;
const PM_CAP = 0x50, MSI_CAP = 0x70;
// power management 1.2, D0 and D3hot
const PM_PMC = 0x0003;

/**
 * @constructor
 * @param {!Object} machine the plugin's machine (src/usb/machine.js)
 */
export function XHCIController(machine)
{
    this.machine = machine;
    this.name = "xhci";
    /** @type {!Array<?Object>} the device in each physical port */
    this.devices = new Array(XHCI_PORTS).fill(null);
    this.bar0 = 0;
    this.mmio = -1;
    /** the core's controller */
    this.core = machine.core_xhci();
    /** @type {!Array<!Object>} the devices with a part in the core that the ports have had */
    this.core_devices = [];
    this.use_core();

    const space = create_pci_space();
    machine.msi_capability(0).forEach((byte, i) => { space[MSI_CAP + i] = byte; });
    machine.register_pci({
        pci_space: space,
        pci_bars: [{ size: MMIO_SIZE, on_move: base => { this.bar0 = base; this.update_decode(); } }],
        on_command_change: () => { this.update_decode(); this.core["update_irq"](); },
        on_config_restore: () => this.update_decode(),
        on_upstream_change: () => this.update_decode(),
        on_config_write: (offset, size) => this.config_written(offset, size),
    });
    this.core["init"](machine.pci_id());
}

/** The devices list as the core's record of them; the core's transactions */
XHCIController.prototype.use_core = function()
{
    const core = this.core;
    const list = new Array(XHCI_PORTS).fill(null);
    this.devices = new Array(XHCI_PORTS);
    for(let port = 0; port < XHCI_PORTS; port++)
    {
        Object.defineProperty(this.devices, String(port), {
            get: () => list[port],
            // (a restored snapshot sets the list directly: the core's record follows)
            set: device => { list[port] = device; this.core_attach(port, device, false); },
        });
    }
    core["on_transaction"]((port_mask, address, pid, endpoint, pointer, length) => this.core_transaction(port_mask, pid, endpoint, pointer, length));
};

/**
 * The core's record of a physical port's device (notify: plugged now)
 * @param {number} port
 * @param {?Object} device
 * @param {boolean} notify
 */
XHCIController.prototype.core_attach = function(port, device, notify)
{
    const superspeed = !!device && device.speeds.includes(SPEED_SUPER);
    const speed = !device ? 0 : superspeed ? SPEED_SUPER : device.speeds.includes(SPEED_HIGH) ? SPEED_HIGH :
        device.speeds.includes(SPEED_FULL) ? SPEED_FULL : SPEED_LOW;
    if(device) device.set_speed(speed);
    this.core["attach"](port, !!device, superspeed, device && !superspeed ? speed : 0, notify);
    // (the devices with a part in the core, the tablet and the disks' data stages, answer it directly: their ports)
    for(const d of this.devices) if(d && d.set_port && !this.core_devices.includes(d)) this.core_devices.push(d);
    for(const d of this.core_devices) d.set_port(this.devices.indexOf(d));
};

/** The devices the core put to their default state (port reset, Address Device, Reset Device) */
XHCIController.prototype.apply_core_resets = function()
{
    const pending = this.core["take_resets"]();
    for(let i = 0; i < XHCI_PORTS; i++)
    {
        if(pending & 1 << i && this.devices[i]) this.devices[i].reset();
    }
};

/**
 * A transaction the core asks of the device in a physical port, its data at a pointer into the core's memory
 * @return {number} the length, or -1 no device, -2 NAK, -3 STALL, -4 babble
 */
XHCIController.prototype.core_transaction = function(port_mask, pid, endpoint, pointer, length)
{
    this.apply_core_resets();
    const device = this.devices[31 - Math.clz32(port_mask)];
    if(!device) return -1;
    const result = pid === PID_IN ? device.transaction(PID_IN, endpoint, null, length) :
        device.transaction(pid, endpoint, length ? this.core["bytes"](pointer, length).slice() : new Uint8Array(0), length);
    if(result === USB_NAK) return -2;
    if(result === USB_STALL) return -3;
    if(result instanceof Uint8Array)
    {
        if(result.length > length) return -4;
        if(result.length) this.core["bytes"](pointer, result.length).set(result);
        return result.length;
    }
    return length;
};

/** @return {!Array<number>} */
function create_pci_space()
{
    const space = new Array(256).fill(0);
    const put16 = (offset, value) => { space[offset] = value & 0xFF; space[offset + 1] = value >> 8 & 0xFF; };
    put16(0x00, PCI_VENDOR);
    put16(0x02, PCI_DEVICE);
    // status: a capabilities list
    put16(0x06, 0x0010);
    space[0x08] = PCI_REVISION;
    // class 0C/03/30: an xHCI USB controller
    space[0x09] = 0x30;
    space[0x0A] = 0x03;
    space[0x0B] = 0x0C;
    put16(0x2C, PCI_SUBSYSTEM_VENDOR);
    put16(0x2E, PCI_SUBSYSTEM);
    space[0x34] = PM_CAP;
    space[0x3D] = 1;
    // SBRN: USB 3.0; FLADJ
    space[0x60] = 0x30;
    space[0x61] = 0x20;
    space[PM_CAP] = 0x01;
    space[PM_CAP + 1] = MSI_CAP;
    put16(PM_CAP + 2, PM_PMC);
    return space;
}

/** The capabilities keep their read-only bytes after the driver's writes */
XHCIController.prototype.config_written = function(offset, size)
{
    if(offset < MSI_CAP + 14 && offset + size > MSI_CAP)
    {
        this.machine.msi_config_written(MSI_CAP, 0);
        // (MSI on releases INTA; off may need it)
        this.core["update_irq"]();
    }
    if(offset < PM_CAP + 8 && offset + size > PM_CAP)
    {
        const space = this.machine.pci_config();
        const pmcsr = (space[PM_CAP + 4] | space[PM_CAP + 5] << 8) & 0x0103;
        space.set([0x01, MSI_CAP, PM_PMC & 0xFF, PM_PMC >> 8, pmcsr & 0xFF, pmcsr >> 8, 0, 0], PM_CAP);
    }
};

XHCIController.prototype.update_decode = function()
{
    const base = this.bar0 && this.machine.memory_decoded(this.bar0, MMIO_SIZE) ? this.bar0 : -1;
    if(base === this.mmio) return;
    if(this.mmio !== -1) this.machine.mmap_unregister_range(this.mmio, MMIO_SIZE);
    this.mmio = base;
    this.core["set_mmio"](base);
    if(base !== -1)
    {
        // (the core answers them; these for accesses that come through JavaScript)
        const core = this.core;
        this.machine.mmap_register_range(base, MMIO_SIZE,
            address => core["read"](address - this.mmio, 1),
            (address, value) => core["write"](address - this.mmio, 1, value),
            address => core["read"](address - this.mmio, 4),
            (address, value) => core["write"](address - this.mmio, 4, value));
    }
};

/** A machine reset (PCIRST#) */
XHCIController.prototype.reset_all = function()
{
    this.core["reset"](true);
    this.update_decode();
};

/**
 * Plug a device into a physical port (or take it out: null): its slot's
 * transfers end
 * @param {number} port
 * @param {?Object} device
 */
XHCIController.prototype.attach = function(port, device)
{
    this.apply_core_resets();
    this.core_attach(port, device, true);
    this.devices[port] = device;
    if(device) device.reset();
};

/**
 * @param {number} port
 * @return {boolean} whether the physical port has a device connected
 */
XHCIController.prototype.port_connected = function(port)
{
    return this.core["port_connected"](port);
};

// snapshots

/** The core's state (xhci_save's numbers) in get_state's format */
XHCIController.prototype.core_get_state = function()
{
    const v = this.core["save"]();
    let i = 0;
    const next = () => v[i++];
    const take = n => Array.from({ length: n }, next);
    const head = take(25);
    const portsc = take(ROOT_PORTS + 1);
    const slots = Array.from({ length: MAX_SLOTS + 1 }, () => {
        if(!next()) return null;
        const slot = take(5);
        slot.push(Array.from({ length: 32 }, () => {
            if(!next()) return null;
            const ep = take(7);
            const n = next();
            if(!n)
            {
                ep.push(null);
                return ep;
            }
            const trbs = Array.from({ length: n - 1 }, () => take(6));
            const index = next();
            const done = take(n - 1);
            const rest = take(5);
            ep.push([trbs, index, done, ...rest]);
            return ep;
        }));
        return slot;
    });
    const active = Array.from({ length: next() }, () => next() + ":" + next());
    return [head[0], head[1], head[2], [head[3], head[4]], head[5], head[6], head[7], [head[8], head[9]], head[10], head[11], head[12],
        head[13], [head[14], head[15]], [head[16], head[17]], [head[18], head[19], head[20], head[21]], head[22], portsc, slots, active,
        head[23], head[24], this.bar0];
};

/** @param {Array} state get_state's format, into the core */
XHCIController.prototype.core_set_state = function(state)
{
    const v = [state[0], state[1], state[2], ...state[3], state[4], state[5], state[6], ...state[7], state[8], state[9], state[10],
        state[11], ...state[12], ...state[13], ...state[14], state[15], state[19], state[20], ...state[16]];
    for(const slot of state[17])
    {
        if(!slot) { v.push(0); continue; }
        v.push(1, ...slot.slice(0, 5));
        for(const ep of slot[5])
        {
            if(!ep) { v.push(0); continue; }
            v.push(1, ...ep.slice(0, 7));
            const td = ep[7];
            if(!td) { v.push(0); continue; }
            v.push(td[0].length + 1);
            for(const t of td[0]) v.push(...t);
            v.push(td[1], ...td[2], td[3], td[4], td[5], td[6], td[7]);
        }
    }
    v.push(state[18].length);
    for(const key of state[18]) v.push(...key.split(":").map(Number));
    this.core["load"](v);
    this.bar0 = state[21];
    this.update_decode();
    this.core["set_mmio"](this.mmio);
};

XHCIController.prototype.get_state = function()
{
    return this.core_get_state();
};

XHCIController.prototype.set_state = function(state)
{
    this.core_set_state(state);
};
