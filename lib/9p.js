// -------------------------------------------------
// --------------------- 9P ------------------------
// -------------------------------------------------
// Implementation of the 9p filesystem device following the
// 9P2000.L protocol ( https://code.google.com/p/diod/wiki/protocol )

import { VirtIO, VIRTIO_F_VERSION_1, VIRTIO_F_RING_EVENT_IDX, VIRTIO_F_RING_INDIRECT_DESC } from "../src/virtio.js";
import { dbg_assert } from "../src/log.js";

// For Types Only
import { CPU } from "../src/cpu.js";
import { BusConnector } from "../src/bus.js";
import { FS } from "./filesystem.js";

// Feature bit (bit position) for mount tag.
const VIRTIO_9P_F_MOUNT_TAG = 0;
// Assumed max tag length in bytes.
const VIRTIO_9P_MAX_TAGLEN = 254;

// TODO
// flush

export const EPERM = 1;       /* Operation not permitted */
export const ENOENT = 2;      /* No such file or directory */
export const EEXIST = 17;      /* File exists */
export const EINVAL = 22;     /* Invalid argument */
export const EOPNOTSUPP = 95;  /* Operation is not supported */
export const ENOTEMPTY = 39;  /* Directory not empty */
export const EPROTO    = 71;  /* Protocol error */

export const P9_LOCK_TYPE_RDLCK = 0;
export const P9_LOCK_TYPE_WRLCK = 1;
export const P9_LOCK_TYPE_UNLCK = 2;

export const P9_LOCK_SUCCESS = 0;
export const P9_LOCK_BLOCKED = 1;
export const P9_LOCK_ERROR = 2;
export const P9_LOCK_GRACE = 3;

function range(size)
{
    return Array.from(Array(size).keys());
}

/**
 * @param {CPU} cpu
 * @param {Function} receive
 */
function init_virtio(cpu, configspace_taglen, configspace_tagname, receive)
{
    const virtio = new VirtIO(cpu,
    {
        name: "virtio-9p",
        pci_id: 0x06 << 3,
        device_id: 0x1049,
        subsystem_device_id: 9,
        common:
        {
            initial_port: 0xA800,
            queues:
            [
                {
                    size_supported: 32,
                    notify_offset: 0,
                },
            ],
            features:
            [
                VIRTIO_9P_F_MOUNT_TAG,
                VIRTIO_F_VERSION_1,
                VIRTIO_F_RING_EVENT_IDX,
                VIRTIO_F_RING_INDIRECT_DESC,
            ],
            on_driver_ok: () => {},
        },
        notification:
        {
            initial_port: 0xA900,
            single_handler: false,
            handlers:
            [
                (queue_id) =>
                {
                    if(queue_id !== 0)
                    {
                        dbg_assert(false, "Virtio9P Notified for non-existent queue: " + queue_id +
                            " (expected queue_id of 0)");
                        return;
                    }
                    const virtqueue = virtio.queues[0];
                    while(virtqueue.has_request())
                    {
                        const bufchain = virtqueue.pop_request();
                        receive(bufchain);
                    }
                    virtqueue.notify_me_after(0);
                    // Don't flush replies here: async replies are not completed yet.
                },
            ],
        },
        isr_status:
        {
            initial_port: 0xA700,
        },
        device_specific:
        {
            initial_port: 0xA600,
            struct:
            [
                {
                    bytes: 2,
                    name: "mount tag length",
                    read: () => configspace_taglen,
                    write: data => { /* read only */ },
                },
            ].concat(range(VIRTIO_9P_MAX_TAGLEN).map(index =>
                ({
                    bytes: 1,
                    name: "mount tag name " + index,
                    // Note: configspace_tagname may have changed after set_state
                    read: () => configspace_tagname[index] || 0,
                    write: data => { /* read only */ },
                })
            )),
        },
    });
    return virtio;
}

// The steps' actions (src/rust/p9.rs)
const P9_DONE = 0;
const P9_SEND = 1;
const P9_THROW = 2;
const P9_ASSERT = 3;
const P9_OPEN = 4;
const P9_CLOSE = 5;
const P9_CHANGE_SIZE = 6;
const P9_READ = 7;
const P9_WRITE = 8;
const P9_RENAME = 9;
const P9_ROUND = 10;
const P9_BUS = 11;
const P9_BUS_EVENTS = ["9p-create", "9p-read-start", "9p-read-end", "9p-write-end", "9p-attach"];

const textde = new TextDecoder();
const texten = new TextEncoder();

