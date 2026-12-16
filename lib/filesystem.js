// -------------------------------------------------
// ----------------- FILESYSTEM---------------------
// -------------------------------------------------
// Implementation of a unix filesystem in memory. The inode table (inodes, directories, links, paths, mounts) is the
// emulator core's (src/rust/fs9p.rs, its locks: src/rust/fs_lock.rs): an FS is a handle on one of its filesystems and
// an Inode a handle on one of its inodes. File contents stay here (inodedata, the storage: both async).

import { LOG_9P } from "../src/const.js";
import { dbg_assert, dbg_log } from "../src/log.js";
import * as marshall from "../lib/marshall.js";
import { ENOENT, EPERM } from "./9p.js";
import { P9_LOCK_SUCCESS, P9_LOCK_TYPE_UNLCK, P9_LOCK_TYPE_WRLCK, P9_LOCK_TYPE_RDLCK } from "./9p.js";

// For Types Only
import { FileStorageInterface } from "../src/browser/filestorage.js";

export const S_IRWXUGO = 0x1FF;
export const S_IFMT = 0xF000;
export const S_IFSOCK = 0xC000;
export const S_IFLNK = 0xA000;
export const S_IFREG = 0x8000;
export const S_IFBLK = 0x6000;
export const S_IFDIR = 0x4000;
export const S_IFCHR = 0x2000;

export const STATUS_INVALID = -0x1;
export const STATUS_OK = 0x0;
export const STATUS_ON_STORAGE = 0x2;
export const STATUS_UNLINKED = 0x4;
export const STATUS_FORWARDING = 0x5;

const texten = new TextEncoder();
const textde = new TextDecoder();

/** @const */ var JSONFS_VERSION = 3;

/** @const */ var JSONFS_IDX_NAME = 0;
/** @const */ var JSONFS_IDX_SIZE = 1;
/** @const */ var JSONFS_IDX_MTIME = 2;
/** @const */ var JSONFS_IDX_MODE = 3;
/** @const */ var JSONFS_IDX_UID = 4;
/** @const */ var JSONFS_IDX_GID = 5;
/** @const */ var JSONFS_IDX_TARGET = 6;
/** @const */ var JSONFS_IDX_SHA256 = 6;

/** the FS handles of each core's filesystems (a mount's FS, by the core's index) */
const filesystems = new WeakMap();

/**
 * @param {Object} core
 * @param {number} id
 * @return {FS}
 */
function fs_of(core, id)
{
    return filesystems.get(core)[id];
}

/**
 * The core's exports with string slot 0 (and 1) set
 * @param {Object} x
 * @param {string} a
 * @param {string=} b
 */
function strings(x, a, b)
{
    const bytes = texten.encode(a);
    new Uint8Array(x["memory"].buffer, x["fs9p_str"](0, bytes.length) >>> 0, bytes.length).set(bytes);
    if(b !== undefined)
    {
        const bytes = texten.encode(b);
        new Uint8Array(x["memory"].buffer, x["fs9p_str"](1, bytes.length) >>> 0, bytes.length).set(bytes);
    }
    return x;
}

/**
 * The bytes the core's last call put out
 * @param {Object} x
 * @param {number} length
 * @return {!Uint8Array}
 */
function out_bytes(x, length)
{
    return new Uint8Array(x["memory"].buffer, x["fs9p_out"]() >>> 0, length);
}

/**
 * @param {Object} x
 * @param {number} length
 * @return {string}
 */
function out_string(x, length)
{
    return textde.decode(out_bytes(x, length));
}

/**
 * Entries of an id (f64) and a name each
 * @param {Object} x
 * @param {number} length
 * @return {!Array<!Array>}
 */
function out_entries(x, length)
{
    const bytes = out_bytes(x, length).slice();
    const view = new DataView(bytes.buffer);
    const entries = [];
    for(let at = 0; at + 10 <= bytes.length; )
    {
        const id = view.getFloat64(at, true);
        const n = view.getUint16(at + 8, true);
        entries.push([textde.decode(bytes.subarray(at + 10, at + 10 + n)), id]);
        at += 10 + n;
    }
    return entries;
}

/**
 * @constructor
 * @param {FileStorageInterface} storage
 * @param {{ last_qidnumber: number }=} qidcounter Another fs's qidcounter to synchronise with.
 * @param {Object=} core the emulator core's exports (WebAssembly), which hold the inode table
 */
export function FS(storage, qidcounter, core) {
    /** the emulator core's exports */
    this.core = core || (qidcounter && qidcounter.core) || null;
    dbg_assert(this.core, "Filesystem: needs the emulator's core (new FS(storage, qidcounter, core))");

    const x = this.core;
    this.id = x["fs9p_new"](qidcounter && qidcounter.core === x ? qidcounter.counter : -1,
        qidcounter ? qidcounter.last_qidnumber : 0);
    if(!filesystems.has(x)) filesystems.set(x, []);
    filesystems.get(x)[this.id] = this;

    this.storage = storage;

    /** the qid counter (shared with mounted filesystems) */
    this.qidcounter = new QidCounter(x, x["fs9p_counter"](this.id));

    this.inodedata = {};

    /** the inode handles, by index */
    this.handles = [];

    /** a restored state's mounts, as they were (not mounted again) */
    this.restored_mounts = [];

    // root entry
    this.CreateDirectory("", -1);
}

/**
 * @constructor
 * @param {Object} core
 * @param {number} counter
 */
function QidCounter(core, counter)
{
    this.core = core;
    this.counter = counter;
}

Object.defineProperty(QidCounter.prototype, "last_qidnumber", {
    /** @this {QidCounter} */
    get: function() { return this.core["fs9p_counter_get"](this.counter); },
    /** @this {QidCounter} @param {number} value */
    set: function(value) { this.core["fs9p_counter_set"](this.counter, value); },
});

