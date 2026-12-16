import { CPU } from "./cpu.js";

// In kHz
export const OSCILLATOR_FREQ = 1193.1816666; // 1.193182 MHz

/**
 * @constructor
 *
 * Programmable Interval Timer. The device is in the core (src/rust/cpu/pit.rs), which runs its timer in the main
 * loop, answers its ports without a call to JavaScript and reports what the PC speaker hears as events. Here: the
 * ports when they are reached through JavaScript (16-bit accesses, machines with more cores) and the snapshot
 * format.
 */
export function PIT(cpu, bus)
{
    /** @const @type {CPU} */
    this.cpu = cpu;

    this.bus = bus;

    // (the core answers the ports; these are for accesses through JavaScript: 16-bit ones, machines with more cores.
    // The speaker's messages come from the core as events, see CPU.prototype.drain_core_events)
    for(const port of [0x40, 0x41, 0x42, 0x61])
    {
        cpu.io.register_read(port, this, () => cpu.pit_port_read(port));
    }
    for(const port of [0x40, 0x41, 0x42, 0x43, 0x61])
    {
        cpu.io.register_write(port, this, data => { cpu.pit_port_write(port, data); });
    }
}

// The device's memory in the core (struct Pit in src/rust/cpu/pit.rs)
PIT.prototype.fields = function()
{
    const buffer = this.cpu.wasm_memory.buffer, at = this.cpu.get_pit_addr();
    return {
        counter_start_time: new Float64Array(buffer, at, 3),
        counter_start_value: new Uint16Array(buffer, at + 24, 3),
        counter_latch_value: new Uint16Array(buffer, at + 30, 3),
        counter_reload: new Uint16Array(buffer, at + 36, 3),
        counter_next_low: new Uint8Array(buffer, at + 42, 4),
        counter_enabled: new Uint8Array(buffer, at + 46, 4),
        counter_mode: new Uint8Array(buffer, at + 50, 4),
        counter_read_mode: new Uint8Array(buffer, at + 54, 4),
        counter_latch: new Uint8Array(buffer, at + 58, 4),
    };
};

PIT.prototype.get_state = function()
{
    const f = this.fields();
    var state = [];

    // (copies: the views are on the core's memory)
    state[0] = new Uint8Array(f.counter_next_low);
    state[1] = new Uint8Array(f.counter_enabled);
    state[2] = new Uint8Array(f.counter_mode);
    state[3] = new Uint8Array(f.counter_read_mode);
    state[4] = new Uint8Array(f.counter_latch);
    state[5] = new Uint16Array(f.counter_latch_value);
    state[6] = new Uint16Array(f.counter_reload);
    state[7] = new Float64Array(f.counter_start_time);
    state[8] = new Uint16Array(f.counter_start_value);

    return state;
};

PIT.prototype.set_state = function(state)
{
    const f = this.fields();
    f.counter_next_low.set(state[0]);
    f.counter_enabled.set(state[1]);
    f.counter_mode.set(state[2]);
    f.counter_read_mode.set(state[3]);
    f.counter_latch.set(state[4]);
    f.counter_latch_value.set(state[5]);
    f.counter_reload.set(state[6]);
    f.counter_start_time.set(state[7]);
    f.counter_start_value.set(state[8]);
    this.cpu.timers_changed();
};

/**
 * @param {number} now
 * @param {boolean} no_irq
 * @return {number} milliseconds until the next interrupt
 */
PIT.prototype.timer = function(now, no_irq)
{
    return this.cpu.pit_timer(now, no_irq);
};
