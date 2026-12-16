// A USB disk: a disk image as a USB mass storage device, Bulk-Only Transport
// (USB Mass Storage Class BOT 1.0) with the SCSI transparent command set
// (SPC-3, SBC-3): one LUN of 512-byte sectors, removable (as USB sticks
// are), full or high speed (on EHCI), SuperSpeed (on an xHCI USB 3 port).
// The host sends a command block wrapper (CBW) on the bulk OUT
// endpoint, the data goes on bulk IN or OUT, and the device ends the command
// with a command status wrapper (CSW) on bulk IN. The image is the core's
// block backend (src/block_backend.js, through the plugin's handle): reads a
// reset cancels, a flush after the writes before it, I/O a snapshot waits
// for. An IN whose data was not read yet, or a CSW whose writes are not done,
// NAKs: the controller tries again in a later frame. The SCSI commands
// themselves are the core's (src/rust/cpu/usb_scsi.rs): this hands it the
// command block and the disk's state, and acts on what it says.

import { USBDevice } from "./usb_device.js";
import {
    DESCRIPTOR_BOS, DESCRIPTOR_DEVICE_CAPABILITY, DESCRIPTOR_SS_ENDPOINT_COMPANION, ENDPOINT_BULK, SPEED_FULL, SPEED_HIGH,
    SPEED_SUPER, USB_NAK, USB_STALL, configuration_descriptor, device_descriptor, endpoint_descriptor, interface_descriptor,
} from "./usb.js";

const CBW_SIGNATURE = 0x43425355, CSW_SIGNATURE = 0x53425355;
const CBW_LENGTH = 31, CSW_LENGTH = 13;
// BOT's class requests
const REQUEST_RESET = 0xFF, REQUEST_GET_MAX_LUN = 0xFE;
// where the device is: waiting for a CBW, in the data stage (to the host or
// from it), the CSW next; after an invalid CBW both bulk endpoints STALL
// until a reset recovery (BOT 6.6.1)
const PHASE_CBW = 0, PHASE_IN = 1, PHASE_OUT = 2, PHASE_CSW = 3, PHASE_STALLED = 4;
const STATUS_PASSED = 0, STATUS_FAILED = 1, STATUS_PHASE_ERROR = 2;
export const SECTOR_SIZE = 512;
// The image is read and written in pieces of at most this many bytes (a
// read ahead while the host takes the one before)
const CHUNK = 64 << 10;

// sense data: [sense key, additional sense code, its qualifier]
// (the commands' own: src/rust/cpu/usb_scsi.rs)
const NO_SENSE = [0, 0, 0], READ_ERROR = [3, 0x11, 0], WRITE_ERROR = [3, 0x0C, 0], NO_LUN = [5, 0x25, 0];

// what the data stage carries
const DATA_IN = 1, DATA_OUT = 2;

/**
 * The serial number from the disk's ID: hexadecimal (USB MSC requires 12
 * digits or more), the same for the same ID
 * @param {string} id
 * @return {string}
 */
export function serial_of(id)
{
    let hash = 0x811C9DC5, hash2 = 0x01000193;
    for(let i = 0; i < id.length; i++)
    {
        hash = Math.imul(hash ^ id.charCodeAt(i), 0x01000193) >>> 0;
        hash2 = Math.imul(hash2 ^ id.charCodeAt(i), 0x811C9DC5) >>> 0;
    }
    return (hash.toString(16).padStart(8, "0") + hash2.toString(16).padStart(8, "0")).toUpperCase();
}

/**
 * @constructor
 * @extends {USBDevice}
 * @param {!Object} backend the image: the handle's block backend ("read",
 *     "write", "flush", "reset", "byte_length")
 * @param {{id: string, read_only: boolean, scsi: !Object, core: (Object|undefined)}} options scsi: the plugin handle's
 *     core_scsi; core: the plugin handle's core_storage,
 *     where the controller is the core's (the data stage goes there)
 */
