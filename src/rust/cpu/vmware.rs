// The VMware backdoor at port 0x5658 (32-bit reads with EAX = the magic; was src/vmware.js): GETVERSION, the
// absolute pointer (status, data, commands) with its packet queue, the legacy text clipboard (commands 6-9) and
// GETTIME. The host turns the page's mouse events into packets here (vmware_* exports) and hands over its clipboard
// (vmware_clipboard_host); the guest's clipboard and the pointer's mode come out as events (src/rust/cpu/events.rs).

use crate::cpu::cpu::{EAX, EBX, ECX, EDX};
use crate::cpu::events;
use crate::cpu::global_pointers::reg32;

const VMWARE_PORT: i32 = 0x5658;
const VMWARE_MAGIC: i32 = 0x564D5868;
const CMD_GETSELLENGTH: i32 = 6;
const CMD_GETNEXTPIECE: i32 = 7;
const CMD_SETSELLENGTH: i32 = 8;
const CMD_SETNEXTPIECE: i32 = 9;
const CMD_GETVERSION: i32 = 10;
const CMD_GETTIME: i32 = 23;
const CLIP_MAX: usize = 0x10000;
const CMD_ABSPOINTER_DATA: i32 = 39;
const CMD_ABSPOINTER_STATUS: i32 = 40;
const CMD_ABSPOINTER_COMMAND: i32 = 41;
const ABSPOINTER_ENABLE: i32 = 0x45414552;
const ABSPOINTER_DISABLE: i32 = 0x000000F5;
const ABSPOINTER_RELATIVE: i32 = 0x4C455252;
const ABSPOINTER_ABSOLUTE: i32 = 0x53424152;
const READ_ID: i32 = 0x3442554A;
const RELATIVE_PACKET: i32 = 0x00010000;
const QUEUE_MAX: usize = 1024;

pub struct Mouse {
    present: bool,
    pub enabled: bool,
    pub absolute: bool,
    queue: std::collections::VecDeque<i32>,
    buttons: i32,
    last_x: i32,
    last_y: i32,
    tail_is_move: bool,
}

static mut MOUSE: Mouse = Mouse {
    present: false,
    enabled: false,
    absolute: false,
    queue: std::collections::VecDeque::new(),
    buttons: 0,
    last_x: -1,
    last_y: -1,
    tail_is_move: false,
};

#[allow(static_mut_refs)]
fn mouse() -> &'static mut Mouse { unsafe { &mut MOUSE } }

unsafe fn reg(r: i32) -> &'static mut i32 { &mut *reg32.offset(r as isize) }

impl Mouse {
    fn push_packet(&mut self, status: i32, x: i32, y: i32, wheel: i32, move_only: bool) {
        if self.queue.len() + 4 > QUEUE_MAX {
            self.enabled = false;
            self.queue.clear();
            return;
        }
        self.queue.extend([status, x, y, wheel]);
        self.tail_is_move = move_only;
    }

    /// The tail packet's status, when the tail is a move packet that a new move can merge into
    fn mergeable(&self, relative: bool) -> bool {
        let n = self.queue.len();
        self.tail_is_move && n >= 4 && (self.queue[n - 4] & RELATIVE_PACKET != 0) == relative
    }

    fn push_absolute(&mut self, wheel: i32, move_only: bool) {
        if !self.enabled || !self.absolute || self.last_x < 0 {
            return;
        }
        if move_only && self.mergeable(false) {
            let n = self.queue.len();
            self.queue[n - 3] = self.last_x;
            self.queue[n - 2] = self.last_y;
            return;
        }
        self.push_packet(self.buttons, self.last_x, self.last_y, wheel, move_only);
    }

    fn push_relative(&mut self, dx: i32, dy: i32, wheel: i32, move_only: bool) {
        if !self.enabled {
            return;
        }
        if move_only && self.mergeable(true) {
            let n = self.queue.len();
            self.queue[n - 3] += dx;
            self.queue[n - 2] += dy;
            return;
        }
        self.push_packet(self.buttons | RELATIVE_PACKET, dx, dy, wheel, move_only);
    }

