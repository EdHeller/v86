// The 9p filesystem's inode table (lib/filesystem.js): inodes and their metadata, directories (names in the order
// they were added, as a JavaScript Map keeps them), hard links, symlinks and device nodes, path lookups, and other
// filesystems mounted into it (an inode that forwards to an inode of a mounted filesystem). A filesystem is an index
// here; lib/filesystem.js's FS is its handle and keeps the file contents (inodedata and the storage, both async). Inode
// fields are JavaScript numbers here too, so whatever the guest sets reads back the same. What lib/filesystem.js did,
// down to its quirks (a diverted file's link count, IsEmpty of a forwarder), is done here the same way.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::hash::Hash;

const S_IFMT: i32 = 0xF000;
const S_IFSOCK: i32 = 0xC000;
const S_IFLNK: i32 = 0xA000;
pub(crate) const S_IFREG: i32 = 0x8000;
pub(crate) const S_IFDIR: i32 = 0x4000;

const STATUS_INVALID: f64 = -1.0;
const STATUS_ON_STORAGE: f64 = 2.0;
pub(crate) const STATUS_UNLINKED: f64 = 4.0;
const STATUS_FORWARDING: f64 = 5.0;

const EPERM: i32 = 1;
const ENOENT: i32 = 2;
const EEXIST: i32 = 17;
const ENOTEMPTY: i32 = 39;

/// JavaScript's ToInt32 (the bit operators' view of a number)
pub(crate) fn int32(x: f64) -> i32 {
    if !x.is_finite() {
        return 0;
    }
    (x.trunc() % 4294967296.0) as i64 as i32
}

/// A map that keeps the order its keys were first set in (a JavaScript Map)
#[derive(Clone)]
struct OrderedMap<K: Eq + Hash + Clone> {
    entries: Vec<Option<(K, f64)>>,
    index: HashMap<K, usize>,
}

impl<K: Eq + Hash + Clone> OrderedMap<K> {
    fn new() -> Self { OrderedMap { entries: Vec::new(), index: HashMap::new() } }
    fn get(&self, key: &K) -> Option<f64> { self.index.get(key).map(|&i| self.entries[i].as_ref().unwrap().1) }
    fn has(&self, key: &K) -> bool { self.index.contains_key(key) }
    fn set(&mut self, key: K, value: f64) {
        match self.index.get(&key) {
            Some(&i) => self.entries[i].as_mut().unwrap().1 = value,
            None => {
                self.index.insert(key.clone(), self.entries.len());
                self.entries.push(Some((key, value)));
            },
        }
    }
    fn delete(&mut self, key: &K) -> bool {
        match self.index.remove(key) {
            Some(i) => {
                self.entries[i] = None;
                if self.entries.len() > 32 && self.index.len() * 2 < self.entries.len() {
                    self.compact();
                }
                true
            },
            None => false,
        }
    }
    fn compact(&mut self) {
        self.entries.retain(|e| e.is_some());
        self.index.clear();
        for (i, e) in self.entries.iter().enumerate() {
            self.index.insert(e.as_ref().unwrap().0.clone(), i);
        }
    }
    fn len(&self) -> usize { self.index.len() }
    fn iter(&self) -> impl Iterator<Item = (&K, f64)> { self.entries.iter().flatten().map(|(k, v)| (k, *v)) }
    fn pairs(&self) -> Vec<(K, f64)> { self.iter().map(|(k, v)| (k.clone(), v)).collect() }
}

#[derive(Clone)]
pub(crate) struct Inode {
    dir: OrderedMap<String>,
    pub(crate) status: f64,
    pub(crate) size: f64,
    pub(crate) uid: f64,
    pub(crate) gid: f64,
    pub(crate) fid: f64,
    pub(crate) ctime: f64,
    pub(crate) atime: f64,
    pub(crate) mtime: f64,
    pub(crate) major: f64,
    pub(crate) minor: f64,
    pub(crate) symlink: String,
    pub(crate) mode: f64,
    /// type, version, path: one object shared by the inodes that lib/filesystem.js's divert and copy_inode copied it
    /// to (a version bump of one showed on the others)
    pub(crate) qid: Rc<Cell<[f64; 3]>>,
    pub(crate) caps: Option<Vec<u8>>,
    pub(crate) nlinks: f64,
    pub(crate) sha256sum: String,
    /// the lock list (src/rust/fs_lock.rs), -1: none
    pub(crate) locks: f64,
    pub(crate) mount_id: f64,
    pub(crate) foreign_id: f64,
}

