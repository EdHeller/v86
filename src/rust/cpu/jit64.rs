//! JIT for 64-bit mode.
//!
//! The existing jit (src/rust/jit.rs) only knows 16 and 32 bit code. This module compiles hot
//! straight-line sequences of 64-bit instructions (optionally ending in a loop back to their own
//! start) to wasm. It is deliberately simple:
//!
//! - The registers always live in memory (the same `reg32` / `reg_hi` / `reg_ext` the interpreter
//!   uses), so exceptions, interrupts and the interpreter always see an architectural state.
//! - eflags are computed eagerly by helpers (`j64_alu`), exactly like the interpreter does.
//! - Memory accesses go through `j64_read` / `j64_write`, which use the same translation, access
//!   checks and fault delivery as the interpreter. A fault sets `FLAGS[FAULT]` after the exception
//!   has been delivered, and the block returns without further changes.
//! - Anything that is not supported ends the block in front of that instruction, and the
//!   interpreter executes it.
//!
//! Blocks are keyed by virtual rip and validated against the physical page they were compiled
//! from. Writes to such a page remove the blocks through `dirty_page`.

use std::collections::{HashMap, HashSet};

use crate::cpu::cpu::*;
use crate::cpu::global_pointers::*;
use crate::cpu::long_mem::*;
use crate::cpu::long_mode;
use crate::jit;
use crate::page::{Page, PageBuildHasher};
use crate::wasmgen::wasm_builder::{Label, WasmBuilder, WasmLocal, WasmLocalI64};

const NONE: u8 = 255;
const MAX_INSTRUCTIONS: u32 = 1500;
/// instructions executed by a looping block before it returns to the dispatcher
const LOOP_LIMIT: i32 = 20000;
/// read by the compiled code (smaller with several cores, see smp.rs)
pub static mut JIT64_LOOP_LIMIT: i32 = LOOP_LIMIT;

// ---------------------------------------------------------------------------------------------
// state

const FAULT: usize = 0;
const SMC: usize = 1;
static mut FLAGS: [i32; 2] = [0; 2];

#[derive(Clone, Copy, PartialEq)]
enum BlockState {
    Pending,
    Ready,
    Failed,
}

/// One module per physical page (and privilege): it can be entered at every basic block start in
/// `served`. Entries that turn up later make the page compile again with them as extra seeds.
struct Block {
    state: BlockState,
    phys_page: u32,
    user: bool,
    index: u16,
    epoch: u32,
    /// bit per page offset: basic block starts the module can be entered at (for the page's first
    /// module: those of all its modules)
    served: [u64; 64],
    /// the entries of this module itself
    own: [u64; 64],
    /// the page's first module: the keys of the modules compiled later for entries it did not serve
    /// (Gen: incremental compiles; they do not recompile what the page has)
    parts: Vec<u64>,
    /// an instruction continues into the next physical page (valid only while the next virtual page maps there)
    straddle: bool,
    /// bit per page offset: entries the decoder could not compile
    failed: [u64; 64],
    /// bit per page offset: instructions the module contains
    covered: [u64; 64],
    /// page offsets the discovery started from
    seeds: Vec<u16>,
    compiles: u32,
    /// visits of entries the module does not serve (the module compiles again with them at MISS_LIMIT)
    misses: u32,
    /// the page was compiled with the guessed function starts (every later compile guesses again)
    heuristic: bool,
}

fn bit(map: &[u64; 64], off: usize) -> bool { map[off >> 6] >> (off & 63) & 1 != 0 }
fn bit_set(map: &mut [u64; 64], off: usize) { map[off >> 6] |= 1 << (off & 63) }

/// the block starts of the module generated last (page offsets)
static mut GEN_STARTS: Vec<u16> = Vec::new();
/// the physical page the module under construction is compiled from
static mut GEN_PAGE: u32 = 0;
static mut GEN_COVERED: Vec<u16> = Vec::new();

/// Direct mapped cache in front of the block map: counts executions of branch targets and holds
/// ready blocks
#[derive(Clone, Copy)]
struct Slot {
    rip: u64,
    count: u32,
    phys_page: u32,
    epoch: u32,
    index: u16,
    /// key of the block (`block_key`)
    key: u64,
    state: u8, // SLOT_*
    user: bool,
    /// visits needed before the block is compiled (0: the plain threshold); larger for pages whose
    /// code was overwritten often, computed once so that the hot path needs no hash lookup
    limit: u32,
    /// INDEX_GEN of the module when the slot was filled
    gen: u32,
    /// the module's Block::straddle
    straddle: bool,
}
/// Per module index: steps when the module of the index is replaced or dropped (a slot that points
/// to it is valid while its generation is the current one, checked without the module map)
static mut INDEX_GEN: [u32; 65536] = [0; 65536];
unsafe fn retire_index(index: u16) {
    INDEX_GEN[index as usize] = INDEX_GEN[index as usize].wrapping_add(1);
    if !RETIRE_BUMPS {
        // chain entries to the module go (slots check the generation)
        #[allow(static_mut_refs)]
        for e in CHAIN.iter_mut() {
            if e.meta & 0xFFFF == index as u32 {
                e.rip = u64::MAX;
            }
        }
    }
}
/// a retired module steps the epochs (all slots and chain entries revalidate) instead
static mut RETIRE_BUMPS: bool = false;
const SLOT_COUNTING: u8 = 0;
const SLOT_PENDING: u8 = 1;
const SLOT_READY: u8 = 2;
const SLOT_FAILED: u8 = 3;
const SLOT_EMPTY: Slot = Slot { rip: u64::MAX, count: 0, phys_page: 0, epoch: 0, index: 0, key: 0, state: SLOT_COUNTING, user: false, limit: 0, gen: 0, straddle: false };
const SLOTS: usize = 65536;

/// (a multiplicative hash: the xor of address bits mapped the hot entries of some kernel pages
/// onto the same slots, which then took turns counting and never reached the threshold)
fn slot_index(r: u64) -> usize { (r.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - 16)) as usize & (SLOTS - 1) }

struct State {
    blocks: HashMap<u64, Block, PageBuildHasher>,
    by_index: HashMap<u16, u64, PageBuildHasher>,
    page_blocks: HashMap<u32, Vec<u64>, PageBuildHasher>, // physical page -> block keys
    slots: Vec<Slot>,
    /// table indices of invalidated modules that are still being compiled by the host: the index
    /// must not be reused before the host is done with it
    zombies: HashSet<u16>,
    /// debugging (VERIFY): modules whose blocks modify memory they read
    rmw: HashSet<u16>,
    /// per virtual page: how often blocks of it were invalidated (code mixed with data is not
    /// worth compiling again and again)
    invalidations: HashMap<u64, u8, PageBuildHasher>,
    /// per module key: entries visited since its last compile that it does not serve (they become
    /// seeds of the next compile together, so that a page needs fewer recompiles)
    pending_seeds: HashMap<u64, Vec<u16>, PageBuildHasher>,
}

static mut STATE: Option<State> = None;
static mut CHECK: bool = true;
/// Validity epochs of the dispatcher's slots and chain entries: [supervisor, user] code. Every
/// tlb flush steps both; MOV CR3 keeps the global translations, and with them the supervisor epoch
/// as long as no supervisor code was validated through a non-global translation
static mut EPOCHS: [u32; 2] = [1, 1];
static mut KERNEL_NONGLOBAL: bool = false;
#[inline(always)]
unsafe fn epoch(user: bool) -> u32 { EPOCHS[user as usize] }
unsafe fn bump_epochs() { bump_epoch(0); bump_epoch(1) }
unsafe fn bump_epoch(p: usize) {
    INTERP_WHY[20 + p] = INTERP_WHY[20 + p].wrapping_add(1);
    EPOCHS[p] = EPOCHS[p].wrapping_add(1);
    CODE_VPNS[p] = [0; 64];
}
/// Per privilege: the linear pages (hashed) whose translations validated slots, chain entries or
/// served entries of the current epoch; an INVLPG of another page leaves the epoch as it is
static mut CODE_VPNS: [[u64; 64]; 2] = [[0; 64]; 2];
fn vpn_bit(vpn: u64) -> usize { (vpn ^ vpn >> 12 ^ vpn >> 24) as usize & 4095 }
unsafe fn note_code_vpn(vpn: u64, user: bool) {
    let i = vpn_bit(vpn);
    CODE_VPNS[user as usize][i >> 6] |= 1 << (i & 63);
}
/// INVLPG of linear page `vpn`
pub unsafe fn tlb_flushed_page(vpn: u64) {
    if !PAGE_INVLPG {
        bump_epochs();
        return;
    }
    let i = vpn_bit(vpn);
    for p in 0..2 {
        if CODE_VPNS[p][i >> 6] >> (i & 63) & 1 != 0 {
            INTERP_WHY[22] = INTERP_WHY[22].wrapping_add(1);
            bump_epoch(p);
        }
    }
}
static mut PAGE_INVLPG: bool = true;
static mut THRESHOLD: u32 = 150;
static mut EXECUTING_PAGE: u32 = u32::MAX;
/// bit i set: instructions of kind i are not compiled (for bisecting problems); bit 30: flags are never elided
pub static mut DISABLE_MASK: u32 = 0;
pub static mut STAT_COMPILED: u32 = 0;
pub static mut STAT_FAILED: u32 = 0;
pub static mut STAT_DECODED: u32 = 0;
pub static mut STAT_BLOCKS: u32 = 0;
pub static mut STAT_BYTES: u32 = 0;
static mut GEN_RECOMPILE: bool = false;
pub static mut CAT_BYTES: [u32; 16] = [0; 16];
pub static mut KIND_BYTES: [u32; 32] = [0; 32];
pub static mut KIND_COUNT: [u32; 32] = [0; 32];
/// Debug histogram of the opcodes that ended block discovery: index = opcode, 256 + byte after 0F
pub static mut UNSUPPORTED: [u32; 512] = [0; 512];

/// Debug histogram of the opcodes the interpreter executed (same indexing), when HIST_ON
pub static mut EXECUTED: [u32; 512] = [0; 512];
pub static mut HIST_ON: bool = false;
/// debugging: virtual pages whose blocks were invalidated (page, count, user), hashed
pub static mut INVAL_LOG: [(u64, u32, bool); 1024] = [(0, 0, false); 1024];
pub static mut VISITS: Option<HashMap<u64, u32>> = None;
pub static mut INVAL_WRITER: [u64; 1024] = [0; 1024];
/// interpreted instructions by why they were interpreted: 0 continuation after a non-jump (no block lookup), 1 slot counting (not hot yet), 2 failed block, 3 other/pending
pub static mut BACKOFF_CAP: u32 = 3;
pub static mut WATCH_PROBE_OFF: u64 = 0;

/// debugging: the state of the slot of the watched page at WATCH_PROBE_OFF
pub unsafe fn watch_probe(what: u32) -> u32 {
    let r = (WATCH_PAGE_FULL << 12) + WATCH_PROBE_OFF;
    let st = state();
    let s = &st.slots[slot_index(r)];
    match what {
        0 => (s.rip == r) as u32,
        1 => s.state as u32,
        2 => s.count,
        3 => s.limit,
        4 => match probe_fetch(r, *cpl == 3) { Some(p) => st.blocks.get(&block_key(p & !0xFFF, *cpl == 3)).map_or(1, |b| 2 + b.state as u32), None => 0 },
        5 => probe_fetch(r, *cpl == 3).map_or(0, |p| st.invalidations.get(&((p >> 12) as u64)).copied().unwrap_or(0) as u32),
        _ => 0,
    }
}
pub static mut WATCH_WHY: [u32; 8] = [0; 8];
pub static mut WATCH_PAGE_FULL: u64 = 0;
pub static mut WATCH_PAGE: u64 = u64::MAX;
pub static mut WATCH_OFF: [u32; 4096] = [0; 4096];
pub static mut PAGE_HIST: [(u64, u32); 4096] = [(0, 0); 4096];
pub static mut INTERP_WHY: [u32; 24] = [0; 24];
pub static mut ALU_OPS: [u32; 64] = [0; 64];
/// try_run_block: [ready slots run, of them revalidated (epoch or module changed), calls, slot misses (another rip)]
pub static mut DISPATCH_STATS: [u32; 8] = [0; 8];
/// debugging: interpreter batches by the kind of their first rip (counts, instructions):
/// 0 page without module, 1 served entry, 2 covered (inside a block), 3 not covered, 4 unmapped,
/// 5 continuation (no dispatcher check before it)
pub static mut BATCH_COUNT: [u32; 8] = [0; 8];
pub static mut BATCH_INSNS: [u32; 8] = [0; 8];
const BATCH_STATS: bool = false;
struct BatchStat { class: usize, start: u32 }
impl BatchStat {
    unsafe fn new(r: u64, checked: bool) -> BatchStat {
        let user = *cpl == 3;
        let class = if !checked { 5 } else { match probe_fetch(r, user) {
            Some(p) => match state().blocks.get(&block_key(p & !0xFFF, user)) {
                Some(b) if b.state == BlockState::Ready => {
                    let off = (p & 0xFFF) as usize;
                    if bit(&b.served, off) { 1 } else if bit(&b.covered, off) { 2 } else { 3 }
                },
                _ => 0,
            },
            None => 4,
        } };
        BatchStat { class, start: *instruction_counter }
    }
}
impl Drop for BatchStat {
    fn drop(&mut self) {
        unsafe {
            BATCH_COUNT[self.class] += 1;
            BATCH_INSNS[self.class] = BATCH_INSNS[self.class].wrapping_add((*instruction_counter).wrapping_sub(self.start));
        }
    }
}
const COUNT_CHAINS: bool = false;
/// debugging: after every compiled block run, redo it in the interpreter from the saved state and
/// record the first differences (read through get_jit_config(5000 + i)); the interpreter's result is kept
pub static mut VERIFY: bool = false;
/// the block generate() produced last contains an instruction that modifies memory it reads
static mut GEN_RMW: bool = false;
/// VERIFY: memory writes of the compiled block just run: (address, bits, old value, new value)
static mut UNDO_ON: bool = false;
static mut UNDO: Vec<(u64, u32, u64)> = Vec::new();
/// 0: verified blocks, 1: mismatches, then per mismatch (up to 4): block rip lo/hi, insns, what (reg index or 100 flags / 101 rip), jit lo/hi, interp lo/hi
pub static mut VERIFY_LOG: [u32; 64] = [0; 64];
/// bisecting: only blocks that start in [RANGE_LO, RANGE_HI) are compiled (default: all)
pub static mut RANGE_LO: u64 = 0;
pub static mut RANGE_HI: u64 = u64::MAX;
/// start addresses (low 32 bits) of the first compiled blocks, in order
pub static mut COMPILED_RIPS: [u32; 64] = [0; 64];
/// instructions of compiled blocks run back to back without leaving run() (experiment knob, 0 = off)
pub static mut CHAIN_BUDGET: u32 = 0;
pub static mut CHAIN_LIMIT_SET: u32 = 20000;
/// compiles of a page before further ones wait for more heat (doubling each time)
pub static mut RECOMPILE_FREE: u32 = 4;

/// Compiled code that leaves for a block that is ready jumps there directly (a tail call) instead of
/// returning to the dispatcher. The entries are filled by the dispatcher when it validates a slot.
#[repr(C)]
#[derive(Clone, Copy)]
struct ChainEntry {
    rip: u64,
    epoch: u32,
    /// table index of the module, and bit 16: privilege (user)
    meta: u32,
}
const CHAIN_BITS: u32 = 16;
const CHAIN_SIZE: usize = 1 << CHAIN_BITS;
const CHAIN_HASH_MUL: u64 = 0x9E37_79B9_7F4A_7C15;
static mut CHAIN: [ChainEntry; CHAIN_SIZE] = [ChainEntry { rip: u64::MAX, epoch: 0, meta: 0 }; CHAIN_SIZE];
/// instruction counter at the start of the dispatcher's call: the chain stops after CHAIN_LIMIT instructions
static mut CHAIN_START: u32 = 0;
/// 0: modules do not chain
static mut CHAIN_LIMIT: u32 = 0;

fn chain_hash(r: u64) -> usize { (r.wrapping_mul(CHAIN_HASH_MUL) >> (64 - CHAIN_BITS)) as usize }
/// compute pending flags inline in the generated code instead of calling j64_flags (experiment knob)
pub static mut INLINE_FLAGS: bool = true;
/// Debug: interpreted instruction addresses, hashed: (rip, count); read through get_jit_config(3000 + 2 * i / + 1)
pub static mut HIST_RIPS: [(u64, u32); 4096] = [(0, 0); 4096];

fn count_unsupported(code: &[u8]) {
    let mut i = 0;
    while i < code.len() && matches!(code[i], 0x66 | 0x67 | 0xF0 | 0xF2 | 0xF3 | 0x26 | 0x2E | 0x36 | 0x3E | 0x64 | 0x65 | 0x40..=0x4F) {
        i += 1;
    }
    let Some(&op) = code.get(i) else { return };
    let key = if op == 0x0F { 256 + *code.get(i + 1).unwrap_or(&0) as usize } else { op as usize };
    unsafe { UNSUPPORTED[key] = UNSUPPORTED[key].saturating_add(1) }
}
/// inline tlb lookups in generated code (set false to call the helpers for every access)
static mut INLINE_TLB_OFF: bool = false;
pub static mut STAT_RUN: u32 = 0;
/// instructions retired inside compiled blocks (wraps)
pub static mut STAT_JIT_INSNS: u32 = 0;
pub static mut STAT_INVALIDATED: u32 = 0;

pub unsafe fn set_threshold(t: u32) { THRESHOLD = t }
pub unsafe fn set_disable_mask(m: u32) { DISABLE_MASK = m }
pub unsafe fn threshold() -> u32 { THRESHOLD }
pub unsafe fn set_inline_tlb_off(v: bool) { INLINE_TLB_OFF = v }

#[allow(static_mut_refs)]
unsafe fn state() -> &'static mut State {
    if STATE.is_none() {
        STATE = Some(State {
            blocks: HashMap::default(),
            by_index: HashMap::default(),
            page_blocks: HashMap::default(),
            slots: vec![SLOT_EMPTY; SLOTS],
            zombies: HashSet::new(),
            rmw: HashSet::new(),
            invalidations: HashMap::default(),
            pending_seeds: HashMap::default(),
        });
    }
    STATE.as_mut().unwrap()
}

/// Called whenever the 64-bit tlb is flushed: the virtual to physical mapping of blocks has to be
/// revalidated
pub unsafe fn tlb_flushed() { bump_epochs() }

/// MOV CR3: the user epoch steps, the supervisor one when supervisor code went through a
/// non-global translation
pub unsafe fn tlb_flushed_nonglobal() {
    bump_epoch(1);
    if KERNEL_NONGLOBAL {
        INTERP_WHY[23] = INTERP_WHY[23].wrapping_add(1);
        bump_epoch(0);
        KERNEL_NONGLOBAL = false;
    }
}

/// another core's state was loaded: the next instruction may be a block start
pub unsafe fn core_switched() { bump_epochs(); CHECK = true }

// ---------------------------------------------------------------------------------------------
// helpers called from the generated code

/// the source operand of an SseLane instruction (stored by the module before it calls j64_alu)
static mut SSE_SRC: [u64; 2] = [0; 2];

/// dword lane operations on xmm register `x` with SSE_SRC (Insn::SseLane)
unsafe fn sse_lane(op: i32, x: u8, imm: u8) {
    if op >= 20 {
        // SHA-NI: 20..25 are 0F 38 C8..CD (sha256rnds2 with xmm0), 26 is sha1rnds4 (0F 3A CC). A sha256 of a
        // megabyte is 100,000 of these: as Insn::Interp each stored and reloaded the block's registers and went
        // through the interpreter's decoder
        let d = crate::cpu::global_pointers::reg_xmm.offset(x as isize) as *mut u32;
        let dst: [u32; 4] = [*d, *d.add(1), *d.add(2), *d.add(3)];
        let s: [u32; 4] = [SSE_SRC[0] as u32, (SSE_SRC[0] >> 32) as u32, SSE_SRC[1] as u32, (SSE_SRC[1] >> 32) as u32];
        let r = if op == 26 {
            crate::cpu::sse_0f38::sha(0x1CC, dst, s, [0; 4], imm as i32)
        }
        else {
            let x0 = crate::cpu::global_pointers::reg_xmm as *const u32;
            crate::cpu::sse_0f38::sha(0xC8 + (op - 20) as u32, dst, s, [*x0, *x0.add(1), *x0.add(2), *x0.add(3)], 0)
        };
        for i in 0..4 {
            *d.add(i) = r[i];
        }
        return;
    }
    if op >= 6 {
        // whole register operations
        let p = crate::cpu::global_pointers::reg_xmm.offset(x as isize) as *mut u128;
        let d = p.read_unaligned();
        let s = SSE_SRC[0] as u128 | (SSE_SRC[1] as u128) << 64;
        let lanes = |f: &dyn Fn(u64) -> u64| f(d as u64) as u128 | (f((d >> 64) as u64) as u128) << 64;
        let r: u128 = match op {
            6 => if imm > 63 { 0 } else { lanes(&|v| v >> imm) },
            7 => if imm > 63 { 0 } else { lanes(&|v| v << imm) },
            8 => if imm > 15 { 0 } else { d >> (imm as u32 * 8) },
            9 => if imm > 15 { 0 } else { d << (imm as u32 * 8) },
            10 => {
                let db = d.to_le_bytes();
                let sb = s.to_le_bytes();
                let mut r = [0u8; 16];
                for i in 0..16 {
                    r[i] = if sb[i] & 0x80 != 0 { 0 } else { db[(sb[i] & 15) as usize] };
                }
                u128::from_le_bytes(r)
            },
            12 => {
                let mut r = 0u128;
                for i in 0..4 {
                    r |= (((d >> (32 * i)) as u32).wrapping_sub((s >> (32 * i)) as u32) as u128) << (32 * i);
                }
                r
            },
            // punpckhqdq
            15 => (d >> 64) | (s >> 64) << 64,
            // pcmpgtd
            16 => {
                let mut r = 0u128;
                for i in 0..4 {
                    if ((d >> (32 * i)) as u32 as i32) > ((s >> (32 * i)) as u32 as i32) {
                        r |= 0xFFFF_FFFFu128 << (32 * i);
                    }
                }
                r
            },
            13 => (d as u64).wrapping_add(s as u64) as u128 | (((d >> 64) as u64).wrapping_add((s >> 64) as u64) as u128) << 64,
            14 => (d as u64).wrapping_sub(s as u64) as u128 | (((d >> 64) as u64).wrapping_sub((s >> 64) as u64) as u128) << 64,
            _ => {
                // palignr: (dst:src) >> imm bytes
                let sh = imm as u32 * 8;
                if sh >= 256 { 0 } else if sh >= 128 { d >> (sh - 128) } else if sh == 0 { s } else { s >> sh | d << (128 - sh) }
            },
        };
        p.write_unaligned(r);
        return;
    }
    let d = crate::cpu::global_pointers::reg_xmm.offset(x as isize) as *mut u32;
    let dst: [u32; 4] = [*d, *d.add(1), *d.add(2), *d.add(3)];
    let s: [u32; 4] = [SSE_SRC[0] as u32, (SSE_SRC[0] >> 32) as u32, SSE_SRC[1] as u32, (SSE_SRC[1] >> 32) as u32];
    let r: [u32; 4] = match op {
        0 => [dst[0].wrapping_add(s[0]), dst[1].wrapping_add(s[1]), dst[2].wrapping_add(s[2]), dst[3].wrapping_add(s[3])],
        1 => if imm > 31 { [0; 4] } else { dst.map(|v| v << imm) },
        2 => if imm > 31 { [0; 4] } else { dst.map(|v| v >> imm) },
        3 => [s[(imm & 3) as usize], s[(imm >> 2 & 3) as usize], s[(imm >> 4 & 3) as usize], s[(imm >> 6 & 3) as usize]],
        4 => [dst[0], s[0], dst[1], s[1]],
        _ => [dst[(imm & 3) as usize], dst[(imm >> 2 & 3) as usize], s[(imm >> 4 & 3) as usize], s[(imm >> 6 & 3) as usize]],
    };
    for i in 0..4 {
        *d.add(i) = r[i];
    }
}

#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_alu(op: i32, a: i64, b: i64, bits: i32) -> i64 {
    INTERP_WHY[16] = INTERP_WHY[16].wrapping_add(1);
    ALU_OPS[op as usize & 63] = ALU_OPS[op as usize & 63].wrapping_add(1);
    if op >= 40 {
        sse_lane(op - 40, a as u8, (a >> 8) as u8);
        return 0;
    }
    if op == 36 || op == 37 {
        // shld / shrd: the count in the second byte of `bits`
        return long_mode::jit_shxd(op == 36, a as u64, b as u64, bits as u32 & 0xFF, bits as u32 >> 8) as i64;
    }
    let bits = bits as u32;
    long_mode::jit_alu(op as u8, a as u64, b as u64, bits) as i64
}

/// Whether compiled code does the x87 instructions of X87_FORMS itself (else the interpreter does them)
pub static mut X87_JIT: bool = true;
/// j64_x87's operation that pops the FPU stack (after a store that pops)
const X87_POP: u16 = 0xFFFF;

/// The x87 forms with a memory operand that compiled code does (opcode << 3 | ModRM.reg): the operand's size,
/// whether it is a store, whether the store pops
fn x87_form(op: u16) -> Option<(u32, bool, bool)> {
    Some(match (op >> 3, op & 7) {
        // fadd fmul fcom fcomp fsub fsubr fdiv fdivr with m32 / m64
        (0xD8, _) => (32, false, false),
        (0xDC, _) => (64, false, false),
        // fld m32 / m64, fild m32 / m16 / m64
        (0xD9, 0) | (0xDB, 0) => (32, false, false),
        (0xDD, 0) | (0xDF, 5) => (64, false, false),
        (0xDF, 0) => (16, false, false),
        // fst / fstp m32, fist / fistp m32, fst / fstp m64, fist / fistp m16, fistp m64
        (0xD9, 2) | (0xDB, 2) => (32, true, false),
        (0xD9, 3) | (0xDB, 3) => (32, true, true),
        (0xDD, 2) => (64, true, false),
        (0xDD, 3) | (0xDF, 7) => (64, true, true),
        (0xDF, 2) => (16, true, false),
        (0xDF, 3) => (16, true, true),
        _ => return None,
    })
}

/// An x87 instruction of X87_FORMS on its memory operand's value (as the interpreter's handlers in fpu.rs, without
/// the memory access, which the compiled code does): a load or an operation gets the value `v`; a store returns the
/// value to write (its pop is X87_POP, after the write)
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_x87(op: i32, v: i64, _unused: i64, _bits: i32) -> i64 {
    use crate::cpu::fpu::*;
    use crate::softfloat::F80;
    let op = op as u16;
    if op == X87_POP {
        fpu_pop();
        return 0;
    }
    let m32 = |v: i64| {
        F80::clear_exception_flags();
        let x = F80::of_f32(v as i32);
        *crate::cpu::global_pointers::fpu_status_word |= F80::get_exception_flags() as u16;
        x
    };
    let m64 = |v: i64| {
        F80::clear_exception_flags();
        let x = F80::of_f64(v as u64);
        *crate::cpu::global_pointers::fpu_status_word |= F80::get_exception_flags() as u16;
        x
    };
    match (op >> 3, op & 7) {
        (0xD8, r) | (0xDC, r) => {
            let x = if op >> 3 == 0xD8 { m32(v) } else { m64(v) };
            match r {
                0 => fpu_fadd(0, x),
                1 => fpu_fmul(0, x),
                2 => fpu_fcom(x),
                3 => fpu_fcomp(x),
                4 => fpu_fsub(0, x),
                5 => fpu_fsubr(0, x),
                6 => fpu_fdiv(0, x),
                _ => fpu_fdivr(0, x),
            }
        },
        (0xD9, 0) => fpu_push(m32(v)),
        (0xDD, 0) => fpu_push(m64(v)),
        (0xDB, 0) => fpu_push(F80::of_i32(v as i32)),
        (0xDF, 0) => fpu_push(F80::of_i32(v as i16 as i32)),
        (0xDF, 5) => fpu_push(F80::of_i64(v)),
        (0xD9, 2) | (0xD9, 3) => {
            F80::clear_exception_flags();
            let x = fpu_get_st0().to_f32();
            *crate::cpu::global_pointers::fpu_status_word |= F80::get_exception_flags() as u16;
            return x as u32 as i64;
        },
        (0xDD, 2) | (0xDD, 3) => return fpu_get_st0().to_f64() as i64,
        (0xDB, 2) | (0xDB, 3) => return fpu_convert_to_i32(fpu_get_st0()) as u32 as i64,
        (0xDF, 2) | (0xDF, 3) => return fpu_convert_to_i16(fpu_get_st0()) as u16 as i64,
        (0xDF, 7) => return fpu_convert_to_i64(fpu_get_st0()),
        _ => {},
    }
    0
}

#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_read(addr: i64, bits: i32) -> i64 {
    crate::cpu::long_mem::count_slow_access(addr as u64, bits as u32, false, *cpl == 3);
    match mem_read(addr as u64, bits as u32) {
        Ok(v) => v as i64,
        Err(()) => {
            FLAGS[FAULT] = 1;
            0
        },
    }
}

#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_write(addr: i64, v: i64, bits: i32) {
    if UNDO_ON {
        if let Ok(old) = mem_read(addr as u64, bits as u32) {
            #[allow(static_mut_refs)]
            UNDO.push((addr as u64, bits as u32, old));
        }
    }
    crate::cpu::long_mem::count_slow_access(addr as u64, bits as u32, true, *cpl == 3);
    if mem_write(addr as u64, bits as u32, v as u64).is_err() {
        FLAGS[FAULT] = 1;
    }
}

// ---------------------------------------------------------------------------------------------
// step profile: which instructions compiled code leaves to the interpreter (off by default)

static mut STEP_PROFILE_ON: bool = false;
static mut STEP_COUNTS: Vec<(u32, u32)> = Vec::new();
static mut INTERP_COUNTS: Vec<(u32, u32)> = Vec::new();
static mut INTERP_BYTES: Vec<u64> = Vec::new();
/// the instructions the interpreter ran from inside a compiled block (Insn::Interp)
static mut INBLOCK_COUNTS: Vec<(u32, u32)> = Vec::new();
static mut STEP_SAMPLE: u64 = 0;