Object.defineProperty(FS.prototype, "inodes", {
    /**
     * All inodes (handles)
     * @this {FS}
     */
    get: function() {
        const n = this.core["fs9p_count"](this.id);
        const inodes = [];
        for(let i = 0; i < n; i++) inodes.push(this.inode(i));
        return inodes;
    },
});

Object.defineProperty(FS.prototype, "total_size", {
    /** @this {FS} */
    get: function() { return this.core["fs9p_stat"](this.id, 4); },
    /** @this {FS} @param {number} value */
    set: function(value) { this.core["fs9p_set_sizes"](this.id, value, this.used_size); },
});

Object.defineProperty(FS.prototype, "used_size", {
    /** @this {FS} */
    get: function() { return this.core["fs9p_stat"](this.id, 5); },
    /** @this {FS} @param {number} value */
    set: function(value) { this.core["fs9p_set_sizes"](this.id, this.total_size, value); },
});

Object.defineProperty(FS.prototype, "mounts", {
    /**
     * The mounted filesystems
     * @this {FS}
     */
    get: function() {
        const x = this.core, mounts = [];
        for(let m = 0, n = x["fs9p_mount_count"](this.id); m < n; m++)
        {
            const info = new FSMountInfo(fs_of(x, x["fs9p_mount_fs"](this.id, m)));
            const bytes = out_bytes(x, x["fs9p_mount_backtrack"](this.id, m)).slice();
            const view = new DataView(bytes.buffer);
            for(let at = 0; at + 16 <= bytes.length; at += 16)
            {
                const foreign = view.getFloat64(at, true);
                info.backtrack.set(/** @type {?} */ (foreign === -1 ? undefined : foreign), view.getFloat64(at + 8, true));
            }
            mounts.push(info);
        }
        return mounts;
    },
});

/**
 * The core, with the time for new inodes
 * @return {Object}
 */
FS.prototype.now = function()
{
    const x = this.core;
    x["fs9p_now"](Math.round(Date.now() / 1000));
    return x;
};

/**
 * The handle of a local inode (not followed through forwarders); undefined for an index that is none (as
 * this.inodes[idx] was: a property read of it throws)
 * @param {number} idx
 * @return {!Inode}
 */
FS.prototype.inode = function(idx)
{
    const handle = this.handles[idx];
    if(handle) return handle;
    if(!(Number.isInteger(idx) && idx >= 0 && idx < this.core["fs9p_count"](this.id)))
    {
        return /** @type {!Inode} */ (/** @type {?} */ (undefined));
    }
    return this.handles[idx] = new Inode(this, idx);
};

FS.prototype.get_state = function()
{
    let state = [];

    state[0] = this.inodes;
    state[1] = this.qidcounter.last_qidnumber;
    state[2] = [];
    for(const [id, data] of Object.entries(this.inodedata))
    {
        if((this.inode(+id).mode & S_IFDIR) === 0)
        {
            state[2].push([id, data]);
        }
    }
    state[3] = this.total_size;
    state[4] = this.used_size;
    state = state.concat(this.mounts);

    return state;
};

FS.prototype.set_state = function(state)
{
    const x = this.core;
    x["fs9p_clear"](this.id);
    this.handles = [];
    for(const inode_state of state[0])
    {
        const inode = this.inode(x["fs9p_push_blank"](this.id));
        inode.set_state(inode_state);
        if(inode_state[2].length)
        {
            const locks = new LockList(x);
            for(const lock_state of inode_state[2])
            {
                const lock = new FSLockRegion();
                lock.set_state(lock_state);
                locks.push(lock);
            }
            inode.locks = locks;
        }
    }
    this.qidcounter.last_qidnumber = state[1];
    this.inodedata = {};
    for(let [key, value] of state[2])
    {
        if(value.buffer.byteLength !== value.byteLength)
        {
            // make a copy if we didn't get one
            value = value.slice();
        }

        this.inodedata[key] = value;
    }
    this.total_size = state[3];
    this.used_size = state[4];
    this.restored_mounts = state.slice(5);
};


// -----------------------------------------------------

FS.prototype.load_from_json = function(fs)
{
    dbg_assert(fs, "Invalid fs passed to load_from_json");

    if(fs["version"] !== JSONFS_VERSION)
    {
        throw "The filesystem JSON format has changed. Please recreate the filesystem JSON.";
    }

    var fsroot = fs["fsroot"];
    this.used_size = fs["size"];

    this.now();
    for(var i = 0; i < fsroot.length; i++) {
        this.LoadRecursive(fsroot[i], 0);
    }
};

FS.prototype.LoadRecursive = function(data, parentid)
{
    const ifmt = data[JSONFS_IDX_MODE] & S_IFMT;
    const target = ifmt === S_IFREG ? data[JSONFS_IDX_SHA256] : ifmt === S_IFLNK ? data[JSONFS_IDX_TARGET] : "";
    const x = strings(this.core, data[JSONFS_IDX_NAME], target);
    const idx = x["fs9p_load"](this.id, parentid, data[JSONFS_IDX_SIZE], data[JSONFS_IDX_MTIME], data[JSONFS_IDX_MODE],
        data[JSONFS_IDX_UID], data[JSONFS_IDX_GID]);

    if(ifmt === S_IFDIR)
    {
        this.LoadDir(idx, data[JSONFS_IDX_TARGET]);
    }
    else if(ifmt === S_IFREG)
    {
        dbg_assert(data[JSONFS_IDX_SHA256]);
    }
    else if(ifmt !== S_IFLNK && ifmt !== S_IFSOCK)
    {
        dbg_log("Unexpected ifmt: " + ifmt.toString(16) + " (" + data[JSONFS_IDX_NAME] + ")", LOG_9P);
    }
};

FS.prototype.LoadDir = function(parentid, children)
{
    for(var i = 0; i < children.length; i++) {
        this.LoadRecursive(children[i], parentid);
    }
};


// -----------------------------------------------------

/**
 * @private
 * @param {Inode} inode
 * @return {boolean}
 */