impl Inode {
    fn new(qidnumber: f64) -> Inode {
        Inode {
            dir: OrderedMap::new(),
            status: 0.0,
            size: 0.0,
            uid: 0.0,
            gid: 0.0,
            fid: 0.0,
            ctime: 0.0,
            atime: 0.0,
            mtime: 0.0,
            major: 0.0,
            minor: 0.0,
            symlink: String::new(),
            mode: 0x01ED as f64,
            qid: Rc::new(Cell::new([0.0, 0.0, qidnumber])),
            caps: None,
            nlinks: 0.0,
            sha256sum: String::new(),
            locks: -1.0,
            mount_id: -1.0,
            foreign_id: -1.0,
        }
    }
    fn is_forwarder(&self) -> bool { self.status == STATUS_FORWARDING }
    pub(crate) fn qid(&self, k: usize) -> f64 { self.qid.get()[k] }
    fn set_qid(&self, k: usize, value: f64) {
        let mut q = self.qid.get();
        q[k] = value;
        self.qid.set(q);
    }
    fn should_be_linked(&self) -> bool { !self.is_forwarder() || self.foreign_id == 0.0 }
}

struct Mount {
    fs: usize,
    /// foreign inode -> local forwarder
    backtrack: OrderedMap<i64>,
}

pub(crate) struct Fs {
    pub(crate) inodes: Vec<Inode>,
    mounts: Vec<Mount>,
    counter: usize,
    pub(crate) total_size: f64,
    pub(crate) used_size: f64,
}

static mut FSS: Vec<Fs> = Vec::new();
/// qid counters (a mounted filesystem shares its parent's)
static mut COUNTERS: Vec<f64> = Vec::new();
/// the time for new inodes (seconds), set by JavaScript
pub(crate) static mut NOW: f64 = 0.0;
/// strings from JavaScript (UTF-8)
static mut STR: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
/// strings and bytes for JavaScript
static mut OUT: Vec<u8> = Vec::new();
/// search_path's further results
static mut PATH_PARENT: f64 = -1.0;
static mut PATH_NAME: Option<String> = None;
static mut PATH_FORWARD: Option<String> = None;
/// get_inode's filesystem
static mut RESOLVED_FS: usize = 0;

#[allow(static_mut_refs)]
pub(crate) fn fs(f: usize) -> &'static mut Fs { unsafe { &mut FSS[f] } }
pub(crate) fn inode(f: usize, i: f64) -> &'static mut Inode {
    // (-1 stands for lib/filesystem.js's undefined, e.g. a forwarder to a foreign directory without a parent: it threw
    // where an inode was looked up; `as usize` would make it inode 0)
    assert!(i >= 0.0, "fs9p: no inode {}", i);
    &mut fs(f).inodes[i as usize]
}
fn follow(f: usize, i: f64) -> usize {
    let mount_id = inode(f, i).mount_id as usize;
    fs(f).mounts[mount_id].fs
}
#[allow(static_mut_refs)]
fn str_in(slot: usize) -> String { unsafe { String::from_utf8_lossy(&STR[slot]).into_owned() } }
#[allow(static_mut_refs)]
fn out(bytes: Vec<u8>) -> i32 {
    unsafe {
        OUT = bytes;
        OUT.len() as i32
    }
}

fn create_inode(f: usize) -> Inode {
    let counter = fs(f).counter;
    let qid = unsafe {
        COUNTERS[counter] += 1.0;
        COUNTERS[counter]
    };
    let mut inode = Inode::new(qid);
    let now = unsafe { NOW };
    inode.atime = now;
    inode.ctime = now;
    inode.mtime = now;
    inode
}

pub(crate) fn is_directory(f: usize, i: f64) -> bool {
    let n = inode(f, i);
    if n.is_forwarder() {
        let foreign = n.foreign_id;
        return is_directory(follow(f, i), foreign);
    }
    int32(n.mode) & S_IFMT == S_IFDIR
}

fn is_empty(f: usize, i: f64) -> bool {
    let n = inode(f, i);
    if n.is_forwarder() {
        // (lib/filesystem.js asked IsDirectory here)
        let foreign = n.foreign_id;
        return is_directory(follow(f, i), foreign);
    }
    !n.dir.iter().any(|(name, _)| name != "." && name != "..")
}

fn link_under_dir(f: usize, parent: f64, i: f64, name: &str) {
    inode(f, parent).dir.set(name.to_string(), i);
    inode(f, i).nlinks += 1.0;
    if is_directory(f, i) {
        let n = inode(f, i);
        if !n.dir.has(&".".to_string()) {
            n.nlinks += 1.0;
        }
        n.dir.set(".".to_string(), i);
        n.dir.set("..".to_string(), parent);
        inode(f, parent).nlinks += 1.0;
    }
}

fn unlink_from_dir(f: usize, parent: f64, name: &str) {
    let i = search(f, parent, name);
    if !inode(f, parent).dir.delete(&name.to_string()) {
        return;
    }
    inode(f, i).nlinks -= 1.0;
    if is_directory(f, i) {
        inode(f, i).dir.delete(&"..".to_string());
        inode(f, parent).nlinks -= 1.0;
    }
}

fn push_inode(f: usize, mut n: Inode, parent: f64, name: &str) {
    let inodes = &mut fs(f).inodes;
    if parent != -1.0 {
        n.fid = inodes.len() as f64;
        inodes.push(n);
        let i = inodes.len() as f64 - 1.0;
        link_under_dir(f, parent, i, name);
    }
    else if inodes.is_empty() {
        n.dir.set(".".to_string(), 0.0);
        n.dir.set("..".to_string(), 0.0);
        n.nlinks = 2.0;
        inodes.push(n);
    }
}

