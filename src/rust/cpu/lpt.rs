// Parallel ports (LPT1 at 0x378 IRQ 7, LPT2 at 0x278 IRQ 5; was src/parallel.js): the data, status and control
// registers. What the guest writes to the data and control registers goes to the host as events
// (src/rust/cpu/events.rs); the status lines come from the host's peripheral (lpt_set_status).

use crate::cpu::cpu::{device_lower_irq, device_raise_irq};
use crate::cpu::events;

const DATA_PORT: i32 = 0;
const STATUS_PORT: i32 = 1;
const CONTROL_PORT: i32 = 2;

const STATUS_ERROR: u32 = 0x08;
const STATUS_SELECT: u32 = 0x10;
const STATUS_ACK: u32 = 0x40;
const STATUS_NOT_BUSY: u32 = 0x80;
const STATUS_IDLE: u32 = STATUS_NOT_BUSY | STATUS_ACK | STATUS_SELECT | STATUS_ERROR;
const CONTROL_IRQ_ENABLE: u32 = 0x10;
const CONTROL_MASK: u32 = 0x1F;
/// status_latched holds no value
const NOT_LATCHED: u32 = 0x100;

/// (the layout is read by src/parallel.js for snapshots: seven 32-bit words)
#[repr(C)]
pub struct Lpt {
    present: u32,
    base: u32,
    irq: u32,
    data: u32,
    status: u32,
    control: u32,
    /// a status the guest has not read yet (an ACK pulse, see set_status), or NOT_LATCHED
    status_latched: u32,
}

const NONE: Lpt = Lpt { present: 0, base: 0, irq: 0, data: 0, status: STATUS_IDLE, control: 0, status_latched: NOT_LATCHED };
static mut LPT: [Lpt; 2] = [NONE, NONE];

#[allow(static_mut_refs)]
fn lpt(i: usize) -> &'static mut Lpt { unsafe { &mut LPT[i & 1] } }

/// A parallel port: its number (0, 1), base port and IRQ
#[no_mangle]
pub fn lpt_init(i: u32, base: u32, irq: u32) {
    *lpt(i as usize) = Lpt { present: 1, base, irq, ..NONE };
}

#[no_mangle]
pub fn get_lpt_addr(i: u32) -> u32 { lpt(i as usize) as *mut Lpt as u32 }

fn port_of(port: i32) -> Option<(usize, i32)> {
    for i in 0..2 {
        let p = lpt(i);
        if p.present != 0 && port >= p.base as i32 && port <= p.base as i32 + CONTROL_PORT {
            return Some((i, port - p.base as i32));
        }
    }
    None
}

#[inline]
pub unsafe fn serves(port: i32) -> bool { port & !0x1FF == 0x200 && !super::parallel::WORKER && port_of(port).is_some() }

impl Lpt {
    fn read_status(&mut self) -> u32 {
        if self.status_latched != NOT_LATCHED {
            let status = self.status_latched;
            self.status_latched = NOT_LATCHED;
            status
        }
        else {
            self.status
        }
    }
    fn read(&mut self, reg: i32) -> u32 {
        match reg {
            DATA_PORT => self.data,
            STATUS_PORT => self.read_status(),
            _ => self.control,
        }
    }
    fn write(&mut self, i: usize, reg: i32, value: u32) {
        match reg {
            DATA_PORT => {
                self.data = value & 0xFF;
                events::push(events::PARALLEL_DATA, i as i32, self.data as i32);
            },
            STATUS_PORT => {}, // no-op, status driven by peripheral side
            _ => {
                self.control = value & CONTROL_MASK;
                events::push(events::PARALLEL_CONTROL, i as i32, self.control as i32);
            },
        }
    }
}

/// A port of a parallel port: 8 or 16 bits (16: this register and the next)
#[no_mangle]
pub fn lpt_port_read(port: i32, bits: i32) -> i32 {
    match port_of(port) {
        Some((i, reg)) => {
            let low = lpt(i).read(reg);
            if bits == 16 {
                let high = if reg < CONTROL_PORT { lpt(i).read(reg + 1) } else { 0xFF };
                (low | high << 8) as i32
            }
            else {
                low as i32
            }
        },
        None => if bits == 16 { 0xFFFF } else { 0xFF },
    }
}

#[no_mangle]
pub fn lpt_port_write(port: i32, bits: i32, value: i32) {
    if let Some((i, reg)) = port_of(port) {
        lpt(i).write(i, reg, value as u32 & 0xFF);
        if bits == 16 && reg < CONTROL_PORT {
            lpt(i).write(i, reg + 1, value as u32 >> 8 & 0xFF);
        }
    }
}

/// The peripheral's status lines (the bus message parallel<n>-status-input)
#[no_mangle]
pub unsafe fn lpt_set_status(i: u32, value: u32) {
    let p = lpt(i as usize);
    let status_next = value & 0xFF;
    let ack_fell = p.status & STATUS_ACK != 0 && status_next & STATUS_ACK == 0;
    p.status = status_next;
    if ack_fell {
        // SeaBIOS and Bochs's BIOS send data by latching the data lines, pulsing the strobe line, then polling the
        // status register until ACK goes low (a 5-10 µs pulse): without a scheduler that precise, the peripheral
        // goes as fast as it wants and the drop of ACK is latched for the BIOS to see
        p.status_latched = status_next;
        if p.control & CONTROL_IRQ_ENABLE != 0 {
            device_lower_irq(p.irq as u8);
            device_raise_irq(p.irq as u8);
        }
    }
}