FS.prototype.should_be_linked = function(inode)
{
    // Note: Non-root forwarder inode could still have a non-forwarder parent, so don't use
    // parent inode to check.
    return !this.is_forwarder(inode) || inode.foreign_id === 0;
};

/**
 * @private
 * @param {number} parentid
 * @param {number} idx
 * @param {string} name
 */
FS.prototype.link_under_dir = function(parentid, idx, name)
{
    strings(this.core, name)["fs9p_link_under_dir"](this.id, parentid, idx);
};

/**
 * @private
 * @param {number} parentid
 * @param {string} name
 */
FS.prototype.unlink_from_dir = function(parentid, name)
{
    strings(this.core, name)["fs9p_unlink_from_dir"](this.id, parentid);
};

/**
 * An inode of the core's table (a handle: its fields are the core's)
 * @constructor
 * @param {FS} fs
 * @param {number} idx
 */
function Inode(fs, idx)
{
    this.fs = fs;
    this.idx = idx;
}

const INODE_FIELDS = ["status", "size", "uid", "gid", "fid", "ctime", "atime", "mtime", "major", "minor", "mode",
    "qid_type", "qid_version", "qid_path", "nlinks", "locks_id", "mount_id", "foreign_id"];

INODE_FIELDS.forEach((name, field) => {
    Object.defineProperty(Inode.prototype, name, {
        /** @this {Inode} */
        get: function()
        {
            const value = this.fs.core["fs9p_get"](this.fs.id, this.idx, field);
            // a forwarder to a foreign directory that had no parent: lib/filesystem.js kept undefined there (the core -1)
            return field === 17 && value === -1 && this.fs.core["fs9p_get"](this.fs.id, this.idx, 16) !== -1 ? undefined : value;
        },
        /** @this {Inode} @param {number} value */
        set: function(value) { this.fs.core["fs9p_set"](this.fs.id, this.idx, field, value === undefined ? -1 : value); },
    });
});

/**
 * @param {number} which 0 symlink, 1 sha256sum
 * @return {string}
 */
Inode.prototype.get_string = function(which)
{
    const x = this.fs.core;
    return out_string(x, x["fs9p_get_str"](this.fs.id, this.idx, which));
};

Object.defineProperty(Inode.prototype, "symlink", {
    /** @this {Inode} */
    get: function() { return this.get_string(0); },
    /** @this {Inode} @param {string} value */
    set: function(value) { strings(this.fs.core, value)["fs9p_set_str"](this.fs.id, this.idx, 0, false); },
});

Object.defineProperty(Inode.prototype, "sha256sum", {
    /** @this {Inode} */
    get: function() { return this.get_string(1); },
    /** @this {Inode} @param {string} value */
    set: function(value) { strings(this.fs.core, value)["fs9p_set_str"](this.fs.id, this.idx, 1, false); },
});

Object.defineProperty(Inode.prototype, "caps", {
    /** @this {Inode} */
    get: function() {
        const x = this.fs.core;
        const length = x["fs9p_get_str"](this.fs.id, this.idx, 2);
        return length < 0 ? undefined : out_bytes(x, length).slice();
    },
    /** @this {Inode} @param {Uint8Array} value */
    set: function(value) {
        const x = this.fs.core;
        const bytes = value || new Uint8Array(0);
        new Uint8Array(x["memory"].buffer, x["fs9p_str"](0, bytes.length) >>> 0, bytes.length).set(bytes);
        x["fs9p_set_str"](this.fs.id, this.idx, 2, !value);
    },
});

Object.defineProperty(Inode.prototype, "qid", {
    /**
     * The qid (a copy)
     * @this {Inode}
     */
    get: function() { return { type: this.qid_type, version: this.qid_version, path: this.qid_path }; },
});

Object.defineProperty(Inode.prototype, "direntries", {
    /**
     * The directory's entries (a copy)
     * @this {Inode}
     */
    get: function() {
        const x = this.fs.core;
        return new Map(out_entries(x, x["fs9p_dir"](this.fs.id, this.idx)));
    },
    /** @this {Inode} @param {!Map<string,number>} entries */
    set: function(entries) {
        const parts = [];
        for(const [name, id] of entries)
        {
            const bytes = texten.encode(String(name));
            const entry = new Uint8Array(10 + bytes.length);
            new DataView(entry.buffer).setFloat64(0, Number(id), true);
            new DataView(entry.buffer).setUint16(8, bytes.length, true);
            entry.set(bytes, 10);
            parts.push(entry);
        }
        const length = parts.reduce((n, part) => n + part.length, 0);
        const x = this.fs.core;
        const target = new Uint8Array(x["memory"].buffer, x["fs9p_str"](0, length) >>> 0, length);
        let at = 0;
        for(const part of parts) { target.set(part, at); at += part.length; }
        x["fs9p_set_dir"](this.fs.id, this.idx);
    },
});

Object.defineProperty(Inode.prototype, "locks", {
    /**
     * The lock regions (a list of the core's), or null
     * @this {Inode}
     */
    get: function() {
        const id = this.locks_id;
        return id < 0 ? null : new LockList(this.fs.core, id);
    },
    /** @this {Inode} @param {LockList} list */
    set: function(list) { this.locks_id = list ? list.id : -1; },
});

Inode.prototype.get_state = function()
{
    const state = [];
    state[0] = this.mode;

    if((this.mode & S_IFMT) === S_IFDIR)
    {
        state[1] = [...this.direntries];
    }
    else if((this.mode & S_IFMT) === S_IFREG)
    {
        state[1] = this.sha256sum;
    }
    else if((this.mode & S_IFMT) === S_IFLNK)
    {
        state[1] = this.symlink;
    }
    else if((this.mode & S_IFMT) === S_IFSOCK)
    {
        state[1] = [this.minor, this.major];
    }
    else
    {
        state[1] = null;
    }

    const locks = this.locks;
    state[2] = locks ? locks.regions() : [];
    state[3] = this.status;
    state[4] = this.size;
    state[5] = this.uid;
    state[6] = this.gid;
    state[7] = this.fid;
    state[8] = this.ctime;
    state[9] = this.atime;
    state[10] = this.mtime;
    state[11] = this.qid_version;
    state[12] = this.qid_path;
    state[13] = this.nlinks;
    return state;
};