/**
 * @constructor
 *
 * The 9P2000.L protocol is the core's (src/rust/p9.rs: the fid table, parsing, the filesystem's metadata and locks,
 * replies); this side keeps the virtqueue and does what a request awaited: file data through lib/filesystem.js
 *
 * @param {FS} filesystem
 * @param {CPU} cpu
 */
export function Virtio9p(filesystem, cpu, bus) {
    /** @type {FS} */
    this.fs = filesystem;

    /** @const @type {BusConnector} */
    this.bus = bus;

    this.configspace_tagname = [0x68, 0x6F, 0x73, 0x74, 0x39, 0x70]; // "host9p" string
    this.configspace_taglen = this.configspace_tagname.length; // num bytes

    this.virtio = init_virtio(cpu, this.configspace_taglen, this.configspace_tagname, this.ReceiveRequest.bind(this));
    this.virtqueue = this.virtio.queues[0];

    this.core = filesystem.core;
    this.dev = this.core["p9_new"](filesystem.id);
}

/** @param {Uint8Array} bytes */
Virtio9p.prototype.input = function(bytes)
{
    const x = this.core;
    new Uint8Array(x["memory"].buffer, x["p9_in"](bytes.length) >>> 0, bytes.length).set(bytes);
};

/**
 * @param {number} length
 * @return {string} the core's last string
 */
Virtio9p.prototype.output = function(length)
{
    const x = this.core;
    return textde.decode(new Uint8Array(x["memory"].buffer, x["p9_out"]() >>> 0, length));
};

Virtio9p.prototype.get_state = function()
{
    const x = this.core;
    var state = [];

    state[0] = this.configspace_tagname;
    state[1] = this.configspace_taglen;
    state[2] = this.virtio;
    state[3] = this.output(x["p9_version"](this.dev, false, 0));
    state[4] = x["p9_get"](this.dev, 1);
    state[5] = x["p9_get"](this.dev, 0);
    state[6] = new Uint8Array(x["memory"].buffer, x["p9_reply"](this.dev) >>> 0, x["p9_reply_length"](this.dev)).slice();
    state[7] = x["p9_get"](this.dev, 2);
    const fids = [];
    for(let fid = 0, n = x["p9_fid_count"](this.dev); fid < n; fid++)
    {
        if(x["p9_fid"](this.dev, fid, 0) === -2) continue;
        const f = [0, 1, 2].map(field => x["p9_fid"](this.dev, fid, field));
        f[3] = this.output(x["p9_fid"](this.dev, fid, 3));
        fids[fid] = f;
    }
    state[8] = fids;
    state[9] = this.fs;

    return state;
};

Virtio9p.prototype.set_state = function(state)
{
    const x = this.core;
    this.configspace_tagname = state[0];
    this.configspace_taglen = state[1];
    this.virtio.set_state(state[2]);
    this.virtqueue = this.virtio.queues[0];
    const version = texten.encode(state[3]);
    this.input(version);
    x["p9_version"](this.dev, true, version.length);
    x["p9_set"](this.dev, 1, state[4]);
    x["p9_set"](this.dev, 0, state[5]);
    const reply = state[6];
    x["p9_set_reply_length"](this.dev, reply.length);
    new Uint8Array(x["memory"].buffer, x["p9_reply"](this.dev) >>> 0, reply.length).set(reply);
    x["p9_set"](this.dev, 2, state[7]);
    x["p9_clear_fids"](this.dev);
    state[8].forEach((f, fid) => {
        if(!f) return; // (a fid never used: a hole, null after the state's JSON)
        this.input(texten.encode(f[3]));
        x["p9_set_fid"](this.dev, fid, f[0], f[1], f[2]);
    });
    this.fs.set_state(state[9]);
};

Virtio9p.prototype.reset = function()
{
    this.core["p9_clear_fids"](this.dev);
    this.virtio.reset();
};

Virtio9p.prototype.SendReply = function (bufchain) {
    const x = this.core;
    bufchain.set_next_blob(new Uint8Array(x["memory"].buffer, x["p9_reply"](this.dev) >>> 0, x["p9_reply_size"](this.dev)));
    this.virtqueue.push_reply(bufchain);
    this.virtqueue.flush_replies();
};

