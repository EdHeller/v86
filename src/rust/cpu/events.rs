// What the devices in the core tell the machine's host (src/cpu.js now, the Rust front end later): a queue taken
// after each slice of the main loop (events_count, events_ptr, events_clear). Each event is 24 bytes: its kind and
// the arguments b and c (32-bit), 4 bytes of padding, then the argument a (a double: the SB16's sampling rate is one).

/// The PC speaker's gate (port 0x61 bit 0) set
pub const PCSPEAKER_ENABLE: u32 = 1;
/// ... cleared
pub const PCSPEAKER_DISABLE: u32 = 2;
/// PIT counter 2 (the speaker's tone) programmed: its mode and reload value
pub const PCSPEAKER_UPDATE: u32 = 3;
/// A serial port's modem control line DTR changed: the port (0..3) and the new state (0 or 1)
pub const SERIAL_DTR: u32 = 4;
/// ... RTS
pub const SERIAL_RTS: u32 = 5;
/// The guest turned the PS/2 mouse on (the host may start capturing the pointer)
pub const MOUSE_ENABLE: u32 = 6;
/// A parallel port's data register written: the port (0, 1) and the byte
pub const PARALLEL_DATA: u32 = 7;
/// ... its control register: the port and the value
pub const PARALLEL_CONTROL: u32 = 8;
/// The VMware backdoor's pointer went absolute (1) or relative (0)
pub const VMWARE_ABSOLUTE: u32 = 9;
/// The guest sent a clipboard text through the VMware backdoor: take it with vmware_clipboard_guest_ptr/_len/_pop
pub const VMWARE_CLIPBOARD_GUEST: u32 = 10;

/// The SB16's messages: SB16_BASE + its kind (src/rust/cpu/sb16.rs EV_*: the rate, the DAC on and off, the mixer)
pub const SB16_BASE: u32 = 11;

#[repr(C)]
#[derive(Copy, Clone)]
pub struct Event {
    pub kind: u32,
    pub b: i32,
    pub c: i32,
    _pad: u32,
    pub a: f64,
}

static mut EVENTS: Vec<Event> = Vec::new();

#[allow(static_mut_refs)]
pub fn push(kind: u32, a: i32, b: i32) { push3(kind, a as f64, b, 0) }

#[allow(static_mut_refs)]
pub fn push3(kind: u32, a: f64, b: i32, c: i32) { unsafe { EVENTS.push(Event { kind, b, c, _pad: 0, a }) } }

/// How many events are waiting
#[no_mangle]
#[allow(static_mut_refs)]
pub fn events_count() -> u32 { unsafe { EVENTS.len() as u32 } }

/// Where they are: events_count() × 24 bytes (see the top)
#[no_mangle]
#[allow(static_mut_refs)]
pub fn events_ptr() -> u32 { unsafe { EVENTS.as_ptr() as u32 } }

/// Taken: forget them
#[no_mangle]
#[allow(static_mut_refs)]
pub fn events_clear() { unsafe { EVENTS.clear() } }