Inode.prototype.set_state = function(state)
{
    this.mode = state[0];

    if((this.mode & S_IFMT) === S_IFDIR)
    {
        this.direntries = new Map(state[1]);
    }
    else if((this.mode & S_IFMT) === S_IFREG)
    {
        this.sha256sum = state[1];
    }
    else if((this.mode & S_IFMT) === S_IFLNK)
    {
        this.symlink = state[1];
    }
    else if((this.mode & S_IFMT) === S_IFSOCK)
    {
        [this.minor, this.major] = state[1];
    }

    // (the lock regions, state[2]: FS.set_state's)
    this.status = state[3];
    this.size = state[4];
    this.uid = state[5];
    this.gid = state[6];
    this.fid = state[7];
    this.ctime = state[8];
    this.atime = state[9];
    this.mtime = state[10];
    this.qid_type = (this.mode & S_IFMT) >> 8;
    this.qid_version = state[11];
    this.qid_path = state[12];
    this.nlinks = state[13];
};

/**
 * Clones given inode to new idx, effectively diverting the inode to new idx value.
 * Hence, original idx value is now free to use without losing the original information.
 * @private
 * @param {number} parentid Parent of target to divert.
 * @param {string} filename Name of target to divert.
 * @return {number} New idx of diversion.
 */
FS.prototype.divert = function(parentid, filename)
{
    const old_idx = this.Search(parentid, filename);
    const idx = strings(this.core, filename)["fs9p_divert"](this.id, parentid);

    // Relocate local data if any.
    this.inodedata[idx] = this.inodedata[old_idx];
    delete this.inodedata[old_idx];

    return idx;
};

/**
 * Copy all non-redundant info.
 * References left untouched: local idx value and links
 * @private
 * @param {!Inode} src_inode
 * @param {!Inode} dest_inode
 */
FS.prototype.copy_inode = function(src_inode, dest_inode)
{
    this.core["fs9p_copy_inode"](src_inode.fs.id, src_inode.idx, dest_inode.fs.id, dest_inode.idx);
};

/**
 * @param {number} kind 0 directory, 1 file, 2 node, 3 symlink
 * @param {string} name
 * @param {number} parentid
 * @param {number=} major
 * @param {number=} minor
 * @param {string=} target
 * @return {number}
 */
FS.prototype.create = function(kind, name, parentid, major, minor, target)
{
    if(kind !== 0 || parentid !== -1) check_inode(this, parentid);
    strings(this.now(), name, target || "");
    return this.core["fs9p_create"](this.id, kind, parentid, major === undefined ? 0 : major, minor === undefined ? 0 : minor);
};

// Note: parentid = -1 for initial root directory.
FS.prototype.CreateDirectory = function(name, parentid) {
    return this.create(0, name, parentid);
};

FS.prototype.CreateFile = function(filename, parentid) {
    return this.create(1, filename, parentid);
};

FS.prototype.CreateNode = function(filename, parentid, major, minor) {
    return this.create(2, filename, parentid, major, minor);
};

FS.prototype.CreateSymlink = function(filename, parentid, symlink) {
    return this.create(3, filename, parentid, 0, 0, symlink);
};

FS.prototype.CreateTextFile = async function(filename, parentid, str) {
    const parent_inode = this.inode(parentid);
    if(this.is_forwarder(parent_inode))
    {
        const foreign_parentid = parent_inode.foreign_id;
        const foreign_id = await
            this.follow_fs(parent_inode).CreateTextFile(filename, foreign_parentid, str);
        return this.create_forwarder(parent_inode.mount_id, foreign_id);
    }
    var id = this.CreateFile(filename, parentid);
    var x = this.inode(id);
    var data = new Uint8Array(str.length);
    x.size = str.length;
    for(var j = 0; j < str.length; j++) {
        data[j] = str.charCodeAt(j);
    }
    await this.set_data(id, data);
    return id;
};

/**
 * @param {Uint8Array} buffer
 */
FS.prototype.CreateBinaryFile = async function(filename, parentid, buffer) {
    const parent_inode = this.inode(parentid);
    if(this.is_forwarder(parent_inode))
    {
        const foreign_parentid = parent_inode.foreign_id;
        const foreign_id = await
            this.follow_fs(parent_inode).CreateBinaryFile(filename, foreign_parentid, buffer);
        return this.create_forwarder(parent_inode.mount_id, foreign_id);
    }
    var id = this.CreateFile(filename, parentid);
    var x = this.inode(id);
    var data = new Uint8Array(buffer.length);
    data.set(buffer);
    await this.set_data(id, data);
    x.size = buffer.length;
    return id;
};


FS.prototype.OpenInode = async function(id, mode) {
    var inode = this.inode(id);
    if(this.is_forwarder(inode))
    {
        return await this.follow_fs(inode).OpenInode(inode.foreign_id, mode);
    }
    if((inode.mode&S_IFMT) === S_IFDIR) {
        this.FillDirectory(id);
    }
};

FS.prototype.CloseInode = async function(id) {
    var inode = this.inode(id);
    if(this.is_forwarder(inode))
    {
        return await this.follow_fs(inode).CloseInode(inode.foreign_id);
    }
    if(inode.status === STATUS_ON_STORAGE)
    {
        this.storage.uncache(inode.sha256sum);
    }
    if(inode.status === STATUS_UNLINKED) {
        inode.status = STATUS_INVALID;
        await this.DeleteData(id);
    }
};

/**
 * @return {!Promise<number>} 0 if success, or -errno if failured.
 */