export function MassStorage(backend, options)
{
    this.backend = backend;
    /** the core's SCSI commands (the plugin handle's core_scsi) */
    this.scsi = options.scsi;
    this.core = options.core || null;
    /** the disk's index in the core */
    this.slot = this.core ? this.core["new"]() : -1;
    if(this.slot < 0) this.core = null;
    if(this.core) this.core["after_slice"](() => this.after_slice());
    this.id = options.id;
    this.read_only = options.read_only;
    this.sectors = Math.floor(backend["byte_length"] / SECTOR_SIZE);
    this.serial = serial_of(options.id);
    /** @type {?function()} the guest ejected the medium (START STOP UNIT) */
    this.on_eject = null;
    /** a command's host I/O: what completes after a reset or another command does nothing */
    this.epoch = 0;
    // mass storage, SCSI transparent command set, Bulk-Only Transport; bulk
    // packets of 64 bytes at full speed, 512 at high speed
    const configuration = max_packet => configuration_descriptor({ value: 1, attributes: 0x80, max_power: 50, interfaces: 1 }, [
        interface_descriptor({ number: 0, alternate: 0, endpoints: 2, class: 8, subclass: 6, protocol: 0x50 }),
        endpoint_descriptor({ address: 0x81, type: ENDPOINT_BULK, max_packet, interval: 0 }),
        endpoint_descriptor({ address: 0x02, type: ENDPOINT_BULK, max_packet, interval: 0 }),
    ]);
    // at SuperSpeed: packets of 1024 bytes, each endpoint with its
    // SuperSpeed companion (no bursts, no streams: Bulk-Only, not UAS)
    const companion = [6, DESCRIPTOR_SS_ENDPOINT_COMPANION, 0, 0, 0, 0];
    const super_configuration = configuration_descriptor({ value: 1, attributes: 0x80, max_power: 12, interfaces: 1 }, [
        interface_descriptor({ number: 0, alternate: 0, endpoints: 2, class: 8, subclass: 6, protocol: 0x50 }),
        endpoint_descriptor({ address: 0x81, type: ENDPOINT_BULK, max_packet: 1024, interval: 0 }), companion,
        endpoint_descriptor({ address: 0x02, type: ENDPOINT_BULK, max_packet: 1024, interval: 0 }), companion,
    ]);
    // (QEMU's USB disk's IDs)
    const device = (usb, max_packet0) => device_descriptor({ usb, class: 0, subclass: 0, protocol: 0, max_packet0, vendor: 0x46F4,
        product: 0x0001, release: 0x0000, manufacturer: 1, product_string: 2, serial: 3, configurations: 1 });
    USBDevice.call(this, {
        name: options.id,
        speeds: [SPEED_FULL, SPEED_HIGH, SPEED_SUPER],
        device: device(0x0200, 64),
        configurations: [configuration(64)],
        high_configurations: [configuration(512)],
        // USB 3: endpoint 0's packets 2^9; the BOS: a USB 2.0 extension
        // without LPM, the SuperSpeed capability (full, high and SuperSpeed,
        // all of it from full speed on, no U1/U2 exit latencies: no U1/U2)
        super_device: device(0x0300, 9),
        super_configurations: [super_configuration],
        bos: [5, DESCRIPTOR_BOS, 22, 0, 2,
            7, DESCRIPTOR_DEVICE_CAPABILITY, 0x02, 0, 0, 0, 0,
            10, DESCRIPTOR_DEVICE_CAPABILITY, 0x03, 0, 0x0E, 0x00, 1, 0, 0, 0],
        strings: ["v86", "v86 USB Disk", this.serial],
        endpoints: [0x81, 0x02],
    });
}

MassStorage.prototype = Object.create(USBDevice.prototype);

// the core's fields (src/rust/cpu/usb_storage.rs)
const F_PORT = 0, F_ADDRESS = 1, F_ACTIVE = 2, F_HOST_LEFT = 3, F_DEVICE_LEFT = 4, F_READING = 5, F_IO = 6, F_READ_MORE = 7,
    F_CHUNK_ROOM = 8, F_DONE = 9, F_NEED_READ = 10;

/** @return {Int32Array} the core's fields, or null */
MassStorage.prototype.fields = function()
{
    return this.core ? this.core["fields"](this.slot) : null;
};

/** @param {number} port the port of the core's controller the disk is in, or -1 */
MassStorage.prototype.set_port = function(port)
{
    if(this.core) this.fields()[F_PORT] = port;
};

/** What the core did of the data stage since the last look: done here too, the host's data to the image */
MassStorage.prototype.sync_from_core = function()
{
    const f = this.fields();
    if(!f) return;
    const need_read = f[F_NEED_READ];
    f[F_NEED_READ] = 0;
    const done = f[F_DONE] >>> 0;
    if(done)
    {
        f[F_DONE] = 0;
        this.done += done;
        this.queued = this.core["queued"](this.slot);
        if(this.phase === PHASE_OUT)
        {
            // (the device's part of what came: the rest is ignored, as data_out has it)
            const out = this.core["take_out"](this.slot);
            if(out.length) this.accept(out);
        }
    }
    // (the core took the queue low: the next piece, as take does)
    if(need_read || done && this.phase === PHASE_IN) this.read_ahead();
};

