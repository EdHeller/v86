//! The virtio-9p device's request handling (the 9P2000.L protocol): the fid table, parsing requests, the
//! filesystem's metadata operations (src/rust/fs9p.rs) and locks (src/rust/fs_lock.rs), and building replies.
//! lib/9p.js keeps the virtqueue and the file data: a request is a small state machine whose steps hand JavaScript
//! an action (send the reply, open/read/write/resize/rename/close through lib/filesystem.js, a bus event) at the
//! places lib/9p.js awaited or called out, so that concurrent requests interleave as they did.

use crate::fs9p::{self, int32, inode, resolve, S_IFDIR, S_IFREG, STATUS_UNLINKED};
use crate::fs_lock;
use std::collections::BTreeMap;

const MAX_REPLYBUFFER_SIZE: f64 = 16.0 * 1024.0 * 1024.0;
const FID_NONE: f64 = -1.0;
const FID_INODE: f64 = 1.0;
const FID_XATTR: f64 = 2.0;

const EPERM: i32 = 1;
const ENOENT: i32 = 2;
const EOPNOTSUPP: i32 = 95;
const ENOTEMPTY: i32 = 39;

const P9_SETATTR_MODE: i32 = 0x00000001;
const P9_SETATTR_UID: i32 = 0x00000002;
const P9_SETATTR_GID: i32 = 0x00000004;
const P9_SETATTR_SIZE: i32 = 0x00000008;
const P9_SETATTR_ATIME: i32 = 0x00000010;
const P9_SETATTR_MTIME: i32 = 0x00000020;
const P9_SETATTR_CTIME: i32 = 0x00000040;
const P9_SETATTR_ATIME_SET: i32 = 0x00000080;
const P9_SETATTR_MTIME_SET: i32 = 0x00000100;

const P9_LOCK_TYPE_RDLCK: f64 = 0.0;
const P9_LOCK_TYPE_WRLCK: f64 = 1.0;
const P9_LOCK_TYPE_UNLCK: f64 = 2.0;
const P9_LOCK_SUCCESS: i32 = 0;

// The actions a step hands JavaScript (lib/9p.js: P9_ACTION_*)
const DONE: i32 = 0;
/// send the reply buffer (p9_reply, p9_reply_size)
const SEND: i32 = 1;
/// throw a TypeError (the message: p9_arg_str 0), where lib/9p.js read a property of something undefined
const THROW: i32 = 2;
/// dbg_assert(false, p9_arg_str 0), then the next step
const ASSERT: i32 = 3;
/// await fs.OpenInode(arg 0, arg 1: NaN for undefined)
const OPEN: i32 = 4;
/// await fs.CloseInode(arg 0)
const CLOSE: i32 = 5;
/// await fs.ChangeSize(arg 0, arg 1)
const CHANGE_SIZE: i32 = 6;
/// await fs.Read(arg 0, arg 1, arg 2): the data into the reply buffer at 7 + 4
const READ: i32 = 7;
/// await fs.Write(arg 0, arg 1, arg 2, the request from arg 3 on)
const WRITE: i32 = 8;
/// await fs.Rename(arg 0, string 0, arg 1, string 1): its answer to the next step
const RENAME: i32 = 9;
/// fs.RoundToDirentry(arg 0, arg 1): its answer to the next step
const ROUND: i32 = 10;
/// bus.send: arg 0 the event (0 9p-create [string 0, arg 1], 1 9p-read-start [string 0], 2 9p-read-end [string 0,
/// arg 1], 3 9p-write-end [string 0, arg 1], 4 9p-attach)
const BUS: i32 = 11;

/// A request's step: the error reply after an assert; and past its last step
const ERROR_SEND: u32 = 1000;
const FINISHED: u32 = 1001;

#[derive(Clone)]
struct Fid {
    inodeid: f64,
    kind: f64,
    uid: f64,
    dbg_name: String,
}

struct Dev {
    fs: usize,
    fids: BTreeMap<u32, Fid>,
    version: String,
    blocksize: f64,
    msize: f64,
    reply: Vec<u8>,
    replysize: f64,
}

#[derive(Default)]
struct Req {
    dev: usize,
    buf: Vec<u8>,
    /// the read position (lib/marshall.js's state.offset: NaN once a read went past the end of a string's length)
    at: f64,
    id: f64,
    tag: f64,
    pc: u32,
    /// the request's numbers, kept across steps
    v: [f64; 8],
    s: [String; 2],
    /// the resolved inode (lib/9p.js's `inode`)
    rf: usize,
    ri: f64,
    args: [f64; 4],
    arg_s: [String; 2],
}

static mut DEVS: Vec<Dev> = Vec::new();
static mut REQS: Vec<Option<Req>> = Vec::new();
static mut GENERATIONS: Vec<u32> = Vec::new();
static mut INPUT: Vec<u8> = Vec::new();
static mut OUT: Vec<u8> = Vec::new();

#[allow(static_mut_refs)]
fn dev(d: usize) -> &'static mut Dev { unsafe { &mut DEVS[d] } }

// ---------------------------------------------------------------------------------------------------------------
// lib/marshall.js

fn js_round(x: f64) -> f64 { (x + 0.5).floor() }
/// Math.min (NaN wins; f64::min takes the other number)
fn js_min(a: f64, b: f64) -> f64 { if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) } }

/// A typed array store: ToUint8, nothing past the end
fn put(buf: &mut [u8], at: usize, value: f64) {
    if let Some(b) = buf.get_mut(at) {
        *b = int32(value) as u8;
    }
}

enum M<'a> {
    W(f64),
    D(f64),
    H(f64),
    B(f64),
    S(&'a [u8]),
    Q([f64; 3]),
}