FS.prototype.Rename = async function(olddirid, oldname, newdirid, newname) {
    if((olddirid === newdirid) && (oldname === newname)) {
        return 0;
    }
    var oldid = this.Search(olddirid, oldname);
    if(oldid === -1)
    {
        return -ENOENT;
    }

    // (lib/filesystem.js's notification path: looking it up can add forwarders)
    this.GetFullPath(olddirid);

    var newid = this.Search(newdirid, newname);
    if(newid !== -1) {
        const ret = this.Unlink(newdirid, newname);
        if(ret < 0) return ret;
    }

    var idx = oldid; // idx contains the id which we want to rename
    var inode = this.inode(idx);
    const olddir = this.inode(olddirid);
    const newdir = this.inode(newdirid);

    if(!this.is_forwarder(olddir) && !this.is_forwarder(newdir))
    {
        // Move inode within current filesystem.
        strings(this.core, oldname, newname)["fs9p_move"](this.id, olddirid, newdirid, idx);
    }
    else if(this.is_forwarder(olddir) && olddir.mount_id === newdir.mount_id)
    {
        // Move inode within the same child filesystem.

        const ret = await
            this.follow_fs(olddir).Rename(olddir.foreign_id, oldname, newdir.foreign_id, newname);

        if(ret < 0) return ret;
    }
    else if(this.is_a_root(idx))
    {
        // The actual inode is a root of some descendant filesystem.
        // Moving mountpoint across fs not supported - needs to update all corresponding forwarders.
        dbg_log("XXX: Attempted to move mountpoint (" + oldname + ") - skipped", LOG_9P);
        return -EPERM;
    }
    else if(!this.IsDirectory(idx) && this.GetInode(idx).nlinks > 1)
    {
        // Move hardlinked inode vertically in mount tree.
        dbg_log("XXX: Attempted to move hardlinked file (" + oldname + ") " +
                "across filesystems - skipped", LOG_9P);
        return -EPERM;
    }
    else
    {
        // Jump between filesystems.

        // Can't work with both old and new inode information without first diverting the old
        // information into a new idx value.
        const diverted_old_idx = this.divert(olddirid, oldname);
        const old_real_inode = this.GetInode(idx);

        const data = await this.Read(diverted_old_idx, 0, old_real_inode.size);

        if(this.is_forwarder(newdir))
        {
            // Create new inode.
            const foreign_fs = this.follow_fs(newdir);
            const foreign_id = this.IsDirectory(diverted_old_idx) ?
                foreign_fs.CreateDirectory(newname, newdir.foreign_id) :
                foreign_fs.CreateFile(newname, newdir.foreign_id);

            const new_real_inode = foreign_fs.GetInode(foreign_id);
            this.copy_inode(old_real_inode, new_real_inode);

            // Point to this new location.
            this.set_forwarder(idx, newdir.mount_id, foreign_id);
        }
        else
        {
            // Replace current forwarder with real inode.
            this.delete_forwarder(inode);
            this.copy_inode(old_real_inode, inode);

            // Link into new location in this filesystem.
            this.link_under_dir(newdirid, idx, newname);
        }

        // Rewrite data to newly created destination.
        await this.ChangeSize(idx, old_real_inode.size);
        if(data && data.length)
        {
            await this.Write(idx, 0, data.length, data);
        }

        // Move children to newly created destination.
        if(this.IsDirectory(idx))
        {
            for(const child_filename of this.GetChildren(diverted_old_idx))
            {
                const ret = await this.Rename(diverted_old_idx, child_filename, idx, child_filename);
                if(ret < 0) return ret;
            }
        }

        // Perform destructive changes only after migration succeeded.
        await this.DeleteData(diverted_old_idx);
        const ret = this.Unlink(olddirid, oldname);
        if(ret < 0) return ret;
    }

    return 0;
};

FS.prototype.Write = async function(id, offset, count, buffer) {
    var inode = this.inode(id);

    if(this.is_forwarder(inode))
    {
        const foreign_id = inode.foreign_id;
        await this.follow_fs(inode).Write(foreign_id, offset, count, buffer);
        return;
    }

    var data = await this.get_buffer(id);

    if(!data || data.length < (offset+count)) {
        await this.ChangeSize(id, Math.floor(((offset+count)*3)/2));
        inode.size = offset + count;
        data = await this.get_buffer(id);
    } else
    if(inode.size < (offset+count)) {
        inode.size = offset + count;
    }
    if(buffer)
    {
        data.set(buffer.subarray(0, count), offset);
    }
    await this.set_data(id, data);
};

FS.prototype.Read = async function(inodeid, offset, count)
{
    const inode = this.inode(inodeid);
    if(this.is_forwarder(inode))
    {
        const foreign_id = inode.foreign_id;
        return await this.follow_fs(inode).Read(foreign_id, offset, count);
    }

    return await this.get_data(inodeid, offset, count);
};

/**
 * An inode index lib/filesystem.js could look up (a property read of a missing one threw there; the core would trap)
 * @param {FS} fs
 * @param {number} idx
 */
function check_inode(fs, idx)
{
    if(!(Number.isInteger(idx) && idx >= 0 && idx < fs.core["fs9p_count"](fs.id)))
    {
        throw new TypeError("Cannot read properties of undefined (reading 'status')");
    }
}

FS.prototype.Search = function(parentid, name) {
    check_inode(this, parentid);
    return strings(this.now(), name)["fs9p_search"](this.id, parentid);
};

FS.prototype.CountUsedInodes = function()
{
    return this.core["fs9p_stat"](this.id, 0);
};

FS.prototype.CountFreeInodes = function()
{
    return this.core["fs9p_stat"](this.id, 1);
};

FS.prototype.GetTotalSize = function() {
    return this.core["fs9p_stat"](this.id, 2);
};

FS.prototype.GetSpace = function() {
    return this.core["fs9p_stat"](this.id, 3);
};