/** The data stage, as it is now, to the core */
MassStorage.prototype.sync_to_core = function()
{
    const f = this.fields();
    if(!f) return;
    f[F_ADDRESS] = this.address;
    const halted = this.halted.has(0x81) || this.halted.has(0x02);
    f[F_ACTIVE] = halted || !this.configuration ? 0 : this.phase === PHASE_IN ? 1 : this.phase === PHASE_OUT ? 2 : 0;
    f[F_HOST_LEFT] = this.host_length - this.done;
    f[F_DEVICE_LEFT] = Math.max(0, this.device_length - this.done);
    f[F_READING] = this.reading ? 1 : 0;
    f[F_IO] = this.io;
    f[F_READ_MORE] = this.read_left ? 1 : 0;
    f[F_CHUNK_ROOM] = this.chunk ? this.chunk.length - this.fill : 0;
};

MassStorage.prototype.transaction = function(pid, endpoint, data, max_length)
{
    this.sync_from_core();
    const result = USBDevice.prototype.transaction.call(this, pid, endpoint, data, max_length);
    this.sync_to_core();
    return result;
};

/** After the slice: the core took the queue low (read ahead) */
MassStorage.prototype.after_slice = function()
{
    const f = this.fields();
    if(!f || !f[F_NEED_READ]) return;
    this.sync_from_core();
    this.sync_to_core();
};

/** Data to the host, read: to the queue */
MassStorage.prototype.queue_push = function(bytes)
{
    if(this.core) this.core["push"](this.slot, bytes);
    else this.queue.push(bytes);
    this.queued += bytes.length;
};

MassStorage.prototype.queue_clear = function()
{
    if(this.core) this.core["clear"](this.slot);
    this.queue = [];
    this.queued = 0;
};

/** A bus reset: also the disk's state (a medium the guest ejected is back) */
MassStorage.prototype.reset = function()
{
    this.sync_from_core();
    USBDevice.prototype.reset.call(this);
    this.bot_reset();
    /** @type {!Array<number>} */
    this.sense = NO_SENSE;
    this.medium = true;
    /** PREVENT ALLOW MEDIUM REMOVAL */
    this.prevent = false;
    /** a medium loaded again: the next command fails with UNIT ATTENTION */
    this.unit_attention = false;
};

/**
 * BOT's reset (and the start of a bus reset): the command under way is
 * dropped. Reads are cancelled; writes issued are in the image or get there.
 */
MassStorage.prototype.bot_reset = function()
{
    const f = this.fields();
    if(f)
    {
        // (what the core did of the dropped stage is dropped too)
        f[F_DONE] = 0;
        f[F_ACTIVE] = 0;
    }
    this.epoch++;
    this.backend["reset"]();
    this.phase = PHASE_CBW;
    this.tag = 0;
    /** the CBW's: the bytes of the data stage, its direction */
    this.host_length = 0;
    this.host_in = false;
    /** bytes of the data stage done */
    this.done = 0;
    /** bytes of them that are the device's (the rest: padding to the host, or ignored) */
    this.device_length = 0;
    this.status = STATUS_PASSED;
    /** host I/O of the command not finished */
    this.io = 0;
    /** @type {!Array<!Uint8Array>} data to the host, read and not taken yet (the core's, where it has the data stage) */
    this.queue = [];
    this.queue_clear();
    /** the image's bytes to read: where, how many not asked for yet, how many being read */
    this.read_at = 0;
    this.read_left = 0;
    this.reading = 0;
    /** writing: where the next piece goes; the piece being filled (null: the data is ignored) */
    this.write_at = 0;
    /** @type {Uint8Array} */
    this.chunk = null;
    this.fill = 0;
    this.received = 0;
    /** SYNCHRONIZE CACHE under way */
    this.flushing = false;
    this.sync_to_core();
};

/**
 * GET_MAX_LUN and BOT's reset
 * @param {{type: number, request: number, value: number, index: number, length: number}} setup
 * @param {Uint8Array} data
 * @return {!Uint8Array|number}
 */