/// lib/marshall.js's Marshall: its size, or Err where Uint8Array.set threw (a string past the end)
fn marshall(buf: &mut [u8], mut at: usize, items: &[M]) -> Result<usize, ()> {
    let mut size = 0;
    for item in items {
        match item {
            M::W(x) | M::D(x) => {
                let b = int32(*x).to_le_bytes();
                for k in 0..4 {
                    put(buf, at + k, b[k] as f64);
                }
                let n = if let M::D(_) = item { 8 } else { 4 };
                for k in 4..n {
                    put(buf, at + k, 0.0);
                }
                at += n;
                size += n;
            },
            M::H(x) => {
                let b = int32(*x).to_le_bytes();
                put(buf, at, b[0] as f64);
                put(buf, at + 1, b[1] as f64);
                at += 2;
                size += 2;
            },
            M::B(x) => {
                put(buf, at, *x);
                at += 1;
                size += 1;
            },
            M::S(bytes) => {
                let length = bytes.len();
                put(buf, at, (length & 0xFF) as f64);
                put(buf, at + 1, (length >> 8 & 0xFF) as f64);
                at += 2;
                size += 2;
                if at + length > buf.len() {
                    return Err(());
                }
                buf[at..at + length].copy_from_slice(bytes);
                at += length;
                size += length;
            },
            M::Q(q) => {
                marshall(buf, at, &[M::B(q[0]), M::W(q[1]), M::D(q[2])])?;
                at += 13;
                size += 13;
            },
        }
    }
    Ok(size)
}

impl Req {
    /// A byte as lib/marshall.js read it: NaN past the end (undefined)
    fn byte(&mut self) -> f64 {
        let at = self.at;
        self.at += 1.0;
        if at.is_nan() || at < 0.0 || at >= self.buf.len() as f64 {
            return f64::NAN;
        }
        self.buf[at as usize] as f64
    }
    /// undefined in a shift: 0
    fn shifted(&mut self, by: u32) -> f64 {
        let b = self.byte();
        if b.is_nan() {
            0.0
        }
        else {
            b * (1u64 << by) as f64
        }
    }
    fn w(&mut self) -> f64 {
        let b0 = self.byte();
        b0 + self.shifted(8) + self.shifted(16) + self.shifted(24)
    }
    fn d(&mut self) -> f64 {
        let x = self.w();
        self.at += 4.0;
        x
    }
    fn h(&mut self) -> f64 {
        let b0 = self.byte();
        b0 + self.shifted(8)
    }
    fn b(&mut self) -> f64 { self.byte() }
    fn s(&mut self) -> String {
        let len = self.h();
        let start = self.at;
        self.at += len;
        if len.is_nan() || start.is_nan() {
            return String::new();
        }
        let n = self.buf.len() as f64;
        let (from, to) = (start.min(n), (start + len).min(n));
        if to <= from {
            return String::new();
        }
        String::from_utf8_lossy(&self.buf[from as usize..to as usize]).into_owned()
    }
}

// ---------------------------------------------------------------------------------------------------------------

fn undefined(property: &str) -> String { format!("Cannot read properties of undefined (reading '{}')", property) }

fn fid_key(fid: f64) -> Option<u32> {
    if fid >= 0.0 && fid < 4294967295.0 && fid.fract() == 0.0 {
        Some(fid as u32)
    }
    else {
        None
    }
}

fn valid_inode(f: usize, i: f64) -> bool { i >= 0.0 && i.fract() == 0.0 && (i as usize) < fs9p::fs(f).inodes.len() }

enum Step {
    Action(i32),
    Throw(String),
}
use Step::*;

