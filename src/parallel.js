// For Types Only
import { CPU } from "./cpu.js";
import { BusConnector } from "./bus.js";

// struct Lpt in src/rust/cpu/lpt.rs: present, base, irq, data, status, control, status_latched (32-bit words)
const F_DATA = 3, F_STATUS = 4, F_CONTROL = 5, F_STATUS_LATCHED = 6;
/** status_latched holds no value */
const NOT_LATCHED = 0x100;

/**
 * Parallel port. The device is in the core (src/rust/cpu/lpt.rs), which answers its ports and reports what the
 * guest writes to the data and control registers as events (parallel<n>-data-output, -control-output). Here: the
 * peripheral's status lines (parallel<n>-status-input), the ports when they are reached through JavaScript, and
 * the snapshot format.
 *
 * @constructor
 *
 * @param {CPU} cpu
 * @param {number} port
 * @param {number} irq
 * @param {number} lpt (zero-based)
 * @param {BusConnector} bus
 */
export function ParallelPort(cpu, port, irq, lpt, bus)
{
    /** @const */
    this.cpu = cpu;
    /** @const */
    this.bus = bus;
    this.lpt = lpt;

    cpu.wm.exports["lpt_init"](lpt, port, irq);

    this.bus.register("parallel" + lpt + "-status-input", function(value)
    {
        cpu.wm.exports["lpt_set_status"](lpt, value & 0xFF);
    }, this);

    const io = cpu.io;
    const read = bits => p => cpu.wm.exports["lpt_port_read"](p, bits);
    const write = bits => (p, value) => { cpu.wm.exports["lpt_port_write"](p, bits, value); };
    for(let reg = 0; reg < 3; reg++)
    {
        const p = port + reg;
        io.register_read(p, this, () => read(8)(p), () => read(16)(p));
        io.register_write(p, this, value => write(8)(p, value), value => write(16)(p, value));
    }
}

/** @return {!Uint32Array} the device's fields in the core's memory */
ParallelPort.prototype.fields = function()
{
    return new Uint32Array(this.cpu.wasm_memory.buffer, this.cpu.wm.exports["get_lpt_addr"](this.lpt) >>> 0, 7);
};

ParallelPort.prototype.get_state = function()
{
    const f = this.fields();
    return [
        f[F_DATA],
        f[F_STATUS],
        f[F_CONTROL],
        f[F_STATUS_LATCHED] === NOT_LATCHED ? undefined : f[F_STATUS_LATCHED],
    ];
};

ParallelPort.prototype.set_state = function(state)
{
    if(!state)
    {
        return;
    }
    const f = this.fields();
    f[F_DATA] = state[0];
    f[F_STATUS] = state[1];
    f[F_CONTROL] = state[2];
    f[F_STATUS_LATCHED] = state[3] === undefined ? NOT_LATCHED : state[3];
};