    unsafe fn read32(&mut self) -> i32 {
        match *reg(ECX) & 0xFFFF {
            CMD_GETVERSION => {
                *reg(EBX) = VMWARE_MAGIC;
                6
            },
            CMD_ABSPOINTER_STATUS => {
                if self.enabled { self.queue.len() as i32 } else { 0xFFFF0000u32 as i32 }
            },
            CMD_GETSELLENGTH | CMD_GETNEXTPIECE | CMD_SETSELLENGTH | CMD_SETNEXTPIECE => clipboard_command(*reg(ECX) & 0xFFFF),
            CMD_GETTIME => {
                // EAX: the host's time in seconds since the epoch (UTC; good until 2106 read unsigned), EBX: the
                // microseconds, ECX: the largest lag in microseconds, EDX: the host's offset from UTC in minutes
                // (east positive). (Deprecated for GETTIMEFULL, but the simplest for a 32-bit guest agent)
                let now = super::rtc::date_now();
                *reg(EBX) = (now % 1000.0 * 1000.0) as i32;
                *reg(ECX) = 1000000;
                *reg(EDX) = TIMEZONE_MINUTES;
                (now / 1000.0) as u32 as i32
            },
            CMD_ABSPOINTER_DATA => {
                let n = (*reg(EBX) as u32).min(4).min(self.queue.len() as u32) as usize;
                let mut v = [0i32; 4];
                for slot in v.iter_mut().take(n) {
                    *slot = self.queue.pop_front().unwrap_or(0);
                }
                *reg(EBX) = v[1];
                *reg(ECX) = v[2];
                *reg(EDX) = v[3];
                v[0]
            },
            CMD_ABSPOINTER_COMMAND => {
                match *reg(EBX) {
                    ABSPOINTER_ENABLE => {
                        self.enabled = true;
                        self.queue.clear();
                        self.tail_is_move = false;
                        self.queue.push_back(READ_ID);
                    },
                    ABSPOINTER_DISABLE => {
                        self.enabled = false;
                        self.absolute = false;
                        self.queue.clear();
                        events::push(events::VMWARE_ABSOLUTE, 0, 0);
                    },
                    ABSPOINTER_ABSOLUTE => {
                        self.absolute = true;
                        events::push(events::VMWARE_ABSOLUTE, 1, 0);
                    },
                    ABSPOINTER_RELATIVE => {
                        self.absolute = false;
                        events::push(events::VMWARE_ABSOLUTE, 0, 0);
                    },
                    _ => {},
                }
                0
            },
            _ => -1,
        }
    }
}

/// The host's offset from UTC in minutes, east positive (vmware_set_timezone)
static mut TIMEZONE_MINUTES: i32 = 0;

/// The legacy text clipboard: the host's text the guest reads (commands 6, 7) and the guest's it writes (8, 9)
struct Clipboard {
    out: Vec<u8>,
    out_cursor: usize,
    out_fresh: bool,
    incoming: Vec<u8>,
    in_cursor: usize,
    /// the guest's finished texts, until the host takes them
    done: std::collections::VecDeque<Vec<u8>>,
}

static mut CLIP: Clipboard = Clipboard {
    out: Vec::new(),
    out_cursor: 0,
    out_fresh: false,
    incoming: Vec::new(),
    in_cursor: 0,
    done: std::collections::VecDeque::new(),
};

#[allow(static_mut_refs)]
fn clip() -> &'static mut Clipboard { unsafe { &mut CLIP } }

unsafe fn clipboard_command(cmd: i32) -> i32 {
    let c = clip();
    match cmd {
        CMD_GETSELLENGTH => {
            if !c.out_fresh {
                return -1;
            }
            c.out_fresh = false;
            c.out_cursor = 0;
            c.out.len() as i32
        },
        CMD_GETNEXTPIECE => {
            let i = c.out_cursor;
            let byte = |k: usize| c.out.get(k).copied().unwrap_or(0) as i32;
            let v = byte(i) | byte(i + 1) << 8 | byte(i + 2) << 16 | byte(i + 3) << 24;
            c.out_cursor = i + 4;
            v
        },
        CMD_SETSELLENGTH => {
            let n = (*reg(EBX) as u32 as usize).min(CLIP_MAX);
            c.incoming = vec![0; n];
            c.in_cursor = 0;
            if n == 0 {
                clipboard_guest_done();
            }
            0
        },
        _ => {
            // CMD_SETNEXTPIECE
            let v = (*reg(EBX) as u32).to_le_bytes();
            for b in v {
                if c.in_cursor < c.incoming.len() {
                    c.incoming[c.in_cursor] = b;
                    c.in_cursor += 1;
                }
            }
            if c.in_cursor >= c.incoming.len() {
                clipboard_guest_done();
            }
            0
        },
    }
}