FS.prototype.GetFullPath = function(idx) {
    check_inode(this, idx);
    dbg_assert(this.IsDirectory(idx), "Filesystem: Cannot get full path of non-directory inode");
    const x = this.now();
    const length = x["fs9p_full_path"](this.id, idx);
    if(length < 0)
    {
        // (as before: an unlinked directory on the way)
        throw new TypeError("Filesystem: a directory without a parent on the way to inode " + idx);
    }
    return out_string(x, length);
};

/**
 * @param {number} parentid
 * @param {number} targetid
 * @param {string} name
 * @return {number} 0 if success, or -errno if failured.
 */
FS.prototype.Link = function(parentid, targetid, name)
{
    check_inode(this, targetid);
    if(!this.core["fs9p_is_directory"](this.id, targetid)) check_inode(this, parentid);
    return strings(this.now(), name)["fs9p_link"](this.id, parentid, targetid);
};

FS.prototype.Unlink = function(parentid, name) {
    if(name !== "." && name !== "..") check_inode(this, parentid);
    return strings(this.now(), name)["fs9p_unlink"](this.id, parentid);
};

FS.prototype.DeleteData = async function(idx)
{
    const inode = this.inode(idx);
    if(this.is_forwarder(inode))
    {
        await this.follow_fs(inode).DeleteData(inode.foreign_id);
        return;
    }
    inode.size = 0;
    delete this.inodedata[idx];
};

/**
 * @private
 * @param {number} idx
 * @return {!Promise<Uint8Array>} The buffer that contains the file contents, which may be larger
 *      than the data itself. To ensure that any modifications done to this buffer is reflected
 *      to the file, call set_data with the modified buffer.
 */
FS.prototype.get_buffer = async function(idx)
{
    const inode = this.inode(idx);

    if(this.inodedata[idx])
    {
        return this.inodedata[idx];
    }
    else if(inode.status === STATUS_ON_STORAGE)
    {
        dbg_assert(inode.sha256sum, "Filesystem get_data: found inode on server without sha256sum");
        return await this.storage.read(inode.sha256sum, 0, inode.size, inode.size);
    }
    else
    {
        return null;
    }
};

/**
 * @private
 * @param {number} idx
 * @param {number} offset
 * @param {number} count
 * @return {!Promise<Uint8Array>}
 */
FS.prototype.get_data = async function(idx, offset, count)
{
    const inode = this.inode(idx);

    if(this.inodedata[idx])
    {
        return this.inodedata[idx].subarray(offset, offset + count);
    }
    else if(inode.status === STATUS_ON_STORAGE)
    {
        dbg_assert(inode.sha256sum, "Filesystem get_data: found inode on server without sha256sum");
        return await this.storage.read(inode.sha256sum, offset, count, inode.size);
    }
    else
    {
        return null;
    }
};

/**
 * @private
 * @param {number} idx
 * @param {Uint8Array} buffer
 */
FS.prototype.set_data = async function(idx, buffer)
{
    // Current scheme: Save all modified buffers into local inodedata.
    this.inodedata[idx] = buffer;
    const inode = this.inode(idx);
    if(inode.status === STATUS_ON_STORAGE)
    {
        inode.status = STATUS_OK;
        this.storage.uncache(inode.sha256sum);
    }
};

/**
 * @param {number} idx
 * @return {!Inode}
 */
FS.prototype.GetInode = function(idx)
{
    check_inode(this, idx);

    const x = this.core;
    const resolved = x["fs9p_resolve"](this.id, idx);
    return fs_of(x, x["fs9p_resolved_fs"]()).inode(resolved);
};

FS.prototype.ChangeSize = async function(idx, newsize)
{
    var inode = this.GetInode(idx);
    var temp = await this.get_data(idx, 0, inode.size);
    if(newsize === inode.size) return;
    var data = new Uint8Array(newsize);
    inode.size = newsize;
    if(temp)
    {
        var size = Math.min(temp.length, inode.size);
        data.set(temp.subarray(0, size), 0);
    }
    await this.set_data(idx, data);
};

FS.prototype.SearchPath = function(path) {
    const x = strings(this.now(), path);
    const id = x["fs9p_search_path"](this.id);
    const parentid = x["fs9p_path_parent"]();
    const name_length = x["fs9p_path_name"]();
    const name = name_length < 0 ? undefined : out_string(x, name_length);
    const forward_length = x["fs9p_path_forward"]();
    const forward_path = forward_length < 0 ? null : out_string(x, forward_length);
    return { id, parentid, name, forward_path };
};
// -----------------------------------------------------

/**
 * @param {number} dirid
 * @param {Array<{parentid: number, name: string}>} list
 */
FS.prototype.GetRecursiveList = function(dirid, list) {
    check_inode(this, dirid);
    const x = this.now();
    for(const [name, parentid] of out_entries(x, x["fs9p_recursive_list"](this.id, dirid)))
    {
        list.push({ parentid, name });
    }
};

FS.prototype.RecursiveDelete = function(path) {
    strings(this.now(), path)["fs9p_recursive_delete"](this.id);
};

FS.prototype.DeleteNode = function(path) {
    var ids = this.SearchPath(path);
    if(ids.id === -1) return;

    if((this.inode(ids.id).mode&S_IFMT) === S_IFREG){
        const ret = this.Unlink(ids.parentid, ids.name);
        dbg_assert(ret === 0, "Filesystem DeleteNode failed with error code: " + (-ret));
    }
    else if((this.inode(ids.id).mode&S_IFMT) === S_IFDIR){
        this.RecursiveDelete(path);
        const ret = this.Unlink(ids.parentid, ids.name);
        dbg_assert(ret === 0, "Filesystem DeleteNode failed with error code: " + (-ret));
    }
};

/** @param {*=} info */
FS.prototype.NotifyListeners = function(id, action, info) {
};

FS.prototype.Check = function() {
};


FS.prototype.FillDirectory = function(dirid) {
    check_inode(this, dirid);
    const x = this.now();
    const resolved = x["fs9p_resolve"](this.id, dirid);
    const length = x["fs9p_fill_directory"](this.id, dirid);
    fs_of(x, x["fs9p_resolved_fs"]()).inodedata[resolved] = out_bytes(x, length).slice();
};