pub(crate) fn search(f: usize, parent: f64, name: &str) -> f64 {
    let p = inode(f, parent);
    if p.is_forwarder() {
        let (mount_id, foreign_parent) = (p.mount_id, p.foreign_id);
        let foreign = search(follow(f, parent), foreign_parent, name);
        if foreign == -1.0 {
            return -1.0;
        }
        return get_forwarder(f, mount_id, foreign);
    }
    p.dir.get(&name.to_string()).unwrap_or(-1.0)
}

fn set_forwarder(f: usize, i: f64, mount_id: f64, foreign_id: f64) {
    let n = inode(f, i);
    if n.is_forwarder() {
        let (m, foreign) = (n.mount_id as usize, n.foreign_id as i64);
        fs(f).mounts[m].backtrack.delete(&foreign);
    }
    let n = inode(f, i);
    n.status = STATUS_FORWARDING;
    n.mount_id = mount_id;
    n.foreign_id = foreign_id;
    fs(f).mounts[mount_id as usize].backtrack.set(foreign_id as i64, i);
}

fn create_forwarder(f: usize, mount_id: f64, foreign_id: f64) -> f64 {
    let mut n = create_inode(f);
    let i = fs(f).inodes.len() as f64;
    n.fid = i;
    fs(f).inodes.push(n);
    set_forwarder(f, i, mount_id, foreign_id);
    i
}

fn get_forwarder(f: usize, mount_id: f64, foreign_id: f64) -> f64 {
    match fs(f).mounts[mount_id as usize].backtrack.get(&(foreign_id as i64)) {
        Some(i) => i,
        None => create_forwarder(f, mount_id, foreign_id),
    }
}

fn delete_forwarder(f: usize, i: f64) {
    let n = inode(f, i);
    n.status = STATUS_INVALID;
    let (m, foreign) = (n.mount_id as usize, n.foreign_id as i64);
    fs(f).mounts[m].backtrack.delete(&foreign);
}

/// The inode an index stands for (through forwarders): its filesystem and index
pub(crate) fn resolve(f: usize, i: f64) -> (usize, f64) {
    let n = inode(f, i);
    if n.is_forwarder() {
        let foreign = n.foreign_id;
        return resolve(follow(f, i), foreign);
    }
    (f, i)
}

/// Create a directory (kind 0), file (1), device node (2: major, minor) or symlink (3: target in STR[1])
pub(crate) fn create(f: usize, kind: i32, name: &str, parent: f64, major: f64, minor: f64, target: &str) -> f64 {
    if parent >= 0.0 && inode(f, parent).is_forwarder() {
        let (mount_id, foreign_parent) = (inode(f, parent).mount_id, inode(f, parent).foreign_id);
        let foreign = create(follow(f, parent), kind, name, foreign_parent, major, minor, target);
        return create_forwarder(f, mount_id, foreign);
    }
    let mut x = create_inode(f);
    let parent_mode = if parent >= 0.0 { int32(inode(f, parent).mode) } else { 0 };
    if kind == 0 {
        x.mode = (0x1FF | S_IFDIR) as f64;
        if parent >= 0.0 {
            x.uid = inode(f, parent).uid;
            x.gid = inode(f, parent).gid;
            x.mode = ((parent_mode & 0x1FF) | S_IFDIR) as f64;
        }
        x.set_qid(0, (S_IFDIR >> 8) as f64);
    }
    else {
        x.uid = inode(f, parent).uid;
        x.gid = inode(f, parent).gid;
        match kind {
            1 => {
                x.set_qid(0, (S_IFREG >> 8) as f64);
                x.mode = ((parent_mode & 0x1B6) | S_IFREG) as f64;
            },
            2 => {
                x.major = major;
                x.minor = minor;
                x.set_qid(0, (S_IFSOCK >> 8) as f64);
                x.mode = (parent_mode & 0x1B6) as f64;
            },
            _ => {
                x.set_qid(0, (S_IFLNK >> 8) as f64);
                x.symlink = target.to_string();
                x.mode = S_IFLNK as f64;
            },
        }
    }
    push_inode(f, x, parent, name);
    fs(f).inodes.len() as f64 - 1.0
}

fn search_path(f: usize, path: &str) -> f64 {
    let path = path.replacen("//", "/", 1);
    let mut walk: Vec<&str> = path.split('/').collect();
    if !walk.is_empty() && walk[walk.len() - 1].is_empty() {
        walk.pop();
    }
    if !walk.is_empty() && walk[0].is_empty() {
        walk.remove(0);
    }
    let n = walk.len();
    let mut parent = -1.0;
    let mut id = 0.0;
    let mut forward: Option<String> = None;
    for i in 0..n {
        parent = id;
        id = search(f, parent, walk[i]);
        if forward.is_none() && inode(f, parent).is_forwarder() {
            forward = Some(format!("/{}", walk[i..].join("/")));
        }
        if id == -1.0 {
            unsafe {
                PATH_PARENT = if i < n - 1 { -1.0 } else { parent };
                PATH_NAME = Some(walk[i].to_string());
                PATH_FORWARD = forward;
            }
            return -1.0;
        }
    }
    unsafe {
        PATH_PARENT = parent;
        PATH_NAME = None;
        PATH_FORWARD = forward;
    }
    id
}