impl Req {
    fn dev(&self) -> &'static mut Dev { dev(self.dev) }
    fn fid(&self, fid: f64, property: &str) -> Result<&'static mut Fid, Step> {
        match fid_key(fid).and_then(|k| self.dev().fids.get_mut(&k)) {
            Some(f) => Ok(f),
            None => Err(Throw(undefined(property))),
        }
    }
    /// fs.GetInode: the resolved inode (lib/filesystem.js threw for one that does not exist)
    fn get_inode(&mut self, i: f64) -> Result<(), Step> {
        let f = self.dev().fs;
        if !valid_inode(f, i) {
            return Err(Throw(undefined("status")));
        }
        let (rf, ri) = resolve(f, i);
        self.rf = rf;
        self.ri = ri;
        Ok(())
    }
    fn inode(&self) -> &'static mut fs9p::Inode { inode(self.rf, self.ri) }
    fn qid(&self) -> [f64; 3] {
        let n = self.inode();
        [n.qid(0), n.qid(1), n.qid(2)]
    }
    fn check(&self, i: f64) -> Result<(), Step> {
        if valid_inode(self.dev().fs, i) {
            Ok(())
        }
        else {
            Err(Throw(undefined("status")))
        }
    }

    fn reply(&mut self, items: &[M]) -> Result<usize, Step> {
        let d = self.dev();
        marshall(&mut d.reply, 7, items).map_err(|_| Throw("RangeError: offset is out of bounds".to_string()))
    }
    /// BuildReply (a negative payload: lib/9p.js asserted first)
    fn build_reply(&mut self, id: f64, payloadsize: f64) {
        let d = self.dev();
        let tag = self.tag;
        let _ = marshall(&mut d.reply, 0, &[M::W(payloadsize + 7.0), M::B(id + 1.0), M::H(tag)]);
        d.replysize = payloadsize + 7.0;
    }
    fn send_error(&mut self, code: i32) {
        let _ = self.reply(&[M::W(code as f64)]);
        self.build_reply(6.0, 4.0);
    }
    fn assert(&mut self, message: String) -> Step {
        self.arg_s[0] = message;
        Action(ASSERT)
    }
    fn bus(&mut self, event: f64, s: String, n: f64) -> Step {
        self.args[0] = event;
        self.args[1] = n;
        self.arg_s[0] = s;
        Action(BUS)
    }

    /// The next step of the request (`input`: the last action's answer)
    fn step(&mut self, input: f64, now: f64) -> Step {
        unsafe {
            fs9p::NOW = js_round(now / 1000.0);
        }
        match self.pc {
            ERROR_SEND => return self.error_send(),
            p if p >= FINISHED => return Action(DONE),
            _ => {},
        }
        let pc = self.pc;
        self.pc += 1;
        let id = self.id;
        let r = match id as i32 {
            8 => self.statfs(pc),
            112 | 12 => self.open(pc),
            70 => self.link(pc),
            16 => self.symlink(pc),
            18 => self.mknod(pc),
            22 => self.readlink(pc),
            72 => self.mkdir(pc),
            14 => self.lcreate(pc),
            52 => self.lock(pc),
            54 => self.getlock(pc),
            24 => self.getattr(pc),
            26 => self.setattr(pc, now),
            50 | 108 => self.empty(pc),
            40 | 116 => self.read(pc, input),
            118 => self.write(pc),
            74 => self.rename(pc, input),
            76 => self.unlink(pc),
            100 => self.version(pc),
            104 => self.attach(pc),
            110 => self.walk(pc),
            120 => self.clunk(pc),
            32 => self.xattrcreate(pc),
            30 => self.xattrwalk(pc),
            _ => self.unknown(pc),
        };
        match r {
            Ok(step) | Err(step) => step,
        }
    }

    /// A finished reply's steps: send it, done
    fn sent(&self, pc: u32, last: u32) -> Step {
        if pc == last {
            Action(SEND)
        }
        else {
            Action(DONE)
        }
    }

    fn statfs(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            let f = self.dev().fs;
            let size = fs9p::total_size(f);
            let space = fs9p::fs(f).total_size;
            let bs = self.dev().blocksize;
            let free = (space / bs).floor();
            let avail = free - (size / bs).floor();
            let (used, free_inodes) = (fs9p::count_used(f), fs9p::count_free(f));
            let size = self.reply(&[
                M::W(0x01021997 as f64),
                M::W(bs),
                M::D(free),
                M::D(avail),
                M::D(avail),
                M::D(used),
                M::D(free_inodes),
                M::D(0.0),
                M::W(256.0),
            ])?;
            self.build_reply(self.id, size as f64);
        }
        Ok(self.sent(pc, 0))
    }

    fn open(&mut self, pc: u32) -> Result<Step, Step> {
        match pc {
            0 => {
                let (fid, mode) = (self.w(), self.w());
                let idx = self.fid(fid, "inodeid")?.inodeid;
                self.get_inode(idx)?;
                self.args[0] = idx;
                self.args[1] = mode;
                Ok(Action(OPEN))
            },
            1 => {
                let q = self.qid();
                let msize = self.dev().msize;
                self.reply(&[M::Q(q), M::W(msize - 24.0)])?;
                self.build_reply(self.id, 13.0 + 4.0);
                Ok(Action(SEND))
            },
            _ => Ok(Action(DONE)),
        }
    }

    /// An error code's reply (an unexpected one: lib/9p.js asserted first)
    fn error_reply(&mut self, ret: i32, known: &[i32], what: &str) -> Step {
        self.v[7] = ret as f64;
        if !known.contains(&-ret) {
            self.pc = ERROR_SEND;
            return self.assert(format!("[{}]: Unexpected error code: {}", what, -ret));
        }
        self.error_send()
    }
    fn error_send(&mut self) -> Step {
        self.pc = FINISHED;
        self.send_error(-(self.v[7] as i32));
        Action(SEND)
    }
    /// The reply is built: send it, then done
    fn finish(&mut self) -> Step {
        self.pc = FINISHED;
        Action(SEND)
    }

    fn link(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            let (dfid, fid, name) = (self.w(), self.w(), self.s());
            let parent = self.fid(dfid, "inodeid")?.inodeid;
            let target = self.fid(fid, "inodeid")?.inodeid;
            // (lib/filesystem.js looked at the target first: a directory is refused before the parent is read)
            self.check(target)?;
            if !fs9p::is_directory(self.dev().fs, target) {
                self.check(parent)?;
            }
            let ret = fs9p::link(self.dev().fs, parent, target, &name);
            if ret < 0 {
                return Ok(self.error_reply(ret, &[EPERM], "link"));
            }
            self.build_reply(self.id, 0.0);
        }
        Ok(self.finish())
    }

    fn created(&mut self, idx: f64, uid: f64, gid: f64, mode: Option<f64>) -> Result<(), Step> {
        self.get_inode(idx)?;
        let n = self.inode();
        if let Some(mode) = mode {
            n.mode = mode;
        }
        n.uid = uid;
        n.gid = gid;
        Ok(())
    }

    fn symlink(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            let (fid, name, target, gid) = (self.w(), self.s(), self.s(), self.w());
            let parent = self.fid(fid, "inodeid")?.inodeid;
            self.check(parent)?;
            let idx = fs9p::create(self.dev().fs, 3, &name, parent, 0.0, 0.0, &target);
            let uid = self.fid(fid, "uid")?.uid;
            self.get_inode(idx)?;
            self.inode().uid = uid;
            self.inode().gid = gid;
            let q = self.qid();
            self.reply(&[M::Q(q)])?;
            self.build_reply(self.id, 13.0);
        }
        Ok(self.sent(pc, 0))
    }

    fn mknod(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            let (fid, name, mode, major, minor, gid) = (self.w(), self.s(), self.w(), self.w(), self.w(), self.w());
            let parent = self.fid(fid, "inodeid")?.inodeid;
            self.check(parent)?;
            let idx = fs9p::create(self.dev().fs, 2, &name, parent, major, minor, "");
            self.get_inode(idx)?;
            self.inode().mode = mode;
            let uid = self.fid(fid, "uid")?.uid;
            self.created(idx, uid, gid, None)?;
            let q = self.qid();
            self.reply(&[M::Q(q)])?;
            self.build_reply(self.id, 13.0);
        }
        Ok(self.sent(pc, 0))
    }

    fn readlink(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            let fid = self.w();
            let idx = self.fid(fid, "inodeid")?.inodeid;
            self.get_inode(idx)?;
            let target = self.inode().symlink.clone();
            let size = self.reply(&[M::S(target.as_bytes())])?;
            self.build_reply(self.id, size as f64);
        }
        Ok(self.sent(pc, 0))
    }

    fn mkdir(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            let (fid, name, mode, gid) = (self.w(), self.s(), self.w(), self.w());
            let parent = self.fid(fid, "inodeid")?.inodeid;
            // (a clunked fid's -1: lib/filesystem.js made the directory without linking it, the last inode got the
            // attributes)
            if parent != -1.0 {
                self.check(parent)?;
            }
            let idx = fs9p::create(self.dev().fs, 0, &name, parent, 0.0, 0.0, "");
            let uid = self.fid(fid, "uid")?.uid;
            self.created(idx, uid, gid, Some((int32(mode) | S_IFDIR) as f64))?;
            let q = self.qid();
            self.reply(&[M::Q(q)])?;
            self.build_reply(self.id, 13.0);
        }
        Ok(self.sent(pc, 0))
    }

    fn lcreate(&mut self, pc: u32) -> Result<Step, Step> {
        match pc {
            0 => {
                let (fid, name, _flags, mode, gid) = (self.w(), self.s(), self.w(), self.w(), self.w());
                let parent = self.fid(fid, "inodeid")?.inodeid;
                self.v[0] = fid;
                self.v[1] = mode;
                self.v[2] = gid;
                self.s[0] = name.clone();
                Ok(self.bus(0.0, name, parent))
            },
            1 => {
                let (fid, mode, gid) = (self.v[0], self.v[1], self.v[2]);
                let name = self.s[0].clone();
                let parent = self.fid(fid, "inodeid")?.inodeid;
                self.check(parent)?;
                let idx = fs9p::create(self.dev().fs, 1, &name, parent, 0.0, 0.0, "");
                let f = self.fid(fid, "inodeid")?;
                f.inodeid = idx;
                f.kind = FID_INODE;
                f.dbg_name = name;
                let uid = f.uid;
                self.created(idx, uid, gid, Some((int32(mode) | S_IFREG) as f64))?;
                let q = self.qid();
                let msize = self.dev().msize;
                self.reply(&[M::Q(q), M::W(msize - 24.0)])?;
                self.build_reply(self.id, 13.0 + 4.0);
                Ok(Action(SEND))
            },
            _ => Ok(Action(DONE)),
        }
    }

    /// fs.DescribeLock's checks (dbg_asserts)
    fn describe_lock(&mut self, kind: f64, start: f64, length: f64) -> Option<String> {
        if !(kind == P9_LOCK_TYPE_RDLCK || kind == P9_LOCK_TYPE_WRLCK || kind == P9_LOCK_TYPE_UNLCK) {
            return Some(format!("Filesystem: Invalid lock type: {}", kind));
        }
        if !(start >= 0.0) {
            return Some(format!("Filesystem: Invalid negative lock starting offset: {}", start));
        }
        if !(length > 0.0) {
            return Some(format!("Filesystem: Invalid non-positive lock length: {}", length));
        }
        None
    }

    fn set_client(client: &str) {
        unsafe {
            let bytes = client.as_bytes();
            let at = fs_lock::fs_lock_client(bytes.len() as u32) as usize as *mut u8;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len());
        }
    }

    /// The inode lib/filesystem.js's Lock and GetLock end up at (through forwarders)
    fn lock_inode(&mut self, fid: f64) -> Result<&'static mut fs9p::Inode, Step> {
        let idx = self.fid(fid, "inodeid")?.inodeid;
        self.check(idx)?;
        let (rf, ri) = resolve(self.dev().fs, idx);
        Ok(inode(rf, ri))
    }

    fn lock(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            let (fid, kind, flags, start, length, proc_id, client) =
                (self.w(), self.b(), self.w(), self.d(), self.d(), self.w(), self.s());
            let _ = flags;
            let length = if length == 0.0 { f64::INFINITY } else { length };
            self.v = [fid, kind, start, length, proc_id, 0.0, 0.0, 0.0];
            self.s[0] = client;
            if let Some(message) = self.describe_lock(kind, start, length) {
                return Ok(self.assert(message));
            }
        }
        if pc <= 1 {
            self.pc = 2;
            let [fid, kind, start, length, proc_id, ..] = self.v;
            let n = self.lock_inode(fid)?;
            let ret = if n.locks < 0.0 && kind == P9_LOCK_TYPE_UNLCK {
                P9_LOCK_SUCCESS
            }
            else {
                if n.locks < 0.0 {
                    n.locks = unsafe { fs_lock::fs_lock_new() } as f64;
                }
                Self::set_client(&self.s[0]);
                unsafe { fs_lock::fs_lock_set(n.locks as i32, int32(kind), start, length, proc_id) }
            };
            self.reply(&[M::B(ret as f64)])?;
            self.build_reply(self.id, 1.0);
            return Ok(Action(SEND));
        }
        Ok(Action(DONE))
    }

    fn getlock(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            let (fid, kind, start, length, proc_id, client) = (self.w(), self.b(), self.d(), self.d(), self.w(), self.s());
            let length = if length == 0.0 { f64::INFINITY } else { length };
            self.v = [fid, kind, start, length, proc_id, 0.0, 0.0, 0.0];
            self.s[0] = client;
            if let Some(message) = self.describe_lock(kind, start, length) {
                return Ok(self.assert(message));
            }
        }
        if pc <= 1 {
            self.pc = 2;
            let [fid, kind, start, length, proc_id, ..] = self.v;
            let n = self.lock_inode(fid)?;
            let mut found = None;
            if n.locks >= 0.0 {
                Self::set_client(&self.s[0]);
                let i = unsafe { fs_lock::fs_lock_get(n.locks as i32, int32(kind), start, length, proc_id) };
                if i >= 0 {
                    let id = n.locks as i32;
                    let field = |k| unsafe { fs_lock::fs_lock_region(id, i, k) };
                    let (t, s, l, p) = (field(0), field(1), field(2), field(3));
                    let len = field(4) as usize;
                    let client = unsafe {
                        std::slice::from_raw_parts(fs_lock::fs_lock_out_client() as usize as *const u8, len).to_vec()
                    };
                    found = Some((t, s, l, p, client));
                }
            }
            let (t, s, l, p, client) =
                found.unwrap_or((P9_LOCK_TYPE_UNLCK, start, length, proc_id, self.s[0].as_bytes().to_vec()));
            let l = if l == f64::INFINITY { 0.0 } else { l };
            let size = self.reply(&[M::B(t), M::D(s), M::D(l), M::W(p), M::S(&client)])?;
            self.build_reply(self.id, size as f64);
            return Ok(Action(SEND));
        }
        Ok(Action(DONE))
    }

    fn getattr(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            let (fid, mask) = (self.w(), self.d());
            let idx = self.fid(fid, "inodeid")?.inodeid;
            self.get_inode(idx)?;
            let n = self.inode();
            if n.status == STATUS_UNLINKED {
                self.send_error(ENOENT);
                return Ok(Action(SEND));
            }
            let q = self.qid();
            let blocksize = self.dev().blocksize;
            let device = (int32(n.major) << 8 | int32(n.minor)) as f64;
            let items = [
                M::D(mask),
                M::Q(q),
                M::W(n.mode),
                M::W(n.uid),
                M::W(n.gid),
                M::D(n.nlinks),
                M::D(device),
                M::D(n.size),
                M::D(blocksize),
                M::D((n.size / 512.0 + 1.0).floor()),
                M::D(n.atime),
                M::D(0.0),
                M::D(n.mtime),
                M::D(0.0),
                M::D(n.ctime),
                M::D(0.0),
                M::D(0.0),
                M::D(0.0),
                M::D(0.0),
                M::D(0.0),
            ];
            self.reply(&items)?;
            self.build_reply(self.id, (8 + 13 + 4 + 4 + 4 + 8 * 15) as f64);
        }
        Ok(self.sent(pc, 0))
    }

    fn setattr(&mut self, pc: u32, now: f64) -> Result<Step, Step> {
        match pc {
            0 => {
                let (fid, mask, mode, uid, gid, size, atime, _atime_ns, mtime, _mtime_ns) =
                    (self.w(), self.w(), self.w(), self.w(), self.w(), self.d(), self.d(), self.d(), self.d(), self.d());
                let idx = self.fid(fid, "inodeid")?.inodeid;
                self.get_inode(idx)?;
                let n = self.inode();
                let m = int32(mask);
                let seconds = (now / 1000.0).floor();
                if m & P9_SETATTR_MODE != 0 {
                    n.mode = mode;
                }
                if m & P9_SETATTR_UID != 0 {
                    n.uid = uid;
                }
                if m & P9_SETATTR_GID != 0 {
                    n.gid = gid;
                }
                if m & P9_SETATTR_ATIME != 0 {
                    n.atime = seconds;
                }
                if m & P9_SETATTR_MTIME != 0 {
                    n.mtime = seconds;
                }
                if m & P9_SETATTR_CTIME != 0 {
                    n.ctime = seconds;
                }
                if m & P9_SETATTR_ATIME_SET != 0 {
                    n.atime = atime;
                }
                if m & P9_SETATTR_MTIME_SET != 0 {
                    n.mtime = mtime;
                }
                if m & P9_SETATTR_SIZE != 0 {
                    self.args[0] = self.fid(fid, "inodeid")?.inodeid;
                    self.args[1] = size;
                    return Ok(Action(CHANGE_SIZE));
                }
                self.pc = 1;
                self.step_setattr_reply()
            },
            1 => self.step_setattr_reply(),
            _ => Ok(Action(DONE)),
        }
    }
    fn step_setattr_reply(&mut self) -> Result<Step, Step> {
        self.pc = 2;
        self.build_reply(self.id, 0.0);
        Ok(Action(SEND))
    }

    fn empty(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            self.build_reply(self.id, 0.0);
        }
        Ok(self.sent(pc, 0))
    }

    fn read(&mut self, pc: u32, input: f64) -> Result<Step, Step> {
        // v: 0 fid, 1 offset, 2 count, 3 inodeid
        match pc {
            0 => {
                let (fid, offset, count) = (self.w(), self.d(), self.w());
                self.v[0] = fid;
                self.v[1] = offset;
                self.v[2] = count;
                let idx = self.fid(fid, "inodeid")?.inodeid;
                self.get_inode(idx)?;
                if self.inode().status == STATUS_UNLINKED {
                    self.send_error(ENOENT);
                    return Ok(self.finish());
                }
                if self.fid(fid, "type")?.kind == FID_XATTR {
                    let caps = match &self.inode().caps {
                        Some(caps) => caps.clone(),
                        None => return Err(Throw(undefined("length"))),
                    };
                    let mut count = count;
                    if (caps.len() as f64) < offset + count {
                        count = caps.len() as f64 - offset;
                    }
                    let mut i = 0.0;
                    while i < count {
                        let at = offset + i;
                        let b = if at >= 0.0 && at < caps.len() as f64 { caps[at as usize] as f64 } else { 0.0 };
                        put(&mut self.dev().reply, 7 + 4 + i as usize, b);
                        i += 1.0;
                    }
                    self.v[2] = count;
                    self.reply(&[M::W(count)])?;
                    self.pc = 8;
                    if !(4.0 + count >= 0.0) {
                        return Ok(self.assert("9P: Negative payload size".to_string()));
                    }
                    return self.read(8, input);
                }
                self.args[0] = idx;
                self.args[1] = f64::NAN;
                Ok(Action(OPEN))
            },
            1 => {
                let fid = self.v[0];
                let (offset, mut count) = (self.v[1], self.v[2]);
                let inodeid = self.fid(fid, "inodeid")?.inodeid;
                self.v[3] = inodeid;
                count = js_min(count, self.dev().reply.len() as f64 - (7.0 + 4.0));
                let size = self.inode().size;
                if size < offset + count {
                    self.v[2] = size - offset;
                }
                else if self.id == 40.0 {
                    self.v[2] = count;
                    self.args[0] = inodeid;
                    self.args[1] = offset + count;
                    return Ok(Action(ROUND));
                }
                else {
                    self.v[2] = count;
                }
                self.pc = 3;
                self.read(2, f64::NAN)
            },
            2 => {
                // input: RoundToDirentry's answer (NaN: not asked)
                let offset = self.v[1];
                if !input.is_nan() {
                    self.v[2] = input - offset;
                }
                if offset > self.inode().size {
                    self.v[2] = 0.0;
                }
                let name = self.fid(self.v[0], "dbg_name")?.dbg_name.clone();
                Ok(self.bus(1.0, name, 0.0))
            },
            3 => {
                self.args[0] = self.v[3];
                self.args[1] = self.v[1];
                self.args[2] = self.v[2];
                Ok(Action(READ))
            },
            4 => {
                let name = self.fid(self.v[0], "dbg_name")?.dbg_name.clone();
                Ok(self.bus(2.0, name, self.v[2]))
            },
            5 => {
                let count = self.v[2];
                self.reply(&[M::W(count)])?;
                self.pc = 8;
                if !(4.0 + count >= 0.0) {
                    return Ok(self.assert("9P: Negative payload size".to_string()));
                }
                self.read(8, input)
            },
            8 => {
                self.pc = 9;
                self.build_reply(self.id, 4.0 + self.v[2]);
                Ok(Action(SEND))
            },
            _ => Ok(Action(DONE)),
        }
    }

    fn write(&mut self, pc: u32) -> Result<Step, Step> {
        match pc {
            0 => {
                let (fid, offset, count) = (self.w(), self.d(), self.w());
                let filename = self.fid(fid, "dbg_name")?.dbg_name.clone();
                self.v[2] = count;
                self.s[0] = filename;
                if self.fid(fid, "type")?.kind == FID_XATTR {
                    self.send_error(EOPNOTSUPP);
                    return Ok(self.finish());
                }
                self.args = [self.fid(fid, "inodeid")?.inodeid, offset, count, self.at];
                Ok(Action(WRITE))
            },
            1 => {
                let name = self.s[0].clone();
                Ok(self.bus(3.0, name, self.v[2]))
            },
            2 => {
                let count = self.v[2];
                self.reply(&[M::W(count)])?;
                self.build_reply(self.id, 4.0);
                Ok(Action(SEND))
            },
            _ => Ok(Action(DONE)),
        }
    }

    fn rename(&mut self, pc: u32, input: f64) -> Result<Step, Step> {
        match pc {
            0 => {
                let (olddirfid, oldname, newdirfid, newname) = (self.w(), self.s(), self.w(), self.s());
                self.args[0] = self.fid(olddirfid, "inodeid")?.inodeid;
                self.args[1] = self.fid(newdirfid, "inodeid")?.inodeid;
                self.arg_s = [oldname, newname];
                Ok(Action(RENAME))
            },
            _ => {
                let ret = int32(input);
                if ret < 0 {
                    return Ok(self.error_reply(ret, &[ENOENT, EPERM, ENOTEMPTY], "renameat"));
                }
                self.build_reply(self.id, 0.0);
                Ok(self.finish())
            },
        }
    }

    fn unlink(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            let (dirfd, name, _flags) = (self.w(), self.s(), self.w());
            let dir = self.fid(dirfd, "inodeid")?.inodeid;
            self.check(dir)?;
            let f = self.dev().fs;
            if fs9p::search(f, dir, &name) == -1.0 {
                self.send_error(ENOENT);
                return Ok(self.finish());
            }
            let dir = self.fid(dirfd, "inodeid")?.inodeid;
            let ret = fs9p::unlink(f, dir, &name);
            if ret < 0 {
                return Ok(self.error_reply(ret, &[ENOTEMPTY, EPERM], "unlink"));
            }
            self.build_reply(self.id, 0.0);
        }
        Ok(self.finish())
    }

    fn version(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            let (msize, _version) = (self.w(), self.s());
            let d = self.dev();
            if d.msize != msize {
                d.msize = msize;
                let length = js_min(MAX_REPLYBUFFER_SIZE, msize * 2.0);
                d.reply = vec![0; if length.is_nan() || length < 0.0 { 0 } else { length as usize }];
            }
            let version = d.version.clone();
            let size = self.reply(&[M::W(msize), M::S(version.as_bytes())])?;
            self.build_reply(self.id, size as f64);
        }
        Ok(self.sent(pc, 0))
    }

    fn attach(&mut self, pc: u32) -> Result<Step, Step> {
        match pc {
            0 => {
                let (fid, _afid, _uname, _aname, uid) = (self.w(), self.w(), self.s(), self.s(), self.w());
                let key = fid_key(fid);
                let new = Fid { inodeid: 0.0, kind: FID_INODE, uid, dbg_name: String::new() };
                if let Some(k) = key {
                    self.dev().fids.insert(k, new);
                }
                self.get_inode(0.0)?;
                let q = self.qid();
                self.reply(&[M::Q(q)])?;
                self.build_reply(self.id, 13.0);
                Ok(Action(SEND))
            },
            1 => Ok(self.bus(4.0, String::new(), 0.0)),
            _ => Ok(Action(DONE)),
        }
    }

    fn walk(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            let (fid, nwfid, nwname) = (self.w(), self.w(), self.h());
            if nwname == 0.0 {
                let f = self.fid(fid, "inodeid")?.clone();
                if let Some(k) = fid_key(nwfid) {
                    self.dev().fids.insert(k, Fid { kind: FID_INODE, ..f });
                }
                self.reply(&[M::H(0.0)])?;
                self.build_reply(self.id, 2.0);
                return Ok(Action(SEND));
            }
            let mut names = Vec::new();
            let mut i = 0.0;
            while i < nwname {
                names.push(self.s());
                i += 1.0;
            }
            let mut idx = self.fid(fid, "inodeid")?.inodeid;
            let mut offset = 7 + 2;
            let mut nwidx = 0.0;
            let f = self.dev().fs;
            for name in names {
                self.check(idx)?;
                idx = fs9p::search(f, idx, &name);
                if idx == -1.0 {
                    break;
                }
                self.get_inode(idx)?;
                let q = self.qid();
                offset += marshall(&mut self.dev().reply, offset, &[M::Q(q)]).unwrap_or(13);
                nwidx += 1.0;
                let uid = self.fid(fid, "uid")?.uid;
                if let Some(k) = fid_key(nwfid) {
                    self.dev().fids.insert(k, Fid { inodeid: idx, kind: FID_INODE, uid, dbg_name: name });
                }
            }
            self.reply(&[M::H(nwidx)])?;
            self.build_reply(self.id, (offset - 7) as f64);
        }
        Ok(self.sent(pc, 0))
    }

    fn clunk(&mut self, pc: u32) -> Result<Step, Step> {
        match pc {
            0 => {
                let fid = self.w();
                self.v[0] = fid;
                let open = fid_key(fid).and_then(|k| self.dev().fids.get(&k)).map(|f| f.inodeid).filter(|&i| i >= 0.0);
                match open {
                    Some(i) => {
                        self.args[0] = i;
                        Ok(Action(CLOSE))
                    },
                    None => {
                        self.pc = 2;
                        self.clunk(2)
                    },
                }
            },
            1 => {
                if let Some(f) = fid_key(self.v[0]).and_then(|k| self.dev().fids.get_mut(&k)) {
                    f.inodeid = -1.0;
                    f.kind = FID_NONE;
                }
                self.pc = 2;
                self.clunk(2)
            },
            2 => {
                self.pc = 3;
                self.build_reply(self.id, 0.0);
                Ok(Action(SEND))
            },
            _ => Ok(Action(DONE)),
        }
    }

    fn xattrcreate(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            let fid = self.w();
            match fid_key(fid).and_then(|k| self.dev().fids.get_mut(&k)) {
                Some(f) => f.kind = FID_XATTR,
                None => return Err(Throw("Cannot set properties of undefined (setting 'type')".to_string())),
            }
            self.build_reply(self.id, 0.0);
        }
        Ok(self.sent(pc, 0))
    }

    fn xattrwalk(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            self.send_error(EOPNOTSUPP);
        }
        Ok(self.sent(pc, 0))
    }

    fn unknown(&mut self, pc: u32) -> Result<Step, Step> {
        if pc == 0 {
            return Ok(self.assert(String::new()));
        }
        Ok(Action(DONE))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// exports

/// A 9p device on filesystem `fs` (fs9p_new's handle): its handle
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn p9_new(fs: i32) -> i32 {
    let msize = 8192.0;
    DEVS.push(Dev {
        fs: fs as usize,
        fids: BTreeMap::new(),
        version: "9P2000.L".to_string(),
        blocksize: 8192.0,
        msize,
        reply: vec![0; (msize * 2.0) as usize],
        replysize: 0.0,
    });
    DEVS.len() as i32 - 1
}

/// Room for a request of `length` bytes (for p9_request)
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn p9_in(length: u32) -> u32 {
    INPUT.clear();
    INPUT.resize(length as usize, 0);
    INPUT.as_mut_ptr() as u32
}

/// A request (its bytes at p9_in) for device `d`: its handle, for p9_step and p9_free
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn p9_request(d: i32) -> i32 {
    let mut r = Req { dev: d as usize, buf: INPUT.clone(), ..Default::default() };
    let (_size, id, tag) = (r.w(), r.b(), r.h());
    r.id = id;
    r.tag = tag;
    let slot = match REQS.iter().position(|r| r.is_none()) {
        Some(slot) => slot,
        None => {
            REQS.push(None);
            GENERATIONS.push(0);
            REQS.len() - 1
        },
    };
    REQS[slot] = Some(r);
    (GENERATIONS[slot] << 16 | slot as u32) as i32
}

#[allow(static_mut_refs)]
unsafe fn req(handle: i32) -> Option<&'static mut Req> {
    let slot = (handle as u32 & 0xFFFF) as usize;
    if slot < REQS.len() && GENERATIONS[slot] == handle as u32 >> 16 {
        REQS[slot].as_mut()
    }
    else {
        None
    }
}