MassStorage.prototype.class_request = function(setup, data)
{
    if(setup.type === 0xA1 && setup.request === REQUEST_GET_MAX_LUN && setup.value === 0 && setup.length === 1)
    {
        return Uint8Array.of(0);
    }
    if(setup.type === 0x21 && setup.request === REQUEST_RESET && setup.value === 0 && setup.length === 0)
    {
        this.bot_reset();
        return new Uint8Array(0);
    }
    return USB_STALL;
};

/**
 * Bulk OUT: a CBW, or the data of a command
 * @param {number} endpoint
 * @param {!Uint8Array} data
 * @return {number}
 */
MassStorage.prototype.data_out = function(endpoint, data)
{
    if(this.phase === PHASE_CBW) return this.receive_cbw(data);
    if(this.phase !== PHASE_OUT) return USB_STALL;
    // (two pieces being written: the host waits)
    if(this.io >= 2) return USB_NAK;
    const length = Math.min(data.length, this.host_length - this.done);
    const device = Math.max(0, Math.min(length, this.device_length - this.done));
    if(device) this.accept(data.subarray(0, device));
    this.done += length;
    if(this.done === this.host_length) this.phase = PHASE_CSW;
    return 0;
};

/**
 * Bulk IN: the data of a command, or its CSW
 * @param {number} endpoint
 * @param {number} max_length
 * @return {!Uint8Array|number}
 */
MassStorage.prototype.data_in = function(endpoint, max_length)
{
    if(this.phase === PHASE_IN)
    {
        const length = Math.min(max_length, this.host_length - this.done);
        const device = Math.max(0, Math.min(length, this.device_length - this.done));
        if(device > this.queued) return USB_NAK;
        // (the device's bytes, then zeros up to the CBW's length: BOT's case Hi > Di)
        const packet = new Uint8Array(length);
        this.take(packet, device);
        this.done += length;
        if(this.done === this.host_length) this.phase = PHASE_CSW;
        return packet;
    }
    if(this.phase === PHASE_CSW)
    {
        if(this.io) return USB_NAK;
        const csw = new Uint8Array(CSW_LENGTH);
        put_le32(csw, 0, CSW_SIGNATURE);
        put_le32(csw, 4, this.tag);
        put_le32(csw, 8, this.host_length - this.device_length);
        csw[12] = this.status;
        this.phase = PHASE_CBW;
        return csw;
    }
    return this.phase === PHASE_STALLED ? USB_STALL : USB_NAK;
};

/**
 * @param {!Uint8Array} bytes
 * @param {number} at
 * @param {number} value
 */
function put_le32(bytes, at, value)
{
    bytes[at] = value;
    bytes[at + 1] = value >>> 8;
    bytes[at + 2] = value >>> 16;
    bytes[at + 3] = value >>> 24;
}

/**
 * @param {!Uint8Array} bytes
 * @return {number}
 */
MassStorage.prototype.receive_cbw = function(bytes)
{
    const signature = (bytes[0] | bytes[1] << 8 | bytes[2] << 16 | bytes[3] << 24) >>> 0;
    if(bytes.length !== CBW_LENGTH || signature !== CBW_SIGNATURE || bytes[14] < 1 || bytes[14] > 16)
    {
        this.phase = PHASE_STALLED;
        this.halted.add(0x81);
        this.halted.add(0x02);
        return 0;
    }
    this.epoch++;
    this.io = 0;
    this.reading = 0;
    this.flushing = false;
    this.tag = (bytes[4] | bytes[5] << 8 | bytes[6] << 16 | bytes[7] << 24) >>> 0;
    this.host_length = (bytes[8] | bytes[9] << 8 | bytes[10] << 16 | bytes[11] << 24) >>> 0;
    this.host_in = !!(bytes[12] & 0x80);
    this.done = 0;
    this.device_length = 0;
    this.status = STATUS_PASSED;
    this.queue_clear();
    this.read_left = 0;
    this.chunk = null;
    this.fill = 0;
    this.received = 0;
    // (a LUN other than 0, which GET_MAX_LUN did not offer, fails the command)
    if(bytes[13] & 0xF) this.fail(NO_LUN);
    else this.execute(bytes.slice(15, 15 + bytes[14]));
    if(this.phase === PHASE_CBW) this.phase = this.host_length === 0 ? PHASE_CSW : this.host_in ? PHASE_IN : PHASE_OUT;
    return 0;
};