pub(crate) fn link(f: usize, parent: f64, target: f64, name: &str) -> i32 {
    if is_directory(f, target) {
        return -EPERM;
    }
    let p = inode(f, parent).clone_header();
    let t = inode(f, target).clone_header();
    if p.0 {
        if !t.0 || t.1 != p.1 {
            return -EPERM;
        }
        return link(follow(f, parent), p.2, t.2, name);
    }
    if t.0 {
        return -EPERM;
    }
    link_under_dir(f, parent, target, name);
    0
}

impl Inode {
    /// (forwarder, mount, foreign)
    fn clone_header(&self) -> (bool, f64, f64) { (self.is_forwarder(), self.mount_id, self.foreign_id) }
}

pub(crate) fn unlink(f: usize, parent: f64, name: &str) -> i32 {
    if name == "." || name == ".." {
        return -EPERM;
    }
    let i = search(f, parent, name);
    let p = inode(f, parent).clone_header();
    if p.0 {
        return unlink(follow(f, parent), p.2, name);
    }
    if i == -1.0 {
        // (lib/filesystem.js threw here)
        return -ENOENT;
    }
    if is_directory(f, i) && !is_empty(f, i) {
        return -ENOTEMPTY;
    }
    unlink_from_dir(f, parent, name);
    if inode(f, i).nlinks == 0.0 {
        inode(f, i).status = STATUS_UNLINKED;
    }
    0
}

fn get_parent(f: usize, i: f64) -> f64 {
    let n = inode(f, i);
    if n.should_be_linked() {
        return n.dir.get(&"..".to_string()).unwrap_or(-1.0);
    }
    let (mount_id, foreign) = (n.mount_id, n.foreign_id);
    let foreign_dir = get_parent(follow(f, i), foreign);
    get_forwarder(f, mount_id, foreign_dir)
}

/// A directory's name in its parent (None: it has no parent, an unlinked directory: lib/filesystem.js threw there)
fn get_directory_name(f: usize, i: f64) -> Option<String> {
    let parent = get_parent(f, i);
    if parent < 0.0 || parent as usize >= fs(f).inodes.len() {
        return None;
    }
    if inode(f, parent).is_forwarder() {
        let foreign = inode(f, i).foreign_id;
        return get_directory_name(follow(f, parent), foreign);
    }
    for (name, child) in inode(f, parent).dir.iter() {
        if child == i {
            return Some(name.clone());
        }
    }
    Some(String::new())
}

fn get_full_path(f: usize, mut i: f64) -> Option<String> {
    let mut path = String::new();
    let mut guard = 0;
    while i != 0.0 && guard < 1 << 16 {
        path = format!("/{}{}", get_directory_name(f, i)?, path);
        i = get_parent(f, i);
        guard += 1;
    }
    Some(if path.is_empty() { path } else { path[1..].to_string() })
}

fn get_children(f: usize, i: f64) -> Vec<String> {
    let n = inode(f, i);
    if n.is_forwarder() {
        let foreign = n.foreign_id;
        return get_children(follow(f, i), foreign);
    }
    n.dir.iter().filter(|(name, _)| *name != "." && *name != "..").map(|(name, _)| name.clone()).collect()
}

fn get_recursive_list(f: usize, dir: f64, list: &mut Vec<(f64, String)>) {
    if inode(f, dir).is_forwarder() {
        let (mount_id, foreign_dir) = (inode(f, dir).mount_id, inode(f, dir).foreign_id);
        let start = list.len();
        get_recursive_list(follow(f, dir), foreign_dir, list);
        for entry in list[start..].iter_mut() {
            entry.0 = get_forwarder(f, mount_id, entry.0);
        }
        return;
    }
    for (name, id) in inode(f, dir).dir.pairs() {
        if name != "." && name != ".." {
            list.push((dir, name));
            if is_directory(f, id) {
                get_recursive_list(f, id, list);
            }
        }
    }
}

fn recursive_delete(f: usize, path: &str) {
    let id = search_path(f, path);
    if id == -1.0 {
        return;
    }
    let mut list = Vec::new();
    get_recursive_list(f, id, &mut list);
    for (parent, name) in list.iter().rev() {
        unlink(f, *parent, name);
    }
}

pub(crate) fn count_used(f: usize) -> f64 {
    let mut count = fs(f).inodes.len() as f64;
    for m in 0..fs(f).mounts.len() {
        let (other, forwarders) = (fs(f).mounts[m].fs, fs(f).mounts[m].backtrack.len());
        count += count_used(other);
        count -= forwarders as f64;
    }
    count
}

