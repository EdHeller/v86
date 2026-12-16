import { REG_EAX } from "./const.js";

// For Types Only
import { CPU } from "./cpu.js";
import { BusConnector } from "./bus.js";

const VMWARE_PORT = 0x5658;
const VMWARE_MAGIC = 0x564D5868;




const BUTTON_LEFT = 0x20;
const BUTTON_RIGHT = 0x10;
const BUTTON_MIDDLE = 0x08;

// Flag in the status dword marking a packet whose x/y are signed deltas
// rather than absolute positions (VMMOUSE_RELATIVE_PACKET in the guest
// drivers). Used while the host pointer is locked and no meaningful absolute
// position exists.


/**
 * VMware backdoor (port 0x5658). Lets a guest driver read absolute pointer
 * position so the guest cursor can track the host cursor 1:1 without pointer
 * lock, lets a guest agent sync the clipboard with the host using the legacy
 * text commands (6–9), and implements GETTIME (23) so a guest agent can keep
 * the guest clock in sync with the host (guests only read the RTC at boot, so
 * a restored state resumes with a stale clock). PS/2 still supplies the mouse
 * IRQ; the driver reads this port on each IRQ12. While the host pointer is
 * locked
 * (e.g. for games), movement is reported as relative packets instead, since
 * no meaningful absolute position exists.
 *
 * @constructor
 * @param {CPU} cpu
 * @param {BusConnector} bus
 */
export function VMwareMouse(cpu, bus)
{
    /** @const @type {CPU} */
    this.cpu = cpu;
    /** @const @type {BusConnector} */
    this.bus = bus;

    // The pointer (its commands and packet queue) is the core's: src/rust/cpu/vmware.rs, which answers its port.
    const core = cpu.wm.exports;
    this.core = core;
    core["vmware_init"]();

    // the clipboard (commands 6-9) and GETTIME are the core's too (src/rust/cpu/vmware.rs); the guest's clipboard
    // and the pointer's mode come back as events (CPU.prototype.drain_core_events)
    core["vmware_set_timezone"](-new Date().getTimezoneOffset());
    this.bus.register("vmware-clipboard-host", function(data)
    {
        const at = cpu.bytes_to_core(data);
        core["vmware_clipboard_host"](at, data.length);
        core["v86_free"](at);
    }, this);

    /**
     * Whether the host pointer is currently locked (browser pointer lock).
     * While locked, the host cursor position is meaningless, so movement is
     * reported as relative packets instead of absolute ones.
     * @type {boolean}
     */
    this.host_pointer_locked = false;
    this.rel_dx = 0;
    this.rel_dy = 0;

    this.bus.register("mouse-absolute", function(data)
    {
        const x = Math.max(0, Math.min(0xFFFF, Math.round(data[0] / data[2] * 0xFFFF)));
        const y = Math.max(0, Math.min(0xFFFF, Math.round(data[1] / data[3] * 0xFFFF)));
        core["vmware_move"](x, y);
    }, this);

    this.bus.register("mouse-delta", function(data)
    {
        if(!this.host_pointer_locked)
        {
            return;
        }
        this.rel_dx += data[0];
        this.rel_dy += data[1];
        const dx = this.rel_dx | 0;
        const dy = this.rel_dy | 0;
        if(!dx && !dy)
        {
            return;
        }
        this.rel_dx -= dx;
        this.rel_dy -= dy;
        core["vmware_push_relative"](dx, dy, 0, true);
    }, this);

    this.bus.register("mouse-pointer-lock", function(locked)
    {
        this.host_pointer_locked = locked;
        this.rel_dx = 0;
        this.rel_dy = 0;
    }, this);

    this.bus.register("mouse-click", function(data)
    {
        core["vmware_buttons"](
            (data[0] ? BUTTON_LEFT : 0) |
            (data[1] ? BUTTON_MIDDLE : 0) |
            (data[2] ? BUTTON_RIGHT : 0));
        if(this.host_pointer_locked)
        {
            core["vmware_push_relative"](0, 0, 0, false);
        }
        else
        {
            core["vmware_push_absolute"](0, false);
        }
    }, this);

    this.bus.register("mouse-wheel", function(data)
    {
        if(this.host_pointer_locked)
        {
            core["vmware_push_relative"](0, 0, -data[0] | 0, false);
        }
        else
        {
            core["vmware_push_absolute"](-data[0] | 0, false);
        }
    }, this);

    const nop = function() {};
    cpu.io.register_read(VMWARE_PORT, this,
        function() { return 0xFF; }, function() { return 0xFFFF; }, this.port_read32);
    cpu.io.register_write(VMWARE_PORT, this, nop, nop, nop);
}

VMwareMouse.prototype.port_read32 = function()
{
    // (32-bit reads through JavaScript: the core answers with the magic, all ones without)
    if(this.cpu.reg32[REG_EAX] !== VMWARE_MAGIC)
    {
        return 0xFFFFFFFF | 0;
    }
    return this.core["vmware_read32"]();
};

VMwareMouse.prototype.get_state = function()
{
    return [this.core["vmware_state"](0), this.core["vmware_state"](1)];
};

VMwareMouse.prototype.set_state = function(state)
{
    this.core["vmware_set_state"](!!state[0], !!state[1]);
    this.bus.send("vmware-absolute-mouse", !!state[1]);
};