/**
 * The data stage the device means against the CBW's: the same direction,
 * as many bytes or fewer (BOT 6.7: otherwise a phase error, and the stage
 * carries nothing of the device's)
 * @param {number} direction DATA_IN, DATA_OUT (or 0: none)
 * @param {number} length
 * @return {boolean} whether the device's data goes
 */
MassStorage.prototype.begin = function(direction, length)
{
    if(length === 0) return false;
    if(this.host_length === 0 || this.host_in !== (direction === DATA_IN) || this.host_length < length)
    {
        this.status = STATUS_PHASE_ERROR;
        return false;
    }
    this.device_length = length;
    return true;
};

/**
 * The command failed: its sense, no data (the data stage is padded or ignored)
 * @param {!Array<number>} sense
 */
MassStorage.prototype.fail = function(sense)
{
    this.sense = sense;
    this.status = STATUS_FAILED;
};

// what the core's SCSI command (src/rust/cpu/usb_scsi.rs) leads to
const ACT_FAIL = 1, ACT_REPLY = 2, ACT_DATA_OUT = 3, ACT_READ = 4, ACT_WRITE = 5, ACT_FLUSH = 6, ACT_EJECT = 7;

/**
 * A SCSI command: the core's (src/rust/cpu/usb_scsi.rs), with the disk's
 * state; then what it leads to here
 * @param {!Uint8Array} cb
 */
MassStorage.prototype.execute = function(cb)
{
    const input = new Array(26 + this.serial.length).fill(0);
    for(let i = 0; i < cb.length; i++) input[i] = cb[i];
    input[16] = cb.length;
    input[17] = this.sectors;
    input[18] = +this.medium;
    input[19] = +this.unit_attention;
    input[20] = +this.prevent;
    input[21] = +this.read_only;
    input[22] = this.sense[0];
    input[23] = this.sense[1];
    input[24] = this.sense[2];
    input[25] = this.serial.length;
    for(let i = 0; i < this.serial.length; i++) input[26 + i] = this.serial.charCodeAt(i);
    const result = this.scsi["execute"](input), output = result["output"];
    this.sense = output.slice(1, 4);
    this.medium = !!output[4];
    this.unit_attention = !!output[5];
    this.prevent = !!output[6];
    const a = output[7], b = output[8];
    switch(output[0])
    {
        case ACT_FAIL:
            this.status = STATUS_FAILED;
            break;
        case ACT_REPLY:
            if(this.begin(DATA_IN, result["reply"].length)) this.queue_push(result["reply"]);
            break;
        case ACT_DATA_OUT:
            this.begin(DATA_OUT, a);
            break;
        case ACT_READ:
            if(this.begin(DATA_IN, b * SECTOR_SIZE))
            {
                this.read_at = a * SECTOR_SIZE;
                this.read_left = b * SECTOR_SIZE;
                this.read_ahead();
            }
            break;
        case ACT_WRITE:
            if(this.begin(DATA_OUT, b * SECTOR_SIZE))
            {
                this.write_at = a * SECTOR_SIZE;
                this.chunk = new Uint8Array(Math.min(CHUNK, b * SECTOR_SIZE));
            }
            break;
        case ACT_FLUSH:
            this.flush();
            break;
        case ACT_EJECT:
            if(this.on_eject) this.on_eject();
            break;
    }
};

/** Read the next piece of the image while there is room for it */
MassStorage.prototype.read_ahead = function()
{
    if(this.reading || !this.read_left || this.queued >= CHUNK) return;
    const at = this.read_at, length = Math.min(CHUNK, this.read_left);
    this.read_at += length;
    this.read_left -= length;
    this.reading = length;
    this.io++;
    const epoch = this.epoch;
    this.backend["read"](at, length, bytes =>
    {
        if(epoch !== this.epoch) return;
        this.reading = 0;
        this.io--;
        // (a view the backend may reuse)
        this.sync_from_core();
        this.queue_push(this.core ? bytes.subarray(0, length) : bytes.slice(0, length));
        this.read_ahead();
        this.sync_to_core();
    }, () =>
    {
        if(epoch !== this.epoch) return;
        // the backend's error (a disk whose policy reports them): what was
        // read goes, then padding
        this.sync_from_core();
        this.reading = 0;
        this.io--;
        this.read_left = 0;
        this.device_length = this.done + this.queued;
        this.fail(READ_ERROR);
        this.sync_to_core();
    });
};