Virtio9p.prototype.ReceiveRequest = async function (bufchain) {
    // TODO: split into header + data blobs to avoid unnecessary copying.
    const buffer = new Uint8Array(bufchain.length_readable);
    bufchain.get_next_blob(buffer);

    const x = this.core;
    this.input(buffer);
    const req = x["p9_request"](this.dev);
    const arg = i => x["p9_arg"](req, i);
    const str = i => this.output(x["p9_arg_str"](req, i));
    try
    {
        // the core's steps; awaited only where the request awaited the filesystem
        let input = 0;
        let read = null;
        for(;;)
        {
            const action = x["p9_step"](req, input, Date.now());
            input = 0;
            switch(action)
            {
                case P9_DONE:
                    return;
                case P9_SEND:
                    this.SendReply(bufchain);
                    break;
                case P9_THROW:
                {
                    // (lib/9p.js read a property of something undefined, or wrote a string past the reply buffer)
                    const message = str(0);
                    if(message.startsWith("RangeError: ")) throw new RangeError(message.slice(12));
                    throw new TypeError(message);
                }
                case P9_ASSERT:
                    dbg_assert(false, str(0));
                    break;
                case P9_OPEN:
                {
                    const mode = arg(1);
                    await this.fs.OpenInode(arg(0), isNaN(mode) ? undefined : mode);
                    break;
                }
                case P9_CLOSE:
                    await this.fs.CloseInode(arg(0));
                    break;
                case P9_CHANGE_SIZE:
                    await this.fs.ChangeSize(arg(0), arg(1));
                    break;
                case P9_READ:
                    // (into the reply after the 9p-read-end event, as before)
                    read = await this.fs.Read(arg(0), arg(1), arg(2));
                    break;
                case P9_WRITE:
                    await this.fs.Write(arg(0), arg(1), arg(2), buffer.subarray(arg(3)));
                    break;
                case P9_RENAME:
                {
                    const olddir = arg(0), oldname = str(0), newdir = arg(1), newname = str(1);
                    input = await this.fs.Rename(olddir, oldname, newdir, newname);
                    break;
                }
                case P9_ROUND:
                    input = this.fs.RoundToDirentry(arg(0), arg(1));
                    break;
                case P9_BUS:
                {
                    const event = arg(0);
                    if(event === 4) this.bus.send(P9_BUS_EVENTS[event]);
                    else if(event === 1) this.bus.send(P9_BUS_EVENTS[event], [str(0)]);
                    else this.bus.send(P9_BUS_EVENTS[event], [str(0), arg(1)]);
                    if(event === 2 && read)
                    {
                        new Uint8Array(x["memory"].buffer, x["p9_reply"](this.dev) >>> 0,
                            x["p9_reply_length"](this.dev)).set(read, 7 + 4);
                    }
                    break;
                }
                default:
                    dbg_assert(false, "9p: unknown action " + action);
                    return;
            }
        }
    }
    finally
    {
        x["p9_free"](req);
    }
};

/** @typedef {function(Uint8Array, function(Uint8Array):void):void} */
let P9Handler;

/**
 * @constructor
 *
 * @param {P9Handler} handle_fn
 * @param {CPU} cpu
 */
export function Virtio9pHandler(handle_fn, cpu) {
    /** @type {P9Handler} */
    this.handle_fn = handle_fn;
    this.tag_bufchain = new Map();

    this.configspace_tagname = [0x68, 0x6F, 0x73, 0x74, 0x39, 0x70]; // "host9p" string
    this.configspace_taglen = this.configspace_tagname.length; // num bytes

    this.virtio = init_virtio(
        cpu,
        this.configspace_taglen,
        this.configspace_tagname,
        async (bufchain) => {
            // TODO: split into header + data blobs to avoid unnecessary copying.
            const reqbuf = new Uint8Array(bufchain.length_readable);
            bufchain.get_next_blob(reqbuf);

            var reqtag = reqbuf[5] + (reqbuf[6] << 8);

            this.tag_bufchain.set(reqtag, bufchain);
            this.handle_fn(reqbuf, (replybuf) => {
                var replytag = replybuf[5] + (replybuf[6] << 8);

                const bufchain = this.tag_bufchain.get(replytag);
                if(!bufchain)
                {
                    console.error("No bufchain found for tag: " + replytag);
                    return;
                }

                bufchain.set_next_blob(replybuf);
                this.virtqueue.push_reply(bufchain);
                this.virtqueue.flush_replies();

                this.tag_bufchain.delete(replytag);
            });
        }
    );
    this.virtqueue = this.virtio.queues[0];
}

Virtio9pHandler.prototype.get_state = function()
{
    var state = [];

    state[0] = this.configspace_tagname;
    state[1] = this.configspace_taglen;
    state[2] = this.virtio;
    state[3] = this.tag_bufchain;

    return state;
};

Virtio9pHandler.prototype.set_state = function(state)
{
    this.configspace_tagname = state[0];
    this.configspace_taglen = state[1];
    this.virtio.set_state(state[2]);
    this.virtqueue = this.virtio.queues[0];
    this.tag_bufchain = state[3];
};

Virtio9pHandler.prototype.reset = function()
{
    this.virtio.reset();
};

/**
 * @constructor
 *
 * @param {string} url
 * @param {CPU} cpu
 */