/// The request's next step (`input`: the last action's answer; `now`: Date.now()): the action for JavaScript
#[no_mangle]
pub unsafe fn p9_step(handle: i32, input: f64, now: f64) -> i32 {
    let r = match req(handle) {
        Some(r) => r,
        None => return DONE,
    };
    match r.step(input, now) {
        Action(a) => a,
        Throw(message) => {
            r.arg_s[0] = message;
            r.pc = u32::MAX;
            THROW
        },
    }
}

#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn p9_free(handle: i32) {
    if req(handle).is_some() {
        let slot = (handle as u32 & 0xFFFF) as usize;
        REQS[slot] = None;
        GENERATIONS[slot] = (GENERATIONS[slot] + 1) & 0x7FFF;
    }
}

/// An action's number `i`
#[no_mangle]
pub unsafe fn p9_arg(handle: i32, i: i32) -> f64 { req(handle).map_or(f64::NAN, |r| r.args[i as usize & 3]) }

/// An action's string `i` to p9_out: its length
#[no_mangle]
pub unsafe fn p9_arg_str(handle: i32, i: i32) -> i32 {
    let bytes = req(handle).map_or(Vec::new(), |r| r.arg_s[i as usize & 1].as_bytes().to_vec());
    out(bytes)
}

#[allow(static_mut_refs)]
unsafe fn out(bytes: Vec<u8>) -> i32 {
    OUT = bytes;
    OUT.len() as i32
}