pub(crate) fn count_free(f: usize) -> f64 {
    let mut count = (1024 * 1024) as f64;
    for m in 0..fs(f).mounts.len() {
        count += count_free(fs(f).mounts[m].fs);
    }
    count
}

pub(crate) fn total_size(f: usize) -> f64 {
    let mut size = fs(f).used_size;
    for m in 0..fs(f).mounts.len() {
        size += total_size(fs(f).mounts[m].fs);
    }
    size
}

fn marshall_w(out: &mut Vec<u8>, x: f64) { out.extend_from_slice(&int32(x).to_le_bytes()); }

/// A directory's entries as 9p reads them (its filesystem: RESOLVED_FS; its size is set)
fn fill_directory(f: usize, dir: f64) -> Vec<u8> {
    let n = inode(f, dir);
    if n.is_forwarder() {
        let foreign = n.foreign_id;
        return fill_directory(follow(f, dir), foreign);
    }
    unsafe {
        RESOLVED_FS = f;
    }
    let entries = n.dir.pairs();
    let size: usize = entries.iter().map(|(name, _)| 13 + 8 + 1 + 2 + name.len()).sum();
    inode(f, dir).size = size as f64;
    let mut data = Vec::with_capacity(size);
    for (name, id) in entries {
        let (cf, ci) = resolve(f, id);
        let child = inode(cf, ci);
        let next = data.len() + 13 + 8 + 1 + 2 + name.len();
        data.push(int32(child.qid(0)) as u8);
        marshall_w(&mut data, child.qid(1));
        marshall_w(&mut data, child.qid(2));
        data.extend_from_slice(&[0; 4]);
        marshall_w(&mut data, next as f64);
        data.extend_from_slice(&[0; 4]);
        data.push((int32(child.mode) >> 12) as u8);
        data.extend_from_slice(&(name.len() as u16).to_le_bytes());
        data.extend_from_slice(name.as_bytes());
    }
    data
}

fn mount(f: usize, path: &str, other: usize) -> f64 {
    let id = search_path(f, path);
    let (parent, name, forward) = unsafe { (PATH_PARENT, PATH_NAME.clone(), PATH_FORWARD.clone()) };
    if parent == -1.0 {
        return -ENOENT as f64;
    }
    if id != -1.0 {
        return -EEXIST as f64;
    }
    if let Some(forward) = forward {
        let mount_id = inode(f, parent).mount_id;
        let ret = mount(follow(f, parent), &forward, other);
        if ret < 0.0 {
            return ret;
        }
        return get_forwarder(f, mount_id, ret);
    }
    let mount_id = fs(f).mounts.len() as f64;
    fs(f).mounts.push(Mount { fs: other, backtrack: OrderedMap::new() });
    let i = create_forwarder(f, mount_id, 0.0);
    link_under_dir(f, parent, i, &name.unwrap_or_default());
    i
}

fn divert(f: usize, parent: f64, name: &str) -> f64 {
    let old = search(f, parent, name);
    let mut new_inode = inode(f, old).clone();
    let i = fs(f).inodes.len() as f64;
    new_inode.fid = i;
    fs(f).inodes.push(new_inode);
    let header = inode(f, old).clone_header();
    if header.0 {
        fs(f).mounts[header.1 as usize].backtrack.set(header.2 as i64, i);
    }
    if inode(f, old).should_be_linked() {
        unlink_from_dir(f, parent, name);
        // (the directory entries were one Map, shared by both inodes, until the old one's are dropped below)
        let entries = inode(f, old).dir.clone();
        inode(f, i).dir = entries;
        link_under_dir(f, parent, i, name);
    }
    if is_directory(f, old) && !header.0 {
        for (child_name, child) in inode(f, i).dir.pairs() {
            if child_name == "." || child_name == ".." {
                continue;
            }
            if is_directory(f, child) {
                inode(f, child).dir.set("..".to_string(), i);
            }
        }
    }
    let o = inode(f, old);
    o.dir = OrderedMap::new();
    o.nlinks = 0.0;
    i
}

/// Every field but the index, the directory entries and the link count
fn copy_inode(sf: usize, si: f64, df: usize, di: f64) {
    let src = inode(sf, si).clone();
    let dest = inode(df, di);
    let (fid, dir, nlinks) = (dest.fid, std::mem::replace(&mut dest.dir, OrderedMap::new()), dest.nlinks);
    *dest = Inode { fid, dir, nlinks, ..src };
}

// ---------------------------------------------------------------------------------------------------------------
// exports (an inode index and other JavaScript numbers: f64; names: fs9p_str first)

/// A new filesystem: its qid counter `counter` (another filesystem's), or a new one starting at `start` (counter -1)
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn fs9p_new(counter: i32, start: f64) -> i32 {
    let counter = if counter >= 0 && (counter as usize) < COUNTERS.len() {
        counter as usize
    }
    else {
        COUNTERS.push(start);
        COUNTERS.len() - 1
    };
    FSS.push(Fs { inodes: Vec::new(), mounts: Vec::new(), counter, total_size: 256.0 * 1024.0 * 1024.0 * 1024.0, used_size: 0.0 });
    FSS.len() as i32 - 1
}