export function Virtio9pProxy(url, cpu)
{
    this.socket = undefined;
    this.cpu = cpu;

    // TODO: circular buffer?
    this.send_queue = [];
    this.url = url;

    this.reconnect_interval = 10000;
    this.last_connect_attempt = Date.now() - this.reconnect_interval;
    this.send_queue_limit = 64;
    this.destroyed = false;

    this.tag_bufchain = new Map();

    this.configspace_tagname = [0x68, 0x6F, 0x73, 0x74, 0x39, 0x70]; // "host9p" string
    this.configspace_taglen = this.configspace_tagname.length; // num bytes

    this.virtio = init_virtio(
        cpu,
        this.configspace_taglen,
        this.configspace_tagname,
        async (bufchain) => {
            // TODO: split into header + data blobs to avoid unnecessary copying.
            const reqbuf = new Uint8Array(bufchain.length_readable);
            bufchain.get_next_blob(reqbuf);

            const reqtag = reqbuf[5] + (reqbuf[6] << 8);

            this.tag_bufchain.set(reqtag, bufchain);
            this.send(reqbuf);
        }
    );
    this.virtqueue = this.virtio.queues[0];
}

Virtio9pProxy.prototype.get_state = function()
{
    var state = [];

    state[0] = this.configspace_tagname;
    state[1] = this.configspace_taglen;
    state[2] = this.virtio;
    state[3] = this.tag_bufchain;

    return state;
};

Virtio9pProxy.prototype.set_state = function(state)
{
    this.configspace_tagname = state[0];
    this.configspace_taglen = state[1];
    this.virtio.set_state(state[2]);
    this.virtqueue = this.virtio.queues[0];
    this.tag_bufchain = state[3];
};

Virtio9pProxy.prototype.reset = function() {
    this.virtio.reset();
};

Virtio9pProxy.prototype.handle_message = function(e)
{
    const replybuf = new Uint8Array(e.data);
    const replytag = replybuf[5] + (replybuf[6] << 8);

    const bufchain = this.tag_bufchain.get(replytag);
    if(!bufchain)
    {
        console.error("Virtio9pProxy: No bufchain found for tag: " + replytag);
        return;
    }

    bufchain.set_next_blob(replybuf);
    this.virtqueue.push_reply(bufchain);
    this.virtqueue.flush_replies();

    this.tag_bufchain.delete(replytag);
};

Virtio9pProxy.prototype.handle_close = function(e)
{
    //console.log("onclose", e);

    if(!this.destroyed)
    {
        this.connect();
        setTimeout(this.connect.bind(this), this.reconnect_interval);
    }
};

Virtio9pProxy.prototype.handle_open = function(e)
{
    //console.log("open", e);

    for(var i = 0; i < this.send_queue.length; i++)
    {
        this.send(this.send_queue[i]);
    }

    this.send_queue = [];
};

Virtio9pProxy.prototype.handle_error = function(e)
{
    //console.log("onerror", e);
};

Virtio9pProxy.prototype.destroy = function()
{
    this.destroyed = true;
    if(this.socket)
    {
        this.socket.close();
    }
};

Virtio9pProxy.prototype.connect = function()
{
    if(typeof WebSocket === "undefined")
    {
        return;
    }

    if(this.socket)
    {
        var state = this.socket.readyState;

        if(state === 0 || state === 1)
        {
            // already or almost there
            return;
        }
    }

    var now = Date.now();

    if(this.last_connect_attempt + this.reconnect_interval > now)
    {
        return;
    }

    this.last_connect_attempt = Date.now();

    try
    {
        this.socket = new WebSocket(this.url);
    }
    catch(e)
    {
        console.error(e);
        return;
    }

    this.socket.binaryType = "arraybuffer";

    this.socket.onopen = this.handle_open.bind(this);
    this.socket.onmessage = this.handle_message.bind(this);
    this.socket.onclose = this.handle_close.bind(this);
    this.socket.onerror = this.handle_error.bind(this);
};

Virtio9pProxy.prototype.send = function(data)
{
    //console.log("send", data);

    if(!this.socket || this.socket.readyState !== 1)
    {
        this.send_queue.push(data);

        if(this.send_queue.length > 2 * this.send_queue_limit)
        {
            this.send_queue = this.send_queue.slice(-this.send_queue_limit);
        }

        this.connect();
    }
    else
    {
        this.socket.send(data);
    }
};

Virtio9pProxy.prototype.change_proxy = function(url)
{
    this.url = url;

    if(this.socket)
    {
        this.socket.onclose = function() {};
        this.socket.onerror = function() {};
        this.socket.close();
        this.socket = undefined;
    }
};