/**
 * Data to the host from what was read
 * @param {!Uint8Array} packet
 * @param {number} length
 */
MassStorage.prototype.take = function(packet, length)
{
    if(this.core)
    {
        packet.set(this.core["take"](this.slot, length));
        this.queued -= length;
        this.read_ahead();
        return;
    }
    let at = 0;
    while(at < length)
    {
        const head = this.queue[0];
        const n = Math.min(length - at, head.length);
        packet.set(head.subarray(0, n), at);
        at += n;
        if(n === head.length) this.queue.shift();
        else this.queue[0] = head.subarray(n);
    }
    this.queued -= length;
    this.read_ahead();
};

/**
 * Data from the host, into the piece being filled; a full piece (or the
 * last) goes to the image
 * @param {!Uint8Array} bytes
 */
MassStorage.prototype.accept = function(bytes)
{
    this.received += bytes.length;
    if(!this.chunk) return;
    let at = 0;
    while(at < bytes.length)
    {
        const n = Math.min(bytes.length - at, this.chunk.length - this.fill);
        this.chunk.set(bytes.subarray(at, at + n), this.fill);
        this.fill += n;
        at += n;
        if(this.fill === this.chunk.length || this.received === this.device_length) this.write_chunk();
    }
};

MassStorage.prototype.write_chunk = function()
{
    const data = this.chunk.slice(0, this.fill), at = this.write_at;
    this.write_at += this.fill;
    this.fill = 0;
    this.io++;
    const epoch = this.epoch;
    this.backend["write"](at, data, () =>
    {
        if(epoch !== this.epoch) return;
        this.sync_from_core();
        this.io--;
        this.sync_to_core();
    }, () =>
    {
        if(epoch !== this.epoch) return;
        // (the rest of the data is taken and not written)
        this.sync_from_core();
        this.io--;
        this.chunk = null;
        this.fail(WRITE_ERROR);
        this.sync_to_core();
    });
};

/** SYNCHRONIZE CACHE: the CSW once the writes before it are in the image */
MassStorage.prototype.flush = function()
{
    this.flushing = true;
    this.io++;
    const epoch = this.epoch;
    const done = () =>
    {
        if(epoch !== this.epoch) return;
        this.sync_from_core();
        this.flushing = false;
        this.io--;
        this.sync_to_core();
    };
    this.backend["flush"](done, () =>
    {
        if(epoch !== this.epoch) return;
        this.fail(WRITE_ERROR);
        done();
    });
};

/** Taken out of its port: what is under way is dropped */
MassStorage.prototype.unplugged = function()
{
    this.bot_reset();
};

MassStorage.prototype.get_state = function()
{
    // (a snapshot waits for host I/O; a read still under way is read again)
    this.sync_from_core();
    const queued = new Uint8Array(this.queued);
    if(this.core)
    {
        // (a look: the queue stays)
        queued.set(this.core["take"](this.slot, this.queued));
        this.core["push"](this.slot, queued);
    }
    let at = 0;
    for(const part of this.queue) { queued.set(part, at); at += part.length; }
    return [USBDevice.prototype.get_state.call(this), this.phase, this.tag, this.host_length, +this.host_in, this.done,
        this.device_length, this.status, this.sense.slice(), queued, this.read_at - this.reading, this.read_left + this.reading,
        this.chunk ? this.chunk.length : 0, this.chunk ? this.chunk.slice(0, this.fill) : null, this.write_at, this.received,
        +this.flushing, +this.medium, +this.prevent, +this.unit_attention];
};

MassStorage.prototype.set_state = function(state)
{
    this.bot_reset();
    USBDevice.prototype.set_state.call(this, state[0]);
    this.phase = state[1];
    this.tag = state[2];
    this.host_length = state[3];
    this.host_in = !!state[4];
    this.done = state[5];
    this.device_length = state[6];
    this.status = state[7];
    this.sense = state[8].slice();
    this.queue_clear();
    if(state[9].length) this.queue_push(state[9]);
    this.read_at = state[10];
    this.read_left = state[11];
    if(state[12])
    {
        this.chunk = new Uint8Array(state[12]);
        this.chunk.set(state[13]);
        this.fill = state[13].length;
    }
    this.write_at = state[14];
    this.received = state[15];
    this.medium = !!state[17];
    this.prevent = !!state[18];
    this.unit_attention = !!state[19];
    if(state[16]) this.flush();
    this.read_ahead();
    this.sync_to_core();
};