/// Forget a filesystem's inodes and mounts (before set_state)
#[no_mangle]
pub unsafe fn fs9p_clear(f: i32) {
    fs(f as usize).inodes.clear();
    fs(f as usize).mounts.clear();
}

#[no_mangle]
pub unsafe fn fs9p_counter(f: i32) -> i32 { fs(f as usize).counter as i32 }
#[no_mangle]
pub unsafe fn fs9p_counter_get(counter: i32) -> f64 { COUNTERS[counter as usize] }
#[no_mangle]
pub unsafe fn fs9p_counter_set(counter: i32, value: f64) { COUNTERS[counter as usize] = value; }
/// The time for inodes created next (seconds)
#[no_mangle]
pub unsafe fn fs9p_now(now: f64) { NOW = now; }

/// Room for string `slot` (0 or 1) of `length` bytes
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn fs9p_str(slot: i32, length: u32) -> u32 {
    let s = &mut STR[slot as usize & 1];
    s.clear();
    s.resize(length as usize, 0);
    s.as_mut_ptr() as u32
}

/// The bytes the last call returned the length of
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn fs9p_out() -> u32 { OUT.as_ptr() as u32 }

#[no_mangle]
pub unsafe fn fs9p_count(f: i32) -> f64 { fs(f as usize).inodes.len() as f64 }

/// A field of an inode: 0 status, 1 size, 2 uid, 3 gid, 4 fid, 5 ctime, 6 atime, 7 mtime, 8 major, 9 minor, 10 mode,
/// 11 qid type, 12 qid version, 13 qid path, 14 nlinks, 15 locks, 16 mount_id, 17 foreign_id
#[no_mangle]
pub unsafe fn fs9p_get(f: i32, i: f64, field: i32) -> f64 {
    let n = inode(f as usize, i);
    match field {
        0 => n.status,
        1 => n.size,
        2 => n.uid,
        3 => n.gid,
        4 => n.fid,
        5 => n.ctime,
        6 => n.atime,
        7 => n.mtime,
        8 => n.major,
        9 => n.minor,
        10 => n.mode,
        11 => n.qid(0),
        12 => n.qid(1),
        13 => n.qid(2),
        14 => n.nlinks,
        15 => n.locks,
        16 => n.mount_id,
        _ => n.foreign_id,
    }
}

#[no_mangle]
pub unsafe fn fs9p_set(f: i32, i: f64, field: i32, value: f64) {
    let n = inode(f as usize, i);
    match field {
        0 => n.status = value,
        1 => n.size = value,
        2 => n.uid = value,
        3 => n.gid = value,
        4 => n.fid = value,
        5 => n.ctime = value,
        6 => n.atime = value,
        7 => n.mtime = value,
        8 => n.major = value,
        9 => n.minor = value,
        10 => n.mode = value,
        11 => n.set_qid(0, value),
        12 => n.set_qid(1, value),
        13 => n.set_qid(2, value),
        14 => n.nlinks = value,
        15 => n.locks = value,
        16 => n.mount_id = value,
        _ => n.foreign_id = value,
    }
}

/// A string of an inode (0 symlink, 1 sha256sum, 2 caps: -1 none) to fs9p_out: its length
#[no_mangle]
pub unsafe fn fs9p_get_str(f: i32, i: f64, which: i32) -> i32 {
    let n = inode(f as usize, i);
    match which {
        0 => out(n.symlink.as_bytes().to_vec()),
        1 => out(n.sha256sum.as_bytes().to_vec()),
        _ => match &n.caps {
            Some(caps) => out(caps.clone()),
            None => -1,
        },
    }
}

/// Set a string of an inode from STR[0] (caps: length -1 none)
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn fs9p_set_str(f: i32, i: f64, which: i32, none: bool) {
    let n = inode(f as usize, i);
    match which {
        0 => n.symlink = str_in(0),
        1 => n.sha256sum = str_in(0),
        _ => n.caps = if none { None } else { Some(STR[0].clone()) },
    }
}

/// An inode's directory entries to fs9p_out (each: the id as a little-endian f64, the name's length as u16, the
/// name): their bytes' length
#[no_mangle]
pub unsafe fn fs9p_dir(f: i32, i: f64) -> i32 {
    let mut data = Vec::new();
    for (name, id) in inode(f as usize, i).dir.iter() {
        data.extend_from_slice(&id.to_le_bytes());
        data.extend_from_slice(&(name.len() as u16).to_le_bytes());
        data.extend_from_slice(name.as_bytes());
    }
    out(data)
}

/// Set an inode's directory entries (a restored state's) from STR[0], encoded as fs9p_dir's
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn fs9p_set_dir(f: i32, i: f64) {
    let bytes = STR[0].clone();
    let mut dir = OrderedMap::new();
    let mut at = 0;
    while at + 10 <= bytes.len() {
        let id = f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let len = u16::from_le_bytes([bytes[at + 8], bytes[at + 9]]) as usize;
        let name = String::from_utf8_lossy(&bytes[at + 10..at + 10 + len]).into_owned();
        dir.set(name, id);
        at += 10 + len;
    }
    inode(f as usize, i).dir = dir;
}