/// the key of an instruction: opcode map (0 one byte, 1 0F, 2 0F38, 3 0F3A), opcode, ModRM.reg of
/// the groups and the mandatory prefix (0 none, 1 66, 2 F3, 3 F2)
unsafe fn step_profile_record() {
    step_profile_record_in(0)
}

/// which: 0 an instruction interpreted outside of compiled code, 1 the instruction a block ended at, 2 an
/// instruction the interpreter ran from inside a block
unsafe fn step_profile_record_in(which: u8) {
    let rip = rip();
    let Some(phys) = probe_fetch(rip, *cpl == 3) else { return };
    let mut bytes = 0u64;
    for k in 0..8u32 {
        if (phys & 0xFFF) + k >= 0x1000 { break }
        bytes |= (*crate::cpu::memory::mem8.offset((phys + k) as isize) as u64) << (8 * k);
    }
    let (mut i, mut prefix, mut rex) = (0, 0u32, 0u8);
    let byte = |i: u32| if i < 8 { (bytes >> (8 * i)) as u8 } else { 0 };
    while i < 7 {
        match byte(i) {
            0x66 => prefix = prefix.max(1),
            0xF3 => prefix = 2,
            0xF2 => prefix = 3,
            0x2E | 0x36 | 0x3E | 0x26 | 0x64 | 0x65 | 0x67 | 0xF0 => {},
            0x40..=0x4F => rex = byte(i),
            _ => break,
        }
        i += 1;
    }
    let (mut map, mut op) = (0u32, byte(i) as u32);
    if op == 0x0F {
        i += 1;
        op = byte(i) as u32;
        map = 1;
        if op == 0x38 || op == 0x3A {
            map = if op == 0x38 { 2 } else { 3 };
            i += 1;
            op = byte(i) as u32;
        }
    }
    let _ = rex;
    let reg = if matches!((map, op), (0, 0x80..=0x83) | (0, 0xC0 | 0xC1 | 0xD0..=0xD3 | 0xF6 | 0xF7 | 0xFE | 0xFF) | (1, 0xBA | 0xAE | 0x01 | 0x00 | 0xC7 | 0x18 | 0x71..=0x73))
    {
        (byte(i + 1) >> 3 & 7) as u32
    }
    else {
        0
    };
    // (0F 01 with a register form: swapgs, rdtscp, stac, clac, ... are told apart by the whole ModRM byte)
    let form = if (map, op) == (1, 0x01) && byte(i + 1) >= 0xC0 { 0x8000 | (byte(i + 1) as u32 & 7) << 12 } else { 0 };
    let key = map << 24 | prefix << 20 | reg << 16 | form | op;
    STEP_SAMPLE = rip;
    #[allow(static_mut_refs)]
    {
        let second = which == 1;
        let v = match which { 0 => &mut STEP_COUNTS, 1 => &mut INTERP_COUNTS, _ => &mut INBLOCK_COUNTS };
        for e in v.iter_mut() {
            if e.0 == key {
                e.1 += 1;
                return;
            }
        }
        v.push((key, 1));
        if second { INTERP_BYTES.push(bytes) }
    }
}

#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn step_profile_enable(on: i32) { STEP_PROFILE_ON = on != 0 }
#[cfg_attr(feature = "x86_64", no_mangle)]
#[allow(static_mut_refs)]
pub unsafe fn step_profile_len() -> i32 { STEP_COUNTS.len() as i32 }
#[cfg_attr(feature = "x86_64", no_mangle)]
#[allow(static_mut_refs)]
pub unsafe fn interp_profile_len() -> i32 { INTERP_COUNTS.len() as i32 }
#[cfg_attr(feature = "x86_64", no_mangle)]
#[allow(static_mut_refs)]
pub unsafe fn interp_profile_key(i: i32) -> i32 { INTERP_COUNTS.get(i as usize).map_or(0, |e| e.0 as i32) }
#[cfg_attr(feature = "x86_64", no_mangle)]
#[allow(static_mut_refs)]
pub unsafe fn interp_profile_bytes(i: i32, hi: i32) -> i32 { INTERP_BYTES.get(i as usize).map_or(0, |b| if hi != 0 { (*b >> 32) as i32 } else { *b as i32 }) }
#[cfg_attr(feature = "x86_64", no_mangle)]
#[allow(static_mut_refs)]
pub unsafe fn interp_profile_count(i: i32) -> i32 { INTERP_COUNTS.get(i as usize).map_or(0, |e| e.1 as i32) }
#[cfg_attr(feature = "x86_64", no_mangle)]
#[allow(static_mut_refs)]
pub unsafe fn step_profile_key(i: i32) -> i32 { STEP_COUNTS.get(i as usize).map_or(0, |e| e.0 as i32) }
#[cfg_attr(feature = "x86_64", no_mangle)]
#[allow(static_mut_refs)]
pub unsafe fn step_profile_count(i: i32) -> i32 { STEP_COUNTS.get(i as usize).map_or(0, |e| e.1 as i32) }
#[cfg_attr(feature = "x86_64", no_mangle)]
#[allow(static_mut_refs)]
pub unsafe fn inblock_profile_len() -> i32 { INBLOCK_COUNTS.len() as i32 }
#[cfg_attr(feature = "x86_64", no_mangle)]
#[allow(static_mut_refs)]
pub unsafe fn inblock_profile_key(i: i32) -> i32 { INBLOCK_COUNTS.get(i as usize).map_or(0, |e| e.0 as i32) }
#[cfg_attr(feature = "x86_64", no_mangle)]
#[allow(static_mut_refs)]
pub unsafe fn inblock_profile_count(i: i32) -> i32 { INBLOCK_COUNTS.get(i as usize).map_or(0, |e| e.1 as i32) }
#[cfg_attr(feature = "x86_64", no_mangle)]
#[allow(static_mut_refs)]
pub unsafe fn step_profile_reset() { STEP_COUNTS.clear() }

/// Runs the one instruction at rip in the interpreter (an Insn::Interp of a block) and tells
/// whether the block has to be left: 1 when rip is not `next` (exception, jump, mode switch), when
/// interrupts were just enabled, the cpu halted or the mode changed.
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_interp1(next: i64, _unused: i32) -> i32 {
    INTERP_WHY[17] = INTERP_WHY[17].wrapping_add(1);
    RMW_HIT = true;
    if STEP_PROFILE_ON {
        step_profile_record_in(2);
    }
    // the block counts this instruction itself
    let counter = *instruction_counter;
    long_mode::step64();
    *instruction_counter = counter;
    if *flags_changed != 0 {
        j64_materialize_flags();
    }
    let stay = rip() == next as u64 && !interrupt_shadow && !*in_hlt && *is_64 && *flags & FLAG_TRAP == 0
        && !super::smp::YIELD && FLAGS[SMC] == 0 && FLAGS[FAULT] == 0 && !super::cpu::IRQ_CHECK;
    !stay as i32
}

#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_set_rip(target: i64, _unused: i32) {
    if long_mode::jit_set_rip(target as u64).is_err() {
        FLAGS[FAULT] = 1;
    }
}

/// Computes the flags of an add (kind 0), logic operation (kind 1) or sub / cmp (kind 2) from the
/// operands and the result (all masked to `bits`)
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_flags(kind_bits: i32, a: i64, b: i64, r: i64) {
    INTERP_WHY[18] = INTERP_WHY[18].wrapping_add(1);
    let bits = (kind_bits & 0xFF) as u32;
    let keep_cf = kind_bits >> 16 & 1 != 0;
    let kind = kind_bits >> 8 & 0xFF;
    let (a, b, r) = (a as u64, b as u64, r as u64);
    if keep_cf {
        let old_cf = *flags & FLAG_CARRY != 0;
        j64_flags(kind << 8 | bits as i32, a as i64, b as i64, r as i64);
        *flags = *flags & !FLAG_CARRY | if old_cf { FLAG_CARRY } else { 0 };
        return;
    }
    let msb = bits - 1;
    if kind == 3 {
        // carry flag only
        *flags = *flags & !FLAG_CARRY | (r as i32 & 1) * FLAG_CARRY;
        *flags_changed = 0;
        return;
    }
    let (cf, of) = match kind {
        0 => (r < a, ((a ^ r) & (b ^ r)) >> msb & 1 != 0),
        1 => (false, false),
        _ => (a < b, ((a ^ b) & (a ^ r)) >> msb & 1 != 0),
    };
    let af = kind != 1 && (a ^ b ^ r) & 0x10 != 0;
    long_mode::jit_set_flags(cf, af, of, r, bits);
}

/// string instructions that are not compiled inline (rep prefix, compares)
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_str(code: i32, info: i32) {
    RMW_HIT = true;
    let opcode = (code & 0xFF) as u8;
    let rep = (code >> 8 & 0xFF) as u8;
    let asz32 = code >> 16 & 1 != 0;
    let bits = (info & 0xFF) as u32;
    let seg = (info >> 8) - 1;
    if long_mode::jit_string_op(opcode, rep, bits, asz32, seg).is_err() {
        FLAGS[FAULT] = 1;
    }
}

/// flags computed lazily by 16/32 bit code may still be pending when 64-bit code is entered
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_materialize_flags() {
    INTERP_WHY[19] = INTERP_WHY[19].wrapping_add(1);
    let f = get_eflags();
    *flags = f;
    *flags_changed = 0;
}

// ---------------------------------------------------------------------------------------------
// decoder

#[derive(Clone, Copy)]
struct Ea {
    base: u8,
    index: u8,
    scale: u8,
    disp: i64,
    seg: i32,
    asz32: bool,
    rip_rel: bool,
}

#[derive(Clone, Copy)]
enum Opd {
    Reg(u8, bool),
    Mem(Ea),
    Imm(u64),
}

#[derive(Clone, Copy)]
enum Count {
    Imm(u8),
    /// the count is in cl
    Cl,
}

#[derive(Clone, Copy)]
enum Insn {
    Alu { op: u8, bits: u32, dst: Opd, src: Opd },
    Test { bits: u32, a: Opd, b: Opd },
    Mov { bits: u32, dst: Opd, src: Opd },
    MovExt { dbits: u32, sbits: u32, signed: bool, dst: u8, src: Opd },
    Lea { bits: u32, dst: u8, ea: Ea },
    Push { bits: u32, src: Opd },
    Pop { bits: u32, dst: u8 },
    IncDec { dec: bool, bits: u32, dst: Opd },
    Shift { op: u8, bits: u32, dst: Opd, count: Count },
    Setcc { cc: u8, dst: Opd },
    Cmov { cc: u8, bits: u32, dst: u8, src: Opd },
    Jcc { cc: u8, target: u64 },
    Jmp { target: u64 },
    Call { target: u64 },
    Ret { adj: u64 },
    Leave { bits: u32 },
    Nop,
    /// bt (0), bts (1), btr (2), btc (3)
    Bt { op: u8, bits: u32, dst: Opd, idx: Opd },
    /// movs, cmps, stos, lods, scas (with or without rep)
    Str { opcode: u8, rep: u8, bits: u32, asz32: bool, seg: i32 },
    Neg { bits: u32, dst: Opd },
    Not { bits: u32, dst: Opd },
    Bswap { bits: u32, reg: u8 },
    /// imul (op 24), tzcnt (31), lzcnt (32), popcnt (33): dst <- op(a, b) with the flags, in the helper
    Imul { op: u8, bits: u32, dst: u8, a: Opd, b: Opd },
    /// shld / shrd by an immediate that is not zero
    Shxd { left: bool, bits: u32, dst: Opd, src: u8, count: u8 },
    /// swapgs at CPL 0
    Swapgs,
    CallInd { src: Opd },
    JmpInd { src: Opd },
    Xchg { bits: u32, a: Opd, b: Opd },
    /// cbw / cwde / cdqe (0x98) and cwd / cdq / cqo (0x99)
    Sext { opcode: u8, bits: u32 },
    /// mul (4), imul (5), div (6), idiv (7) with the accumulator (and rdx)
    MulDiv { op: u8, bits: u32, src: Opd },
    /// an x87 instruction with a memory operand of `bits` (X87_FORMS): opcode << 3 | ModRM.reg
    X87 { op: u16, bits: u32, mem: Opd },
    Cmpxchg { bits: u32, dst: Opd, src: u8, src_rex: bool },
    Xadd { bits: u32, dst: Opd, src: u8, src_rex: bool },
    Rdtsc,
    /// rdtscp: rdtsc, and IA32_TSC_AUX in ecx
    Rdtscp,
    /// cli (false) and sti (true) at CPL 0: sti ends the block, with the interrupt shadow set
    IfFlag { set: bool },
    /// pushfq (the flags in memory, when no lazy flags of the interpreter are pending)
    Pushf,
    /// 128 bit moves between an xmm register and an xmm register or memory (the alignment is checked for the aligned forms)
    SseMov { load: bool, aligned: bool, x: u8, rm: Opd },
    /// pxor / por / pand / pandn and the xorps family: 0 xor, 1 or, 2 and, 3 andn
    SseLogic { op: u8, x: u8, rm: Opd },
    /// movd / movq between an xmm register and a general register or memory
    SseMovd { to_xmm: bool, bits: u32, x: u8, rm: Opd },
    /// movq xmm <- xmm / m64 (zero extending) and movq xmm / m64 <- xmm
    SseMovq { load: bool, x: u8, rm: Opd },
    SsePunpcklqdq { x: u8, rm: Opd },
    /// dword lane operations: 0 paddd, 1 pslld imm, 2 psrld imm, 3 pshufd, 4 punpckldq, 5 shufps
    SseLane { op: u8, x: u8, rm: Opd, imm: u8 },
    /// an instruction the jit cannot compile: the interpreter runs just this one from inside the block
    Interp,
}

fn is_sse(i: &Insn) -> bool {
    matches!(i, Insn::SseMov { .. } | Insn::SseLogic { .. } | Insn::SseMovd { .. } | Insn::SseMovq { .. } | Insn::SsePunpcklqdq { .. } | Insn::SseLane { .. })
}

struct Cursor<'a> {
    code: &'a [u8],
    pos: usize,
}

fn kind(i: &Insn) -> u32 {
    match i {
        Insn::Alu { .. } => 0,
        Insn::Test { .. } => 1,
        Insn::Mov { .. } => 2,
        Insn::MovExt { .. } => 3,
        Insn::Lea { .. } => 4,
        Insn::Push { .. } => 5,
        Insn::Pop { .. } => 6,
        Insn::IncDec { .. } => 7,
        Insn::Shift { .. } | Insn::Shxd { .. } => 8,
        Insn::Setcc { .. } => 9,
        Insn::Cmov { .. } => 10,
        Insn::Jcc { .. } => 11,
        Insn::Jmp { .. } => 12,
        Insn::Call { .. } => 13,
        Insn::Ret { .. } => 14,
        Insn::Leave { .. } => 15,
        Insn::Nop => 16,
        Insn::Bt { .. } => 17,
        Insn::Str { .. } => 18,
        Insn::Neg { .. } | Insn::Not { .. } | Insn::Bswap { .. } => 19,
        Insn::Imul { .. } | Insn::MulDiv { .. } | Insn::X87 { .. } => 20,
        Insn::Cmpxchg { .. } | Insn::Xadd { .. } | Insn::Rdtsc | Insn::Rdtscp | Insn::IfFlag { .. } | Insn::Pushf | Insn::Swapgs => 22,
        Insn::SseMov { .. } | Insn::SseLogic { .. } | Insn::SseMovd { .. } | Insn::SseMovq { .. } | Insn::SsePunpcklqdq { .. } | Insn::SseLane { .. } => 23,
        Insn::CallInd { .. } | Insn::JmpInd { .. } => 21,
        Insn::Xchg { .. } => 22,
        Insn::Sext { .. } => 23,
        Insn::Interp => 24,
    }
}

impl<'a> Cursor<'a> {
    fn u8(&mut self) -> Option<u8> {
        let b = *self.code.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }
    fn u16(&mut self) -> Option<u64> { Some(self.u8()? as u64 | (self.u8()? as u64) << 8) }
    fn u32(&mut self) -> Option<u64> { Some(self.u16()? | self.u16()? << 16) }
    fn u64(&mut self) -> Option<u64> { Some(self.u32()? | self.u32()? << 32) }
    fn i8(&mut self) -> Option<i64> { Some(self.u8()? as i8 as i64) }
    fn i32(&mut self) -> Option<i64> { Some(self.u32()? as u32 as i32 as i64) }
}

fn sign_extend(v: u64, bits: u32) -> u64 {
    if bits == 64 { v } else { ((v << (64 - bits)) as i64 >> (64 - bits)) as u64 }
}

#[derive(Clone, Copy)]
struct Pfx {
    rex: u8,
    has_rex: bool,
    osz16: bool,
    asz32: bool,
    seg: i32,
}

impl Pfx {
    fn w(&self) -> bool { self.rex & 8 != 0 }
    /// The operand size of stack operations: 64, or 16 with 66 (REX.W wins over 66)
    fn stack_size(&self) -> u32 { if self.osz16 && !self.w() { 16 } else { 64 } }
    fn r(&self) -> u8 { (self.rex >> 2 & 1) << 3 }
    fn x(&self) -> u8 { (self.rex >> 1 & 1) << 3 }
    fn b(&self) -> u8 { (self.rex & 1) << 3 }
    fn opsize(&self) -> u32 {
        if self.w() {
            64
        }
        else if self.osz16 {
            16
        }
        else {
            32
        }
    }
}

struct Modrm {
    reg: u8,
    rm: Opd,
}

fn modrm(c: &mut Cursor, p: &Pfx) -> Option<Modrm> {
    let m = c.u8()?;
    let md = m >> 6;
    let reg = (m >> 3 & 7) | p.r();
    let rm = m & 7;
    if md == 3 {
        return Some(Modrm { reg, rm: Opd::Reg(rm | p.b(), p.has_rex) });
    }
    let mut ea = Ea { base: NONE, index: NONE, scale: 0, disp: 0, seg: p.seg, asz32: p.asz32, rip_rel: false };
    if rm == 4 {
        let sib = c.u8()?;
        let index = (sib >> 3 & 7) | p.x();
        ea.scale = sib >> 6;
        if sib & 7 == 5 && md == 0 {
            ea.disp = c.i32()?;
        }
        else {
            ea.base = (sib & 7) | p.b();
        }
        if index != 4 {
            ea.index = index;
        }
    }
    else if rm == 5 && md == 0 {
        ea.disp = c.i32()?;
        ea.rip_rel = true;
    }
    else {
        ea.base = rm | p.b();
    }
    match md {
        1 => ea.disp = ea.disp.wrapping_add(c.i8()?),
        2 => ea.disp = ea.disp.wrapping_add(c.i32()?),
        _ => {},
    }
    Some(Modrm { reg, rm: Opd::Mem(ea) })
}

