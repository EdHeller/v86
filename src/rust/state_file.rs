// The save-state container (src/state.js): the buffer layout (each buffer 4-aligned after the JSON info block), the
// 16-byte header (magic, version, total length, info length) and its checks on restore. Numbers are JavaScript's:
// the layout sums wrap through int32 where src/state.js's `x + 3 & ~3` does, and the header holds int32s.
// The JSON info block and the buffers themselves stay JavaScript values (get_state/set_state of every device).

use crate::fs9p::int32;

const STATE_VERSION: i32 = 6;
const STATE_MAGIC: i32 = 0x86768676u32 as i32;
const STATE_INFO_BLOCK_START: f64 = 16.0;

struct Layout {
    total_buffers: f64,
    block_start: f64,
    total: f64,
    header: [i32; 4],
}

static mut LAYOUT: Layout = Layout { total_buffers: 0.0, block_start: 0.0, total: 0.0, header: [0; 4] };

#[allow(static_mut_refs)]
fn layout() -> &'static mut Layout { unsafe { &mut LAYOUT } }

fn align4(x: f64) -> f64 { (int32(x + 3.0) & !3) as f64 }

/// Starts a layout for save_state.
#[no_mangle]
pub fn state_layout_reset() {
    let l = layout();
    l.total_buffers = 0.0;
    l.block_start = 0.0;
    l.total = 0.0;
}

/// Adds a buffer of `len` bytes; returns its offset within the buffer block.
#[no_mangle]
pub fn state_layout_add(len: f64) -> f64 {
    let l = layout();
    let offset = l.total_buffers;
    l.total_buffers = align4(l.total_buffers + len);
    offset
}

/// Places the buffer block after an info block of `info_len` bytes; fills the header and returns the total size.
#[no_mangle]
pub fn state_layout_finish(info_len: f64) -> f64 {
    let l = layout();
    l.block_start = align4(STATE_INFO_BLOCK_START + info_len);
    l.total = l.block_start + l.total_buffers;
    l.header = [STATE_MAGIC, STATE_VERSION, int32(l.total), int32(info_len)];
    l.total
}

#[no_mangle]
pub fn state_layout_block_start() -> f64 { layout().block_start }

/// The 16-byte header, little-endian int32s: written by state_layout_finish, or copied in by JavaScript to be checked.
#[no_mangle]
pub fn state_header_ptr() -> *mut u8 { layout().header.as_mut_ptr() as *mut u8 }

#[no_mangle]
pub fn state_header_field(i: u32) -> i32 { layout().header[i as usize & 3] }

#[no_mangle]
pub fn state_version() -> i32 { STATE_VERSION }

/// Checks a header copied to state_header_ptr for a state of `len` bytes: 0 when it is good (the info length is
/// state_header_field(3)), else 1 invalid length (checked before the header is read), 2 bad magic, 3 version
/// mismatch, 4 the length doesn't match (when `check_length`).
#[no_mangle]
pub fn state_header_check(len: f64, check_length: bool) -> u32 {
    let h = layout().header;
    if len < STATE_INFO_BLOCK_START {
        1
    }
    else if h[0] != STATE_MAGIC {
        2
    }
    else if h[1] != STATE_VERSION {
        3
    }
    else if check_length && h[2] as f64 != len {
        4
    }
    else {
        0
    }
}

/// Whether an uncompressed state of `len` bytes can hold an info block of `info_len` bytes.
#[no_mangle]
pub fn state_info_len_valid(info_len: f64, len: f64) -> bool { !(info_len < 0.0 || info_len + 12.0 >= len) }

/// Where the buffer block of a state starts, after an info block of `info_len` bytes.
#[no_mangle]
pub fn state_buffer_block_start(info_len: f64) -> f64 { align4(STATE_INFO_BLOCK_START + info_len) }

/// The padding before a buffer read from a compressed state at `position`.
#[no_mangle]
pub fn state_front_padding(position: f64) -> f64 { align4(position) - position }
