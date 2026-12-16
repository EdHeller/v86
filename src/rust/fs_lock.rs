// The 9p filesystem's POSIX record locks (lib/filesystem.js, FS.prototype.Lock and GetLock): per inode, a list of
// regions sorted by their start, each with its type (shared, exclusive), its owner (a process id and the client's
// name) and its extent; requests are checked against other owners' regions and then carved out of and merged into
// the owner's. Offsets and lengths are JavaScript numbers here too (an unbounded length: infinity), so the arithmetic
// is lib/filesystem.js's. An inode's list is a handle (Inode.locks); lists are kept until set_state replaces them.

pub const LOCK_TYPE_RDLCK: u8 = 0;
pub const LOCK_TYPE_WRLCK: u8 = 1;
pub const LOCK_TYPE_UNLCK: u8 = 2;

pub const LOCK_SUCCESS: i32 = 0;
pub const LOCK_BLOCKED: i32 = 1;

#[derive(Clone, PartialEq)]
struct Region {
    kind: u8,
    start: f64,
    length: f64,
    proc_id: f64,
    client_id: Vec<u8>,
}

impl Region {
    fn conflicts_with(&self, other: &Region) -> bool {
        if self.proc_id == other.proc_id && self.client_id == other.client_id {
            return false;
        }
        if self.kind == LOCK_TYPE_UNLCK || other.kind == LOCK_TYPE_UNLCK {
            return false;
        }
        if self.kind != LOCK_TYPE_WRLCK && other.kind != LOCK_TYPE_WRLCK {
            return false;
        }
        if self.start + self.length <= other.start {
            return false;
        }
        if other.start + other.length <= self.start {
            return false;
        }
        true
    }

    fn is_alike(&self, other: &Region) -> bool {
        other.proc_id == self.proc_id && other.client_id == self.client_id && other.kind == self.kind
    }

    fn may_merge_after(&self, other: &Region) -> bool { self.is_alike(other) && other.start + other.length == self.start }
}

static mut LISTS: Vec<Vec<Region>> = Vec::new();
/// The request's (or a region's being added) client name, written by JavaScript
static mut CLIENT: Vec<u8> = Vec::new();
/// The region fs_lock_get found or fs_lock_region read: its client name, read by JavaScript
static mut OUT_CLIENT: Vec<u8> = Vec::new();

/// A new, empty lock list: its handle
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn fs_lock_new() -> i32 {
    LISTS.push(Vec::new());
    LISTS.len() as i32 - 1
}

/// Room for a client name of `length` bytes (UTF-8), for the next request or added region
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn fs_lock_client(length: u32) -> u32 {
    CLIENT.clear();
    CLIENT.resize(length as usize, 0);
    CLIENT.as_mut_ptr() as u32
}

#[allow(static_mut_refs)]
unsafe fn request(kind: i32, start: f64, length: f64, proc_id: f64) -> Region {
    Region { kind: kind as u8, start, length, proc_id, client_id: CLIENT.clone() }
}

#[allow(static_mut_refs)]
unsafe fn list(id: i32) -> Option<&'static mut Vec<Region>> { LISTS.get_mut(id as usize) }

/// The first region of the list that conflicts with the request (its index), or -1
#[no_mangle]
pub unsafe fn fs_lock_get(id: i32, kind: i32, start: f64, length: f64, proc_id: f64) -> i32 {
    let request = request(kind, start, length, proc_id);
    match list(id) {
        Some(regions) => regions.iter().position(|r| request.conflicts_with(r)).map_or(-1, |i| i as i32),
        None => -1,
    }
}