/// Append an inode as it is (a restored state's: new Inode(0), fields set after)
#[no_mangle]
pub unsafe fn fs9p_push_blank(f: i32) -> f64 {
    fs(f as usize).inodes.push(Inode::new(0.0));
    fs(f as usize).inodes.len() as f64 - 1.0
}

/// Create a directory (kind 0), file (1), device node (2) or symlink (3, target: STR[1]) named STR[0]: its index
#[no_mangle]
pub unsafe fn fs9p_create(f: i32, kind: i32, parent: f64, major: f64, minor: f64) -> f64 {
    create(f as usize, kind, &str_in(0), parent, major, minor, &str_in(1))
}

/// An entry of a filesystem's JSON (load_from_json): name STR[0], symlink target or sha256 STR[1]; its index, or -1
/// (a socket or an unexpected type: skipped, its qid number used up as before)
#[no_mangle]
pub unsafe fn fs9p_load(f: i32, parent: f64, size: f64, mtime: f64, mode: f64, uid: f64, gid: f64) -> f64 {
    let f = f as usize;
    let mut n = create_inode(f);
    n.size = size;
    n.mtime = mtime;
    n.ctime = mtime;
    n.atime = mtime;
    n.mode = mode;
    n.uid = uid;
    n.gid = gid;
    let ifmt = int32(mode) & S_IFMT;
    if ifmt == S_IFDIR {
    }
    else if ifmt == S_IFREG {
        n.status = STATUS_ON_STORAGE;
        n.sha256sum = str_in(1);
    }
    else if ifmt == S_IFLNK {
        n.symlink = str_in(1);
    }
    else {
        return -1.0;
    }
    push_inode(f, n, parent, &str_in(0));
    fs(f).inodes.len() as f64 - 1.0
}

#[no_mangle]
pub unsafe fn fs9p_search(f: i32, parent: f64) -> f64 { search(f as usize, parent, &str_in(0)) }

/// A path's inode (or -1); then fs9p_path_parent, fs9p_path_name (-1: undefined), fs9p_path_forward (-1: null)
#[no_mangle]
pub unsafe fn fs9p_search_path(f: i32) -> f64 { search_path(f as usize, &str_in(0)) }
#[no_mangle]
pub unsafe fn fs9p_path_parent() -> f64 { PATH_PARENT }
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn fs9p_path_name() -> i32 { PATH_NAME.clone().map_or(-1, |s| out(s.into_bytes())) }
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn fs9p_path_forward() -> i32 { PATH_FORWARD.clone().map_or(-1, |s| out(s.into_bytes())) }

#[no_mangle]
pub unsafe fn fs9p_link(f: i32, parent: f64, target: f64) -> i32 { link(f as usize, parent, target, &str_in(0)) }
#[no_mangle]
pub unsafe fn fs9p_unlink(f: i32, parent: f64) -> i32 { unlink(f as usize, parent, &str_in(0)) }
#[no_mangle]
pub unsafe fn fs9p_link_under_dir(f: i32, parent: f64, i: f64) { link_under_dir(f as usize, parent, i, &str_in(0)) }
#[no_mangle]
pub unsafe fn fs9p_unlink_from_dir(f: i32, parent: f64) { unlink_from_dir(f as usize, parent, &str_in(0)) }
#[no_mangle]
pub unsafe fn fs9p_divert(f: i32, parent: f64) -> f64 { divert(f as usize, parent, &str_in(0)) }
#[no_mangle]
pub unsafe fn fs9p_copy_inode(sf: i32, si: f64, df: i32, di: f64) { copy_inode(sf as usize, si, df as usize, di) }
#[no_mangle]
pub unsafe fn fs9p_is_directory(f: i32, i: f64) -> bool { is_directory(f as usize, i) }
#[no_mangle]
pub unsafe fn fs9p_is_empty(f: i32, i: f64) -> bool { is_empty(f as usize, i) }
#[no_mangle]
pub unsafe fn fs9p_get_parent(f: i32, i: f64) -> f64 { get_parent(f as usize, i) }
/// A directory's path (its length), or -1: a directory on the way has no parent
#[no_mangle]
pub unsafe fn fs9p_full_path(f: i32, i: f64) -> i32 { get_full_path(f as usize, i).map_or(-1, |p| out(p.into_bytes())) }

/// A directory's children's names, each after its length (u16)
#[no_mangle]
pub unsafe fn fs9p_children(f: i32, i: f64) -> i32 {
    let mut data = Vec::new();
    for name in get_children(f as usize, i) {
        data.extend_from_slice(&(name.len() as u16).to_le_bytes());
        data.extend_from_slice(name.as_bytes());
    }
    out(data)
}