FS.prototype.RoundToDirentry = function(dirid, offset_target)
{
    const data = this.inodedata[dirid];
    dbg_assert(data, `FS directory data for dirid=${dirid} should be generated`);
    dbg_assert(data.length, "FS directory should have at least an entry");

    if(offset_target >= data.length)
    {
        return data.length;
    }

    let offset = 0;
    while(true)
    {
        const next_offset = marshall.Unmarshall(["Q", "d"], data, { offset })[1];
        if(next_offset > offset_target) break;
        offset = next_offset;
    }

    return offset;
};

/**
 * @param {number} idx
 * @return {boolean}
 */
FS.prototype.IsDirectory = function(idx)
{
    check_inode(this, idx);
    return !!this.core["fs9p_is_directory"](this.id, idx);
};

/**
 * @param {number} idx
 * @return {boolean}
 */
FS.prototype.IsEmpty = function(idx)
{
    check_inode(this, idx);
    return !!this.core["fs9p_is_empty"](this.id, idx);
};

/**
 * @param {number} idx
 * @return {!Array<string>} List of children names
 */
FS.prototype.GetChildren = function(idx)
{
    check_inode(this, idx);
    dbg_assert(this.IsDirectory(idx), "Filesystem: cannot get children of non-directory inode");
    const x = this.core;
    const bytes = out_bytes(x, x["fs9p_children"](this.id, idx)).slice();
    const children = [];
    for(let at = 0; at + 2 <= bytes.length; )
    {
        const n = bytes[at] | bytes[at + 1] << 8;
        children.push(textde.decode(bytes.subarray(at + 2, at + 2 + n)));
        at += 2 + n;
    }
    return children;
};

/**
 * @param {number} idx
 * @return {number|undefined} Local idx of parent (undefined: none, an unlinked directory)
 */
FS.prototype.GetParent = function(idx)
{
    check_inode(this, idx);
    dbg_assert(this.IsDirectory(idx), "Filesystem: cannot get parent of non-directory inode");
    const parent = this.now()["fs9p_get_parent"](this.id, idx);
    return parent < 0 ? undefined : parent;
};


// -----------------------------------------------------

// only support for security.capabilities: a "struct vfs_cap_data" (linux/capability.h), revision 2, all capabilities
FS.prototype.PrepareCAPs = function(id) {
    check_inode(this, id);
    return this.core["fs9p_prepare_caps"](this.id, id);
};

// -----------------------------------------------------

/**
 * @constructor
 * @param {FS} filesystem
 */
function FSMountInfo(filesystem)
{
    /** @type {FS}*/
    this.fs = filesystem;

    /**
     * Maps foreign inode id back to local inode id.
     * @type {!Map<number,number>}
     */
    this.backtrack = new Map();
}

FSMountInfo.prototype.get_state = function()
{
    const state = [];

    state[0] = this.fs;
    state[1] = [...this.backtrack];

    return state;
};

FSMountInfo.prototype.set_state = function(state)
{
    this.fs = state[0];
    this.backtrack = new Map(state[1]);
};

/**
 * @private
 * @param {number} idx Local idx of inode.
 * @param {number} mount_id Mount number of the destination fs.
 * @param {number} foreign_id Foreign idx of destination inode.
 */
FS.prototype.set_forwarder = function(idx, mount_id, foreign_id)
{
    this.core["fs9p_set_forwarder"](this.id, idx, mount_id, foreign_id);
};

/**
 * @private
 * @param {number} mount_id Mount number of the destination fs.
 * @param {number} foreign_id Foreign idx of destination inode.
 * @return {number} Local idx of newly created forwarder.
 */
FS.prototype.create_forwarder = function(mount_id, foreign_id)
{
    return this.now()["fs9p_create_forwarder"](this.id, mount_id, foreign_id);
};

/**
 * @private
 * @param {Inode} inode
 * @return {boolean}
 */
FS.prototype.is_forwarder = function(inode)
{
    return inode.status === STATUS_FORWARDING;
};

/**
 * Whether the inode it points to is a root of some filesystem.
 * @private
 * @param {number} idx
 * @return {boolean}
 */
FS.prototype.is_a_root = function(idx)
{
    return this.GetInode(idx).fid === 0;
};

/**
 * Ensures forwarder exists, and returns such forwarder, for the described foreign inode.
 * @private
 * @param {number} mount_id
 * @param {number} foreign_id
 * @return {number} Local idx of a forwarder to described inode.
 */
FS.prototype.get_forwarder = function(mount_id, foreign_id)
{
    return this.now()["fs9p_get_forwarder"](this.id, mount_id, foreign_id);
};

/**
 * @private
 * @param {Inode} inode
 */
FS.prototype.delete_forwarder = function(inode)
{
    dbg_assert(this.is_forwarder(inode), "Filesystem delete_forwarder: expected forwarder");
    this.core["fs9p_delete_forwarder"](inode.fs.id, inode.idx);
};

/**
 * @private
 * @param {Inode} inode
 * @return {FS}
 */
FS.prototype.follow_fs = function(inode)
{
    dbg_assert(this.is_forwarder(inode), "Filesystem follow_fs: inode should be a forwarding inode");
    const x = this.core;
    return fs_of(x, x["fs9p_follow"](inode.fs.id, inode.idx));
};

/**
 * Mount another filesystem to given path.
 * @param {string} path
 * @param {FS} fs
 * @return {number} inode id of mount point if successful, or -errno if mounting failed.
 */
FS.prototype.Mount = function(path, fs)
{
    dbg_assert(fs.core === this.core && fs.qidcounter.counter === this.qidcounter.counter,
        "Cannot mount filesystem whose qid numbers aren't synchronised with current filesystem.");
    return strings(this.now(), path)["fs9p_mount"](this.id, fs.id);
};

/**
 * @constructor
 */