/// Decodes one instruction at `rip` (the code slice starts at the instruction). Returns the
/// instruction and its length, or None if it is not supported.
fn decode(code: &[u8], rip: u64) -> Option<(Insn, usize)> {
    let mut c = Cursor { code, pos: 0 };
    let mut p = Pfx { rex: 0, has_rex: false, osz16: false, asz32: false, seg: -1 };
    let mut rep = 0u8;
    let opcode = loop {
        let b = c.u8()?;
        match b {
            0x66 => p.osz16 = true,
            0x67 => p.asz32 = true,
            0xF0 => {
                // (a LOCKed instruction of a machine with several cores is atomic: the interpreter does it)
                if unsafe { crate::cpu::memory::ATOMIC_RMW } { return None }
            },
            0x64 => p.seg = FS,
            0x65 => p.seg = GS,
            0x26 | 0x2E | 0x36 | 0x3E => {},
            0x40..=0x4F => {
                p.rex = b;
                p.has_rex = true;
                break c.u8()?;
            },
            // rep prefixes change the meaning of many instructions: only string instructions
            // accept them (checked below)
            0xF2 | 0xF3 => rep = b,
            _ => break b,
        }
    };
    let osz = p.opsize();

    let insn = match opcode {
        0x00..=0x3F if opcode & 7 < 6 => {
            let op = opcode >> 3;
            match opcode & 7 {
                0 | 1 => {
                    let bits = if opcode & 1 == 0 { 8 } else { osz };
                    let m = modrm(&mut c, &p)?;
                    Insn::Alu { op, bits, dst: m.rm, src: Opd::Reg(m.reg, p.has_rex) }
                },
                2 | 3 => {
                    let bits = if opcode & 1 == 0 { 8 } else { osz };
                    let m = modrm(&mut c, &p)?;
                    Insn::Alu { op, bits, dst: Opd::Reg(m.reg, p.has_rex), src: m.rm }
                },
                4 => {
                    let b = c.u8()? as u64;
                    Insn::Alu { op, bits: 8, dst: Opd::Reg(0, true), src: Opd::Imm(b) }
                },
                _ => {
                    let b = if osz == 16 { c.u16()? } else { sign_extend(c.u32()?, 32) };
                    Insn::Alu { op, bits: osz, dst: Opd::Reg(0, true), src: Opd::Imm(b) }
                },
            }
        },
        0x50..=0x57 => Insn::Push {
            bits: p.stack_size(),
            src: Opd::Reg((opcode & 7) | p.b(), true),
        },
        0x58..=0x5F => Insn::Pop { bits: p.stack_size(), dst: (opcode & 7) | p.b() },
        0x63 => {
            let m = modrm(&mut c, &p)?;
            if !p.w() {
                return None;
            }
            Insn::MovExt { dbits: 64, sbits: 32, signed: true, dst: m.reg, src: m.rm }
        },
        0x68 => {
            let v = if p.osz16 { c.u16()? } else { sign_extend(c.u32()?, 32) };
            Insn::Push { bits: p.stack_size(), src: Opd::Imm(v) }
        },
        0x6A => {
            let v = c.i8()? as u64;
            Insn::Push { bits: p.stack_size(), src: Opd::Imm(v) }
        },
        0x70..=0x7F => {
            let d = c.i8()?;
            let target = rip.wrapping_add(c.pos as u64).wrapping_add(d as u64);
            Insn::Jcc { cc: opcode & 0xF, target }
        },
        0x80 | 0x81 | 0x83 => {
            let bits = if opcode == 0x80 { 8 } else { osz };
            let m = modrm(&mut c, &p)?;
            let imm = match opcode {
                0x80 => c.u8()? as u64,
                0x81 => {
                    if osz == 16 { c.u16()? } else { sign_extend(c.u32()?, 32) }
                },
                _ => sign_extend(c.u8()? as u64, 8),
            };
            Insn::Alu { op: m.reg & 7, bits, dst: m.rm, src: Opd::Imm(imm) }
        },
        0x84 | 0x85 => {
            let bits = if opcode == 0x84 { 8 } else { osz };
            let m = modrm(&mut c, &p)?;
            Insn::Test { bits, a: m.rm, b: Opd::Reg(m.reg, p.has_rex) }
        },
        0x88 | 0x89 => {
            let bits = if opcode == 0x88 { 8 } else { osz };
            let m = modrm(&mut c, &p)?;
            Insn::Mov { bits, dst: m.rm, src: Opd::Reg(m.reg, p.has_rex) }
        },
        0x8A | 0x8B => {
            let bits = if opcode == 0x8A { 8 } else { osz };
            let m = modrm(&mut c, &p)?;
            Insn::Mov { bits, dst: Opd::Reg(m.reg, p.has_rex), src: m.rm }
        },
        0x8D => {
            let m = modrm(&mut c, &p)?;
            match m.rm {
                Opd::Mem(mut ea) => {
                    ea.seg = -1;
                    Insn::Lea { bits: osz, dst: m.reg, ea }
                },
                _ => return None,
            }
        },
        0x90 => {
            // pause on one core is a nop (with several cores the interpreter ends the slice)
            if rep == 0xF3 && !p.has_rex && unsafe { crate::cpu::apic::CORE_COUNT } <= 1 {
                return Some((Insn::Nop, c.pos));
            }
            if rep != 0 {
                return None;
            }
            if p.b() != 0 {
                // xchg r8, rax
                Insn::Xchg { bits: osz, a: Opd::Reg(0, true), b: Opd::Reg(8, true) }
            }
            else {
                Insn::Nop
            }
        },
        0x91..=0x97 => Insn::Xchg { bits: osz, a: Opd::Reg(0, true), b: Opd::Reg((opcode & 7) | p.b(), true) },
        0x86 | 0x87 => {
            let bits = if opcode == 0x86 { 8 } else { osz };
            let m = modrm(&mut c, &p)?;
            if unsafe { crate::cpu::memory::ATOMIC_RMW } && matches!(m.rm, Opd::Mem(_)) { return None }
            Insn::Xchg { bits, a: m.rm, b: Opd::Reg(m.reg, p.has_rex) }
        },
        0x98 | 0x99 => Insn::Sext { opcode, bits: osz },
        0x69 | 0x6B => {
            let m = modrm(&mut c, &p)?;
            let imm = if opcode == 0x6B {
                sign_extend(c.u8()? as u64, 8)
            }
            else if osz == 16 {
                c.u16()?
            }
            else {
                sign_extend(c.u32()?, 32)
            };
            Insn::Imul { op: 24, bits: osz, dst: m.reg, a: m.rm, b: Opd::Imm(imm) }
        },
        0xA4 | 0xA5 | 0xAA | 0xAB | 0xAC | 0xAD | 0xA6 | 0xA7 | 0xAE | 0xAF => {
            let bits = if opcode & 1 == 0 { 8 } else { osz };
            Insn::Str { opcode, rep, bits, asz32: p.asz32, seg: p.seg }
        },
        0xD8..=0xDF if rep == 0 && unsafe { X87_JIT } => {
            let m = modrm(&mut c, &p)?;
            let op = (opcode as u16) << 3 | (m.reg & 7) as u16;
            let bits = x87_form(op)?.0;
            if !matches!(m.rm, Opd::Mem(_)) {
                return None;
            }
            Insn::X87 { op, bits, mem: m.rm }
        },
        0xF6 | 0xF7 => {
            let bits = if opcode == 0xF6 { 8 } else { osz };
            let m = modrm(&mut c, &p)?;
            match m.reg & 7 {
                0 | 1 => {
                    let imm = match bits {
                        8 => c.u8()? as u64,
                        16 => c.u16()?,
                        _ => sign_extend(c.u32()?, 32),
                    };
                    Insn::Test { bits, a: m.rm, b: Opd::Imm(imm) }
                },
                2 => Insn::Not { bits, dst: m.rm },
                3 => Insn::Neg { bits, dst: m.rm },
                op => Insn::MulDiv { op, bits, src: m.rm },
            }
        },
        0xA8 => {
            let b = c.u8()? as u64;
            Insn::Test { bits: 8, a: Opd::Reg(0, true), b: Opd::Imm(b) }
        },
        0xA9 => {
            let b = if osz == 16 { c.u16()? } else { sign_extend(c.u32()?, 32) };
            Insn::Test { bits: osz, a: Opd::Reg(0, true), b: Opd::Imm(b) }
        },
        0xB0..=0xB7 => {
            let v = c.u8()? as u64;
            Insn::Mov { bits: 8, dst: Opd::Reg((opcode & 7) | p.b(), p.has_rex), src: Opd::Imm(v) }
        },
        0xB8..=0xBF => {
            let v = match osz {
                64 => c.u64()?,
                16 => c.u16()?,
                _ => c.u32()?,
            };
            Insn::Mov { bits: osz, dst: Opd::Reg((opcode & 7) | p.b(), true), src: Opd::Imm(v) }
        },
        0xC0 | 0xC1 | 0xD0 | 0xD1 => {
            let bits = if opcode & 1 == 0 { 8 } else { osz };
            let m = modrm(&mut c, &p)?;
            let count = if opcode < 0xD0 { c.u8()? } else { 1 };
            // count 0 has special cases (no write, flags unchanged): leave it to the interpreter
            if count & if bits == 64 { 63 } else { 31 } == 0 {
                return None;
            }
            Insn::Shift { op: m.reg & 7, bits, dst: m.rm, count: Count::Imm(count) }
        },
        0xD2 | 0xD3 => {
            let bits = if opcode & 1 == 0 { 8 } else { osz };
            let m = modrm(&mut c, &p)?;
            Insn::Shift { op: m.reg & 7, bits, dst: m.rm, count: Count::Cl }
        },
        0xC2 | 0xC3 => {
            let adj = if opcode == 0xC2 { c.u16()? } else { 0 };
            Insn::Ret { adj }
        },
        0xC6 | 0xC7 => {
            let bits = if opcode == 0xC6 { 8 } else { osz };
            let m = modrm(&mut c, &p)?;
            if m.reg & 7 != 0 {
                return None;
            }
            let v = match bits {
                8 => c.u8()? as u64,
                16 => c.u16()?,
                _ => sign_extend(c.u32()?, 32),
            };
            Insn::Mov { bits, dst: m.rm, src: Opd::Imm(v) }
        },
        0xC9 => Insn::Leave { bits: p.stack_size() },
        0xFA | 0xFB if rep == 0 => Insn::IfFlag { set: opcode == 0xFB },
        0x9C if rep == 0 && !p.osz16 => Insn::Pushf,
        0xE8 => {
            let d = c.i32()?;
            let target = rip.wrapping_add(c.pos as u64).wrapping_add(d as u64);
            Insn::Call { target }
        },
        0xE9 => {
            let d = c.i32()?;
            let target = rip.wrapping_add(c.pos as u64).wrapping_add(d as u64);
            Insn::Jmp { target }
        },
        0xEB => {
            let d = c.i8()?;
            let target = rip.wrapping_add(c.pos as u64).wrapping_add(d as u64);
            Insn::Jmp { target }
        },
        0xFE | 0xFF => {
            let bits = if opcode == 0xFE { 8 } else { osz };
            let m = modrm(&mut c, &p)?;
            match m.reg & 7 {
                0 | 1 => Insn::IncDec { dec: m.reg & 7 == 1, bits, dst: m.rm },
                // call, jmp and push r/m (operand size 64, or 16 for push)
                2 if opcode == 0xFF => Insn::CallInd { src: m.rm },
                4 if opcode == 0xFF => Insn::JmpInd { src: m.rm },
                6 if opcode == 0xFF => Insn::Push { bits: p.stack_size(), src: m.rm },
                _ => return None,
            }
        },
        0x0F => {
            let op2 = c.u8()?;
            match op2 {
                // multi-byte nop and the hint nops (endbr64 is f3 0f 1e fa)
                0x1E | 0x1F => {
                    modrm(&mut c, &p)?;
                    Insn::Nop
                },
                0xAF => {
                    let m = modrm(&mut c, &p)?;
                    Insn::Imul { op: 24, bits: osz, dst: m.reg, a: Opd::Reg(m.reg, true), b: m.rm }
                },
                // tzcnt, lzcnt, popcnt
                0xBC | 0xBD | 0xB8 if rep == 0xF3 => {
                    let m = modrm(&mut c, &p)?;
                    let op = match op2 { 0xBC => 31, 0xBD => 32, _ => 33 };
                    Insn::Imul { op, bits: osz, dst: m.reg, a: Opd::Reg(m.reg, true), b: m.rm }
                },
                // shld / shrd r/m, r, imm8
                0xA4 | 0xAC if rep == 0 && osz != 16 => {
                    let m = modrm(&mut c, &p)?;
                    let count = c.u8()? & if osz == 64 { 63 } else { 31 };
                    if count == 0 {
                        return None;
                    }
                    Insn::Shxd { left: op2 == 0xA4, bits: osz, dst: m.rm, src: m.reg, count }
                },
                // swapgs (0F 01 F8), rdtscp (0F 01 F9)
                0x01 if rep == 0 && !p.osz16 => {
                    match c.u8()? {
                        0xF8 => Insn::Swapgs,
                        0xF9 => Insn::Rdtscp,
                        _ => return None,
                    }
                },
                // punpckhqdq, pcmpgtd
                0x6D | 0x66 if p.osz16 && rep == 0 => {
                    let m = modrm(&mut c, &p)?;
                    Insn::SseLane { op: if op2 == 0x6D { 15 } else { 16 }, x: m.reg, rm: m.rm, imm: 0 }
                },
                0xB0 | 0xB1 | 0xC0 | 0xC1 => {
                    let bits = if op2 & 1 == 0 { 8 } else { osz };
                    let m = modrm(&mut c, &p)?;
                    if op2 < 0xC0 {
                        Insn::Cmpxchg { bits, dst: m.rm, src: m.reg, src_rex: p.has_rex }
                    }
                    else {
                        Insn::Xadd { bits, dst: m.rm, src: m.reg, src_rex: p.has_rex }
                    }
                },
                0x31 => Insn::Rdtsc,
                0xAE => {
                    // lfence / mfence / sfence (the others are xsave and the like)
                    let m = modrm(&mut c, &p)?;
                    if !matches!(m.rm, Opd::Reg(..)) || !(5..=7).contains(&(m.reg & 7)) {
                        return None;
                    }
                    Insn::Nop
                },
                0x10 | 0x11 | 0x28 | 0x29 if rep == 0 => {
                    let m = modrm(&mut c, &p)?;
                    Insn::SseMov { load: op2 & 1 == 0, aligned: op2 >= 0x28, x: m.reg, rm: m.rm }
                },
                0x6F | 0x7F if p.osz16 && rep == 0 || rep == 0xF3 => {
                    let m = modrm(&mut c, &p)?;
                    Insn::SseMov { load: op2 == 0x6F, aligned: rep == 0, x: m.reg, rm: m.rm }
                },
                0x6E | 0x7E if p.osz16 && rep == 0 => {
                    let m = modrm(&mut c, &p)?;
                    Insn::SseMovd { to_xmm: op2 == 0x6E, bits: if p.w() { 64 } else { 32 }, x: m.reg, rm: m.rm }
                },
                0x7E if rep == 0xF3 => {
                    let m = modrm(&mut c, &p)?;
                    Insn::SseMovq { load: true, x: m.reg, rm: m.rm }
                },
                0xD6 if p.osz16 && rep == 0 => {
                    let m = modrm(&mut c, &p)?;
                    Insn::SseMovq { load: false, x: m.reg, rm: m.rm }
                },
                0xEF | 0xEB | 0xDB | 0xDF if p.osz16 && rep == 0 => {
                    let m = modrm(&mut c, &p)?;
                    let op = match op2 { 0xEF => 0, 0xEB => 1, 0xDB => 2, _ => 3 };
                    Insn::SseLogic { op, x: m.reg, rm: m.rm }
                },
                0x54..=0x57 if rep == 0 => {
                    let m = modrm(&mut c, &p)?;
                    let op = match op2 { 0x57 => 0, 0x56 => 1, 0x54 => 2, _ => 3 };
                    Insn::SseLogic { op, x: m.reg, rm: m.rm }
                },
                0x6C if p.osz16 && rep == 0 => {
                    let m = modrm(&mut c, &p)?;
                    Insn::SsePunpcklqdq { x: m.reg, rm: m.rm }
                },
                0xFE | 0x62 if p.osz16 && rep == 0 => {
                    let m = modrm(&mut c, &p)?;
                    Insn::SseLane { op: if op2 == 0xFE { 0 } else { 4 }, x: m.reg, rm: m.rm, imm: 0 }
                },
                0x70 if p.osz16 && rep == 0 => {
                    let m = modrm(&mut c, &p)?;
                    let imm = c.u8()?;
                    Insn::SseLane { op: 3, x: m.reg, rm: m.rm, imm }
                },
                0xC6 if !p.osz16 && rep == 0 => {
                    let m = modrm(&mut c, &p)?;
                    let imm = c.u8()?;
                    Insn::SseLane { op: 5, x: m.reg, rm: m.rm, imm }
                },
                0xFA | 0xD4 | 0xFB if p.osz16 && rep == 0 => {
                    let m = modrm(&mut c, &p)?;
                    Insn::SseLane { op: match op2 { 0xFA => 12, 0xD4 => 13, _ => 14 }, x: m.reg, rm: m.rm, imm: 0 }
                },
                0x73 if p.osz16 && rep == 0 => {
                    let m = modrm(&mut c, &p)?;
                    let imm = c.u8()?;
                    match (m.reg & 7, m.rm) {
                        (2, Opd::Reg(n, _)) => Insn::SseLane { op: 6, x: n, rm: m.rm, imm },
                        (6, Opd::Reg(n, _)) => Insn::SseLane { op: 7, x: n, rm: m.rm, imm },
                        (3, Opd::Reg(n, _)) => Insn::SseLane { op: 8, x: n, rm: m.rm, imm },
                        (7, Opd::Reg(n, _)) => Insn::SseLane { op: 9, x: n, rm: m.rm, imm },
                        _ => return None,
                    }
                },
                0x38 if p.osz16 && rep == 0 => {
                    if c.u8()? != 0x00 {
                        return None;
                    }
                    let m = modrm(&mut c, &p)?;
                    Insn::SseLane { op: 10, x: m.reg, rm: m.rm, imm: 0 }
                },
                0x3A if p.osz16 && rep == 0 => {
                    if c.u8()? != 0x0F {
                        return None;
                    }
                    let m = modrm(&mut c, &p)?;
                    let imm = c.u8()?;
                    Insn::SseLane { op: 11, x: m.reg, rm: m.rm, imm }
                },
                0x38 if !p.osz16 && rep == 0 => {
                    // sha1nexte, sha1msg1, sha1msg2, sha256rnds2, sha256msg1, sha256msg2
                    let b = c.u8()?;
                    if !(0xC8..=0xCD).contains(&b) {
                        return None;
                    }
                    let m = modrm(&mut c, &p)?;
                    Insn::SseLane { op: 20 + (b - 0xC8), x: m.reg, rm: m.rm, imm: 0 }
                },
                0x3A if !p.osz16 && rep == 0 => {
                    // sha1rnds4
                    if c.u8()? != 0xCC {
                        return None;
                    }
                    let m = modrm(&mut c, &p)?;
                    let imm = c.u8()?;
                    Insn::SseLane { op: 26, x: m.reg, rm: m.rm, imm }
                },
                0x72 if p.osz16 && rep == 0 => {
                    let m = modrm(&mut c, &p)?;
                    let imm = c.u8()?;
                    match (m.reg & 7, m.rm) {
                        (6, Opd::Reg(n, _)) => Insn::SseLane { op: 1, x: n, rm: m.rm, imm },
                        (2, Opd::Reg(n, _)) => Insn::SseLane { op: 2, x: n, rm: m.rm, imm },
                        _ => return None,
                    }
                },
                0xC8..=0xCF => {
                    if p.osz16 {
                        return None;
                    }
                    Insn::Bswap { bits: if p.w() { 64 } else { 32 }, reg: (op2 & 7) | p.b() }
                },
                0xA3 | 0xAB | 0xB3 | 0xBB => {
                    let m = modrm(&mut c, &p)?;
                    let op = match op2 {
                        0xA3 => 0,
                        0xAB => 1,
                        0xB3 => 2,
                        _ => 3,
                    };
                    Insn::Bt { op, bits: osz, dst: m.rm, idx: Opd::Reg(m.reg, true) }
                },
                0xBA => {
                    let m = modrm(&mut c, &p)?;
                    let imm = c.u8()? as u64;
                    if m.reg & 7 < 4 {
                        return None;
                    }
                    Insn::Bt { op: (m.reg & 7) - 4, bits: osz, dst: m.rm, idx: Opd::Imm(imm) }
                },
                0x40..=0x4F => {
                    let m = modrm(&mut c, &p)?;
                    Insn::Cmov { cc: op2 & 0xF, bits: osz, dst: m.reg, src: m.rm }
                },
                0x80..=0x8F => {
                    let d = c.i32()?;
                    let target = rip.wrapping_add(c.pos as u64).wrapping_add(d as u64);
                    Insn::Jcc { cc: op2 & 0xF, target }
                },
                0x90..=0x9F => {
                    let m = modrm(&mut c, &p)?;
                    Insn::Setcc { cc: op2 & 0xF, dst: m.rm }
                },
                0xB6 | 0xB7 | 0xBE | 0xBF => {
                    let sbits = if op2 & 1 == 0 { 8 } else { 16 };
                    let m = modrm(&mut c, &p)?;
                    Insn::MovExt { dbits: osz, sbits, signed: op2 >= 0xBE, dst: m.reg, src: m.rm }
                },
                _ => return None,
            }
        },
        _ => return None,
    };

    if rep != 0 && !matches!(insn, Insn::Str { .. } | Insn::Nop | Insn::Imul { op: 31..=33, .. }) && !is_sse(&insn) {
        return None;
    }
    let len = c.pos;
    // rip-relative operands are relative to the end of the instruction
    // (blocks are position independent: `rip_rel` operands keep this absolute address of the
    // compile time mapping; the generated code subtracts the block start and adds the address the
    // block is entered at)
    let end = rip.wrapping_add(len as u64);
    let fix = |o: Opd| match o {
        Opd::Mem(mut ea) if ea.rip_rel => {
            ea.disp = ea.disp.wrapping_add(end as i64);
            Opd::Mem(ea)
        },
        o => o,
    };
    let insn = match insn {
        Insn::Alu { op, bits, dst, src } => Insn::Alu { op, bits, dst: fix(dst), src: fix(src) },
        Insn::Test { bits, a, b } => Insn::Test { bits, a: fix(a), b: fix(b) },
        Insn::Mov { bits, dst, src } => Insn::Mov { bits, dst: fix(dst), src: fix(src) },
        Insn::MovExt { dbits, sbits, signed, dst, src } => Insn::MovExt { dbits, sbits, signed, dst, src: fix(src) },
        Insn::Lea { bits, dst, mut ea } => {
            if ea.rip_rel {
                ea.disp = ea.disp.wrapping_add(end as i64);
            }
            Insn::Lea { bits, dst, ea }
        },
        Insn::IncDec { dec, bits, dst } => Insn::IncDec { dec, bits, dst: fix(dst) },
        Insn::Shift { op, bits, dst, count } => Insn::Shift { op, bits, dst: fix(dst), count },
        Insn::Setcc { cc, dst } => Insn::Setcc { cc, dst: fix(dst) },
        Insn::Cmov { cc, bits, dst, src } => Insn::Cmov { cc, bits, dst, src: fix(src) },
        Insn::Bt { op, bits, dst, idx } => Insn::Bt { op, bits, dst: fix(dst), idx },
        Insn::Neg { bits, dst } => Insn::Neg { bits, dst: fix(dst) },
        Insn::Not { bits, dst } => Insn::Not { bits, dst: fix(dst) },
        Insn::Imul { op, bits, dst, a, b } => Insn::Imul { op, bits, dst, a: fix(a), b: fix(b) },
        Insn::Shxd { left, bits, dst, src, count } => Insn::Shxd { left, bits, dst: fix(dst), src, count },
        Insn::CallInd { src } => Insn::CallInd { src: fix(src) },
        Insn::JmpInd { src } => Insn::JmpInd { src: fix(src) },
        Insn::Xchg { bits, a, b } => Insn::Xchg { bits, a: fix(a), b: fix(b) },
        Insn::Push { bits, src } => Insn::Push { bits, src: fix(src) },
        Insn::MulDiv { op, bits, src } => Insn::MulDiv { op, bits, src: fix(src) },
        Insn::X87 { op, bits, mem } => Insn::X87 { op, bits, mem: fix(mem) },
        Insn::Cmpxchg { bits, dst, src, src_rex } => Insn::Cmpxchg { bits, dst: fix(dst), src, src_rex },
        Insn::Xadd { bits, dst, src, src_rex } => Insn::Xadd { bits, dst: fix(dst), src, src_rex },
        Insn::SseMov { load, aligned, x, rm } => Insn::SseMov { load, aligned, x, rm: fix(rm) },
        Insn::SseLogic { op, x, rm } => Insn::SseLogic { op, x, rm: fix(rm) },
        Insn::SseMovd { to_xmm, bits, x, rm } => Insn::SseMovd { to_xmm, bits, x, rm: fix(rm) },
        Insn::SseMovq { load, x, rm } => Insn::SseMovq { load, x, rm: fix(rm) },
        Insn::SsePunpcklqdq { x, rm } => Insn::SsePunpcklqdq { x, rm: fix(rm) },
        Insn::SseLane { op, x, rm, imm } => Insn::SseLane { op, x, rm: fix(rm), imm },
        i => i,
    };
    if unsafe { DISABLE_MASK } >> kind(&insn) & 1 != 0 {
        return None;
    }
    Some((insn, len))
}

// ---------------------------------------------------------------------------------------------
// flag liveness

fn has_mem(o: &Opd) -> bool { matches!(o, Opd::Mem(_)) }

struct FlagFx {
    /// reads the arithmetic flags
    reads: bool,
    /// overwrites all of them
    writes_all: bool,
    /// can raise an exception (which needs the flags of the previous instructions in memory)
    fault: bool,
}

fn flag_fx(i: &Insn) -> FlagFx {
    let (reads, writes_all, fault) = match *i {
        Insn::Alu { op, dst, src, .. } => (op == 2 || op == 3, true, has_mem(&dst) || has_mem(&src)),
        Insn::Test { a, b, .. } => (false, true, has_mem(&a) || has_mem(&b)),
        Insn::Mov { dst, src, .. } => (false, false, has_mem(&dst) || has_mem(&src)),
        Insn::MovExt { src, .. } => (false, false, has_mem(&src)),
        Insn::Lea { .. } | Insn::Nop | Insn::Jmp { .. } => (false, false, false),
        Insn::Push { .. } | Insn::Pop { .. } | Insn::Leave { .. } | Insn::Call { .. } | Insn::Ret { .. } => (false, false, true),
        Insn::IncDec { dst, .. } => (false, false, has_mem(&dst)),
        // by cl the flags stay as they were when the count is zero: always reads them
        Insn::Shift { op, dst, count, .. } => (op == 2 || op == 3 || matches!(count, Count::Cl), false, has_mem(&dst)),
        Insn::Setcc { dst, .. } => (true, false, has_mem(&dst)),
        Insn::Cmov { src, .. } => (true, false, has_mem(&src)),
        Insn::Jcc { .. } => (true, false, false),
        // only the carry flag changes: the rest stays as it was
        Insn::Bt { dst, .. } => (false, false, has_mem(&dst)),
        Insn::Str { .. } => (false, false, true),
        Insn::Neg { dst, .. } => (false, true, has_mem(&dst)),
        Insn::Not { dst, .. } => (false, false, has_mem(&dst)),
        Insn::Bswap { .. } => (false, false, false),
        Insn::Imul { a, b, .. } => (false, true, has_mem(&a) || has_mem(&b)),
        Insn::CallInd { .. } => (false, false, true),
        Insn::JmpInd { src } => (false, false, has_mem(&src)),
        Insn::Xchg { a, b, .. } => (false, false, has_mem(&a) || has_mem(&b)),
        Insn::Sext { .. } => (false, false, false),
        Insn::Interp => (true, false, true),
        // mul / imul set the flags (all of them, the interpreter does), div / idiv leave them
        Insn::MulDiv { op, src, .. } => (false, op < 6, has_mem(&src)),
        // (the arithmetic flags stay; it may leave for the interpreter: CR0.TS or EM)
        Insn::X87 { .. } => (true, false, true),
        Insn::Cmpxchg { dst, .. } | Insn::Xadd { dst, .. } => (false, true, has_mem(&dst)),
        Insn::Rdtsc | Insn::Rdtscp => (false, false, false),
        Insn::IfFlag { .. } | Insn::Pushf | Insn::Swapgs => (true, false, true),
        Insn::Shxd { dst, .. } => (true, false, has_mem(&dst)),
        Insn::SseMov { rm, .. } | Insn::SseLogic { rm, .. } | Insn::SseMovd { rm, .. } | Insn::SseMovq { rm, .. } | Insn::SsePunpcklqdq { rm, .. } | Insn::SseLane { rm, .. } => (false, false, has_mem(&rm)),
    };
    // Memory accesses do not fault inside a module: their slow path leaves it (retry_exit, which
    // stores the pending flags on its own path) and the interpreter runs the instruction again. So
    // only the instructions that run the interpreter or a helper that may raise an exception in place
    // need the flags in memory before them; dead flags are never computed for the others' sake.
    let fault = fault && (unsafe { !FLAGS_ACROSS_ACCESSES } || matches!(*i, Insn::Str { .. } | Insn::Interp));
    FlagFx { reads, writes_all, fault }
}

/// writes memory in a way the VERIFY undo log does not see (string instructions run through the interpreter)
/// Length of any instruction of 64-bit mode that is not a relative branch or a VEX / EVEX one (None
/// for those): what the interpreter can run for the block when no template exists
fn full_len(code: &[u8]) -> Option<usize> {
    let mut c = Cursor { code, pos: 0 };
    let mut p = Pfx { rex: 0, has_rex: false, osz16: false, asz32: false, seg: -1 };
    let opcode = loop {
        let b = c.u8()?;
        match b {
            0x66 => p.osz16 = true,
            0x67 => p.asz32 = true,
            0xF2 | 0xF3 | 0xF0 | 0x26 | 0x2E | 0x36 | 0x3E => {},
            0x64 => p.seg = FS,
            0x65 => p.seg = GS,
            0x40..=0x4F => {
                p.rex = b;
                p.has_rex = true;
                break c.u8()?;
            },
            _ => break b,
        }
    };
    let isz = if p.osz16 { 2 } else { 4 };
    let skip = |c: &mut Cursor, n: usize| -> Option<()> {
        if c.pos + n > c.code.len() { return None }
        c.pos += n;
        Some(())
    };
    match opcode {
        0x0F => {
            let op2 = c.u8()?;
            match op2 {
                0x00..=0x03 | 0x0D | 0x10..=0x1F | 0x20..=0x23 | 0x28..=0x2F | 0x40..=0x6F | 0x74..=0x76 | 0x78 | 0x79
                | 0x7C..=0x7F | 0x90..=0x9F | 0xA3 | 0xA5 | 0xAB | 0xAD | 0xAE | 0xAF | 0xB0..=0xB9 | 0xBB..=0xBF | 0xC0 | 0xC1
                | 0xC3 | 0xC7 | 0xD0..=0xFF => { modrm(&mut c, &p)?; },
                0x70..=0x73 | 0xA4 | 0xAC | 0xBA | 0xC2 | 0xC4..=0xC6 => { modrm(&mut c, &p)?; skip(&mut c, 1)?; },
                0x05..=0x09 | 0x0B | 0x0E | 0x30..=0x37 | 0x77 | 0xA0 | 0xA1 | 0xA2 | 0xA8 | 0xA9 | 0xC8..=0xCF => {},
                0x38 => { c.u8()?; modrm(&mut c, &p)?; },
                0x3A => { c.u8()?; modrm(&mut c, &p)?; skip(&mut c, 1)?; },
                _ => return None,
            }
        },
        0x00..=0x3F => match opcode & 7 {
            0..=3 => { modrm(&mut c, &p)?; },
            4 => skip(&mut c, 1)?,
            5 => skip(&mut c, isz)?,
            _ => return None,
        },
        0x50..=0x5F | 0x6C..=0x6F | 0x90..=0x99 | 0x9B..=0x9F | 0xA4..=0xA7 | 0xAA..=0xAF | 0xC9 | 0xCF | 0xD7 | 0xEC..=0xEF
        | 0xF1 | 0xF4 | 0xF5 | 0xF8..=0xFD => {},
        0x63 | 0x84..=0x8F | 0xD0..=0xD3 | 0xD8..=0xDF | 0xFE | 0xFF => { modrm(&mut c, &p)?; },
        0x68 => skip(&mut c, isz)?,
        0x69 | 0x81 | 0xC7 => { modrm(&mut c, &p)?; skip(&mut c, isz)?; },
        0x6A | 0xA8 | 0xB0..=0xB7 | 0xE4..=0xE7 => skip(&mut c, 1)?,
        0x6B | 0x80 | 0x83 | 0xC0 | 0xC1 | 0xC6 => { modrm(&mut c, &p)?; skip(&mut c, 1)?; },
        0xA0..=0xA3 => skip(&mut c, if p.asz32 { 4 } else { 8 })?,
        0xA9 => skip(&mut c, isz)?,
        0xB8..=0xBF => skip(&mut c, if p.w() { 8 } else { isz })?,
        0xC8 => skip(&mut c, 3)?,
        0xF6 | 0xF7 => {
            let m = modrm(&mut c, &p)?;
            if m.reg & 7 < 2 {
                skip(&mut c, if opcode == 0xF6 { 1 } else { isz })?;
            }
        },
        _ => return None,
    }
    Some(c.pos)
}

/// Length of an instruction the jit cannot compile but can hand to the interpreter one at a time
/// (system and flag instructions, cmpxchg / xadd / bsf / bsr, the SSE moves and logic ops)
fn interp_len(code: &[u8]) -> Option<usize> {
    let mut c = Cursor { code, pos: 0 };
    let mut p = Pfx { rex: 0, has_rex: false, osz16: false, asz32: false, seg: -1 };
    let mut rep = false;
    let opcode = loop {
        let b = c.u8()?;
        match b {
            0x66 => p.osz16 = true,
            0x67 => p.asz32 = true,
            0xF2 | 0xF3 => rep = true,
            0xF0 | 0x26 | 0x2E | 0x36 | 0x3E => {},
            0x64 => p.seg = FS,
            0x65 => p.seg = GS,
            0x40..=0x4F => {
                p.rex = b;
                p.has_rex = true;
                break c.u8()?;
            },
            _ => break b,
        }
    };
    match opcode {
        // pushf popf cli sti hlt clc..std pause iretq in/out dx
        0x9C | 0x9D | 0xFA | 0xFB | 0xF4 | 0xF8..=0xFD | 0xCF | 0xEC..=0xEF => {},
        // pause (a plain 0x90 is a nop that decode knows)
        0x90 if rep => {},
        0xE4..=0xE7 => { c.u8()?; },
        // x87: modrm only
        0xD8..=0xDF => { modrm(&mut c, &p)?; },
        0xF6 | 0xF7 => {
            // mul imul div idiv (test, not and neg are decoded)
            let m = modrm(&mut c, &p)?;
            if m.reg & 7 < 4 {
                return None;
            }
        },
        0x0F => {
            let op2 = c.u8()?;
            match op2 {
                // syscall sysret ud2 wrmsr rdtsc rdmsr sysenter sysexit cpuid
                0x05 | 0x07 | 0x0B | 0x30 | 0x31 | 0x32 | 0x34 | 0x35 | 0xA2 => {},
                0x01 | 0x20..=0x23 | 0x6E | 0x6F | 0x7E | 0x7F | 0xD6 | 0xE7 | 0xEF | 0xDB | 0xDF | 0xEB
                | 0xF8..=0xFE | 0xD4 | 0x10..=0x17 | 0x28 | 0x29 | 0x2B | 0x54..=0x5F | 0x60..=0x6D | 0x74..=0x76 | 0xD0..=0xD5
                | 0xD8..=0xDA | 0xDC | 0xDD | 0xE0..=0xE6 | 0xE8..=0xEA | 0xEC..=0xEE | 0xF1..=0xF7 | 0xAE | 0xB0 | 0xB1
                | 0xBC | 0xBD | 0xC0 | 0xC1 | 0xC3 => { modrm(&mut c, &p)?; },
                0x70..=0x73 | 0xC2 | 0xC4..=0xC6 => { modrm(&mut c, &p)?; c.u8()?; },
                _ => return None,
            }
        },
        _ => return None,
    }
    Some(c.pos)
}

fn is_rmw(i: &Insn) -> bool {
    match *i {
        Insn::Str { .. } | Insn::Interp => true,
        _ => false,
    }
}