fn clipboard_guest_done() {
    let c = clip();
    c.done.push_back(std::mem::take(&mut c.incoming));
    c.in_cursor = 0;
    events::push(events::VMWARE_CLIPBOARD_GUEST, 0, 0);
}

/// The host's clipboard text for the guest (the bus message vmware-clipboard-host)
#[no_mangle]
pub unsafe fn vmware_clipboard_host(ptr: u32, len: u32) {
    let c = clip();
    let len = (len as usize).min(CLIP_MAX);
    c.out = if len == 0 { Vec::new() } else { std::slice::from_raw_parts(ptr as *const u8, len).to_vec() };
    c.out_cursor = 0;
    c.out_fresh = true;
}

/// The oldest of the guest's clipboard texts the host has not taken yet: where, how long; then _pop
#[no_mangle]
pub fn vmware_clipboard_guest_ptr() -> u32 { clip().done.front().map_or(0, |t| t.as_ptr() as u32) }
#[no_mangle]
pub fn vmware_clipboard_guest_len() -> u32 { clip().done.front().map_or(0, |t| t.len() as u32) }
#[no_mangle]
pub fn vmware_clipboard_guest_pop() { clip().done.pop_front(); }

/// The host's offset from UTC in minutes, east positive (GETTIME)
#[no_mangle]
pub unsafe fn vmware_set_timezone(minutes: i32) { TIMEZONE_MINUTES = minutes; }

/// The core answers this access itself: a 32-bit read with the magic (an unknown command answers all ones)
#[inline]
pub unsafe fn serves(port: i32) -> bool {
    port == VMWARE_PORT
        && mouse().present
        && !super::parallel::WORKER
        && *reg(EAX) == VMWARE_MAGIC
}

/// Also for vmware.js (32-bit reads through JavaScript)
#[no_mangle]
pub unsafe fn vmware_read32() -> i32 { mouse().read32() }

#[no_mangle]
pub unsafe fn vmware_init() {
    let m = mouse();
    *m = Mouse {
        present: true,
        enabled: false,
        absolute: false,
        queue: std::collections::VecDeque::new(),
        buttons: 0,
        last_x: -1,
        last_y: -1,
        tail_is_move: false,
    };
}

/// The host pointer's position (0..0xFFFF); false when it did not move
#[no_mangle]
pub unsafe fn vmware_move(x: i32, y: i32) {
    let m = mouse();
    if x == m.last_x && y == m.last_y {
        return;
    }
    m.last_x = x;
    m.last_y = y;
    m.push_absolute(0, true);
}

/// Buttons: left 0x20, middle 0x08, right 0x10
#[no_mangle]
pub unsafe fn vmware_buttons(buttons: i32) { mouse().buttons = buttons; }

#[no_mangle]
pub unsafe fn vmware_push_absolute(wheel: i32, move_only: bool) { mouse().push_absolute(wheel, move_only) }

#[no_mangle]
pub unsafe fn vmware_push_relative(dx: i32, dy: i32, wheel: i32, move_only: bool) {
    mouse().push_relative(dx, dy, wheel, move_only)
}

/// 0: enabled, 1: absolute
#[no_mangle]
pub unsafe fn vmware_state(i: i32) -> bool {
    let m = mouse();
    if i == 0 { m.enabled } else { m.absolute }
}

#[no_mangle]
pub unsafe fn vmware_set_state(enabled: bool, absolute: bool) {
    let m = mouse();
    m.enabled = enabled;
    m.absolute = absolute;
}