function FSLockRegion()
{
    this.type = P9_LOCK_TYPE_UNLCK;
    this.start = 0;
    this.length = Infinity;
    this.proc_id = -1;
    this.client_id = "";
}

FSLockRegion.prototype.get_state = function()
{
    const state = [];

    state[0] = this.type;
    state[1] = this.start;
    // Infinity is not JSON.stringify-able
    state[2] = this.length === Infinity ? 0 : this.length;
    state[3] = this.proc_id;
    state[4] = this.client_id;

    return state;
};

FSLockRegion.prototype.set_state = function(state)
{
    this.type = state[0];
    this.start = state[1];
    this.length = state[2] === 0 ? Infinity : state[2];
    this.proc_id = state[3];
    this.client_id = state[4];
};

/**
 * @param {number} type
 * @param {number} start
 * @param {number} length
 * @param {number} proc_id
 * @param {string} client_id
 * @return {!FSLockRegion}
 */
FS.prototype.DescribeLock = function(type, start, length, proc_id, client_id)
{
    dbg_assert(type === P9_LOCK_TYPE_RDLCK ||
        type === P9_LOCK_TYPE_WRLCK ||
        type === P9_LOCK_TYPE_UNLCK,
        "Filesystem: Invalid lock type: " + type);
    dbg_assert(start >= 0, "Filesystem: Invalid negative lock starting offset: " + start);
    dbg_assert(length > 0, "Filesystem: Invalid non-positive lock length: " + length);

    const lock = new FSLockRegion();
    lock.type = type;
    lock.start = start;
    lock.length = length;
    lock.proc_id = proc_id;
    lock.client_id = client_id;

    return lock;
};

/**
 * @param {number} id
 * @param {FSLockRegion} request
 * @return {FSLockRegion} The first conflicting lock found, or null if requested lock is possible.
 */
FS.prototype.GetLock = function(id, request)
{
    const inode = this.inode(id);

    if(this.is_forwarder(inode))
    {
        const foreign_id = inode.foreign_id;
        return this.follow_fs(inode).GetLock(foreign_id, request);
    }

    const locks = inode.locks;
    if(!locks) return null;
    const i = locks.call("fs_lock_get", request);
    return i < 0 ? null : locks.region(i);
};

/**
 * @param {number} id
 * @param {FSLockRegion} request
 * @param {number} flags
 * @return {number} One of P9_LOCK_SUCCESS / P9_LOCK_BLOCKED / P9_LOCK_ERROR / P9_LOCK_GRACE.
 */
FS.prototype.Lock = function(id, request, flags)
{
    const inode = this.inode(id);

    if(this.is_forwarder(inode))
    {
        const foreign_id = inode.foreign_id;
        return this.follow_fs(inode).Lock(foreign_id, request, flags);
    }

    let locks = inode.locks;
    if(!locks)
    {
        if(request.type === P9_LOCK_TYPE_UNLCK) return P9_LOCK_SUCCESS;
        locks = new LockList(this.core);
        inode.locks = locks;
    }
    return locks.call("fs_lock_set", request);
};

/**
 * An inode's lock regions, sorted by their start: a list of the core's (src/rust/fs_lock.rs), which checks, carves and
 * merges them
 * @constructor
 * @param {Object} core the emulator core's exports
 * @param {number=} id an existing list's (default: a new list)
 */
function LockList(core, id)
{
    this.core = core;
    this.id = id === undefined ? core["fs_lock_new"]() : id;
}

/**
 * @param {string} name fs_lock_get, fs_lock_set or fs_lock_push
 * @param {FSLockRegion} region
 * @return {number}
 */
LockList.prototype.call = function(name, region)
{
    const x = this.core;
    const client = new TextEncoder().encode(region.client_id);
    const at = x["fs_lock_client"](client.length) >>> 0;
    new Uint8Array(x["memory"].buffer, at, client.length).set(client);
    return x[name](this.id, region.type, region.start, region.length, region.proc_id);
};

/**
 * @param {FSLockRegion} region appended as it is
 */
LockList.prototype.push = function(region)
{
    this.call("fs_lock_push", region);
};

/**
 * @param {number} i
 * @return {!FSLockRegion} a copy of region i
 */
LockList.prototype.region = function(i)
{
    const x = this.core;
    const lock = new FSLockRegion();
    lock.type = x["fs_lock_region"](this.id, i, 0);
    lock.start = x["fs_lock_region"](this.id, i, 1);
    lock.length = x["fs_lock_region"](this.id, i, 2);
    lock.proc_id = x["fs_lock_region"](this.id, i, 3);
    const length = x["fs_lock_region"](this.id, i, 4);
    lock.client_id = new TextDecoder().decode(new Uint8Array(x["memory"].buffer, x["fs_lock_out_client"]() >>> 0, length));
    return lock;
};

/**
 * @return {!Array<!FSLockRegion>}
 */
LockList.prototype.regions = function()
{
    const regions = [];
    for(let i = 0, n = this.core["fs_lock_count"](this.id); i < n; i++) regions.push(this.region(i));
    return regions;
};

FS.prototype.read_dir = function(path)
{
    const p = this.SearchPath(path);

    if(p.id === -1)
    {
        return undefined;
    }

    const dir = this.GetInode(p.id);

    return Array.from(dir.direntries.keys()).filter(path => path !== "." && path !== "..");
};

FS.prototype.read_file = function(file)
{
    let p = this.SearchPath(file);
    // (names are compared byte for byte: a name typed in the page may be in another Unicode
    // normalization than the guest's, e.g. "Ö" as one code point or as O and a combining mark)
    for(const form of ["NFC", "NFD"])
    {
        if(p.id === -1 && file.normalize(form) !== file) p = this.SearchPath(file.normalize(form));
    }

    if(p.id === -1)
    {
        return Promise.resolve(null);
    }

    const inode = this.GetInode(p.id);

    return this.Read(p.id, 0, inode.size);
};