#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn p9_out() -> u32 { OUT.as_ptr() as u32 }

/// The reply buffer
#[no_mangle]
pub unsafe fn p9_reply(d: i32) -> u32 { dev(d as usize).reply.as_mut_ptr() as u32 }
#[no_mangle]
pub unsafe fn p9_reply_length(d: i32) -> u32 { dev(d as usize).reply.len() as u32 }
/// The reply's length (lib/9p.js: replybuffer.subarray(0, replybuffersize))
#[no_mangle]
pub unsafe fn p9_reply_size(d: i32) -> u32 {
    let d = dev(d as usize);
    let (len, size) = (d.reply.len() as f64, d.replysize);
    let end = if size.is_nan() {
        0.0
    }
    else if size < 0.0 {
        (len + size.ceil()).max(0.0)
    }
    else {
        size.trunc().min(len)
    };
    end as u32
}

/// The device's state: 0 msize, 1 BLOCKSIZE, 2 replybuffersize
#[no_mangle]
pub unsafe fn p9_get(d: i32, field: i32) -> f64 {
    let d = dev(d as usize);
    match field {
        0 => d.msize,
        1 => d.blocksize,
        _ => d.replysize,
    }
}
#[no_mangle]
pub unsafe fn p9_set(d: i32, field: i32, value: f64) {
    let d = dev(d as usize);
    match field {
        0 => d.msize = value,
        1 => d.blocksize = value,
        _ => d.replysize = value,
    }
}