/// The inode an index stands for (through forwarders): its index; its filesystem: fs9p_resolved_fs
#[no_mangle]
pub unsafe fn fs9p_resolve(f: i32, i: f64) -> f64 {
    let (rf, ri) = resolve(f as usize, i);
    RESOLVED_FS = rf;
    ri
}
#[no_mangle]
pub unsafe fn fs9p_resolved_fs() -> i32 { RESOLVED_FS as i32 }
/// The filesystem a forwarder leads to
#[no_mangle]
pub unsafe fn fs9p_follow(f: i32, i: f64) -> i32 { follow(f as usize, i) as i32 }

#[no_mangle]
pub unsafe fn fs9p_set_forwarder(f: i32, i: f64, mount_id: f64, foreign_id: f64) {
    set_forwarder(f as usize, i, mount_id, foreign_id)
}
#[no_mangle]
pub unsafe fn fs9p_create_forwarder(f: i32, mount_id: f64, foreign_id: f64) -> f64 {
    create_forwarder(f as usize, mount_id, foreign_id)
}
#[no_mangle]
pub unsafe fn fs9p_get_forwarder(f: i32, mount_id: f64, foreign_id: f64) -> f64 {
    get_forwarder(f as usize, mount_id, foreign_id)
}
#[no_mangle]
pub unsafe fn fs9p_delete_forwarder(f: i32, i: f64) { delete_forwarder(f as usize, i) }

/// Within a filesystem: unlink STR[0] from olddir, link it under newdir as STR[1], its qid version bumped
#[no_mangle]
pub unsafe fn fs9p_move(f: i32, olddir: f64, newdir: f64, i: f64) {
    let f = f as usize;
    unlink_from_dir(f, olddir, &str_in(0));
    link_under_dir(f, newdir, i, &str_in(1));
    let n = inode(f, i);
    n.set_qid(1, n.qid(1) + 1.0);
}

#[no_mangle]
pub unsafe fn fs9p_recursive_delete(f: i32) { recursive_delete(f as usize, &str_in(0)) }

/// The recursive list of a directory (parent ids and names: as fs9p_dir's entries)
#[no_mangle]
pub unsafe fn fs9p_recursive_list(f: i32, i: f64) -> i32 {
    let mut list = Vec::new();
    get_recursive_list(f as usize, i, &mut list);
    let mut data = Vec::new();
    for (parent, name) in list {
        data.extend_from_slice(&parent.to_le_bytes());
        data.extend_from_slice(&(name.len() as u16).to_le_bytes());
        data.extend_from_slice(name.as_bytes());
    }
    out(data)
}

/// 0 CountUsedInodes, 1 CountFreeInodes, 2 GetTotalSize, 3 GetSpace, 4 total_size, 5 used_size
#[no_mangle]
pub unsafe fn fs9p_stat(f: i32, which: i32) -> f64 {
    let f = f as usize;
    match which {
        0 => count_used(f),
        1 => count_free(f),
        2 => total_size(f),
        3 | 4 => fs(f).total_size,
        _ => fs(f).used_size,
    }
}
#[no_mangle]
pub unsafe fn fs9p_set_sizes(f: i32, total: f64, used: f64) {
    fs(f as usize).total_size = total;
    fs(f as usize).used_size = used;
}

/// A directory's 9p entries to fs9p_out (their filesystem: fs9p_resolved_fs, the directory there: fs9p_resolve's
/// answer before; its size set): their length
#[no_mangle]
pub unsafe fn fs9p_fill_directory(f: i32, i: f64) -> i32 {
    let data = fill_directory(f as usize, i);
    out(data)
}

/// The security.capability attribute (all capabilities) of an inode: its length
#[no_mangle]
pub unsafe fn fs9p_prepare_caps(f: i32, i: f64) -> i32 {
    let (rf, ri) = resolve(f as usize, i);
    let n = inode(rf, ri);
    if let Some(caps) = &n.caps {
        return caps.len() as i32;
    }
    n.caps = Some(vec![0, 0, 0, 2, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x3F, 0, 0, 0, 0x3F, 0, 0, 0]);
    20
}

/// Mount filesystem `other` at path STR[0]: the mount point's index, or -errno
#[no_mangle]
pub unsafe fn fs9p_mount(f: i32, other: i32) -> f64 { mount(f as usize, &str_in(0), other as usize) }

/// A mount's filesystem (-1: none)
#[no_mangle]
pub unsafe fn fs9p_mount_fs(f: i32, m: i32) -> i32 {
    fs(f as usize).mounts.get(m as usize).map_or(-1, |m| m.fs as i32)
}
/// A mount's backtrack map (foreign id, local id: f64 each)
#[no_mangle]
pub unsafe fn fs9p_mount_backtrack(f: i32, m: i32) -> i32 {
    let mut data = Vec::new();
    if let Some(m) = fs(f as usize).mounts.get(m as usize) {
        for (foreign, local) in m.backtrack.iter() {
            data.extend_from_slice(&(*foreign as f64).to_le_bytes());
            data.extend_from_slice(&local.to_le_bytes());
        }
    }
    out(data)
}
#[no_mangle]
pub unsafe fn fs9p_mount_count(f: i32) -> i32 { fs(f as usize).mounts.len() as i32 }