/// Lock (or unlock: type UNLCK) a region: LOCK_SUCCESS or LOCK_BLOCKED (a conflict)
#[no_mangle]
pub unsafe fn fs_lock_set(id: i32, kind: i32, start: f64, length: f64, proc_id: f64) -> i32 {
    let request = request(kind, start, length, proc_id);
    let locks = match list(id) {
        Some(regions) => regions,
        None => return LOCK_SUCCESS,
    };

    // (1) the lock is possible, before anything changes
    if request.kind != LOCK_TYPE_UNLCK && locks.iter().any(|r| request.conflicts_with(r)) {
        return LOCK_BLOCKED;
    }

    // (2) the requested region is taken out of the owner's regions
    let mut i: isize = 0;
    while (i as usize) < locks.len() {
        let region = &locks[i as usize];
        if region.start + region.length <= request.start {
            i += 1;
            continue;
        }
        if request.start + request.length <= region.start {
            break;
        }
        if region.proc_id != request.proc_id || region.client_id != request.client_id {
            i += 1;
            continue;
        }
        let start1 = region.start;
        let start2 = request.start + request.length;
        let length1 = request.start - start1;
        let length2 = region.start + region.length - start2;

        if length1 > 0.0 && length2 > 0.0 && region.kind == request.kind {
            // already locked so
            return LOCK_SUCCESS;
        }
        if length1 > 0.0 {
            locks[i as usize].length = length1;
        }
        if length1 <= 0.0 && length2 > 0.0 {
            locks[i as usize].start = start2;
            locks[i as usize].length = length2;
        }
        else if length2 > 0.0 {
            // the second half of the split, in its place
            let second = Region { start: start2, length: length2, ..locks[i as usize].clone() };
            while (i as usize) < locks.len() && locks[i as usize].start < start2 {
                i += 1;
            }
            locks.insert(i as usize, second);
        }
        else if length1 <= 0.0 {
            locks.remove(i as usize);
            i -= 1;
        }
        i += 1;
    }

    // (3) the requested region as a whole, merged with the owner's adjacent ones of its type
    if request.kind != LOCK_TYPE_UNLCK {
        // the merged region: the request, or locks[merged]
        let mut merged: Option<usize> = None;
        let mut i = 0;
        while i < locks.len() {
            let new_region = match merged {
                Some(m) => &locks[m],
                None => &request,
            };
            if new_region.may_merge_after(&locks[i]) {
                locks[i].length += request.length;
                merged = Some(i);
            }
            if request.start <= locks[i].start {
                break;
            }
            i += 1;
        }
        let at = match merged {
            Some(m) => m,
            None => {
                locks.insert(i, request.clone());
                i += 1;
                i - 1
            },
        };
        while i < locks.len() {
            if !locks[i].is_alike(&locks[at]) {
                i += 1;
                continue;
            }
            if locks[i].may_merge_after(&locks[at]) {
                let length = locks[i].length;
                locks[at].length += length;
                locks.remove(i);
            }
            break;
        }
    }
    LOCK_SUCCESS
}

/// The number of regions in the list
#[no_mangle]
pub unsafe fn fs_lock_count(id: i32) -> i32 { list(id).map_or(0, |r| r.len() as i32) }

/// A field of region `i`: 0 its type, 1 its start, 2 its length, 3 its process id, 4 its client name's length (the
/// name: at fs_lock_out_client)
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn fs_lock_region(id: i32, i: i32, field: i32) -> f64 {
    let r = match list(id).and_then(|r| r.get(i as usize)) {
        Some(r) => r,
        None => return 0.0,
    };
    match field {
        0 => r.kind as f64,
        1 => r.start,
        2 => r.length,
        3 => r.proc_id,
        _ => {
            OUT_CLIENT = r.client_id.clone();
            OUT_CLIENT.len() as f64
        },
    }
}

#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn fs_lock_out_client() -> u32 { OUT_CLIENT.as_ptr() as u32 }

/// Append a region as it is (a restored state's; its client name at fs_lock_client)
#[no_mangle]
pub unsafe fn fs_lock_push(id: i32, kind: i32, start: f64, length: f64, proc_id: f64) {
    let region = request(kind, start, length, proc_id);
    if let Some(regions) = list(id) {
        regions.push(region);
    }
}