/// For every instruction: are the flags it leaves behind (possibly) read afterwards?
fn flag_liveness(
    decoded: &std::collections::BTreeMap<usize, (Insn, usize)>,
    block_starts: &[usize],
    rip: u64,
    code_len: usize,
) -> (HashMap<usize, bool>, HashMap<usize, bool>) {
    let internal = |target: u64| -> Option<usize> {
        let off = target.wrapping_sub(rip);
        if target >= rip && (off as usize) < code_len { Some(off as usize) } else { None }
    };
    // instructions of each block
    let mut blocks: Vec<Vec<usize>> = vec![];
    for (i, &start) in block_starts.iter().enumerate() {
        let end = block_starts.get(i + 1).copied().unwrap_or(usize::MAX);
        blocks.push(decoded.range(start..end).map(|(&o, _)| o).collect());
    }
    let mut live_in_block: HashMap<usize, bool> = block_starts.iter().map(|&o| (o, false)).collect();
    let mut live_out: HashMap<usize, bool> = HashMap::new();
    loop {
        let mut changed = false;
        for (bi, offs) in blocks.iter().enumerate().rev() {
            let &last = offs.last().unwrap();
            let (insn, len) = decoded[&last];
            let succ_live = |t: usize| -> bool {
                if decoded.contains_key(&t) { live_in_block.get(&t).copied().unwrap_or(true) } else { true }
            };
            let mut live = match insn {
                Insn::Jcc { target, .. } => {
                    let taken = match internal(target) { Some(t) => succ_live(t), None => true };
                    taken || succ_live(last + len)
                },
                Insn::Jmp { target } => match internal(target) { Some(t) => succ_live(t), None => true },
                Insn::Call { .. } | Insn::Ret { .. } | Insn::CallInd { .. } | Insn::JmpInd { .. } => true,
                _ => succ_live(last + len),
            };
            for &o in offs.iter().rev() {
                let (insn, _) = decoded[&o];
                live_out.insert(o, live);
                let fx = flag_fx(&insn);
                live = fx.reads || fx.fault || (live && !fx.writes_all);
            }
            if live_in_block[&block_starts[bi]] != live {
                live_in_block.insert(block_starts[bi], live);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // bit 30 of the disable mask: assume all flags live everywhere (bisects flag-elision bugs)
    if unsafe { DISABLE_MASK } >> 30 & 1 != 0 {
        for v in live_out.values_mut() { *v = true }
        for v in live_in_block.values_mut() { *v = true }
    }
    (live_out, live_in_block)
}

// ---------------------------------------------------------------------------------------------
// registers an instruction uses

fn opd_regs(o: &Opd, reads: &mut u16, writes: &mut u16) {
    match *o {
        Opd::Reg(n, rex) => {
            // (without a REX prefix the byte registers ah..bh are the second byte of registers 0..3: both)
            let m = if !rex && (4..8).contains(&n) { 1 << n | 1 << (n - 4) } else { 1 << n };
            *reads |= m;
            *writes |= m;
        },
        Opd::Mem(ea) => ea_regs(&ea, reads),
        Opd::Imm(_) => {},
    }
}

fn ea_regs(ea: &Ea, reads: &mut u16) {
    if ea.base != NONE { *reads |= 1 << ea.base }
    if ea.index != NONE { *reads |= 1 << ea.index }
}

/// the registers (as bit masks) an instruction may read and may write, implicit ones included
fn insn_regs(i: &Insn) -> (u16, u16) {
    let (mut r, mut w) = (0u16, 0u16);
    match *i {
        Insn::Alu { dst, src, .. } => { opd_regs(&dst, &mut r, &mut w); opd_regs(&src, &mut r, &mut w); },
        Insn::Test { a, b, .. } => { opd_regs(&a, &mut r, &mut w); opd_regs(&b, &mut r, &mut w); },
        Insn::Mov { dst, src, .. } => { opd_regs(&dst, &mut r, &mut w); opd_regs(&src, &mut r, &mut w); },
        Insn::MovExt { dst, src, .. } => { opd_regs(&src, &mut r, &mut w); r |= 1 << dst; w |= 1 << dst; },
        Insn::Lea { dst, ea, .. } => { ea_regs(&ea, &mut r); r |= 1 << dst; w |= 1 << dst; },
        Insn::Push { src, .. } => { opd_regs(&src, &mut r, &mut w); r |= 1 << 4; w |= 1 << 4; },
        Insn::Pop { dst, .. } => { r |= 1 << dst | 1 << 4; w |= 1 << dst | 1 << 4; },
        Insn::IncDec { dst, .. } => opd_regs(&dst, &mut r, &mut w),
        Insn::Shxd { dst, src, .. } => {
            opd_regs(&dst, &mut r, &mut w);
            r |= 1 << src;
        },
        Insn::Swapgs => {},
        Insn::Shift { dst, count, .. } => {
            opd_regs(&dst, &mut r, &mut w);
            if matches!(count, Count::Cl) { r |= 1 << 1 }
        },
        Insn::Setcc { dst, .. } => opd_regs(&dst, &mut r, &mut w),
        Insn::Cmov { dst, src, .. } => { opd_regs(&src, &mut r, &mut w); r |= 1 << dst; w |= 1 << dst; },
        Insn::Jcc { .. } | Insn::Jmp { .. } | Insn::Nop | Insn::Interp => {},
        Insn::Call { .. } | Insn::Ret { .. } => { r |= 1 << 4; w |= 1 << 4; },
        Insn::Leave { .. } => { r |= 1 << 4 | 1 << 5; w |= 1 << 4 | 1 << 5; },
        Insn::Bt { dst, idx, .. } => { opd_regs(&dst, &mut r, &mut w); opd_regs(&idx, &mut r, &mut w); },
        Insn::Str { .. } => { r |= 1 << 0 | 1 << 6 | 1 << 7; w |= 1 << 0 | 1 << 6 | 1 << 7; },
        Insn::Neg { dst, .. } | Insn::Not { dst, .. } => opd_regs(&dst, &mut r, &mut w),
        Insn::Bswap { reg, .. } => { r |= 1 << reg; w |= 1 << reg; },
        Insn::Imul { dst, a, b, .. } => { opd_regs(&a, &mut r, &mut w); opd_regs(&b, &mut r, &mut w); r |= 1 << dst; w |= 1 << dst; },
        Insn::CallInd { src } => { opd_regs(&src, &mut r, &mut w); r |= 1 << 4; w |= 1 << 4; },
        Insn::JmpInd { src } => opd_regs(&src, &mut r, &mut w),
        Insn::Xchg { a, b, .. } => { opd_regs(&a, &mut r, &mut w); opd_regs(&b, &mut r, &mut w); },
        Insn::MulDiv { src, .. } => { opd_regs(&src, &mut r, &mut w); r |= 1 | 1 << 2; w |= 1 | 1 << 2; },
        Insn::X87 { mem, .. } => opd_regs(&mem, &mut r, &mut w),
        Insn::Cmpxchg { dst, src, .. } | Insn::Xadd { dst, src, .. } => {
            opd_regs(&dst, &mut r, &mut w);
            let m = if src < 8 { 1u16 << src | if src >= 4 { 1 << (src - 4) } else { 0 } } else { 1 << src };
            r |= m | 1;
            w |= m | 1;
        },
        Insn::Rdtsc => { r |= 1 | 1 << 2; w |= 1 | 1 << 2; },
        Insn::Rdtscp => { r |= 1 | 1 << 1 | 1 << 2; w |= 1 | 1 << 1 | 1 << 2; },
        Insn::IfFlag { .. } => {},
        Insn::Pushf => { r |= 1 << 4; w |= 1 << 4; },
        Insn::SseMov { rm, .. } | Insn::SseLogic { rm, .. } | Insn::SseMovq { rm, .. } | Insn::SsePunpcklqdq { rm, .. } | Insn::SseLane { rm, .. } => {
            if let Opd::Mem(ea) = rm { ea_regs(&ea, &mut r) }
        },
        Insn::SseMovd { rm, .. } => opd_regs(&rm, &mut r, &mut w),
        Insn::Sext { opcode, .. } => { r |= 1 << 0; w |= 1 << 0; if opcode == 0x99 { w |= 1 << 2; r |= 1 << 2 } },
    }
    (r | w, w)
}

// ---------------------------------------------------------------------------------------------
// code generation

fn xmm_addr(n: u8) -> u32 { reg_xmm as u32 + 16 * n as u32 }

fn lo_addr(n: u8) -> u32 {
    if n < 8 { reg32 as u32 + 4 * n as u32 } else { reg_ext as u32 + 4 * (n as u32 - 8) }
}
fn hi_addr(n: u8) -> u32 { reg_hi as u32 + 4 * n as u32 }

struct Gen<'a> {
    b: &'a mut WasmBuilder,
    start: u64,
    /// the address the block was entered at (the block is position independent)
    base: WasmLocalI64,
    loop_label: Label,
    /// instructions emitted so far in the current basic block (including the current one)
    n: i32,
    /// instructions executed by completed basic blocks
    n_local: WasmLocal,
    /// index of the basic block to run next (dispatch loop)
    pc: WasmLocal,
    t_ea: WasmLocalI64,
    t_v: WasmLocalI64,
    t_a: WasmLocalI64,
    /// inline tlb lookups: the address, the value to store, the page number and the tlb entry address
    t_fa: WasmLocalI64,
    t_fv: WasmLocalI64,
    t_fp: WasmLocalI64,
    t_fe: WasmLocal,
    /// the address in ram of a 16 byte access
    t_h: WasmLocal,
    cur: u64,
    next: u64,
    /// offset of a basic block (from the start of the region) -> its index
    block_index: HashMap<usize, usize>,
    /// the flags of the last flag-writing instruction have not been stored yet: their operands
    /// are in fl_a / fl_b / fl_r
    pending: Option<Pending>,
    fl_a: WasmLocalI64,
    fl_b: WasmLocalI64,
    fl_r: WasmLocalI64,
    /// are the flags left by the instruction at an offset read afterwards? / by a block start
    live_out: HashMap<usize, bool>,
    live_in: HashMap<usize, bool>,
    /// flags are needed after the current instruction
    cur_live_out: bool,
    smc_needed: bool,
    /// the block around the whole module: every exit stores its state in x_* and branches to its end,
    /// where the epilogue (rip, instruction counter, chaining) is emitted once
    /// the 16 guest registers: loaded when the module is entered, stored when it is left
    regs: Vec<WasmLocalI64>,
    /// the tables of the jit tlb for reads and writes at the current privilege level (fixed while a module runs)
    jr: WasmLocal,
    jw: WasmLocal,
    /// the registers the module reads (loaded when it is entered) and writes (stored when it is left)
    reg_loaded: u16,
    reg_written: u16,
    exit_label: Label,
    x_rip: WasmLocalI64,
    x_extra: WasmLocal,
    /// 0 plain, 1 may chain, 2 the dispatcher has to interpret the instruction at rip and look at the next one
    x_mode: WasmLocal,
    /// shared retry exit: the flags to store (kind/bits, -1 for none) and the offset of the instruction
    retry_label: Label,
    x_fk: WasmLocal,
    x_ri: WasmLocal,
}

#[derive(Clone, Copy)]
struct Pending {
    /// 0 add, 1 logic operation, 2 sub / cmp
    kind: u8,
    bits: u32,
    /// inc / dec: the carry flag is not part of the result (it stays as it is in memory)
    keep_cf: bool,
}

impl<'a> Gen<'a> {
    fn push_counter_update(&mut self, extra: i32) {
        let addr = instruction_counter as u32;
        self.b.const_i32(addr as i32);
        self.b.load_fixed_i32(addr);
        self.b.get_local(&self.n_local);
        self.b.add_i32();
        self.b.const_i32(extra);
        self.b.add_i32();
        self.b.store_aligned_i32(0);
    }

    /// pushes the i64 address that corresponds to the compile time address `addr` at run time
    fn rip_val(&mut self, addr: u64) {
        self.b.get_local_i64(&self.base);
        let d = addr.wrapping_sub(self.start) as i64;
        if d != 0 {
            self.b.const_i64(d);
            self.b.add_i64();
        }
    }

    /// stores the run time address of `addr` to rip
    fn store_rip(&mut self, addr: u64) {
        let t = self.b.new_local_i64();
        self.rip_val(addr);
        self.b.set_local_i64(&t);
        self.b.const_i32(instruction_pointer as i32);
        self.b.get_local_i64(&t);
        self.b.wrap_i64_to_i32();
        self.b.store_aligned_i32(0);
        self.b.const_i32(rip_hi as i32);
        self.b.get_local_i64(&t);
        self.b.const_i64(32);
        self.b.shr_u_i64();
        self.b.wrap_i64_to_i32();
        self.b.store_aligned_i32(0);
        self.b.free_local_i64(t);
    }

    /// leave the block, continuing at `target`
    fn exit_const(&mut self, target: u64, extra: i32) {
        self.exit_const_kind(target, extra, 1);
    }

    /// rip (in memory) is where to continue, the flags are in memory and the counter is updated: jump
    /// straight to the module of that address when the dispatcher has a validated slot for it and the
    /// instruction budget of the chain is not used up
    fn chain(&mut self) {
        let m0 = self.b.body_len();
        self.chain_inner();
        unsafe { CAT_BYTES[9] = CAT_BYTES[9].wrapping_add((self.b.body_len() - m0) as u32) }
    }

    fn count_at(&mut self, i: u32) {
        let w = (&raw const INTERP_WHY) as u32 + 4 * i;
        self.b.const_i32(w as i32);
        self.b.load_fixed_i32(w);
        self.b.const_i32(1);
        self.b.add_i32();
        self.b.store_aligned_i32(0);
    }

    fn chain_inner(&mut self) {
        if COUNT_CHAINS { self.count_at(20) }
        self.b.load_fixed_i32(&raw const CHAIN_LIMIT as u32);
        self.b.if_void();
        {
            self.b.load_fixed_i32(instruction_counter as u32);
            self.b.load_fixed_i32(&raw const CHAIN_START as u32);
            self.b.sub_i32();
            self.b.load_fixed_i32(&raw const CHAIN_LIMIT as u32);
            self.b.ltu_i32();
            self.b.if_void();
            {
                if COUNT_CHAINS { self.count_at(21) }
                let t = self.b.new_local_i64();
                let a = self.b.new_local();
                self.b.get_local_i64(&self.x_rip);
                self.b.set_local_i64(&t);
                // a = &CHAIN[hash(t)]
                self.b.get_local_i64(&t);
                self.b.const_i64(CHAIN_HASH_MUL as i64);
                self.b.mul_i64();
                self.b.const_i64(64 - CHAIN_BITS as i64);
                self.b.shr_u_i64();
                self.b.wrap_i64_to_i32();
                self.b.const_i32(4);
                self.b.shl_i32();
                self.b.const_i32(&raw const CHAIN as i32);
                self.b.add_i32();
                self.b.set_local(&a);
                self.b.get_local(&a);
                self.b.load_aligned_i64(0);
                self.b.get_local_i64(&t);
                self.b.eq_i64();
                self.b.if_void();
                {
                    if COUNT_CHAINS { self.count_at(22) }
                    self.b.get_local(&a);
                    self.b.load_aligned_i32(8);
                    // the epoch of the current privilege (EPOCHS[cpl == 3])
                    self.b.load_fixed_u8(cpl as u32);
                    self.b.const_i32(3);
                    self.b.eq_i32();
                    self.b.const_i32(2);
                    self.b.shl_i32();
                    self.b.load_aligned_i32((&raw const EPOCHS) as u32);
                    self.b.eq_i32();
                    self.b.if_void();
                    {
                        if COUNT_CHAINS { self.count_at(23) }
                        // same privilege
                        self.b.get_local(&a);
                        self.b.load_aligned_i32(12);
                        self.b.const_i32(16);
                        self.b.shr_u_i32();
                        self.b.load_fixed_u8(cpl as u32);
                        self.b.const_i32(3);
                        self.b.eq_i32();
                        self.b.eq_i32();
                        self.b.if_void();
                        {
                            if COUNT_CHAINS {
                                let w = (&raw const INTERP_WHY) as u32 + 60;
                                self.b.const_i32(w as i32);
                                self.b.load_fixed_i32(w);
                                self.b.const_i32(1);
                                self.b.add_i32();
                                self.b.store_aligned_i32(0);
                            }
                            self.b.const_i32(0);
                            self.b.get_local(&a);
                            self.b.load_aligned_i32(12);
                            self.b.const_i32(0xFFFF);
                            self.b.and_i32();
                            self.b.const_i32(WASM_TABLE_OFFSET as i32);
                            self.b.add_i32();
                            self.b.return_call_indirect_fn1();
                        }
                        self.b.block_end();
                    }
                    self.b.block_end();
                }
                self.b.block_end();
                self.b.free_local(a);
                self.b.free_local_i64(t);
            }
            self.b.block_end();
        }
        self.b.block_end();
    }

    /// the common end of the module: stores rip, counts the instructions and chains or returns
    fn epilogue(&mut self) {
        for n in 0..16u8 {
            if self.reg_written >> n & 1 == 0 { continue }
            self.b.const_i32(lo_addr(n) as i32);
            self.b.get_local_i64(&self.regs[n as usize]);
            self.b.wrap_i64_to_i32();
            self.b.store_aligned_i32(0);
            self.b.const_i32(hi_addr(n) as i32);
            self.b.get_local_i64(&self.regs[n as usize]);
            self.b.const_i64(32);
            self.b.shr_u_i64();
            self.b.wrap_i64_to_i32();
            self.b.store_aligned_i32(0);
        }
        self.b.const_i32(instruction_pointer as i32);
        self.b.get_local_i64(&self.x_rip);
        self.b.wrap_i64_to_i32();
        self.b.store_aligned_i32(0);
        self.b.const_i32(rip_hi as i32);
        self.b.get_local_i64(&self.x_rip);
        self.b.const_i64(32);
        self.b.shr_u_i64();
        self.b.wrap_i64_to_i32();
        self.b.store_aligned_i32(0);
        let addr = instruction_counter as u32;
        self.b.const_i32(addr as i32);
        self.b.load_fixed_i32(addr);
        self.b.get_local(&self.n_local);
        self.b.add_i32();
        self.b.get_local(&self.x_extra);
        self.b.add_i32();
        self.b.store_aligned_i32(0);
        self.b.const_i32(unsafe { &raw const EXIT_KIND } as i32);
        self.b.get_local(&self.x_mode);
        self.b.store_aligned_i32(0);
        self.b.get_local(&self.x_mode);
        self.b.const_i32(1);
        self.b.eq_i32();
        self.b.if_void();
        self.chain();
        self.b.block_end();
    }

    fn exit_const_kind(&mut self, target: u64, extra: i32, kind: i32) {
        self.materialize();
        self.rip_val(target);
        self.exit_stack_rip(extra, if kind == 1 { 1 } else { 0 });
    }

    /// leaves the module: the i64 on the stack is the rip to continue at (the flags are in memory)
    fn exit_stack_rip(&mut self, extra: i32, mode: i32) {
        self.b.set_local_i64(&self.x_rip);
        self.b.const_i32(extra);
        self.b.set_local(&self.x_extra);
        self.b.const_i32(mode);
        self.b.set_local(&self.x_mode);
        self.b.br(self.exit_label);
    }

    /// the access of the current instruction cannot be done in the module (page not in the tlb, mmio, a
    /// page with code, a fault): the instruction has made no change yet; the interpreter runs it. Used inside
    /// the slow branch of a memory access.
    fn retry_exit(&mut self) {
        if unsafe { SHARED_RETRY } {
            let fk = match self.pending {
                Some(p) => (p.kind as i32) << 8 | p.bits as i32 | if p.keep_cf { 1 << 16 } else { 0 },
                None => -1,
            };
            self.b.const_i32(fk);
            self.b.set_local(&self.x_fk);
            self.b.const_i32(self.cur.wrapping_sub(self.start) as i32);
            self.b.set_local(&self.x_ri);
            self.b.const_i32(self.n as i32 - 1);
            self.b.set_local(&self.x_extra);
            self.b.br(self.retry_label);
            return;
        }
        let saved = self.pending;
        self.materialize_cold();
        let (cur, n) = (self.cur, self.n);
        self.rip_val(cur);
        self.exit_stack_rip(n - 1, 3);
        self.pending = saved;
    }

    /// an instruction the interpreter runs from inside the module (j64_interp1): the registers go to
    /// memory and come back, and the module goes on with the next instruction unless the step left
    /// the straight line (a jump, an exception, a mode or interrupt state change, code written)
    fn step_in_place(&mut self) {
        self.materialize();
        for n in 0..16u8 {
            if self.reg_written >> n & 1 == 0 { continue }
            self.b.const_i32(lo_addr(n) as i32);
            self.b.get_local_i64(&self.regs[n as usize]);
            self.b.wrap_i64_to_i32();
            self.b.store_aligned_i32(0);
            self.b.const_i32(hi_addr(n) as i32);
            self.b.get_local_i64(&self.regs[n as usize]);
            self.b.const_i64(32);
            self.b.shr_u_i64();
            self.b.wrap_i64_to_i32();
            self.b.store_aligned_i32(0);
        }
        let (cur, next, n) = (self.cur, self.next, self.n);
        self.store_rip(cur);
        self.rip_val(next);
        self.b.const_i32(0);
        self.b.call_fn2_i64_i32_ret("j64_interp1");
        let leave = self.b.set_new_local();
        for r in 0..16u8 {
            if self.reg_loaded >> r & 1 == 0 { continue }
            self.b.load_fixed_i32(lo_addr(r));
            self.b.extend_unsigned_i32_to_i64();
            self.b.load_fixed_i32(hi_addr(r));
            self.b.extend_unsigned_i32_to_i64();
            self.b.const_i64(32);
            self.b.shl_i64();
            self.b.or_i64();
            self.b.set_local_i64(&self.regs[r as usize]);
        }
        self.b.get_local(&leave);
        self.b.if_void();
        {
            // rip is where the interpreter left it
            self.b.load_fixed_i32(instruction_pointer as u32);
            self.b.extend_unsigned_i32_to_i64();
            self.b.load_fixed_i32(rip_hi as u32);
            self.b.extend_unsigned_i32_to_i64();
            self.b.const_i64(32);
            self.b.shl_i64();
            self.b.or_i64();
            self.exit_stack_rip(n, 0);
        }
        self.b.block_end();
        self.b.free_local(leave);
    }

    /// an instruction the module leaves to the interpreter (the dispatcher runs exactly this one and then
    /// looks for a module for the next)
    fn exit_interp(&mut self) {
        self.materialize();
        let (cur, n) = (self.cur, self.n);
        self.rip_val(cur);
        self.exit_stack_rip(n - 1, 2);
    }

    /// leaves for a jump that was just made (ret, indirect call and jump): the target is on the stack
    fn exit_jump(&mut self) {
        let n = self.n;
        self.materialize();
        self.exit_stack_rip(n, 1);
    }

    /// the i64 on the stack is a rip: a non canonical one makes the interpreter run the instruction (#GP)
    fn check_canonical_or_retry(&mut self, t: &WasmLocalI64) {
        self.b.get_local_i64(t);
        self.b.const_i64(16);
        self.b.shl_i64();
        self.b.const_i64(16);
        self.b.shr_s_i64();
        self.b.get_local_i64(t);
        self.b.eq_i64();
        self.b.eqz_i32();
        self.b.if_void();
        self.retry_exit();
        self.b.block_end();
    }

    /// leave the function; rip is the start of the basic block selected by `pc`
    fn exit_dynamic_pc(&mut self, block_starts: &[usize]) {
        // (only taken when the loop budget is used up)
        self.materialize();
        let t = self.b.new_local();
        let keys: Vec<i32> = (0..block_starts.len() as i32).collect();
        search(&mut *self.b, &self.pc, &keys, 0, keys.len(), &mut |b, i| {
            b.const_i32(block_starts[i] as i32);
            b.set_local(&t);
        }, false);
        self.b.get_local_i64(&self.base);
        self.b.get_local(&t);
        self.b.extend_unsigned_i32_to_i64();
        self.b.add_i64();
        self.b.free_local(t);
        self.exit_stack_rip(0, 0);
    }

    /// (nothing in a module raises an exception: the interpreter runs the instruction again)
    fn set_previous_ip(&mut self) {}

    fn fault_check(&mut self) {}

    fn smc_check(&mut self) {}

    fn finish_insn(&mut self) {}

    // registers --------------------------------------------------------------------------

    fn load_lo(&mut self, n: u8) { self.b.load_fixed_i32(lo_addr(n)); }

    fn get_reg(&mut self, n: u8, bits: u32, rex: bool) {
        let m0 = self.b.body_len();
        self.get_reg_inner(n, bits, rex);
        unsafe { CAT_BYTES[3] = CAT_BYTES[3].wrapping_add((self.b.body_len() - m0) as u32) }
    }

    fn get_reg_inner(&mut self, n: u8, bits: u32, rex: bool) {
        dbg_assert!(self.reg_loaded >> (if !rex && bits == 8 && (4..8).contains(&n) { n - 4 } else { n }) & 1 != 0, "jit64: register {} is not loaded", n);
        match bits {
            64 => self.b.get_local_i64(&self.regs[n as usize]),
            32 => {
                self.b.get_local_i64(&self.regs[n as usize]);
                self.b.wrap_i64_to_i32();
                self.b.extend_unsigned_i32_to_i64();
            },
            16 => {
                self.b.get_local_i64(&self.regs[n as usize]);
                self.b.const_i64(0xFFFF);
                self.b.and_i64();
            },
            _ => {
                if !rex && (4..8).contains(&n) {
                    self.b.get_local_i64(&self.regs[n as usize - 4]);
                    self.b.const_i64(8);
                    self.b.shr_u_i64();
                }
                else {
                    self.b.get_local_i64(&self.regs[n as usize]);
                }
                self.b.const_i64(0xFF);
                self.b.and_i64();
            },
        }
    }

    /// stores the i64 on the stack into a register
    fn set_reg(&mut self, n: u8, bits: u32, rex: bool) {
        let m0 = self.b.body_len();
        self.set_reg_inner(n, bits, rex);
        unsafe { CAT_BYTES[4] = CAT_BYTES[4].wrapping_add((self.b.body_len() - m0) as u32) }
    }

    fn set_reg_inner(&mut self, n: u8, bits: u32, rex: bool) {
        match bits {
            64 => self.b.set_local_i64(&self.regs[n as usize]),
            32 => {
                self.b.wrap_i64_to_i32();
                self.b.extend_unsigned_i32_to_i64();
                self.b.set_local_i64(&self.regs[n as usize]);
            },
            16 => {
                self.b.const_i64(0xFFFF);
                self.b.and_i64();
                self.b.get_local_i64(&self.regs[n as usize]);
                self.b.const_i64(!0xFFFF);
                self.b.and_i64();
                self.b.or_i64();
                self.b.set_local_i64(&self.regs[n as usize]);
            },
            _ => {
                let high = !rex && (4..8).contains(&n);
                let r = if high { n as usize - 4 } else { n as usize };
                self.b.const_i64(0xFF);
                self.b.and_i64();
                if high {
                    self.b.const_i64(8);
                    self.b.shl_i64();
                }
                self.b.get_local_i64(&self.regs[r]);
                self.b.const_i64(if high { !0xFF00 } else { !0xFF });
                self.b.and_i64();
                self.b.or_i64();
                self.b.set_local_i64(&self.regs[r]);
            },
        }
    }

    // memory -----------------------------------------------------------------------------

    /// pushes the effective address as i64
    fn ea(&mut self, ea: &Ea, with_segment: bool) {
        let m0 = self.b.body_len();
        self.ea_inner(ea, with_segment);
        unsafe { CAT_BYTES[5] = CAT_BYTES[5].wrapping_add((self.b.body_len() - m0) as u32) }
    }

    fn ea_inner(&mut self, ea: &Ea, with_segment: bool) {
        if ea.rip_rel {
            self.b.const_i64(ea.disp.wrapping_sub(self.start as i64));
            self.b.get_local_i64(&self.base);
            self.b.add_i64();
        }
        else {
            self.b.const_i64(ea.disp);
        }
        if ea.base != NONE {
            self.get_reg(ea.base, 64, true);
            self.b.add_i64();
        }
        if ea.index != NONE {
            self.get_reg(ea.index, 64, true);
            if ea.scale != 0 {
                self.b.const_i64(ea.scale as i64);
                self.b.shl_i64();
            }
            self.b.add_i64();
        }
        if ea.asz32 {
            self.b.const_i64(0xFFFF_FFFF);
            self.b.and_i64();
        }
        if with_segment && ea.seg >= 0 {
            let addr = if ea.seg == FS { fs_base as u32 } else { gs_base as u32 };
            self.b.load_fixed_i64(addr);
            self.b.add_i64();
        }
    }

    /// Leaves 1 on the stack when the tlb has an entry for the address in t_fa that allows an access of
    /// `bits` bits inside the page without calling back (see `long_mem::fast_flags`), and sets t_fe
    /// to the address of the entry
    fn tlb_hit(&mut self, bits: u32, write: bool) {
        use crate::cpu::long_mem::*;
        // entry address (in the table of this kind of access at this privilege level)
        self.b.get_local_i64(&self.t_fa);
        self.b.const_i64(12);
        self.b.shr_u_i64();
        self.b.wrap_i64_to_i32();
        self.b.const_i32(JTLB_MASK as i32);
        self.b.and_i32();
        self.b.const_i32(4);
        self.b.shl_i32();
        self.b.get_local(if write { &self.jw } else { &self.jr });
        self.b.add_i32();
        self.b.tee_local(&self.t_fe);
        self.b.load_aligned_i64(0);
        // the entry is for the page of the access's last byte (entries only exist for accesses that
        // can be done here; one that crosses into the next page does not match)
        self.b.get_local_i64(&self.t_fa);
        if bits > 8 {
            self.b.const_i64(bits as i64 / 8 - 1);
            self.b.add_i64();
        }
        self.b.const_i64(12);
        self.b.shr_u_i64();
        self.b.eq_i64();
    }

    /// pushes the address in ram of the byte addressed by t_fa (after tlb_hit)
    fn tlb_ram_address(&mut self) {
        use crate::cpu::long_mem::*;
        self.b.get_local(&self.t_fe);
        self.b.load_aligned_i32(JTLB_ENTRY_PHYS);
        self.b.get_local_i64(&self.t_fa);
        self.b.wrap_i64_to_i32();
        self.b.add_i32();
    }

    /// [addr on stack] -> value
    fn read_mem(&mut self, bits: u32) {
        let m0 = self.b.body_len();
        self.read_mem_inner(bits);
        unsafe { CAT_BYTES[7] = CAT_BYTES[7].wrapping_add((self.b.body_len() - m0) as u32) }
    }

    fn read_mem_inner(&mut self, bits: u32) {
        if unsafe { OUTLINE_MEM == 2 } && !cfg!(feature = "seqcst") {
            self.b.get_local(&self.jr);
            self.b.call_internal(bits, false, 1, |b| access_fn(b, bits, false));
            self.b.load_fixed_u8(unsafe { &raw const MEM_MISS } as u32);
            self.b.if_void();
            self.retry_exit();
            self.b.block_end();
            return;
        }
        if unsafe { OUTLINE_MEM == 1 } {
            self.b.get_local(&self.jr);
            self.b.call_fn2_i64_i32_ret_i64(match bits { 8 => "j64_rd8", 16 => "j64_rd16", 32 => "j64_rd32", _ => "j64_rd64" });
            self.b.load_fixed_u8(unsafe { &raw const MEM_MISS } as u32);
            self.b.if_void();
            self.retry_exit();
            self.b.block_end();
            return;
        }
        let mem = unsafe { crate::cpu::memory::mem8 } as u32;
        self.b.set_local_i64(&self.t_fa);
        self.tlb_hit(bits, false);
        self.b.if_i64();
        {
            self.tlb_ram_address();
            match bits {
                8 => { self.b.ram_load_u8(mem); self.b.extend_unsigned_i32_to_i64(); },
                16 => { self.b.ram_load_u16(mem); self.b.extend_unsigned_i32_to_i64(); },
                32 => { self.b.ram_load_i32(mem); self.b.extend_unsigned_i32_to_i64(); },
                _ => self.b.ram_load_i64(mem),
            }
        }
        self.b.else_();
        {
            self.retry_exit();
            self.b.const_i64(0);
        }
        self.b.block_end();
    }

    /// [addr, value on stack] -> (stores the value; an access that cannot be done here leaves the module)
    fn write_mem(&mut self, bits: u32) {
        let m0 = self.b.body_len();
        self.write_mem_inner(bits);
        unsafe { CAT_BYTES[8] = CAT_BYTES[8].wrapping_add((self.b.body_len() - m0) as u32) }
    }

    fn write_mem_inner(&mut self, bits: u32) {
        if unsafe { OUTLINE_MEM == 2 } && !cfg!(feature = "seqcst") {
            self.b.get_local(&self.jw);
            self.b.call_internal(bits | 0x100, true, 1, |b| access_fn(b, bits, true));
            self.b.load_fixed_u8(unsafe { &raw const MEM_MISS } as u32);
            self.b.if_void();
            self.retry_exit();
            self.b.block_end();
            return;
        }
        if unsafe { OUTLINE_MEM == 1 } {
            self.b.get_local(&self.jw);
            self.b.call_fn3_i64_i64_i32(match bits { 8 => "j64_wr8", 16 => "j64_wr16", 32 => "j64_wr32", _ => "j64_wr64" });
            self.b.load_fixed_u8(unsafe { &raw const MEM_MISS } as u32);
            self.b.if_void();
            self.retry_exit();
            self.b.block_end();
            return;
        }
        let mem = unsafe { crate::cpu::memory::mem8 } as u32;
        self.b.set_local_i64(&self.t_fv);
        self.b.set_local_i64(&self.t_fa);
        self.tlb_hit(bits, true);
        self.b.if_void();
        {
            self.tlb_ram_address();
            self.b.get_local_i64(&self.t_fv);
            match bits {
                8 => { self.b.wrap_i64_to_i32(); self.b.ram_store_u8(mem); },
                16 => { self.b.wrap_i64_to_i32(); self.b.ram_store_u16(mem); },
                32 => { self.b.wrap_i64_to_i32(); self.b.ram_store_i32(mem); },
                _ => self.b.ram_store_i64(mem),
            }
        }
        self.b.else_();
        {
            self.retry_exit();
        }
        self.b.block_end();
    }

    /// reads the operand (address is computed anew)
    fn read_opd(&mut self, o: &Opd, bits: u32) {
        match *o {
            Opd::Reg(n, rex) => self.get_reg(n, bits, rex),
            Opd::Imm(v) => {
                let v = if bits < 64 { v & ((1u64 << bits) - 1) } else { v };
                self.b.const_i64(v as i64);
            },
            Opd::Mem(ea) => {
                self.ea(&ea, true);
                self.read_mem(bits);
                self.fault_check();
            },
        }
    }

    /// computes the address of a memory operand into t_ea (for read-modify-write)
    fn ea_to_local(&mut self, o: &Opd) {
        if let Opd::Mem(ea) = *o {
            self.ea(&ea, true);
            self.b.set_local_i64(&self.t_ea);
        }
    }

    /// reads the operand, using the address saved in t_ea for memory operands
    fn read_opd_saved(&mut self, o: &Opd, bits: u32) {
        match *o {
            Opd::Mem(_) => {
                self.b.get_local_i64(&self.t_ea);
                self.read_mem(bits);
                self.fault_check();
            },
            _ => self.read_opd(o, bits),
        }
    }

    /// writes the i64 on the stack to the operand (memory address from t_ea)
    fn write_opd_saved(&mut self, o: &Opd, bits: u32) {
        match *o {
            Opd::Reg(n, rex) => self.set_reg(n, bits, rex),
            Opd::Mem(_) => {
                self.b.set_local_i64(&self.t_v);
                self.b.get_local_i64(&self.t_ea);
                self.b.get_local_i64(&self.t_v);
                self.write_mem(bits);
                self.fault_check();
                self.smc_check();
            },
            Opd::Imm(_) => unreachable!(),
        }
    }

    /// the same as j64_flags, in wasm: flags = flags & !ARITH | cf | pf | af | zf | sf | of
    fn inline_flags(&mut self, p: Pending) {
        let msb = p.bits as i64 - 1;
        let fl = flags as u32;
        self.b.const_i32(fl as i32);
        self.b.load_fixed_i32(fl);
        if p.kind == 3 {
            // carry flag only: r holds the new carry in bit 0
            self.b.const_i32(!FLAG_CARRY);
            self.b.and_i32();
            self.b.get_local_i64(&self.fl_r);
            self.b.const_i64(1);
            self.b.and_i64();
            self.b.wrap_i64_to_i32();
            self.b.or_i32();
            self.b.store_aligned_i32(0);
        }
        else {
            self.b.const_i32(!(if p.keep_cf { FLAGS_ALL & !FLAG_CARRY } else { FLAGS_ALL }));
            self.b.and_i32();
            // pf
            self.b.get_local_i64(&self.fl_r);
            self.b.wrap_i64_to_i32();
            self.b.const_i32(0xFF);
            self.b.and_i32();
            self.b.load_u8((&raw const long_mode::PARITY) as u32);
            self.b.const_i32(2);
            self.b.shl_i32();
            self.b.or_i32();
            // zf
            self.b.get_local_i64(&self.fl_r);
            self.b.eqz_i64();
            self.b.const_i32(6);
            self.b.shl_i32();
            self.b.or_i32();
            // sf
            self.b.get_local_i64(&self.fl_r);
            self.b.const_i64(msb);
            self.b.shr_u_i64();
            self.b.const_i64(1);
            self.b.and_i64();
            self.b.wrap_i64_to_i32();
            self.b.const_i32(7);
            self.b.shl_i32();
            self.b.or_i32();
            if p.kind != 1 {
                if !p.keep_cf {
                    // cf
                    if p.kind == 0 {
                        self.b.get_local_i64(&self.fl_r);
                        self.b.get_local_i64(&self.fl_a);
                    }
                    else {
                        // sub / cmp: a < b
                        self.b.get_local_i64(&self.fl_a);
                        self.b.get_local_i64(&self.fl_b);
                    }
                    self.b.ltu_i64();
                    self.b.or_i32();
                }
                // af
                self.b.get_local_i64(&self.fl_a);
                self.b.get_local_i64(&self.fl_b);
                self.b.xor_i64();
                self.b.get_local_i64(&self.fl_r);
                self.b.xor_i64();
                self.b.const_i64(0x10);
                self.b.and_i64();
                self.b.wrap_i64_to_i32();
                self.b.or_i32();
                // of
                if p.kind == 0 {
                    self.b.get_local_i64(&self.fl_a);
                    self.b.get_local_i64(&self.fl_r);
                    self.b.xor_i64();
                    self.b.get_local_i64(&self.fl_b);
                    self.b.get_local_i64(&self.fl_r);
                    self.b.xor_i64();
                }
                else {
                    self.b.get_local_i64(&self.fl_a);
                    self.b.get_local_i64(&self.fl_b);
                    self.b.xor_i64();
                    self.b.get_local_i64(&self.fl_a);
                    self.b.get_local_i64(&self.fl_r);
                    self.b.xor_i64();
                }
                self.b.and_i64();
                self.b.const_i64(msb);
                self.b.shr_u_i64();
                self.b.const_i64(1);
                self.b.and_i64();
                self.b.wrap_i64_to_i32();
                self.b.const_i32(11);
                self.b.shl_i32();
                self.b.or_i32();
            }
            self.b.store_aligned_i32(0);
        }
        self.b.const_i32(flags_changed as i32);
        self.b.const_i32(0);
        self.b.store_aligned_i32(0);
    }

    /// stores the pending flags into memory
    fn materialize(&mut self) {
        let m0 = self.b.body_len();
        self.materialize_inner();
        unsafe { CAT_BYTES[6] = CAT_BYTES[6].wrapping_add((self.b.body_len() - m0) as u32) }
    }

    /// stores the pending flags into memory on a path that rarely runs: through the helper (small code)
    fn materialize_cold(&mut self) {
        let m0 = self.b.body_len();
        match self.pending {
            Some(p) if !p.keep_cf => {
                self.pending = None;
                self.b.const_i32((p.kind as i32) << 8 | p.bits as i32);
                self.b.get_local_i64(&self.fl_a);
                self.b.get_local_i64(&self.fl_b);
                self.b.get_local_i64(&self.fl_r);
                self.b.call_fn4_i32_i64_i64_i64("j64_flags");
            },
            _ => self.materialize_inner(),
        }
        unsafe { CAT_BYTES[6] = CAT_BYTES[6].wrapping_add((self.b.body_len() - m0) as u32) }
    }

    fn materialize_inner(&mut self) {
        if let Some(p) = self.pending.take() {
            if unsafe { INLINE_FLAGS } || p.keep_cf {
                self.inline_flags(p);
                return;
            }
            self.b.const_i32((p.kind as i32) << 8 | p.bits as i32);
            self.b.get_local_i64(&self.fl_a);
            self.b.get_local_i64(&self.fl_b);
            self.b.get_local_i64(&self.fl_r);
            self.b.call_fn4_i32_i64_i64_i64("j64_flags");
        }
    }

    /// pushes a local, sign extended from `bits`
    fn get_signed(&mut self, which: u8, bits: u32) {
        match which {
            0 => self.b.get_local_i64(&self.fl_a),
            1 => self.b.get_local_i64(&self.fl_b),
            _ => self.b.get_local_i64(&self.fl_r),
        }
        if bits < 64 {
            self.b.const_i64(64 - bits as i64);
            self.b.shl_i64();
            self.b.const_i64(64 - bits as i64);
            self.b.shr_s_i64();
        }
    }

    /// Emits condition `cc` straight from the pending flags if that is possible (pushes an i32)
    fn cond_pending(&mut self, cc: u8) -> bool {
        let Some(p) = self.pending else { return false };
        let bits = p.bits;
        let base = cc >> 1;
        if p.keep_cf && matches!(base, 1 | 3) {
            return false;
        }
        let invert = cc & 1 != 0;
        // each case leaves the i32 for the non-inverted condition
        match (p.kind, base) {
            // carry flag only (bt family): the other flags are in memory
            (3, 1) => {
                self.b.get_local_i64(&self.fl_r);
                self.b.wrap_i64_to_i32();
            },
            (3, _) => return false,
            // zero / sign
            (_, 2) => {
                self.b.get_local_i64(&self.fl_r);
                self.b.eqz_i64();
            },
            (_, 4) => {
                self.get_signed(2, bits);
                self.b.const_i64(0);
                self.b.lt_i64();
            },
            // sub / cmp
            (2, 1) => {
                self.b.get_local_i64(&self.fl_a);
                self.b.get_local_i64(&self.fl_b);
                self.b.ltu_i64();
            },
            (2, 3) => {
                self.b.get_local_i64(&self.fl_a);
                self.b.get_local_i64(&self.fl_b);
                self.b.leu_i64();
            },
            (2, 6) => {
                self.get_signed(0, bits);
                self.get_signed(1, bits);
                self.b.lt_i64();
            },
            (2, 7) => {
                self.get_signed(0, bits);
                self.get_signed(1, bits);
                self.b.le_i64();
            },
            // logic operations: carry and overflow are cleared
            (1, 0) => self.b.const_i32(0),
            (1, 1) => self.b.const_i32(0),
            (1, 3) => {
                self.b.get_local_i64(&self.fl_r);
                self.b.eqz_i64();
            },
            (1, 6) => {
                self.get_signed(2, bits);
                self.b.const_i64(0);
                self.b.lt_i64();
            },
            (1, 7) => {
                self.get_signed(2, bits);
                self.b.const_i64(0);
                self.b.le_i64();
            },
            // add: carry out of the operand size
            (0, 1) => {
                self.b.get_local_i64(&self.fl_r);
                self.b.get_local_i64(&self.fl_a);
                self.b.ltu_i64();
            },
            (0, 3) => {
                self.b.get_local_i64(&self.fl_r);
                self.b.get_local_i64(&self.fl_a);
                self.b.ltu_i64();
                self.b.get_local_i64(&self.fl_r);
                self.b.eqz_i64();
                self.b.or_i32();
            },
            _ => return false,
        }
        if invert {
            self.b.eqz_i32();
        }
        true
    }

    /// i32 on the stack: whether condition cc holds
    fn cond(&mut self, cc: u8) {
        if self.cond_pending(cc) {
            return;
        }
        self.materialize();
        self.cond_memory(cc);
    }

    /// i32 on the stack: whether condition cc holds (flags in memory)
    fn cond_memory(&mut self, cc: u8) {
        let f = |g: &mut Gen| g.b.load_fixed_i32(flags as u32);
        match cc >> 1 {
            0 | 1 | 2 | 4 | 5 => {
                let mask = match cc >> 1 {
                    0 => FLAG_OVERFLOW,
                    1 => FLAG_CARRY,
                    2 => FLAG_ZERO,
                    4 => FLAG_SIGN,
                    _ => FLAG_PARITY,
                };
                f(self);
                self.b.const_i32(mask);
                self.b.and_i32();
            },
            3 => {
                f(self);
                self.b.const_i32(FLAG_CARRY | FLAG_ZERO);
                self.b.and_i32();
            },
            _ => {
                // sf != of
                f(self);
                self.b.const_i32(7);
                self.b.shr_u_i32();
                f(self);
                self.b.const_i32(11);
                self.b.shr_u_i32();
                self.b.xor_i32();
                self.b.const_i32(1);
                self.b.and_i32();
                if cc >> 1 == 7 {
                    f(self);
                    self.b.const_i32(FLAG_ZERO);
                    self.b.and_i32();
                    self.b.or_i32();
                }
            },
        }
        // the value is non-zero when the condition (without the invert bit) holds
        if cc & 1 == 0 {
            self.b.const_i32(0);
            self.b.ne_i32();
        }
        else {
            self.b.eqz_i32();
        }
    }

    fn mask_result(&mut self, bits: u32) {
        if bits < 64 {
            self.b.const_i64(((1u64 << bits) - 1) as i64);
            self.b.and_i64();
        }
    }

    /// [a, b] -> a op b, masked to the operand size
    fn alu_value(&mut self, op: u8, bits: u32) {
        match op {
            0 => self.b.add_i64(),
            1 => self.b.or_i64(),
            4 => self.b.and_i64(),
            5 | 7 => self.b.sub_i64(),
            _ => self.b.xor_i64(),
        }
        if matches!(op, 0 | 5 | 7) {
            self.mask_result(bits);
        }
    }

    /// [a] -> a shifted / rotated by a constant count (flags are not computed)
    fn shift_value(&mut self, op: u8, bits: u32, count: u8) {
        let c = count as i64 & if bits == 64 { 63 } else { 31 };
        match op {
            4 | 6 => {
                self.b.const_i64(c);
                self.b.shl_i64();
                self.mask_result(bits);
            },
            5 => {
                self.b.const_i64(c);
                self.b.shr_u_i64();
            },
            7 => {
                if bits < 64 {
                    self.b.const_i64(64 - bits as i64);
                    self.b.shl_i64();
                    self.b.const_i64(64 - bits as i64);
                    self.b.shr_s_i64();
                }
                self.b.const_i64(c.min(63));
                self.b.shr_s_i64();
                self.mask_result(bits);
            },
            _ => {
                // rol (0) / ror (1)
                let r = c % bits as i64;
                if r != 0 {
                    let t = self.b.set_new_local_i64();
                    let (left, right) = if op == 0 { (r, bits as i64 - r) } else { (bits as i64 - r, r) };
                    self.b.get_local_i64(&t);
                    self.b.const_i64(left);
                    self.b.shl_i64();
                    self.b.get_local_i64(&t);
                    self.b.const_i64(right);
                    self.b.shr_u_i64();
                    self.b.or_i64();
                    self.mask_result(bits);
                    self.b.free_local_i64(t);
                }
            },
        }
    }

    /// add, or, and, sub, xor, cmp, test (`write`: whether the result is stored)
    fn emit_alu(&mut self, op: u8, bits: u32, dst: Opd, src: Opd, write: bool) {
        let write = write && op != 7;
        self.set_previous_ip();
        let flags_live = self.cur_live_out;
        let simple = matches!(op, 0 | 1 | 4 | 5 | 6 | 7);
        if matches!(op, 2 | 3) && !flags_live {
            // adc / sbb with their flags not needed: the carry, then the sum or difference with it
            self.ea_to_local(&dst);
            self.ea_to_local(&src);
            self.cond(2);
            self.b.extend_unsigned_i32_to_i64();
            let carry = self.b.set_new_local_i64();
            self.pending = None;
            self.read_opd_saved(&dst, bits);
            self.read_opd_saved(&src, bits);
            if op == 2 {
                self.b.add_i64();
                self.b.get_local_i64(&carry);
                self.b.add_i64();
            }
            else {
                self.b.sub_i64();
                self.b.get_local_i64(&carry);
                self.b.sub_i64();
            }
            self.b.free_local_i64(carry);
            self.mask_result(bits);
            self.write_opd_saved(&dst, bits);
            return;
        }
        if !simple {
            // adc / sbb read the carry flag: use the helper
            // (a memory destination with live flags is inline: the flags become pending after the write, so a
            // write that faults leaves them as they were, as the interpreter does)
            self.materialize();
            self.ea_to_local(&dst);
            self.ea_to_local(&src);
            self.b.const_i32(op as i32);
            self.read_opd_saved(&dst, bits);
            self.read_opd_saved(&src, bits);
            self.b.const_i32(bits as i32);
            self.b.call_fn4_i32_i64_i64_i32_ret_i64("j64_alu");
            if write {
                self.write_opd_saved(&dst, bits);
            }
            else {
                self.b.drop_();
            }
            return;
        }
        // this instruction overwrites all flags, the ones that were pending are not needed
        self.pending = None;
        self.ea_to_local(&dst);
        self.ea_to_local(&src);
        if !flags_live {
            self.read_opd_saved(&dst, bits);
            self.read_opd_saved(&src, bits);
            if write {
                self.alu_value(op, bits);
                self.write_opd_saved(&dst, bits);
            }
            else {
                self.b.drop_();
                self.b.drop_();
            }
        }
        else {
            self.read_opd_saved(&dst, bits);
            self.b.set_local_i64(&self.fl_a);
            self.read_opd_saved(&src, bits);
            self.b.set_local_i64(&self.fl_b);
            self.b.get_local_i64(&self.fl_a);
            self.b.get_local_i64(&self.fl_b);
            self.alu_value(op, bits);
            self.b.set_local_i64(&self.fl_r);
            if write {
                self.b.get_local_i64(&self.fl_r);
                self.write_opd_saved(&dst, bits);
            }
            let kind = match op {
                0 => 0,
                1 | 4 | 6 => 1,
                _ => 2,
            };
            self.pending = Some(Pending { kind, bits, keep_cf: false });
        }
    }

    fn emit(&mut self, insn: &Insn) {
        if flag_fx(insn).fault {
            // exceptions push the flags: the pending ones have to be in memory
            self.materialize();
        }
        match *insn {
            Insn::Nop => {},
            Insn::Interp => if unsafe { INPLACE_STEP } { self.step_in_place() } else { self.exit_interp() },
            Insn::Alu { op, bits, dst, src } => self.emit_alu(op, bits, dst, src, true),
            Insn::Test { bits, a, b } => self.emit_alu(4, bits, a, b, false),
            Insn::Mov { bits, dst, src } => {
                self.set_previous_ip();
                self.ea_to_local(&dst);
                self.ea_to_local(&src);
                self.read_opd_saved(&src, bits);
                self.write_opd_saved(&dst, bits);
            },
            Insn::MovExt { dbits, sbits, signed, dst, src } => {
                self.set_previous_ip();
                self.read_opd(&src, sbits);
                if signed {
                    self.b.const_i64(64 - sbits as i64);
                    self.b.shl_i64();
                    self.b.const_i64(64 - sbits as i64);
                    self.b.shr_s_i64();
                }
                self.set_reg(dst, dbits, true);
            },
            Insn::Lea { bits, dst, ea } => {
                self.ea(&ea, false);
                self.set_reg(dst, bits, true);
            },
            Insn::Push { bits, src } => {
                self.set_previous_ip();
                self.read_opd(&src, 64);
                self.b.set_local_i64(&self.t_v);
                self.get_reg(4, 64, true);
                self.b.const_i64(bits as i64 / 8);
                self.b.sub_i64();
                self.b.set_local_i64(&self.t_ea);
                self.b.get_local_i64(&self.t_ea);
                self.b.get_local_i64(&self.t_v);
                self.write_mem(bits);
                self.fault_check();
                self.smc_check();
                self.b.get_local_i64(&self.t_ea);
                self.set_reg(4, 64, true);
            },
            Insn::Pop { bits, dst } => {
                self.set_previous_ip();
                self.get_reg(4, 64, true);
                self.b.set_local_i64(&self.t_ea);
                self.b.get_local_i64(&self.t_ea);
                self.read_mem(bits);
                self.fault_check();
                self.b.set_local_i64(&self.t_v);
                self.b.get_local_i64(&self.t_ea);
                self.b.const_i64(bits as i64 / 8);
                self.b.add_i64();
                self.set_reg(4, 64, true);
                self.b.get_local_i64(&self.t_v);
                self.set_reg(dst, bits, true);
            },
            Insn::IncDec { dec, bits, dst } => {
                self.set_previous_ip();
                self.ea_to_local(&dst);
                if self.cur_live_out {
                    // the carry flag is preserved: the old flags have to be in memory
                    self.materialize();
                    self.read_opd_saved(&dst, bits);
                    self.b.set_local_i64(&self.fl_a);
                    self.b.const_i64(1);
                    self.b.set_local_i64(&self.fl_b);
                    self.b.get_local_i64(&self.fl_a);
                    self.b.const_i64(1);
                    if dec {
                        self.b.sub_i64();
                    }
                    else {
                        self.b.add_i64();
                    }
                    self.mask_result(bits);
                    self.b.set_local_i64(&self.fl_r);
                    self.b.get_local_i64(&self.fl_r);
                    self.write_opd_saved(&dst, bits);
                    self.pending = Some(Pending { kind: if dec { 2 } else { 0 }, bits, keep_cf: true });
                    return;
                }
                self.read_opd_saved(&dst, bits);
                self.b.const_i64(1);
                if dec {
                    self.b.sub_i64();
                }
                else {
                    self.b.add_i64();
                }
                self.mask_result(bits);
                self.write_opd_saved(&dst, bits);
            },
            Insn::Shift { op, bits, dst, count } => {
                self.set_previous_ip();
                self.ea_to_local(&dst);
                let Count::Imm(c) = count else {
                    if !self.cur_live_out && matches!(op, 4 | 5 | 6 | 7) {
                        // count in cl, flags not needed: inline (a zero count leaves the value as it is)
                        self.read_opd_saved(&dst, bits);
                        if op == 7 && bits < 64 {
                            self.b.const_i64(64 - bits as i64);
                            self.b.shl_i64();
                            self.b.const_i64(64 - bits as i64);
                            self.b.shr_s_i64();
                        }
                        self.get_reg(1, 8, true);
                        self.b.const_i64(if bits == 64 { 63 } else { 31 });
                        self.b.and_i64();
                        match op {
                            5 => self.b.shr_u_i64(),
                            7 => self.b.shr_s_i64(),
                            _ => self.b.shl_i64(),
                        }
                        self.mask_result(bits);
                        self.write_opd_saved(&dst, bits);
                        return;
                    }
                    // count in cl: flags and result come from the helper (a zero count changes nothing)
                    self.materialize();
                    self.b.const_i32(16 + op as i32);
                    self.read_opd_saved(&dst, bits);
                    self.get_reg(1, 8, true);
                    self.b.const_i32(bits as i32);
                    self.b.call_fn4_i32_i64_i64_i32_ret_i64("j64_alu");
                    self.write_opd_saved(&dst, bits);
                    return;
                };
                if self.cur_live_out || matches!(op, 2 | 3) {
                    self.materialize();
                    self.b.const_i32(16 + op as i32);
                    self.read_opd_saved(&dst, bits);
                    self.b.const_i64(c as i64);
                    self.b.const_i32(bits as i32);
                    self.b.call_fn4_i32_i64_i64_i32_ret_i64("j64_alu");
                }
                else {
                    self.read_opd_saved(&dst, bits);
                    self.shift_value(op, bits, c);
                }
                self.write_opd_saved(&dst, bits);
            },
            Insn::Setcc { cc, dst } => {
                self.set_previous_ip();
                self.ea_to_local(&dst);
                self.cond(cc);
                self.b.extend_unsigned_i32_to_i64();
                self.write_opd_saved(&dst, 8);
            },
            Insn::Cmov { cc, bits, dst, src } => {
                self.set_previous_ip();
                self.read_opd(&src, bits);
                self.b.set_local_i64(&self.t_v);
                // the destination is zero extended for 32 bit operands even if not taken
                self.b.get_local_i64(&self.t_v);
                self.get_reg(dst, bits, true);
                self.cond(cc);
                self.b.select();
                self.set_reg(dst, bits, true);
            },
            Insn::Leave { bits } => {
                self.get_reg(5, 64, true);
                self.b.set_local_i64(&self.t_ea);
                self.b.get_local_i64(&self.t_ea);
                self.read_mem(bits);
                self.b.set_local_i64(&self.t_v);
                self.b.get_local_i64(&self.t_ea);
                self.b.const_i64(bits as i64 / 8);
                self.b.add_i64();
                self.set_reg(4, 64, true);
                self.b.get_local_i64(&self.t_v);
                self.set_reg(5, bits, true);
            },
            Insn::Neg { bits, dst } => {
                self.set_previous_ip();
                self.ea_to_local(&dst);
                if self.cur_live_out && has_mem(&dst) {
                    self.materialize();
                    self.b.const_i32(5);
                    self.b.const_i64(0);
                    self.read_opd_saved(&dst, bits);
                    self.b.const_i32(bits as i32);
                    self.b.call_fn4_i32_i64_i64_i32_ret_i64("j64_alu");
                }
                else if !self.cur_live_out {
                    self.pending = None;
                    self.b.const_i64(0);
                    self.read_opd_saved(&dst, bits);
                    self.b.sub_i64();
                    self.mask_result(bits);
                }
                else {
                    self.pending = None;
                    self.read_opd_saved(&dst, bits);
                    self.b.set_local_i64(&self.fl_b);
                    self.b.const_i64(0);
                    self.b.set_local_i64(&self.fl_a);
                    self.b.const_i64(0);
                    self.b.get_local_i64(&self.fl_b);
                    self.b.sub_i64();
                    self.mask_result(bits);
                    self.b.set_local_i64(&self.fl_r);
                    self.b.get_local_i64(&self.fl_r);
                    self.pending = Some(Pending { kind: 2, bits, keep_cf: false });
                }
                self.write_opd_saved(&dst, bits);
            },
            Insn::Not { bits, dst } => {
                self.set_previous_ip();
                self.ea_to_local(&dst);
                self.read_opd_saved(&dst, bits);
                self.b.const_i64(-1);
                self.b.xor_i64();
                self.mask_result(bits);
                self.write_opd_saved(&dst, bits);
            },
            Insn::Bswap { bits, reg } => {
                self.get_reg(reg, bits, true);
                self.b.set_local_i64(&self.t_v);
                if bits == 32 {
                    bswap32(&mut *self.b, &self.t_v);
                }
                else {
                    let hi = self.b.new_local_i64();
                    self.b.get_local_i64(&self.t_v);
                    self.b.const_i64(32);
                    self.b.shr_u_i64();
                    self.b.set_local_i64(&hi);
                    bswap32(&mut *self.b, &self.t_v);
                    self.b.const_i64(32);
                    self.b.shl_i64();
                    bswap32(&mut *self.b, &hi);
                    self.b.or_i64();
                    self.b.free_local_i64(hi);
                }
                self.set_reg(reg, bits, true);
            },
            Insn::Shxd { left, bits, dst, src, count } => {
                self.set_previous_ip();
                self.ea_to_local(&dst);
                self.materialize();
                self.b.const_i32(if left { 36 } else { 37 });
                self.read_opd_saved(&dst, bits);
                self.get_reg(src, bits, true);
                self.b.const_i32(bits as i32 | (count as i32) << 8);
                self.b.call_fn4_i32_i64_i64_i32_ret_i64("j64_alu");
                self.write_opd_saved(&dst, bits);
            },
            Insn::Swapgs => {
                // CPL 0: otherwise the interpreter (#GP)
                self.materialize();
                self.b.load_fixed_u8(cpl as u32);
                self.b.if_void();
                self.retry_exit();
                self.b.block_end();
                let t = self.b.new_local_i64();
                self.b.load_fixed_i64(gs_base as u32);
                self.b.set_local_i64(&t);
                self.b.const_i32(gs_base as i32);
                self.b.load_fixed_i64(kernel_gs_base as u32);
                self.b.store_aligned_i64(0);
                self.b.const_i32(kernel_gs_base as i32);
                self.b.get_local_i64(&t);
                self.b.store_aligned_i64(0);
                self.b.free_local_i64(t);
                // (the 32-bit view of the base, as the interpreter keeps it)
                self.b.const_i32(unsafe { segment_offsets.offset(GS as isize) } as i32);
                self.b.load_fixed_i32(gs_base as u32);
                self.b.store_aligned_i32(0);
            },
            Insn::Imul { op, bits, dst, a, b } => {
                self.set_previous_ip();
                self.pending = None;
                self.ea_to_local(&a);
                self.ea_to_local(&b);
                if op == 24 && !self.cur_live_out {
                    // imul with its flags not needed: the product's low half (the same signed or unsigned)
                    self.read_opd_saved(&a, bits);
                    self.read_opd_saved(&b, bits);
                    self.b.mul_i64();
                    self.mask_result(bits);
                    self.set_reg(dst, bits, true);
                    return;
                }
                self.b.const_i32(op as i32);
                self.read_opd_saved(&a, bits);
                self.read_opd_saved(&b, bits);
                self.b.const_i32(bits as i32);
                self.b.call_fn4_i32_i64_i64_i32_ret_i64("j64_alu");
                self.set_reg(dst, bits, true);
            },
            Insn::Xchg { bits, a, b } => {
                // (the memory operand is written first: the access that cannot be done here leaves before any change)
                let (a, b) = if has_mem(&b) { (b, a) } else { (a, b) };
                self.ea_to_local(&a);
                let ta = self.b.new_local_i64();
                let tb = self.b.new_local_i64();
                self.read_opd_saved(&a, bits);
                self.b.set_local_i64(&ta);
                self.read_opd_saved(&b, bits);
                self.b.set_local_i64(&tb);
                self.b.get_local_i64(&tb);
                self.write_opd_saved(&a, bits);
                self.b.get_local_i64(&ta);
                self.write_opd_saved(&b, bits);
                self.b.free_local_i64(ta);
                self.b.free_local_i64(tb);
            },
            Insn::X87 { op, bits, mem } => {
                self.ea_to_local(&mem);
                // CR0.EM or TS: the interpreter runs it (and raises #NM)
                self.b.load_fixed_i32(unsafe { crate::cpu::global_pointers::cr } as u32);
                self.b.const_i32(crate::cpu::cpu::CR0_EM | crate::cpu::cpu::CR0_TS);
                self.b.and_i32();
                self.b.if_void();
                self.retry_exit();
                self.b.block_end();
                let (_, store, pop) = x87_form(op).unwrap();
                if !store {
                    // the operand read here (a fault leaves before the FPU changes), then the operation
                    self.b.const_i32(op as i32);
                    self.read_opd_saved(&mem, bits);
                    self.b.const_i64(0);
                    self.b.const_i32(bits as i32);
                    self.b.call_fn4_i32_i64_i64_i32_ret_i64("j64_x87");
                    self.b.drop_();
                }
                else {
                    // the value, written here, then the pop (a fault of the write leaves the stack as it was)
                    self.b.const_i32(op as i32);
                    self.b.const_i64(0);
                    self.b.const_i64(0);
                    self.b.const_i32(bits as i32);
                    self.b.call_fn4_i32_i64_i64_i32_ret_i64("j64_x87");
                    self.write_opd_saved(&mem, bits);
                    if pop {
                        self.b.const_i32(X87_POP as i32);
                        self.b.const_i64(0);
                        self.b.const_i64(0);
                        self.b.const_i32(0);
                        self.b.call_fn4_i32_i64_i64_i32_ret_i64("j64_x87");
                        self.b.drop_();
                    }
                }
            },
            Insn::MulDiv { op, bits, src } => {
                self.ea_to_local(&src);
                if op >= 6 {
                    // (div leaves the flags alone)
                    self.materialize();
                }
                else {
                    self.pending = None;
                }
                self.read_opd_saved(&src, bits);
                self.b.set_local_i64(&self.t_v);
                let wide = bits == 8 && op >= 6;
                if op >= 6 {
                    // the high half of the dividend goes to the helper through memory
                    self.b.const_i32(unsafe { &raw const long_mode::JIT_AUX } as i32);
                    if bits == 8 { self.b.const_i64(0) } else { self.get_reg(2, bits, true) }
                    self.b.store_aligned_i64(0);
                }
                self.b.const_i32(26 + (op as i32 - 4));
                self.get_reg(0, if wide { 16 } else { bits }, true);
                self.b.get_local_i64(&self.t_v);
                self.b.const_i32(bits as i32);
                self.b.call_fn4_i32_i64_i64_i32_ret_i64("j64_alu");
                self.b.set_local_i64(&self.t_a);
                if op >= 6 {
                    self.b.load_fixed_i32(unsafe { &raw const long_mode::JIT_ERR } as u32);
                    self.b.if_void();
                    self.retry_exit();
                    self.b.block_end();
                }
                self.b.load_fixed_i64(unsafe { &raw const long_mode::JIT_AUX2 } as u32);
                self.b.set_local_i64(&self.t_v);
                if bits == 8 {
                    // ax = high:low (remainder:quotient for a division)
                    self.b.get_local_i64(&self.t_v);
                    self.b.const_i64(8);
                    self.b.shl_i64();
                    self.b.get_local_i64(&self.t_a);
                    self.b.or_i64();
                    self.set_reg(0, 16, true);
                }
                else {
                    self.b.get_local_i64(&self.t_a);
                    self.set_reg(0, bits, true);
                    self.b.get_local_i64(&self.t_v);
                    self.set_reg(2, bits, true);
                }
            },
            Insn::Cmpxchg { bits, dst, src, src_rex } => {
                self.ea_to_local(&dst);
                self.read_opd_saved(&dst, bits);
                self.b.set_local_i64(&self.fl_b);
                self.get_reg(0, bits, true);
                self.b.set_local_i64(&self.fl_a);
                self.b.get_local_i64(&self.fl_a);
                self.b.get_local_i64(&self.fl_b);
                self.b.sub_i64();
                self.mask_result(bits);
                self.b.set_local_i64(&self.fl_r);
                self.b.get_local_i64(&self.fl_r);
                self.b.eqz_i64();
                self.b.if_void();
                {
                    self.get_reg(src, bits, src_rex);
                    self.write_opd_saved(&dst, bits);
                }
                self.b.else_();
                {
                    self.b.get_local_i64(&self.fl_b);
                    self.set_reg(0, bits, true);
                }
                self.b.block_end();
                self.pending = Some(Pending { kind: 2, bits, keep_cf: false });
            },
            Insn::Xadd { bits, dst, src, src_rex } => {
                self.ea_to_local(&dst);
                self.read_opd_saved(&dst, bits);
                self.b.set_local_i64(&self.fl_a);
                self.get_reg(src, bits, src_rex);
                self.b.set_local_i64(&self.fl_b);
                self.b.get_local_i64(&self.fl_a);
                self.b.get_local_i64(&self.fl_b);
                self.b.add_i64();
                self.mask_result(bits);
                self.b.set_local_i64(&self.fl_r);
                if has_mem(&dst) {
                    self.b.get_local_i64(&self.fl_r);
                    self.write_opd_saved(&dst, bits);
                    self.b.get_local_i64(&self.fl_a);
                    self.set_reg(src, bits, src_rex);
                }
                else {
                    self.b.get_local_i64(&self.fl_a);
                    self.set_reg(src, bits, src_rex);
                    self.b.get_local_i64(&self.fl_r);
                    self.write_opd_saved(&dst, bits);
                }
                self.pending = Some(Pending { kind: 0, bits, keep_cf: false });
            },
            Insn::Pushf => {
                self.materialize();
                // lazy flags of the interpreter: it pushes them itself
                self.b.load_fixed_i32(flags_changed as u32);
                self.b.if_void();
                self.retry_exit();
                self.b.block_end();
                self.set_previous_ip();
                self.b.load_fixed_i32(flags as u32);
                self.b.const_i32(!(FLAG_VM | FLAG_RF));
                self.b.and_i32();
                self.b.const_i32(FLAGS_DEFAULT);
                self.b.or_i32();
                self.b.extend_unsigned_i32_to_i64();
                self.b.set_local_i64(&self.t_v);
                self.get_reg(4, 64, true);
                self.b.const_i64(8);
                self.b.sub_i64();
                self.b.set_local_i64(&self.t_ea);
                self.b.get_local_i64(&self.t_ea);
                self.b.get_local_i64(&self.t_v);
                self.write_mem(64);
                self.fault_check();
                self.smc_check();
                self.b.get_local_i64(&self.t_ea);
                self.set_reg(4, 64, true);
            },
            Insn::IfFlag { set } => {
                // CPL 0 (IOPL is at least the CPL): otherwise the interpreter (#GP or not)
                self.materialize();
                self.b.load_fixed_u8(cpl as u32);
                self.b.if_void();
                self.retry_exit();
                self.b.block_end();
                self.b.const_i32(flags as i32);
                self.b.load_fixed_i32(flags as u32);
                if set {
                    self.b.const_i32(FLAG_INTERRUPT);
                    self.b.or_i32();
                }
                else {
                    self.b.const_i32(!FLAG_INTERRUPT);
                    self.b.and_i32();
                }
                self.b.store_aligned_i32(0);
                if set {
                    // the next instruction runs before an interrupt: the dispatcher sees the shadow
                    self.b.const_i32(unsafe { &raw mut crate::cpu::cpu::interrupt_shadow } as i32);
                    self.b.const_i32(1);
                    self.b.store_u8(0);
                    let (next, n) = (self.next, self.n);
                    self.exit_const_kind(next, n, 0);
                }
            },
            Insn::Rdtsc | Insn::Rdtscp => {
                self.b.const_i32(30);
                self.b.const_i64(0);
                self.b.const_i64(0);
                self.b.const_i32(64);
                self.b.call_fn4_i32_i64_i64_i32_ret_i64("j64_alu");
                self.b.set_local_i64(&self.t_a);
                self.b.load_fixed_i32(unsafe { &raw const long_mode::JIT_ERR } as u32);
                self.b.if_void();
                self.retry_exit();
                self.b.block_end();
                self.b.get_local_i64(&self.t_a);
                self.set_reg(0, 32, true);
                self.b.get_local_i64(&self.t_a);
                self.b.const_i64(32);
                self.b.shr_u_i64();
                self.set_reg(2, 32, true);
                if matches!(*insn, Insn::Rdtscp) {
                    self.b.load_fixed_i32(unsafe { &raw const crate::cpu::instructions_0f::TSC_AUX } as u32);
                    self.b.extend_unsigned_i32_to_i64();
                    self.set_reg(1, 32, true);
                }
            },
            Insn::SseMov { load, aligned, x, rm } => {
                let mem = unsafe { crate::cpu::memory::mem8 } as u32;
                match rm {
                    Opd::Reg(n2, _) => {
                        let (d, sr) = if load { (x, n2) } else { (n2, x) };
                        for half in [0u32, 8] {
                            self.b.const_i32((xmm_addr(d) + half) as i32);
                            self.b.load_fixed_i64(xmm_addr(sr) + half);
                            self.b.store_aligned_i64(0);
                        }
                    },
                    _ => {
                        self.ea_to_local(&rm);
                        self.mem128_host(!load, aligned);
                        for half in [0u32, 8] {
                            if load {
                                self.b.const_i32((xmm_addr(x) + half) as i32);
                                self.b.get_local(&self.t_h);
                                self.b.ram_load_i64(mem + half);
                                self.b.store_aligned_i64(0);
                            }
                            else {
                                self.b.get_local(&self.t_h);
                                self.b.load_fixed_i64(xmm_addr(x) + half);
                                self.b.ram_store_i64(mem + half);
                            }
                        }
                    },
                }
            },
            Insn::SseLane { op, x, rm, imm } => {
                // the source to SSE_SRC, then the helper works on the register in memory
                self.sse_src128(&rm);
                self.b.const_i32((&raw mut SSE_SRC) as i32);
                self.b.get_local_i64(&self.t_v);
                self.b.store_aligned_i64(0);
                self.b.const_i32((&raw mut SSE_SRC) as i32 + 8);
                self.b.get_local_i64(&self.t_a);
                self.b.store_aligned_i64(0);
                self.b.const_i32(40 + op as i32);
                self.b.const_i64(x as i64 | (imm as i64) << 8);
                self.b.const_i64(0);
                self.b.const_i32(0);
                self.b.call_fn4_i32_i64_i64_i32_ret_i64("j64_alu");
                self.b.drop_();
            },
            Insn::SseLogic { op, x, rm } => {
                self.sse_src128(&rm);
                for (half, t) in [(0u32, true), (8, false)] {
                    self.b.const_i32((xmm_addr(x) + half) as i32);
                    self.b.load_fixed_i64(xmm_addr(x) + half);
                    if op == 3 {
                        self.b.const_i64(-1);
                        self.b.xor_i64();
                    }
                    if t { self.b.get_local_i64(&self.t_v) } else { self.b.get_local_i64(&self.t_a) }
                    match op {
                        0 => self.b.xor_i64(),
                        1 => self.b.or_i64(),
                        _ => self.b.and_i64(),
                    }
                    self.b.store_aligned_i64(0);
                }
            },
            Insn::SseMovd { to_xmm, bits, x, rm } => {
                if to_xmm {
                    self.ea_to_local(&rm);
                    self.read_opd_saved(&rm, bits);
                    self.b.set_local_i64(&self.t_v);
                    self.b.const_i32(xmm_addr(x) as i32);
                    self.b.get_local_i64(&self.t_v);
                    self.b.store_aligned_i64(0);
                    self.b.const_i32((xmm_addr(x) + 8) as i32);
                    self.b.const_i64(0);
                    self.b.store_aligned_i64(0);
                }
                else {
                    self.ea_to_local(&rm);
                    self.b.load_fixed_i64(xmm_addr(x));
                    if bits == 32 {
                        self.b.const_i64(0xFFFF_FFFF);
                        self.b.and_i64();
                    }
                    self.write_opd_saved(&rm, bits);
                }
            },
            Insn::SseMovq { load, x, rm } => {
                if load {
                    match rm {
                        Opd::Reg(n2, _) => self.b.load_fixed_i64(xmm_addr(n2)),
                        _ => self.read_opd(&rm, 64),
                    }
                    self.b.set_local_i64(&self.t_v);
                    self.b.const_i32(xmm_addr(x) as i32);
                    self.b.get_local_i64(&self.t_v);
                    self.b.store_aligned_i64(0);
                    self.b.const_i32((xmm_addr(x) + 8) as i32);
                    self.b.const_i64(0);
                    self.b.store_aligned_i64(0);
                }
                else {
                    match rm {
                        Opd::Reg(n2, _) => {
                            self.b.const_i32(xmm_addr(n2) as i32);
                            self.b.load_fixed_i64(xmm_addr(x));
                            self.b.store_aligned_i64(0);
                            self.b.const_i32((xmm_addr(n2) + 8) as i32);
                            self.b.const_i64(0);
                            self.b.store_aligned_i64(0);
                        },
                        _ => {
                            self.ea_to_local(&rm);
                            self.b.load_fixed_i64(xmm_addr(x));
                            self.write_opd_saved(&rm, 64);
                        },
                    }
                }
            },
            Insn::SsePunpcklqdq { x, rm } => {
                self.sse_src128(&rm);
                self.b.const_i32((xmm_addr(x) + 8) as i32);
                self.b.get_local_i64(&self.t_v);
                self.b.store_aligned_i64(0);
            },
            Insn::Sext { opcode, bits } => {
                if opcode == 0x98 {
                    let half = bits / 2;
                    self.get_reg(0, half, true);
                    self.b.const_i64(64 - half as i64);
                    self.b.shl_i64();
                    self.b.const_i64(64 - half as i64);
                    self.b.shr_s_i64();
                    self.set_reg(0, bits, true);
                }
                else {
                    self.b.const_i64(0);
                    self.get_reg(0, bits, true);
                    self.b.const_i64(bits as i64 - 1);
                    self.b.shr_u_i64();
                    self.b.const_i64(1);
                    self.b.and_i64();
                    self.b.sub_i64();
                    self.set_reg(2, bits, true);
                }
            },
            Insn::Bt { op, bits, dst, idx } => {
                self.set_previous_ip();
                let live = self.cur_live_out;
                if live {
                    // only the carry flag changes: the rest has to be in memory
                    self.materialize();
                }
                // bit index -> t_a, address (memory operands) -> t_ea
                match (dst, idx) {
                    (Opd::Mem(ea), Opd::Reg(m, rex)) => {
                        // the bit offset may address beyond the operand
                        self.get_reg(m, bits, rex);
                        if bits < 64 {
                            self.b.const_i64(64 - bits as i64);
                            self.b.shl_i64();
                            self.b.const_i64(64 - bits as i64);
                            self.b.shr_s_i64();
                        }
                        self.b.set_local_i64(&self.t_a);
                        self.ea(&ea, true);
                        self.b.get_local_i64(&self.t_a);
                        self.b.const_i64(3);
                        self.b.shr_s_i64();
                        self.b.const_i64(!(bits as i64 / 8 - 1));
                        self.b.and_i64();
                        self.b.add_i64();
                        self.b.set_local_i64(&self.t_ea);
                        self.b.get_local_i64(&self.t_a);
                        self.b.const_i64(bits as i64 - 1);
                        self.b.and_i64();
                        self.b.set_local_i64(&self.t_a);
                    },
                    (Opd::Mem(ea), Opd::Imm(i)) => {
                        self.ea(&ea, true);
                        self.b.set_local_i64(&self.t_ea);
                        self.b.const_i64(i as i64 & (bits as i64 - 1));
                        self.b.set_local_i64(&self.t_a);
                    },
                    (_, Opd::Reg(m, rex)) => {
                        self.get_reg(m, bits, rex);
                        self.b.const_i64(bits as i64 - 1);
                        self.b.and_i64();
                        self.b.set_local_i64(&self.t_a);
                    },
                    (_, Opd::Imm(i)) => {
                        self.b.const_i64(i as i64 & (bits as i64 - 1));
                        self.b.set_local_i64(&self.t_a);
                    },
                    _ => unreachable!(),
                }
                self.read_opd_saved(&dst, bits);
                self.b.set_local_i64(&self.t_v);
                if live {
                    self.b.get_local_i64(&self.t_v);
                    self.b.get_local_i64(&self.t_a);
                    self.b.shr_u_i64();
                    self.b.const_i64(1);
                    self.b.and_i64();
                    self.b.set_local_i64(&self.fl_r);
                }
                if live {
                    // set before the write: when the write changes this code the exit stores it
                    self.pending = Some(Pending { kind: 3, bits, keep_cf: false });
                }
                if op != 0 {
                    self.b.get_local_i64(&self.t_v);
                    self.b.const_i64(1);
                    self.b.get_local_i64(&self.t_a);
                    self.b.shl_i64();
                    match op {
                        1 => self.b.or_i64(),
                        2 => {
                            self.b.const_i64(-1);
                            self.b.xor_i64();
                            self.b.and_i64();
                        },
                        _ => self.b.xor_i64(),
                    }
                    self.mask_result(bits);
                    self.write_opd_saved(&dst, bits);
                }
            },
            Insn::Str { opcode, rep, bits, asz32, seg } => {
                self.set_previous_ip();
                let simple = rep == 0 && !asz32 && seg < 0 && matches!(opcode, 0xA4 | 0xA5 | 0xAA | 0xAB | 0xAC | 0xAD);
                if !simple {
                    self.exit_interp();
                    return;
                }
                let step = bits as i64 / 8;
                // delta: +step, or -step when the direction flag is set
                let delta = |g: &mut Gen| {
                    g.b.const_i64(-step);
                    g.b.const_i64(step);
                    g.b.load_fixed_i32(flags as u32);
                    g.b.const_i32(FLAG_DIRECTION);
                    g.b.and_i32();
                    g.b.select();
                };
                match opcode {
                    0xAC | 0xAD => {
                        self.get_reg(6, 64, true);
                        self.read_mem(bits);
                        self.fault_check();
                        self.set_reg(0, bits, true);
                        self.get_reg(6, 64, true);
                        delta(self);
                        self.b.add_i64();
                        self.set_reg(6, 64, true);
                    },
                    0xAA | 0xAB => {
                        self.get_reg(7, 64, true);
                        self.get_reg(0, bits, true);
                        self.b.set_local_i64(&self.t_v);
                        self.b.set_local_i64(&self.t_ea);
                        self.b.get_local_i64(&self.t_ea);
                        self.b.get_local_i64(&self.t_v);
                        self.write_mem(bits);
                        self.fault_check();
                        self.smc_check();
                        self.get_reg(7, 64, true);
                        delta(self);
                        self.b.add_i64();
                        self.set_reg(7, 64, true);
                    },
                    _ => {
                        self.get_reg(6, 64, true);
                        self.read_mem(bits);
                        self.fault_check();
                        self.b.set_local_i64(&self.t_v);
                        self.get_reg(7, 64, true);
                        self.b.set_local_i64(&self.t_ea);
                        self.b.get_local_i64(&self.t_ea);
                        self.b.get_local_i64(&self.t_v);
                        self.write_mem(bits);
                        self.fault_check();
                        self.smc_check();
                        self.get_reg(6, 64, true);
                        delta(self);
                        self.b.add_i64();
                        self.set_reg(6, 64, true);
                        self.get_reg(7, 64, true);
                        delta(self);
                        self.b.add_i64();
                        self.set_reg(7, 64, true);
                    },
                }
            },
            Insn::Jcc { .. } | Insn::Jmp { .. } | Insn::Call { .. } | Insn::Ret { .. }
            | Insn::CallInd { .. } | Insn::JmpInd { .. } => {
                unreachable!()
            },
        }
        let _ = self.t_a.idx();
    }

    /// the host address in ram of the 16 bytes at t_ea into t_h (the access leaves for the interpreter when it
    /// cannot be done here, and when an aligned one is not aligned: it raises the exception)
    fn mem128_host(&mut self, write: bool, aligned: bool) {
        if aligned {
            self.b.get_local_i64(&self.t_ea);
            self.b.wrap_i64_to_i32();
            self.b.const_i32(15);
            self.b.and_i32();
            self.b.if_void();
            self.retry_exit();
            self.b.block_end();
        }
        self.b.get_local_i64(&self.t_ea);
        self.b.set_local_i64(&self.t_fa);
        self.tlb_hit(128, write);
        self.b.if_i32();
        self.tlb_ram_address();
        self.b.else_();
        self.retry_exit();
        self.b.const_i32(0);
        self.b.block_end();
        self.b.set_local(&self.t_h);
    }

    /// the 128 bit source operand of an sse instruction (xmm register, or aligned memory): low half in
    /// t_v, high half in t_a
    fn sse_src128(&mut self, rm: &Opd) {
        let mem = unsafe { crate::cpu::memory::mem8 } as u32;
        match *rm {
            Opd::Reg(n2, _) => {
                self.b.load_fixed_i64(xmm_addr(n2));
                self.b.set_local_i64(&self.t_v);
                self.b.load_fixed_i64(xmm_addr(n2) + 8);
                self.b.set_local_i64(&self.t_a);
            },
            _ => {
                self.ea_to_local(rm);
                self.mem128_host(false, true);
                self.b.get_local(&self.t_h);
                self.b.ram_load_i64(mem);
                self.b.set_local_i64(&self.t_v);
                self.b.get_local(&self.t_h);
                self.b.ram_load_i64(mem + 8);
                self.b.set_local_i64(&self.t_a);
            },
        }
    }

    /// continue at `target`: in another basic block of this function if it has been compiled,
    /// otherwise leave the function
    fn transfer(&mut self, target: u64) {
        let off = target.wrapping_sub(self.start);
        if target >= self.start && off < 4096 {
            if let Some(&idx) = self.block_index.get(&(off as usize)) {
                if self.live_in.get(&(off as usize)).copied().unwrap_or(true) {
                    self.materialize();
                }
                self.pending = None;
                self.b.get_local(&self.n_local);
                self.b.const_i32(self.n);
                self.b.add_i32();
                self.b.set_local(&self.n_local);
                self.b.const_i32(idx as i32);
                self.b.set_local(&self.pc);
                self.b.br(self.loop_label);
                return;
            }
        }
        let n = self.n;
        self.exit_const(target, n);
    }
}

/// Compiles the code starting at `rip` (the rest of its page) to one wasm function: all
/// instructions that can be reached from `rip` through supported instructions and jumps inside
/// the page become basic blocks of a small dispatch loop. Returns the number of instructions.
/// Binary search over the sorted `keys[lo..hi]` for the value of `key`: `leaf` emits the code for the
/// matching position; a value that is not there returns from the function (`ret_on_miss`) or traps
fn search(b: &mut WasmBuilder, key: &WasmLocal, keys: &[i32], lo: usize, hi: usize, leaf: &mut dyn FnMut(&mut WasmBuilder, usize), ret_on_miss: bool) {
    if hi - lo == 1 {
        b.get_local(key);
        b.const_i32(keys[lo]);
        b.eq_i32();
        b.if_void();
        leaf(b, lo);
        b.else_();
        if ret_on_miss { b.return_() } else { b.unreachable() }
        b.block_end();
    }
    else {
        let mid = (lo + hi) / 2;
        b.get_local(key);
        b.const_i32(keys[mid]);
        b.ltu_i32();
        b.if_void();
        search(b, key, keys, lo, mid, leaf, ret_on_miss);
        b.else_();
        search(b, key, keys, mid, hi, leaf, ret_on_miss);
        b.block_end();
    }
}

/// pushes the byte swapped low 32 bits of the i64 local `v` (as an i64)
fn bswap32(b: &mut WasmBuilder, v: &WasmLocalI64) {
    let terms: [(u64, i64); 4] = [(0xFF, 24), (0xFF00, 8), (0xFF00, -8), (0xFF, -24)];
    for (i, &(mask, shift)) in terms.iter().enumerate() {
        b.get_local_i64(v);
        if shift < 0 {
            b.const_i64(-shift);
            b.shr_u_i64();
        }
        b.const_i64(mask as i64);
        b.and_i64();
        if shift > 0 {
            b.const_i64(shift);
            b.shl_i64();
        }
        if i > 0 {
            b.or_i64();
        }
    }
}

unsafe fn generate(b: &mut WasmBuilder, rip: u64, code: &[u8], ext: &[u8], seeds: &[u16], spec: &[u16], stop: &[u64; 64]) -> Option<u32> {
    use std::collections::{BTreeMap, BTreeSet};

    // discover the reachable instructions
    let mut decoded: BTreeMap<usize, (Insn, usize)> = BTreeMap::new();
    let mut leaders: BTreeSet<usize> = BTreeSet::new();
    let mut work = vec![];
    for &e in seeds {
        if leaders.insert(e as usize) {
            work.push(e as usize);
        }
    }
    let internal = |target: u64| -> Option<usize> {
        let off = target.wrapping_sub(rip);
        if target >= rip && (off as usize) < code.len() { Some(off as usize) } else { None }
    };
    // which instruction covers each byte: streams that decode the same bytes differently (the guesses
    // of `spec` can start in the middle of an instruction) must not interleave in the output
    let mut owner = vec![0xFFFFu16; code.len()];
    let mut spec_left = Some(spec);
    loop {
    while let Some(mut off) = work.pop() {
        loop {
            if decoded.contains_key(&off) || decoded.len() >= MAX_INSTRUCTIONS as usize || off >= code.len() {
                break;
            }
            // (an entry another module of the page serves: left to it)
            if bit(stop, off) && !seeds.contains(&(off as u16)) {
                break;
            }
            let decoded_insn = decode(&code[off..], rip.wrapping_add(off as u64)).or_else(|| {
                if DISABLE_MASK >> 24 & 1 != 0 { return None }
                interp_len(&code[off..]).or_else(|| full_len(&code[off..])).map(|l| (Insn::Interp, l))
            }).or_else(|| {
                // an instruction that continues into the next page: the interpreter runs it (the length
                // comes from the bytes after the page if they are the next page's: it checks)
                if DISABLE_MASK >> 24 & 1 != 0 || off + 15 <= code.len() || ext.len() <= code.len() { return None }
                let w = &ext[off..];
                if STRADDLE_NATIVE {
                    // compiled from the next physical page's bytes: the module is code of that page too,
                    // and its slots check that the next virtual page maps there (Block::straddle)
                    if let Some((insn, l)) = decode(w, rip.wrapping_add(off as u64)) {
                        if off + l > code.len() && !matches!(insn, Insn::Jcc { .. } | Insn::Jmp { .. } | Insn::Call { .. }) {
                            GEN_STRADDLE = true;
                            return Some((insn, l));
                        }
                    }
                }
                let l = decode(w, rip.wrapping_add(off as u64)).map(|(_, l)| l).or_else(|| interp_len(w)).or_else(|| full_len(w))?;
                if off + l > code.len() { Some((Insn::Interp, l)) } else { None }
            });
            let Some((insn, len)) = decoded_insn else {
                count_unsupported(&code[off..]);
                break;
            };
            if off + len > code.len() && !matches!(insn, Insn::Interp) && !GEN_STRADDLE {
                break;
            }
            match insn {
                Insn::Jcc { target, .. } | Insn::Jmp { target } if !is_canonical(target) => break,
                Insn::Call { target } if !is_canonical(target) => break,
                _ => {},
            }
            let end = (off + len).min(code.len());
            if owner[off..end].iter().any(|&o| o != 0xFFFF) {
                break;
            }
            for o in owner[off..end].iter_mut() {
                *o = off as u16;
            }
            decoded.insert(off, (insn, len));
            match insn {
                Insn::Jcc { target, .. } => {
                    if let Some(t) = internal(target) {
                        if leaders.insert(t) {
                            work.push(t);
                        }
                    }
                    off += len;
                },
                Insn::Jmp { target } => {
                    if let Some(t) = internal(target) {
                        if leaders.insert(t) {
                            work.push(t);
                        }
                    }
                    break;
                },
                Insn::Call { target } => {
                    // the callee and the return address are likely entries
                    if let Some(t) = internal(target) {
                        if leaders.insert(t) {
                            work.push(t);
                        }
                    }
                    if off + len < code.len() && leaders.insert(off + len) {
                        work.push(off + len);
                    }
                    break;
                },
                Insn::CallInd { .. } => {
                    if off + len < code.len() && leaders.insert(off + len) {
                        work.push(off + len);
                    }
                    break;
                },
                Insn::Ret { .. } | Insn::JmpInd { .. } => break,
                Insn::IfFlag { set: true } => {
                    // sti leaves the module: the instruction after it is an entry
                    if off + len < code.len() && leaders.insert(off + len) {
                        work.push(off + len);
                    }
                    break;
                },
                Insn::Interp | Insn::Str { .. } => {
                    // the module leaves for the interpreter here (a string instruction that is not simple)
                    // and comes back at the next instruction: a block start
                    let simple = matches!(insn, Insn::Str { rep: 0, asz32: false, seg, opcode, .. } if seg < 0 && matches!(opcode, 0xA4 | 0xA5 | 0xAA | 0xAB | 0xAC | 0xAD));
                    if !simple && off + len < code.len() && leaders.insert(off + len) {
                        work.push(off + len);
                    }
                    off += len;
                },
                _ => off += len,
            }
        }
    }
    match spec_left.take() {
        Some(sp) => {
            for &e in sp {
                if leaders.insert(e as usize) {
                    work.push(e as usize);
                }
            }
        },
        None => break,
    }
    }
    if !seeds.iter().any(|&e| decoded.contains_key(&(e as usize))) {
        return None;
    }

    // basic blocks: runs of instructions that start at a leader or after a gap
    let mut block_starts: Vec<usize> = vec![];
    let mut prev_end = usize::MAX;
    for (&off, &(_, len)) in decoded.iter() {
        if leaders.contains(&off) || off != prev_end {
            block_starts.push(off);
        }
        prev_end = off + len;
    }
    let mut block_index = HashMap::new();
    for (i, &off) in block_starts.iter().enumerate() {
        block_index.insert(off, i);
    }

    GEN_STARTS = block_starts.iter().map(|&o| o as u16).collect();
    GEN_COVERED = decoded.keys().map(|&o| o as u16).collect();
    STAT_DECODED = STAT_DECODED.wrapping_add(decoded.len() as u32);
    STAT_BLOCKS = STAT_BLOCKS.wrapping_add(block_starts.len() as u32);
    GEN_RMW = decoded.values().any(|(i, _)| is_rmw(i));
    let (live_out, live_in) = flag_liveness(&decoded, &block_starts, rip, code.len());

    b.reset();

    // (a module can be entered by a chain of modules without the dispatcher: it sets up what
    // `call_block` does)
    for (addr, v) in [(&raw const FLAGS[FAULT] as u32, 0), (&raw const FLAGS[SMC] as u32, 0), (&raw const EXECUTING_PAGE as u32, GEN_PAGE as i32)] {
        b.const_i32(addr as i32);
        b.const_i32(v);
        b.store_aligned_i32(0);
    }

    // flags computed lazily by 32 bit code are materialised once on entry
    b.load_fixed_i32(flags_changed as u32);
    b.if_void();
    b.call_fn0("j64_materialize_flags");
    b.block_end();

    let n_local = b.new_local();
    let pc = b.new_local();
    let t_ea = b.new_local_i64();
    let t_v = b.new_local_i64();
    let t_a = b.new_local_i64();
    let t_fa = b.new_local_i64();
    let t_fv = b.new_local_i64();
    let t_fp = b.new_local_i64();
    let t_fe = b.new_local();
    let t_h = b.new_local();
    let fl_a = b.new_local_i64();
    let fl_b = b.new_local_i64();
    let fl_r = b.new_local_i64();
    let base = b.new_local_i64();
    b.load_fixed_i32(rip_hi as u32);
    b.extend_unsigned_i32_to_i64();
    b.const_i64(32);
    b.shl_i64();
    b.load_fixed_i32(instruction_pointer as u32);
    b.extend_unsigned_i32_to_i64();
    b.or_i64();
    b.const_i64(!0xFFFi64);
    b.and_i64();
    b.set_local_i64(&base);
    // the entry: the basic block that starts at the page offset of rip (the dispatcher only calls
    // the module at offsets it serves)
    {
        let off = b.new_local();
        b.load_fixed_i32(instruction_pointer as u32);
        b.const_i32(0xFFF);
        b.and_i32();
        b.set_local(&off);
        let keys: Vec<i32> = block_starts.iter().map(|&o| o as i32).collect();
        search(b, &off, &keys, 0, keys.len(), &mut |b, i| {
            b.const_i32(i as i32);
            b.set_local(&pc);
        }, true);
        b.free_local(off);
    }
    let regs: Vec<WasmLocalI64> = (0..16).map(|_| b.new_local_i64()).collect();
    let (mut reg_loaded, mut reg_written) = (0u16, 0u16);
    for (insn, _) in decoded.values() {
        let (r, w) = insn_regs(insn);
        reg_loaded |= r;
        reg_written |= w;
    }
    for n in 0..16u8 {
        if reg_loaded >> n & 1 == 0 { continue }
        b.load_fixed_i32(lo_addr(n));
        b.extend_unsigned_i32_to_i64();
        b.load_fixed_i32(hi_addr(n));
        b.extend_unsigned_i32_to_i64();
        b.const_i64(32);
        b.shl_i64();
        b.or_i64();
        b.set_local_i64(&regs[n as usize]);
    }
    let jr = b.new_local();
    let jw = b.new_local();
    {
        use crate::cpu::long_mem::*;
        b.load_fixed_u8(cpl as u32);
        b.const_i32(3);
        b.eq_i32();
        b.const_i32(JTLB_TABLE_BYTES.trailing_zeros() as i32);
        b.shl_i32();
        b.const_i32(jtlb_address() as i32);
        b.add_i32();
        b.set_local(&jr);
        b.get_local(&jr);
        b.const_i32(2 * JTLB_TABLE_BYTES as i32);
        b.add_i32();
        b.set_local(&jw);
    }
    let x_rip = b.new_local_i64();
    let x_extra = b.new_local();
    let x_mode = b.new_local();
    let x_fk = b.new_local();
    let x_ri = b.new_local();
    let exit_label = b.block_void();
    let retry_label = b.block_void();
    let loop_label = b.loop_void();

    let mut g = Gen {
        b, start: rip, base, loop_label, n: 0, n_local, pc, t_ea, t_v, t_a, t_fa, t_fv, t_fp, t_fe, t_h, cur: rip, next: rip, block_index,
        pending: None, fl_a, fl_b, fl_r, live_out, live_in, cur_live_out: true, smc_needed: false, regs, jr, jw, reg_loaded, reg_written, exit_label, x_rip, x_extra, x_mode, retry_label, x_fk, x_ri,
    };

    if decoded.values().any(|(i, _)| is_sse(i)) {
        // sse instructions raise #NM / #UD in some states of cr0 / cr4 (which compiled code cannot change):
        // the interpreter runs the instruction at the entry then
        g.b.load_fixed_i32(cr as u32);
        g.b.const_i32(CR0_EM | CR0_TS);
        g.b.and_i32();
        g.b.load_fixed_i32(cr as u32 + 16);
        g.b.const_i32(CR4_OSFXSR);
        g.b.and_i32();
        g.b.eqz_i32();
        g.b.or_i32();
        g.b.if_void();
        {
            g.b.load_fixed_i32(rip_hi as u32);
            g.b.extend_unsigned_i32_to_i64();
            g.b.const_i64(32);
            g.b.shl_i64();
            g.b.load_fixed_i32(instruction_pointer as u32);
            g.b.extend_unsigned_i32_to_i64();
            g.b.or_i64();
            g.exit_stack_rip(0, 3);
        }
        g.b.block_end();
    }

    // budget: return to the dispatcher now and then so that interrupts can be handled
    g.b.get_local(&g.n_local);
    // (a constant: set once, by smp_init before anything is compiled)
    g.b.const_i32(unsafe { JIT64_LOOP_LIMIT });
    g.b.geu_i32();
    g.b.if_void();
    {
        // continue at the basic block that was about to run
        g.exit_dynamic_pc(&block_starts);
    }
    g.b.block_end();

    // dispatch: nested blocks, br_table to the end of the block whose code follows
    let count = block_starts.len();
    let labels: Vec<Label> = (0..count).map(|_| g.b.block_void()).collect();
    // labels[0] was opened first (outermost); br_table index i must reach the block whose end is
    // followed by the code of basic block i, i.e. the innermost for i = 0
    let ordered: Vec<Label> = labels.iter().rev().copied().collect();
    g.b.get_local(&g.pc);
    g.b.brtable(ordered[count - 1], &mut ordered.iter());

    let mut ended = false;
    let mut total = 0u32;
    let offsets: Vec<usize> = decoded.keys().copied().collect();
    for &off in offsets.iter() {
        let (insn, len) = decoded[&off];
        if g.block_index.contains_key(&off) {
            // start of a basic block: its code follows the end of the matching wasm block
            g.b.block_end();
            g.n = 0;
            g.pending = None;
            ended = false;
        }
        g.cur_live_out = g.live_out.get(&off).copied().unwrap_or(true);
        let cur = rip.wrapping_add(off as u64);
        let next = cur.wrapping_add(len as u64);
        g.cur = cur;
        g.next = next;
        g.n += 1;
        total += 1;

        let body_before = g.b.body_len();
        let kind_i = kind(&insn) as usize;
        match insn {
            Insn::Jcc { cc, target } => {
                g.cond(cc);
                // the taken path may store the flags (its own copy of the compile time state)
                let after_cond = g.pending;
                g.b.if_void();
                g.transfer(target);
                g.b.block_end();
                g.pending = after_cond;
            },
            Insn::Jmp { target } => {
                g.transfer(target);
                ended = true;
            },
            Insn::Call { target } => {
                g.materialize();
                g.get_reg(4, 64, true);
                g.b.const_i64(8);
                g.b.sub_i64();
                g.b.set_local_i64(&g.t_ea);
                g.b.get_local_i64(&g.t_ea);
                g.rip_val(next);
                g.write_mem(64);
                g.b.get_local_i64(&g.t_ea);
                g.set_reg(4, 64, true);
                let n = g.n;
                g.exit_const(target, n);
                ended = true;
            },
            Insn::CallInd { src } => {
                g.materialize();
                let target = g.b.new_local_i64();
                g.read_opd(&src, 64);
                g.b.set_local_i64(&target);
                g.check_canonical_or_retry(&target);
                g.get_reg(4, 64, true);
                g.b.const_i64(8);
                g.b.sub_i64();
                g.b.set_local_i64(&g.t_ea);
                g.b.get_local_i64(&g.t_ea);
                g.rip_val(next);
                g.write_mem(64);
                g.b.get_local_i64(&g.t_ea);
                g.set_reg(4, 64, true);
                g.b.get_local_i64(&target);
                g.exit_jump();
                g.b.free_local_i64(target);
                ended = true;
            },
            Insn::JmpInd { src } => {
                g.materialize();
                let target = g.b.new_local_i64();
                g.read_opd(&src, 64);
                g.b.set_local_i64(&target);
                g.check_canonical_or_retry(&target);
                g.b.get_local_i64(&target);
                g.exit_jump();
                g.b.free_local_i64(target);
                ended = true;
            },
            Insn::Ret { adj } => {
                g.materialize();
                let target = g.b.new_local_i64();
                g.get_reg(4, 64, true);
                g.b.set_local_i64(&g.t_ea);
                g.b.get_local_i64(&g.t_ea);
                g.read_mem(64);
                g.b.set_local_i64(&target);
                g.check_canonical_or_retry(&target);
                g.b.get_local_i64(&g.t_ea);
                g.b.const_i64(8 + adj as i64);
                g.b.add_i64();
                g.set_reg(4, 64, true);
                g.b.get_local_i64(&target);
                g.exit_jump();
                g.b.free_local_i64(target);
                ended = true;
            },
            _ => {
                g.emit(&insn);
                g.finish_insn();
            },
        }
        KIND_BYTES[kind_i] = KIND_BYTES[kind_i].wrapping_add((g.b.body_len() - body_before) as u32);
        KIND_COUNT[kind_i] += 1;
        // a block that is left right away does not need the check
        g.smc_needed = false;

        // what follows this instruction?
        let follows = off + len;
        let terminator = matches!(insn, Insn::Jmp { .. } | Insn::Call { .. } | Insn::Ret { .. } | Insn::CallInd { .. } | Insn::JmpInd { .. });
        if !terminator {
            if !decoded.contains_key(&follows) {
                // the path ends here: continue in the interpreter
                let n = g.n;
                g.exit_const(next, n);
                ended = true;
            }
            else if g.block_index.contains_key(&follows) {
                // falls through into the next basic block (its code is emitted right after)
                if g.live_in.get(&follows).copied().unwrap_or(true) {
                    g.materialize();
                }
                g.pending = None;
                g.b.get_local(&g.n_local);
                g.b.const_i32(g.n);
                g.b.add_i32();
                g.b.set_local(&g.n_local);
            }
        }
        let _ = ended;
    }
    // after the last instruction: the final wasm block of the dispatcher is closed by its code
    // (all `count` blocks have been closed by the loop above, one per basic block)

    g.b.block_end(); // loop
    g.b.br(g.exit_label);
    g.b.block_end(); // retry
    {
        // shared slow path of memory accesses: store the pending flags, the interpreter runs the instruction
        g.b.get_local(&g.x_fk);
        g.b.const_i32(0);
        g.b.ge_i32();
        g.b.if_void();
        g.b.get_local(&g.x_fk);
        g.b.get_local_i64(&g.fl_a);
        g.b.get_local_i64(&g.fl_b);
        g.b.get_local_i64(&g.fl_r);
        g.b.call_fn4_i32_i64_i64_i64("j64_flags");
        g.b.block_end();
        g.b.get_local_i64(&g.base);
        g.b.get_local(&g.x_ri);
        g.b.extend_signed_i32_to_i64();
        g.b.add_i64();
        g.b.set_local_i64(&g.x_rip);
        g.b.const_i32(3);
        g.b.set_local(&g.x_mode);
    }
    g.b.block_end(); // exit
    g.epilogue();
    let Gen { b, base, n_local, pc, t_ea, t_v, t_a, t_fa, t_fv, t_fp, t_fe, t_h, fl_a, fl_b, fl_r, x_rip, x_extra, x_mode, x_fk, x_ri, regs, jr, jw, .. } = g;
    b.free_local(x_fk);
    b.free_local(x_ri);
    b.free_local(t_h);
    b.free_local(jr);
    b.free_local(jw);
    for r in regs { b.free_local_i64(r) }
    b.free_local_i64(x_rip);
    b.free_local(x_extra);
    b.free_local(x_mode);
    b.free_local(n_local);
    b.free_local_i64(base);
    b.free_local(pc);
    b.free_local_i64(t_ea);
    b.free_local_i64(t_v);
    b.free_local_i64(t_a);
    b.free_local_i64(t_fa);
    b.free_local_i64(t_fv);
    b.free_local_i64(t_fp);
    b.free_local(t_fe);
    b.free_local_i64(fl_a);
    b.free_local_i64(fl_b);
    b.free_local_i64(fl_r);
    let size = b.finish();
    STAT_BYTES = STAT_BYTES.wrapping_add(size as u32);
    if GEN_RECOMPILE { CAT_BYTES[15] = CAT_BYTES[15].wrapping_add(size as u32) }
    Some(total)
}

// ---------------------------------------------------------------------------------------------
// block cache and dispatcher

struct TimeGuard { timed: bool, t0: f64 }
impl Drop for TimeGuard {
    fn drop(&mut self) {
        if self.timed {
            unsafe { TIME_INTERP += (crate::cpu::cpu::js_microtick() - self.t0) * 256.0 }
        }
    }
}

/// the module left an instruction to the interpreter: run it, then look for a module for what follows
pub static mut EXIT_COUNT: [u32; 8] = [0; 8];

unsafe fn interp_one() {
    MEM_MISS = 0;
    EXIT_COUNT[EXIT_KIND as usize & 7] += 1;
    if STEP_PROFILE_ON { step_profile_record_in((EXIT_KIND == 2) as u8) }
    long_mode::step64();
    CHECK = true;
}

/// Runs one step of 64-bit code: a compiled block if there is one at rip, otherwise one
/// interpreted instruction
pub unsafe fn run() {
    DISPATCH_STATS[7] = DISPATCH_STATS[7].wrapping_add(1);
    let checked = CHECK;
    if CHECK {
        CHECK = false;
        if try_run_block() {
            if EXIT_KIND >= 2 {
                interp_one();
                return;
            }
            if CHAIN_BUDGET == 0 {
                CHECK = true;
                return;
            }
            // compiled blocks cannot change the interrupt shadow, the trap flag or the mode, so the
            // next blocks can follow without the checks of cycle_internal; stop after a budget so
            // that timers and interrupts are still serviced by the caller
            let start = *instruction_counter;
            loop {
                if (*instruction_counter).wrapping_sub(start) >= CHAIN_BUDGET {
                    CHECK = true;
                    return;
                }
                if !try_run_block() {
                    break;
                }
                if EXIT_KIND >= 2 {
                    interp_one();
                    return;
                }
            }
        }
    }
    let before = rip();
    if HIST_ON || STEP_PROFILE_ON || HEAT_LIMIT > 0 {
        interp_hooks(before, checked);
        AFTER_EXIT = false;
        long_mode::step64();
        let after = rip();
        if after.wrapping_sub(before) > 15 || THRESHOLD == 0 || (after ^ before) >> 12 != 0 {
            CHECK = true;
            TAIL_KIND = 0;
        }
        return;
    }
    // interpret on: the straight-line code up to the next jump (a potential block start) and the
    // instructions that need the caller's attention
    let start = *instruction_counter;
    SAMPLE_N = SAMPLE_N.wrapping_add(1);
    let timed = SAMPLE_N & 255 == 0;
    let t0 = if timed { crate::cpu::cpu::js_microtick() } else { 0.0 };
    let _guard = TimeGuard { timed, t0 };
    let mut before = before;
    let served = served_bits(before);
    let _bs = if BATCH_STATS { Some(BatchStat::new(before, checked)) } else { None };
    let _heat = PageHeat { start: *instruction_counter, rip: before, user: *cpl == 3 };
    loop {
        long_mode::step64();
        let after = rip();
        if after.wrapping_sub(before) > 15 || THRESHOLD == 0 || (after ^ before) >> 12 != 0 {
            CHECK = true;
            return;
        }
        before = after;
        // straight-line code reached an entry the page's module serves: run it from here
        if served && (*SERVED).bits[(after as usize & 0xFFF) >> 6] >> (after & 63) & 1 != 0 {
            enter_served(after);
            CHECK = true;
            return;
        }
        if interrupt_shadow || *in_hlt || super::cpu::IRQ_CHECK || super::smp::YIELD || *flags & FLAG_TRAP != 0 || !*is_64
            || (*instruction_counter).wrapping_sub(start) >= 24
        {
            if BATCH_STATS {
                let r = if interrupt_shadow { 0 } else if *in_hlt { 1 } else if super::cpu::IRQ_CHECK { 2 } else if super::smp::YIELD { 3 } else if *flags & FLAG_TRAP != 0 { 4 } else if !*is_64 { 5 } else { 6 };
                BATCH_COUNT[r] = BATCH_COUNT[r]; BATCH_END[r] += 1;
            }
            return;
        }
    }
}
pub static mut BATCH_END: [u32; 8] = [0; 8];

/// Page heat (v64's HOT): instructions interpreted per page; a page without a module that reaches
/// PAGE_HOT is compiled, with the entries noted on it (pending seeds), though none of them reached
/// the per-entry threshold
const PAGE_HEAT_ENTRIES: usize = 4096;
static mut PAGE_HEAT: [(u64, u32); PAGE_HEAT_ENTRIES] = [(u64::MAX, 0); PAGE_HEAT_ENTRIES];
static mut PAGE_HOT: u32 = 2000;
struct PageHeat { start: u32, rip: u64, user: bool }
impl Drop for PageHeat {
    fn drop(&mut self) {
        unsafe {
            if PAGE_HOT == 0 || THRESHOLD == u32::MAX || jit::jit_disabled() { return }
            let n = (*instruction_counter).wrapping_sub(self.start);
            let key = self.rip >> 12 | (self.user as u64) << 63;
            let e = &mut PAGE_HEAT[(key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 52) as usize & (PAGE_HEAT_ENTRIES - 1)];
            if e.0 != key {
                *e = (key, 0);
            }
            e.1 = e.1.saturating_add(n);
            if e.1 < PAGE_HOT { return }
            e.1 = 0;
            let Some(phys) = probe_fetch(self.rip, self.user) else { return };
            let bkey = block_key(phys & !0xFFF, self.user);
            if state().blocks.contains_key(&bkey) { return }
            compile(self.rip, self.user);
        }
    }
}

/// The entries the module of the page at `vpn` serves, while the mapping and the module are the ones
/// of `epoch` (the interpreter's straight-line runs enter compiled code at them); a small direct
/// mapped cache of pages, so that the module map is not consulted on every run
#[derive(Clone, Copy)]
struct ServedEntry { vpn: u64, user: bool, epoch: u32, valid: bool, key: u64, bits: [u64; 64] }
const SERVED_ENTRIES: usize = 64;
static mut SERVED_CACHE: [ServedEntry; SERVED_ENTRIES] = [ServedEntry { vpn: u64::MAX, user: false, epoch: 0, valid: false, key: 0, bits: [0; 64] }; SERVED_ENTRIES];
static mut SERVED: *const ServedEntry = std::ptr::null();

/// Whether the module of the page of `r` serves entries (SERVED points to them)
unsafe fn served_bits(r: u64) -> bool {
    let user = *cpl == 3;
    let vpn = r >> 12;
    let e = &mut SERVED_CACHE[(vpn ^ vpn >> 6) as usize & (SERVED_ENTRIES - 1)];
    SERVED = e;
    if e.vpn == vpn && e.user == user && e.epoch == epoch(user) {
        return e.valid;
    }
    e.vpn = vpn;
    e.user = user;
    e.epoch = epoch(user);
    e.valid = false;
    if THRESHOLD == u32::MAX || jit::jit_disabled() {
        return false;
    }
    let Some(phys) = probe_fetch(r, user) else { return false };
    let key = block_key(phys & !0xFFF, user);
    match state().blocks.get(&key) {
        Some(b) if b.state == BlockState::Ready => {
            note_code_vpn(vpn, user);
            e.bits = b.served;
            e.key = key;
            e.valid = true;
        },
        _ => {},
    }
    e.valid
}

/// makes the slot of `r` point to its module (SERVED says that it serves `r`)
unsafe fn enter_served(r: u64) {
    let st = state();
    let si = slot_index(r);
    if st.slots[si].rip != r {
        st.slots[si] = Slot { rip: r, ..SLOT_EMPTY };
    }
    if st.slots[si].state == SLOT_COUNTING {
        refill_slot(r, (*SERVED).key, r as usize & 0xFFF);
    }
}

#[inline(never)]
unsafe fn interp_hooks(before: u64, checked: bool) {
    if AFTER_EXIT { TAIL_KIND = EXIT_KIND as usize & 7 }
    TAIL_COUNT[TAIL_KIND] = TAIL_COUNT[TAIL_KIND].wrapping_add(1);
    if HIST_ON {
        if let Some(p) = probe_fetch(before, *cpl == 3) {
            #[allow(static_mut_refs)]
            let m = PHYS_PAGE_COUNT.get_or_insert_with(HashMap::new);
            let e = m.entry(block_key(p & !0xFFF, *cpl == 3)).or_insert((0, before));
            e.0 += 1;
        }
    }
    if HIST_ON {
        let why = if !checked { let s = &state().slots[slot_index(before)]; if s.rip == before && s.state == SLOT_READY && s.user == (*cpl == 3) { 4 } else { 0 } } else {
            let st = state();
            let s = &st.slots[slot_index(before)];
            if s.rip != before { 1 } else { match s.state { SLOT_COUNTING => 1, SLOT_FAILED => 2, _ => 3 } }
        };
        INTERP_WHY[why] = INTERP_WHY[why].wrapping_add(1);
        { let c = 10 + (*cpl == 3) as usize; INTERP_WHY[c] = INTERP_WHY[c].wrapping_add(1); }
        {
            let class = match probe_fetch(before, *cpl == 3) {
                Some(p) => match state().blocks.get(&block_key(p & !0xFFF, *cpl == 3)) {
                    Some(b) if b.state != BlockState::Failed => {
                        let off = (p & 0xFFF) as usize;
                        // 7 an entry the module serves, 8 inside a compiled block, 9 not compiled (page has a module)
                        if bit(&b.served, off) { 7 } else if bit(&b.covered, off) { 8 } else { 9 }
                    },
                    _ => 5,
                },
                None => 6,
            };
            INTERP_WHY[class] = INTERP_WHY[class].wrapping_add(1);
        }
        if (before >> 12) as u32 == WATCH_PAGE as u32 { WATCH_WHY[why] += 1 }
        {
            let pg = before >> 12;
            if pg as u32 == WATCH_PAGE as u32 { WATCH_PAGE_FULL = pg; WATCH_OFF[(before & 0xFFF) as usize] += 1 }
            let e = &mut PAGE_HIST[(pg ^ pg >> 12 ^ pg >> 24) as usize & 4095];
            if e.0 != pg { *e = (pg, 0) }
            e.1 += 1;
        }
        let e = &mut HIST_RIPS[slot_index(before) & 4095];
        if e.0 != before { *e = (before, 0) }
        e.1 = e.1.wrapping_add(1);
    }
    if HIST_ON && AFTER_EXIT {
        step_profile_record();
    }
    AFTER_EXIT = false;
    if STEP_PROFILE_ON {
        step_profile_record();
    }
    page_heat(before);
    page_heat(before);
}

pub static mut PHYS_PAGE_COUNT: Option<HashMap<u64, (u32, u64)>> = None;

/// debugging: (pages, interpreted instructions) of the pages that were interpreted at least `thr` instructions
#[allow(static_mut_refs)]
pub unsafe fn page_dist(thr: u32, what: u32) -> u32 {
    let mut r = (0u32, 0u32);
    if let Some(m) = PHYS_PAGE_COUNT.as_ref() {
        for &(c, _) in m.values() {
            if c >= thr { r.0 += 1; r.1 = r.1.wrapping_add(c) }
        }
    }
    if what == 0 { r.0 } else { r.1 }
}
/// debugging: the i-th busiest page: what 0 key, 1 count, 2 rip low, 3 rip high
#[allow(static_mut_refs)]
pub unsafe fn top_page(i: u32, what: u32) -> u32 {
    let Some(m) = PHYS_PAGE_COUNT.as_ref() else { return 0 };
    let mut v: Vec<(u64, (u32, u64))> = m.iter().map(|(&k, &c)| (k, c)).collect();
    v.sort_by(|a, b| b.1.0.cmp(&a.1.0));
    match v.get(i as usize) {
        Some(&(k, (c, r))) => match what { 0 => k as u32, 1 => c, 2 => r as u32, _ => (r >> 32) as u32 },
        None => 0,
    }
}
pub static mut PHYS_DUMP_BASE: u32 = 0;
#[allow(static_mut_refs)]
pub unsafe fn block_stats(what: u32) -> u32 {
    let st = state();
    match what {
        0 => st.blocks.len() as u32,
        1 => st.blocks.values().map(|b| b.compiles).sum(),
        2 => st.blocks.values().filter(|b| b.compiles >= 2).count() as u32,
        3 => st.blocks.values().filter(|b| b.compiles >= 4).count() as u32,
        4 => st.blocks.values().map(|b| b.served.iter().map(|w| w.count_ones()).sum::<u32>()).sum(),
        _ => 0,
    }
}
pub unsafe fn phys_byte(phys: u32) -> u32 { *crate::cpu::memory::mem8.offset(phys as isize) as u32 }
pub static mut EXIT_KIND: i32 = 0;
pub static mut TAIL_KIND: usize = 0;
pub static mut TAIL_COUNT: [u32; 8] = [0; 8];
pub static mut SAMPLE_N: u32 = 0;
pub static mut TIME_MODULES: f64 = 0.0;
pub static mut TIME_INTERP: f64 = 0.0;
pub static mut TIME_RUN: f64 = 0.0;
static mut AFTER_EXIT: bool = false;
static mut RMW_HIT: bool = false;

/// interpreted instructions per virtual page (direct mapped): a page that keeps being interpreted is
/// compiled as a whole, with its likely function starts as entries
static mut HEAT: [(u64, i32); 1024] = [(u64::MAX, 0); 1024];
pub static mut HEAT_LIMIT: i32 = 0;
pub static mut HEAT_MAX: u32 = u32::MAX;
pub static mut HEAT_COMPILES: u32 = 0;
pub static mut HEAT_LAST: u64 = 0;
static mut HEURISTIC_SEEDS: bool = false;
/// pending flags stay pending across memory accesses (their slow paths store them)
static mut FLAGS_ACROSS_ACCESSES: bool = true;
pub static mut SHARED_RETRY: bool = false;
/// memory accesses of compiled code through the helpers below instead of inline (smaller code)
pub static mut OUTLINE_MEM: u32 = 0;

/// the body of a module's access function (see Gen::read_mem): (addr i64, table i32) -> value i64,
/// or for writes (addr i64, value i64, table i32); MEM_MISS set when the access cannot be done here
fn access_fn(b: &mut WasmBuilder, bits: u32, write: bool) {
    use crate::cpu::long_mem::*;
    let mem = unsafe { crate::cpu::memory::mem8 } as u32;
    let addr = WasmBuilder::raw_local_i64(0);
    let val = WasmBuilder::raw_local_i64(1);
    let tab = WasmBuilder::raw_local(if write { 2 } else { 1 });
    let e = WasmBuilder::raw_local(if write { 3 } else { 2 });
    b.get_local_i64(&addr);
    b.const_i64(12);
    b.shr_u_i64();
    b.wrap_i64_to_i32();
    b.const_i32(JTLB_MASK as i32);
    b.and_i32();
    b.const_i32(4);
    b.shl_i32();
    b.get_local(&tab);
    b.add_i32();
    b.tee_local(&e);
    b.load_aligned_i64(0);
    b.get_local_i64(&addr);
    b.const_i64(12);
    b.shr_u_i64();
    b.eq_i64();
    if bits > 8 {
        b.get_local_i64(&addr);
        b.wrap_i64_to_i32();
        b.const_i32(0xFFF);
        b.and_i32();
        b.const_i32(0x1000 - bits as i32 / 8);
        b.leu_i32();
        b.and_i32();
    }
    if write { b.if_void() } else { b.if_i64() }
    b.get_local(&e);
    b.load_aligned_i32(JTLB_ENTRY_PHYS);
    b.get_local_i64(&addr);
    b.wrap_i64_to_i32();
    b.add_i32();
    if write {
        b.get_local_i64(&val);
        match bits {
            8 => { b.wrap_i64_to_i32(); b.ram_store_u8(mem); },
            16 => { b.wrap_i64_to_i32(); b.ram_store_u16(mem); },
            32 => { b.wrap_i64_to_i32(); b.ram_store_i32(mem); },
            _ => b.ram_store_i64(mem),
        }
    }
    else {
        match bits {
            8 => { b.ram_load_u8(mem); b.extend_unsigned_i32_to_i64(); },
            16 => { b.ram_load_u16(mem); b.extend_unsigned_i32_to_i64(); },
            32 => { b.ram_load_i32(mem); b.extend_unsigned_i32_to_i64(); },
            _ => b.ram_load_i64(mem),
        }
    }
    b.else_();
    b.const_i32(unsafe { &raw const MEM_MISS } as i32);
    b.const_i32(1);
    b.store_u8(0);
    if !write { b.const_i64(0) }
    b.block_end();
}
/// set by the access helpers when the access cannot be done there (the module leaves with a retry)
pub static mut MEM_MISS: u8 = 0;

#[inline(always)]
unsafe fn jt_lookup(addr: i64, tab: i32, bytes: u32) -> Option<*mut u8> {
    use crate::cpu::long_mem::*;
    let a = addr as u64;
    let vpn = a >> 12;
    let e = (tab as u32 + ((vpn as u32 & JTLB_MASK) << 4)) as *const u8;
    if *(e as *const u64) != vpn || (a as u32 & 0xFFF) > 0x1000 - bytes {
        MEM_MISS = 1;
        return None;
    }
    let phys = (*(e.add(JTLB_ENTRY_PHYS as usize) as *const u32)).wrapping_add(a as u32);
    Some(crate::cpu::memory::mem8.add(phys as usize))
}
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_rd8(addr: i64, tab: i32) -> i64 { match jt_lookup(addr, tab, 1) { Some(p) => *p as i64, None => 0 } }
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_rd16(addr: i64, tab: i32) -> i64 { match jt_lookup(addr, tab, 2) { Some(p) => (p as *const u16).read_unaligned() as i64, None => 0 } }
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_rd32(addr: i64, tab: i32) -> i64 { match jt_lookup(addr, tab, 4) { Some(p) => (p as *const u32).read_unaligned() as i64, None => 0 } }
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_rd64(addr: i64, tab: i32) -> i64 { match jt_lookup(addr, tab, 8) { Some(p) => (p as *const i64).read_unaligned(), None => 0 } }
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_wr8(addr: i64, v: i64, tab: i32) { if let Some(p) = jt_lookup(addr, tab, 1) { *p = v as u8 } }
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_wr16(addr: i64, v: i64, tab: i32) { if let Some(p) = jt_lookup(addr, tab, 2) { (p as *mut u16).write_unaligned(v as u16) } }
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_wr32(addr: i64, v: i64, tab: i32) { if let Some(p) = jt_lookup(addr, tab, 4) { (p as *mut u32).write_unaligned(v as u32) } }
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn j64_wr64(addr: i64, v: i64, tab: i32) { if let Some(p) = jt_lookup(addr, tab, 8) { (p as *mut i64).write_unaligned(v) } }
/// instructions without a template are interpreted inside the module (else it leaves for them)
static mut INPLACE_STEP: bool = true;
/// instructions that continue into the next page compile (from the next physical page's bytes)
static mut STRADDLE_NATIVE: bool = true;
/// the module being generated has such an instruction
static mut GEN_STRADDLE: bool = false;
/// entries visited while their page's module did not serve them join its next compile
static mut PENDING_SEEDS: bool = true;
/// visits of such an entry before it is noted
static mut PENDING_AFTER: u32 = 2;
static mut MISS_LIMIT: u32 = 0;
static mut MISS_BACKOFF_MAX: u32 = 4;
/// noted entries of a page that make it compile again right away (0: only at the threshold)
static mut PENDING_BATCH: usize = 0;
/// warm entries of a page without a module that make it compile (0: only at the threshold)
static mut PENDING_FIRST: usize = 0;
/// supervisor pages: their likely function starts are entries from the first compile on
/// (kernel code is reached through function pointers that direct calls never lead to)
static mut HEURISTIC_KERNEL: bool = false;

#[inline(always)]
unsafe fn page_heat(r: u64) {
    let pg = r >> 12;
    let e = &mut HEAT[(pg ^ pg >> 10 ^ pg >> 20) as usize & 1023];
    if e.0 != pg {
        *e = (pg, 0);
    }
    e.1 += 1;
    if e.1 >= HEAT_LIMIT && HEAT_LIMIT > 0 {
        e.1 = 0;
        page_heat_compile(r);
    }
}

#[inline(never)]
unsafe fn page_heat_compile(r: u64) {
    let user = *cpl == 3;
    let Some(phys) = probe_fetch(r, user) else { return };
    let key = block_key(phys & !0xFFF, user);
    let off = (phys & 0xFFF) as usize;
    let st = state();
    let compiles = match st.blocks.get(&key) {
        Some(b) => {
            if bit(&b.served, off) || bit(&b.failed, off) {
                return;
            }
            b.compiles
        },
        None => 0,
    };
    if compiles >= 4 {
        // the page keeps getting new entries: wait for more heat each time
        let pg = r >> 12;
        let e = &mut HEAT[(pg ^ pg >> 10 ^ pg >> 20) as usize & 1023];
        e.1 = -(HEAT_LIMIT.saturating_mul(1 << (compiles - 3).min(6)));
        if compiles >= 4 && e.1 < 0 && false { return }
    }
    if HEAT_COMPILES >= HEAT_MAX {
        return;
    }
    HEAT_COMPILES += 1;
    HEAT_LAST = r;
    HEURISTIC_SEEDS = true;
    compile(r, user);
    HEURISTIC_SEEDS = false;
    let slot_i = slot_index(r);
    let slot = &mut st.slots[slot_i];
    if slot.rip == r {
        refill_slot(r, key, off);
    }
}

unsafe fn call_block(index: u16, phys_page: u32) {
    DISPATCH_STATS[6] = DISPATCH_STATS[6].wrapping_add(1);
    AFTER_EXIT = true;
    CHAIN_START = *instruction_counter;
    CHAIN_LIMIT = if VERIFY { 0 } else { CHAIN_LIMIT_SET };
    FLAGS[FAULT] = 0;
    FLAGS[SMC] = 0;
    STAT_RUN += 1;
    EXECUTING_PAGE = phys_page;
    let counter_before = *instruction_counter;
    if VERIFY {
        verified_call(index);
        EXECUTING_PAGE = u32::MAX;
        FLAGS[FAULT] = 0;
        return;
    }
    SAMPLE_N = SAMPLE_N.wrapping_add(1);
    if SAMPLE_N & 255 == 0 {
        let t0 = crate::cpu::cpu::js_microtick();
        call_jit_table(index);
        TIME_MODULES += (crate::cpu::cpu::js_microtick() - t0) * 256.0;
    }
    else {
        call_jit_table(index);
    }
    STAT_JIT_INSNS = STAT_JIT_INSNS.wrapping_add((*instruction_counter).wrapping_sub(counter_before) as u32);
    EXECUTING_PAGE = u32::MAX;
    FLAGS[FAULT] = 0;
}

unsafe fn save_regs() -> [i32; 46] {
    let mut s = [0i32; 46];
    for i in 0..8 { s[i] = *reg32.add(i); s[8 + i] = *reg_ext.add(i) }
    for i in 0..16 { s[16 + i] = *reg_hi.add(i) }
    s[32] = *instruction_pointer; s[33] = *rip_hi; s[34] = *flags; s[35] = *flags_changed; s[36] = *previous_ip;
    s[37] = *instruction_counter as i32;
    s
}
unsafe fn restore_regs(s: &[i32; 46]) {
    for i in 0..8 { *reg32.add(i) = s[i]; *reg_ext.add(i) = s[8 + i] }
    for i in 0..16 { *reg_hi.add(i) = s[16 + i] }
    *instruction_pointer = s[32]; *rip_hi = s[33]; *flags = s[34]; *flags_changed = s[35]; *previous_ip = s[36];
    *instruction_counter = s[37] as u32;
}

/// debugging aid (VERIFY): runs the block, then the same number of instructions in the interpreter
/// from the saved state, and records the first differences. Memory written by the block stays
/// written (an instruction that modifies memory runs twice), so only register state is compared.
unsafe fn verified_call(index: u16) {
    let start_rip = rip();
    let before = save_regs();
    #[allow(static_mut_refs)]
    UNDO.clear();
    UNDO_ON = true;
    RMW_HIT = false;
    call_jit_table(index);
    UNDO_ON = false;
    if RMW_HIT {
        // the block ran an instruction in the interpreter (or a string op): its writes cannot be undone
        VERIFY_LOG[63] += 1;
        return;
    }
    // the flags of the compiled code may still be lazy in memory: materialize like the interpreter does
    let after_flags = get_eflags();
    let mut jit = save_regs();
    jit[34] = after_flags;
    let n = (*instruction_counter).wrapping_sub(before[37] as u32);
    // what the compiled block left in memory, then undo its writes
    #[allow(static_mut_refs)]
    let log = UNDO.clone();
    let mut jit_mem = Vec::with_capacity(log.len());
    for &(addr, bits, _) in &log { jit_mem.push(mem_read(addr, bits).ok()) }
    for &(addr, bits, old) in log.iter().rev() { let _ = mem_write(addr, bits, old); }
    restore_regs(&before);
    let mut done = 0;
    while done < n {
        long_mode::step64();
        done += 1;
    }
    let mut interp = save_regs();
    interp[34] = get_eflags();
    VERIFY_LOG[0] += 1;
    let mut diff = None;
    for i in 0..33 {
        let (a, b) = (jit[i], interp[i]);
        if a != b { diff = Some((i, a, b)); break }
    }
    if diff.is_none() && (jit[34] ^ interp[34]) & 0x8D5 != 0 { diff = Some((34, jit[34], interp[34])) }
    if diff.is_none() {
        for (k, &(addr, bits, _)) in log.iter().enumerate() {
            let now = mem_read(addr, bits).ok();
            if now != jit_mem[k] {
                diff = Some((100, addr as i32, now.unwrap_or(0) as i32));
                VERIFY_LOG[60] = (addr >> 32) as u32; VERIFY_LOG[61] = jit_mem[k].unwrap_or(0) as u32; VERIFY_LOG[62] = (jit_mem[k].unwrap_or(0) >> 32) as u32;
                break
            }
        }
    }
    if let Some((i, a, b)) = diff.filter(|_| start_rip >> 48 == 0xFFFF) {
        let k = VERIFY_LOG[1] as usize;
        VERIFY_LOG[1] += 1;
        if k < 6 {
            let o = 2 + k * 8;
            VERIFY_LOG[o] = start_rip as u32; VERIFY_LOG[o + 1] = (start_rip >> 32) as u32;
            VERIFY_LOG[o + 2] = n; VERIFY_LOG[o + 3] = i as u32;
            VERIFY_LOG[o + 4] = a as u32; VERIFY_LOG[o + 5] = b as u32;
            VERIFY_LOG[o + 6] = jit[34] as u32; VERIFY_LOG[o + 7] = interp[34] as u32;
        }
    }
}

/// Blocks are position independent and keyed by the physical address of their first instruction
/// (and the privilege level), so a mapping of the same code at another virtual address (every
/// exec of a program under ASLR) reuses the compiled block.
fn block_key(phys: u32, user: bool) -> u64 { phys as u64 | (user as u64) << 32 }

unsafe fn try_run_block() -> bool {
    if THRESHOLD == u32::MAX || jit::jit_disabled() {
        return false;
    }
    let r = rip();
    let user = *cpl == 3;
    let st = state();
    let si = slot_index(r);
    DISPATCH_STATS[2] = DISPATCH_STATS[2].wrapping_add(1);
    if st.slots[si].rip != r {
        DISPATCH_STATS[3] = DISPATCH_STATS[3].wrapping_add(1);
        st.slots[si] = Slot { rip: r, ..SLOT_EMPTY };
        // first visit: the code may be compiled already (another mapping of the same page)
        slot_first_visit(r, user);
    }
    let slot = &mut st.slots[si];
    match slot.state {
        SLOT_READY => {
            if slot.user != user {
                return false;
            }
            DISPATCH_STATS[0] = DISPATCH_STATS[0].wrapping_add(1);
            if slot.epoch != epoch(user) || INDEX_GEN[slot.index as usize] != slot.gen {
                DISPATCH_STATS[1] = DISPATCH_STATS[1].wrapping_add(1);
                if !slot_revalidate(si, r, user) {
                    return false;
                }
            }
            {
                let e = &mut CHAIN[chain_hash(r)];
                *e = ChainEntry { rip: r, epoch: epoch(user), meta: slot.index as u32 | (user as u32) << 16 };
            }
            call_block(slot.index, slot.phys_page);
            true
        },
        SLOT_PENDING => {
            match st.by_index.get(&slot.index).and_then(|k| st.blocks.get(k)) {
                Some(b) if b.index == slot.index && INDEX_GEN[b.index as usize] == slot.gen => {
                    if b.state == BlockState::Ready {
                        slot.state = SLOT_READY;
                        slot.epoch = epoch(slot.user).wrapping_sub(1);
                    }
                },
                _ => *slot = SLOT_EMPTY,
            }
            false
        },
        SLOT_COUNTING => slot_counting(r, user, si),
        _ => false,
    }
}

unsafe fn slot_first_visit(r: u64, user: bool) {
    let st = state();
    if !st.blocks.is_empty() {
        if let Some(phys) = probe_fetch(r, user) {
            let key = block_key(phys & !0xFFF, user);
            if st.blocks.contains_key(&key) {
                refill_slot(r, key, (phys & 0xFFF) as usize);
            }
        }
    }
}

unsafe fn slot_revalidate(si: usize, r: u64, user: bool) -> bool {
    let slot = &mut state().slots[si];
                // mappings may have changed or blocks were invalidated: check that rip still
                // maps to the block of this slot
                // (the module is still the one of the slot when its index has the same generation)
                let ok = match probe_fetch(r, user) {
                    Some(phys) => block_key(phys & !0xFFF, user) == slot.key && INDEX_GEN[slot.index as usize] == slot.gen
                        && (!slot.straddle || probe_fetch((r & !0xFFF).wrapping_add(0x1000), user) == Some((phys & !0xFFF) + 0x1000)),
                    _ => false,
                };
                if !ok {
                    *slot = SLOT_EMPTY;
                    return false;
                }
                slot.epoch = epoch(user);
                note_code_vpn(r >> 12, user);
                if slot.straddle {
                    note_code_vpn((r >> 12) + 1, user);
                }
                if !user && !crate::cpu::long_mem::fetch_is_global(r) {
                    KERNEL_NONGLOBAL = true;
                }
    true
}

unsafe fn slot_counting(r: u64, user: bool, si: usize) -> bool {
    DISPATCH_STATS[5] = DISPATCH_STATS[5].wrapping_add(1);
    let st = state();
    let slot = &mut st.slots[si];
            // the page's module (compiled after this slot started counting) may serve r
            if served_bits(r) && bit(&(*SERVED).bits, (r & 0xFFF) as usize) {
                refill_slot(r, (*SERVED).key, (r & 0xFFF) as usize);
                if st.slots[si].state != SLOT_COUNTING {
                    return try_run_block();
                }
            }
            let slot = &mut st.slots[si];
            if HIST_ON {
                if let Some(phys) = probe_fetch(r, user) {
                    #[allow(static_mut_refs)]
                    let m = VISITS.get_or_insert_with(HashMap::new);
                    *m.entry(block_key(phys & !0xFFF, user)).or_insert(0) += 1;
                }
            }
            if MISS_LIMIT != 0 {
                // v64's rule: a module whose page is entered where it does not serve compiles again
                // with those entries after MISS_LIMIT such visits
                if let Some(phys) = probe_fetch(r, user) {
                    let key = block_key(phys & !0xFFF, user);
                    let off = (phys & 0xFFF) as usize;
                    if let Some(b) = st.blocks.get_mut(&key) {
                        if b.state == BlockState::Ready && !bit(&b.served, off) && !bit(&b.failed, off) {
                            b.misses += 1;
                            let limit = MISS_LIMIT << (b.compiles.saturating_sub(1)).min(MISS_BACKOFF_MAX);
                            let v = st.pending_seeds.entry(key).or_default();
                            if v.len() < 256 && !v.contains(&(off as u16)) {
                                v.push(off as u16);
                            }
                            if b.misses >= limit {
                                slot.count = 0;
                                slot.limit = 0;
                                compile(r, user);
                                refill_slot(r, key, off);
                                return false;
                            }
                        }
                    }
                }
            }
            if slot.count == PENDING_AFTER && PENDING_SEEDS {
                // (visited a few times: worth an entry when the page is compiled next)
                if let Some(phys) = probe_fetch(r, user) {
                    let key = block_key(phys & !0xFFF, user);
                    let has_module = st.blocks.contains_key(&key);
                    if has_module || PENDING_FIRST != 0 || PAGE_HOT != 0 {
                        let v = st.pending_seeds.entry(key).or_default();
                        let off = (phys & 0xFFF) as u16;
                        if v.len() < 256 && !v.contains(&off) {
                            v.push(off);
                            // a page without a module whose code is warm in several places: compiled now
                            if !has_module && PENDING_FIRST != 0 && v.len() >= PENDING_FIRST {
                                compile(r, user);
                                refill_slot(r, key, off as usize);
                                return false;
                            }
                            // enough of them: the page is compiled again now, with all of them
                            if v.len() >= PENDING_BATCH && PENDING_BATCH != 0 {
                                compile(r, user);
                                refill_slot(r, key, off as usize);
                                return false;
                            }
                        }
                    }
                }
            }
            slot.count += 1;
            let limit = if slot.limit != 0 { slot.limit } else { THRESHOLD };
            if slot.count < limit {
                return false;
            }
            INTERP_WHY[12] = INTERP_WHY[12].wrapping_add(1);
            let Some(phys) = probe_fetch(r, user) else { INTERP_WHY[13] = INTERP_WHY[13].wrapping_add(1); return false };
            if slot.limit == 0 {
                let backoff = st.invalidations.get(&((phys >> 12) as u64)).copied().unwrap_or(0) as u32;
                if backoff != 0 && BACKOFF_CAP != 0 {
                    // a page that was invalidated before is compiled later: remember the larger limit
                    slot.limit = THRESHOLD.saturating_mul(1 << backoff.min(BACKOFF_CAP));
                    if slot.count < slot.limit {
                        return false;
                    }
                }
            }
            let key = block_key(phys & !0xFFF, user);
            let off = (phys & 0xFFF) as usize;
            // a module that exists but does not serve this entry is compiled again with it
            if let Some(b) = st.blocks.get(&key) {
                if !bit(&b.served, off) && !bit(&b.failed, off) && b.compiles >= RECOMPILE_FREE {
                    let wait = THRESHOLD.saturating_mul(1 << (b.compiles + 1 - RECOMPILE_FREE).min(8));
                    if slot.count < wait {
                        slot.limit = wait;
                        return false;
                    }
                }
            }
            slot.count = 0;
            slot.limit = 0;
            let needs = st.blocks.get(&key).map_or(true, |b| !bit(&b.served, off) && !bit(&b.failed, off));
            if needs {
                INTERP_WHY[14] = INTERP_WHY[14].wrapping_add(1);
                compile(r, user);
            }
            refill_slot(r, key, off);
            if THRESHOLD == 0 {
                // testing mode: run the block right away (needs synchronous compilation)
                let slot = &st.slots[si];
                if slot.rip == r && slot.state == SLOT_READY && slot.user == user {
                    call_block(slot.index, slot.phys_page);
                    return true;
                }
            }
            false
}

/// copies the state of the block with `key` (if any) to the slot of `r`
unsafe fn refill_slot(r: u64, key: u64, off: usize) {
    DISPATCH_STATS[4] = DISPATCH_STATS[4].wrapping_add(1);
    let st = state();
    let Some(b) = st.blocks.get(&key) else { return };
    let slot = &mut st.slots[slot_index(r)];
    if slot.rip != r {
        return;
    }
    if bit(&b.failed, off) {
        slot.state = SLOT_FAILED;
        return;
    }
    if !bit(&b.served, off) {
        return;
    }
    // the module that serves off: the page's first one or one of its parts
    let b = if bit(&b.own, off) { b } else {
        match b.parts.iter().filter_map(|k| st.blocks.get(k)).find(|p| bit(&p.own, off)) {
            Some(p) => p,
            None => return,
        }
    };
    slot.phys_page = b.phys_page;
    slot.user = b.user;
    slot.index = b.index;
    slot.key = key;
    slot.epoch = epoch(b.user).wrapping_sub(1); // validated on the first run
    slot.gen = INDEX_GEN[b.index as usize];
    slot.straddle = b.straddle;
    slot.state = match b.state {
        BlockState::Pending => SLOT_PENDING,
        BlockState::Ready => SLOT_READY,
        BlockState::Failed => SLOT_FAILED,
    };
}

unsafe fn probe_fetch(r: u64, user: bool) -> Option<u32> { crate::cpu::long_mem::probe_fetch(r, user) }


/// incremental compiles: a page whose module does not serve an entry gets another module for the
/// entries noted since (discovery stops at the entries the page's modules serve), up to MAX_PARTS of
/// them; then the page compiles again as a whole
static mut INCREMENTAL: bool = true;
const MAX_PARTS: usize = 8;
const PART_MASK: u64 = (1 << 40) - 1;

unsafe fn compile_part(r: u64, user: bool, phys: u32, key: u64, code: &[u8], ext: &[u8]) {
    let st = state();
    let page = phys >> 12;
    let offset = (phys & 0xFFF) as usize;
    let page_rip = r & !0xFFF;
    let b = &st.blocks[&key];
    let union = b.served;
    let part_key = key | (b.parts.iter().map(|k| k >> 40).max().unwrap_or(0) + 1) << 40;
    let mut seeds = vec![offset as u16];
    if let Some(more) = st.pending_seeds.remove(&key) {
        for o in more {
            if !seeds.contains(&o) && !bit(&union, o as usize) {
                seeds.push(o);
            }
        }
    }
    GEN_RECOMPILE = true;
    GEN_PAGE = page;
    GEN_STRADDLE = false;
    let registered = jit::jit64_compile(phys & !0xFFF, |builder| generate(builder, page_rip, code, ext, &seeds, &[], &union), |index| {
        STAT_COMPILED += 1;
        if GEN_RMW { st.rmw.insert(index); } else { st.rmw.remove(&index); }
        let mut served = [0u64; 64];
        for &o in GEN_STARTS.iter() {
            bit_set(&mut served, o as usize);
        }
        let mut covered = [0u64; 64];
        for &o in GEN_COVERED.iter() {
            bit_set(&mut covered, o as usize);
        }
        st.blocks.insert(part_key, Block { state: BlockState::Pending, phys_page: page, user, index, epoch: 0, served, own: served, parts: vec![], covered, failed: [0; 64], seeds: seeds.clone(), compiles: 1, misses: 0, heuristic: false, straddle: GEN_STRADDLE });
        if GEN_STRADDLE {
            let list = st.page_blocks.entry(page + 1).or_default();
            if !list.contains(&part_key) {
                list.push(part_key);
            }
            jit::maybe_has_code_set(Page::of_u32(page + 1));
            crate::cpu::cpu::tlb_set_has_code(Page::of_u32(page + 1), true);
        }
        st.by_index.insert(index, part_key);
        let list = st.page_blocks.entry(page).or_default();
        if !list.contains(&part_key) {
            list.push(part_key);
        }
        // (the page's first module can be gone: a table full of modules drops some)
        let Some(base) = st.blocks.get_mut(&key) else { return };
        for i in 0..64 {
            base.served[i] |= served[i];
            base.covered[i] |= covered[i];
        }
        base.parts.push(part_key);
        for &o in seeds.iter() {
            if !base.seeds.contains(&o) {
                base.seeds.push(o);
            }
        }
        base.compiles += 1;
        if !bit(&served, offset) {
            bit_set(&mut base.failed, offset);
        }
    });
    if registered.is_none() {
        STAT_FAILED += 1;
        if let Some(b) = st.blocks.get_mut(&key) {
            bit_set(&mut b.failed, offset);
            b.compiles += 1;
        }
    }
}

unsafe fn compile(r: u64, user: bool) {
    let Some(phys) = probe_fetch(r, user) else { return };
    let page = phys >> 12;
    let key = block_key(phys & !0xFFF, user);
    let offset = (phys & 0xFFF) as usize;
    let code = std::slice::from_raw_parts(crate::cpu::memory::mem8.offset((phys & !0xFFF) as isize), 0x1000);
    let page_rip = r & !0xFFF;
    // (plus the first bytes of the next physical page, for the length of the instruction that crosses into it)
    let ext_len = if (phys & !0xFFF) as u64 + 0x1000 + 16 <= *memory_size as u64 { 0x1000 + 16 } else { 0x1000 };
    let ext = std::slice::from_raw_parts(crate::cpu::memory::mem8.offset((phys & !0xFFF) as isize), ext_len);
    let st = state();
    if INCREMENTAL && r >= RANGE_LO && r < RANGE_HI {
        if let Some(b) = st.blocks.get(&key) {
            if b.state != BlockState::Failed && b.parts.len() < MAX_PARTS {
                compile_part(r, user, phys, key, code, ext);
                return;
            }
        }
    }
    let (mut seeds, compiles, mut failed, heuristic) = match st.blocks.get(&key) {
        Some(b) => (b.seeds.clone(), b.compiles, b.failed, b.heuristic),
        None => (vec![], 0, [0u64; 64], false),
    };
    seeds.push(offset as u16);
    if let Some(more) = st.pending_seeds.remove(&key) {
        for o in more {
            if !seeds.contains(&o) {
                seeds.push(o);
            }
        }
    }
    let mut spec: Vec<u16> = vec![];
    if HEURISTIC_SEEDS || heuristic || !user && HEURISTIC_KERNEL {
        // likely function starts: endbr64, and the first byte after int3 padding at 16 byte alignment
        let mut n = 0;
        for i in 0..0x1000 - 4 {
            if n >= 256 { break }
            let start = code[i] == 0xF3 && code[i + 1] == 0x0F && code[i + 2] == 0x1E && code[i + 3] == 0xFA
                || i & 15 == 0 && i > 0 && code[i - 1] == 0xCC && code[i] != 0xCC;
            if start && !seeds.contains(&(i as u16)) {
                spec.push(i as u16);
                n += 1;
            }
        }
    }
    GEN_RECOMPILE = st.blocks.get(&key).map_or(false, |b| b.state != BlockState::Failed);
    let out_of_range = r < RANGE_LO || r >= RANGE_HI;
    GEN_PAGE = page;
    GEN_STRADDLE = false;
    let mut old = None;
    let registered = if out_of_range { None } else { jit::jit64_compile(phys & !0xFFF, |builder| generate(builder, page_rip, code, ext, &seeds, &spec, &[0; 64]), |index| {
        // registered before the module is handed to the host, which may finish synchronously
        if (STAT_COMPILED as usize) < 64 { COMPILED_RIPS[STAT_COMPILED as usize] = r as u32 }
        STAT_COMPILED += 1;
        if GEN_RMW { st.rmw.insert(index); } else { st.rmw.remove(&index); }
        let mut served = [0u64; 64];
        for &o in GEN_STARTS.iter() {
            bit_set(&mut served, o as usize);
        }
        let mut covered = [0u64; 64];
        for &o in GEN_COVERED.iter() {
            bit_set(&mut covered, o as usize);
        }
        if !bit(&served, offset) {
            bit_set(&mut failed, offset);
        }
        old = st.blocks.remove(&key).map(|b| (b.state, b.index, b.parts));
        st.blocks.insert(key, Block { state: BlockState::Pending, phys_page: page, user, index, epoch: 0, served, own: served, parts: vec![], covered, failed, seeds: seeds.clone(), compiles: compiles + 1, misses: 0, heuristic: HEURISTIC_SEEDS || heuristic, straddle: GEN_STRADDLE });
        if GEN_STRADDLE {
            // writes to the next page invalidate this module as well
            let list = st.page_blocks.entry(page + 1).or_default();
            if !list.contains(&key) {
                list.push(key);
            }
            jit::maybe_has_code_set(Page::of_u32(page + 1));
            crate::cpu::cpu::tlb_set_has_code(Page::of_u32(page + 1), true);
        }
        st.by_index.insert(index, key);
        let list = st.page_blocks.entry(page).or_default();
        if !list.contains(&key) {
            list.push(key);
        }
        jit::maybe_has_code_set(Page::of_u32(page));
        crate::cpu::cpu::tlb_set_has_code(Page::of_u32(page), true);
    }) };
    if let Some((state_before, index, parts)) = old {
        // the module this one replaces: slots that point to it notice on their next visit
        if RETIRE_BUMPS { bump_epochs() }
        let mut retired = vec![(state_before, index)];
        // (and the parts: the new module has their entries)
        for k in parts {
            if let Some(b) = st.blocks.remove(&k) {
                retired.push((b.state, b.index));
                for pg in [page, page + 1] {
                    if let Some(list) = st.page_blocks.get_mut(&pg) {
                        list.retain(|&x| x != k);
                    }
                }
            }
        }
        for (state_before, index) in retired {
            if state_before == BlockState::Failed { continue }
            retire_index(index);
            st.by_index.remove(&index);
            match state_before {
                BlockState::Pending => { st.zombies.insert(index); },
                BlockState::Ready => jit::jit64_free_index(index),
                BlockState::Failed => {},
            }
        }
    }
    if registered.is_none() {
        // (a module that exists keeps serving what it served)
        STAT_FAILED += 1;
        match st.blocks.get_mut(&key) {
            Some(b) => {
                bit_set(&mut b.failed, offset);
                b.compiles = compiles + 1;
            },
            None => {
                let mut failed = [0u64; 64];
                bit_set(&mut failed, offset);
                st.blocks.insert(key, Block { state: BlockState::Failed, phys_page: page, user, index: 0, epoch: 0, served: [0; 64], own: [0; 64], parts: vec![], covered: [0; 64], failed, seeds: vec![], compiles: 1, misses: 0, heuristic: false, straddle: false });
                let list = st.page_blocks.entry(page).or_default();
                if !list.contains(&key) {
                    list.push(key);
                }
                jit::maybe_has_code_set(Page::of_u32(page));
            },
        }
    }
}

/// Called when the asynchronous compilation of a module has finished
pub unsafe fn finalize_finished(index: u16) {
    let st = state();
    if st.zombies.remove(&index) {
        // the block was invalidated while it was compiling: the module is useless
        jit::jit64_free_index(index);
        return;
    }
    if let Some(&key) = st.by_index.get(&index) {
        if let Some(b) = st.blocks.get_mut(&key) {
            if b.state == BlockState::Pending && b.index == index {
                // slots that wait for the block notice it on their next visit
                b.state = BlockState::Ready;
                // (and the interpreter's served entry checks)
                #[allow(static_mut_refs)]
                for e in SERVED_CACHE.iter_mut() {
                    e.vpn = u64::MAX;
                }
            }
        }
    }
}

/// A write hit this physical page: all blocks that were compiled from it become invalid
pub unsafe fn dirty_page(ctx: &mut jit::JitState, page: Page) -> bool {
    let st = state();
    let p = page.to_u32();
    let mut had = false;
    if let Some(list) = st.page_blocks.remove(&p) {
        had = true;
        if EXECUTING_PAGE == p {
            FLAGS[SMC] = 1;
        }
        // slots that point to these blocks notice that their block is gone on their next visit
        if RETIRE_BUMPS { bump_epochs() }
        if HIST_ON {
            let e = &mut INVAL_LOG[(p as usize ^ (p >> 16) as usize) & 1023];
            if e.0 != p as u64 { *e = (p as u64, 0, list.first().map_or(false, |k| k >> 32 != 0)) }
            e.1 += list.len() as u32;
            INVAL_WRITER[(p as usize ^ (p >> 16) as usize) & 1023] = rip();
        }
        let n = st.invalidations.entry(p as u64).or_insert(0);
        *n = n.saturating_add(1);
        for &r in list.iter() {
            if r >> 40 != 0 {
                // a part whose page's first module stays (it continued into this page): that one no
                // longer serves its entries
                if let Some(base) = st.blocks.get_mut(&(r & PART_MASK)) {
                    base.parts.retain(|&k| k != r);
                    base.served = base.own;
                }
                let parts = st.blocks.get(&(r & PART_MASK)).map(|b| b.parts.clone()).unwrap_or_default();
                for k in parts {
                    if k == r { continue }
                    if let Some(own) = st.blocks.get(&k).map(|b| b.own) {
                        let base = st.blocks.get_mut(&(r & PART_MASK)).unwrap();
                        for i in 0..64 { base.served[i] |= own[i] }
                    }
                }
            }
        }
        for r in list {
            if let Some(b) = st.blocks.remove(&r) {
                STAT_INVALIDATED += 1;
                match b.state {
                    BlockState::Failed => {},
                    BlockState::Pending => {
                        retire_index(b.index);
                        st.by_index.remove(&b.index);
                        st.zombies.insert(b.index);
                    },
                    BlockState::Ready => {
                        retire_index(b.index);
                        st.by_index.remove(&b.index);
                        jit::jit64_free_index_ctx(ctx, b.index);
                    },
                }
            }
        }
    }
    had
}

/// Removes every block (the wasm table is being cleared)
pub unsafe fn clear_all(ctx: &mut jit::JitState) {
    let pages: Vec<u32> = state().page_blocks.keys().copied().collect();
    for p in pages {
        dirty_page(ctx, Page::of_u32(p));
    }
}

/// debugging: buckets (log2 of the total visits of a block start) -> (distinct starts, visits)
#[allow(static_mut_refs)]
pub unsafe fn visits_bucket(i: usize) -> (u32, u32) {
    let mut r = (0u32, 0u32);
    if let Some(m) = VISITS.as_ref() {
        for &v in m.values() {
            if (32 - v.leading_zeros()) as usize == i { r.0 += 1; r.1 = r.1.wrapping_add(v) }
        }
    }
    r
}

/// the counters of the helper's ALU operations (64) and of why compiled code left to the interpreter (24), for tools
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn jit64_alu_ops_addr() -> u32 { (&raw const ALU_OPS) as u32 }
#[cfg_attr(feature = "x86_64", no_mangle)]
pub unsafe fn jit64_interp_why_addr() -> u32 { (&raw const INTERP_WHY) as u32 }