/// A restored reply buffer (its bytes written to p9_reply after)
#[no_mangle]
pub unsafe fn p9_set_reply_length(d: i32, length: u32) {
    let d = dev(d as usize);
    d.reply = vec![0; length as usize];
}

/// The VERSION string to p9_out: its length; or set it from fs9p's string 0 (set: true)
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn p9_version(d: i32, set: bool, length: u32) -> i32 {
    let d = dev(d as usize);
    if set {
        d.version = String::from_utf8_lossy(&INPUT[..(length as usize).min(INPUT.len())]).into_owned();
        return 0;
    }
    out(d.version.as_bytes().to_vec())
}

/// The fid table: the highest fid + 1 (0: none)
#[no_mangle]
pub unsafe fn p9_fid_count(d: i32) -> f64 { dev(d as usize).fids.keys().next_back().map_or(0.0, |&k| k as f64 + 1.0) }

/// Fid `fid`'s field: 0 inodeid, 1 type, 2 uid, 3 its dbg_name to p9_out (its length); -2: no such fid
#[no_mangle]
pub unsafe fn p9_fid(d: i32, fid: f64, field: i32) -> f64 {
    let f = match fid_key(fid).and_then(|k| dev(d as usize).fids.get(&k)) {
        Some(f) => f,
        None => return -2.0,
    };
    match field {
        0 => f.inodeid,
        1 => f.kind,
        2 => f.uid,
        _ => out(f.dbg_name.as_bytes().to_vec()) as f64,
    }
}

/// Set a fid (a restored state's; its dbg_name at p9_in)
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn p9_set_fid(d: i32, fid: f64, inodeid: f64, kind: f64, uid: f64) {
    if let Some(k) = fid_key(fid) {
        let dbg_name = String::from_utf8_lossy(&INPUT).into_owned();
        dev(d as usize).fids.insert(k, Fid { inodeid, kind, uid, dbg_name });
    }
}

/// No fids (reset, or before a restored state's)
#[no_mangle]
pub unsafe fn p9_clear_fids(d: i32) { dev(d as usize).fids.clear(); }
