// What the devices in the core tell the machine's host (src/cpu.js now, the Rust front end later): a queue taken
// after each slice of the main loop (events_count, events_ptr, events_clear). Each event is three 32-bit words:
// its kind, then two arguments.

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

#[repr(C)]
#[derive(Copy, Clone)]
pub struct Event {
    pub kind: u32,
    pub a: i32,
    pub b: i32,
}

static mut EVENTS: Vec<Event> = Vec::new();

#[allow(static_mut_refs)]
pub fn push(kind: u32, a: i32, b: i32) { unsafe { EVENTS.push(Event { kind, a, b }) } }

/// How many events are waiting
#[no_mangle]
#[allow(static_mut_refs)]
pub fn events_count() -> u32 { unsafe { EVENTS.len() as u32 } }

/// Where they are: events_count() × [kind, a, b] (32-bit words)
#[no_mangle]
#[allow(static_mut_refs)]
pub fn events_ptr() -> u32 { unsafe { EVENTS.as_ptr() as u32 } }

/// Taken: forget them
#[no_mangle]
#[allow(static_mut_refs)]
pub fn events_clear() { unsafe { EVENTS.clear() } }
