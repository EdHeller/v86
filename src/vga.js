import { LOG_VGA, FLAG_VM } from "./const.js";
import { h } from "./lib.js";
import { dbg_assert, dbg_log } from "./log.js";

// For Types Only
import { CPU } from "./cpu.js";
import { ScreenAdapter } from "./browser/screen.js";
import { BusConnector } from "./bus.js";
import { DummyScreenAdapter } from "./browser/dummy_screen.js";
import { round_up_to_next_power_of_2, view } from "./lib.js";
import { DISPLAY_FLAG_BLINKING, DISPLAY_FLAG_FONT_PAGE_B, DisplayHub, DisplaySource } from "./display.js";

// Always 64k
const VGA_BANK_SIZE = 64 * 1024;

const MAX_XRES = 2560;
const MAX_YRES = 1600;
const MAX_BPP = 32;

//const VGA_LFB_ADDRESS = 0xFE000000; // set by seabios
const VGA_LFB_ADDRESS = 0xE0000000;

/**
 * Equals the maximum number of pixels for non svga.
 * 8 pixels per byte.
 */
const VGA_PIXEL_BUFFER_SIZE = 8 * VGA_BANK_SIZE;

const VGA_MIN_MEMORY_SIZE = 4 * VGA_BANK_SIZE;

/**
 * Avoid wrapping past VGA_LFB_ADDRESS
 */
const VGA_MAX_MEMORY_SIZE = 256 * 1024 * 1024;

// struct VgaLegacy in src/rust/cpu/vga_legacy.rs: these 32-bit fields, the dirty fields, then at 72 the bitmap of
// written text cells and at 72 + 4096 the four planes
const VGA_CORE_FIELDS = [
    "svga_enabled", "miscellaneous_graphics_register", "planar_mode", "color_dont_care", "color_compare",
    "plane_read", "graphical_mode", "sequencer_memory_mode", "plane_write_bm", "planar_bitmap", "planar_setreset",
    "planar_setreset_enable", "planar_rotate_reg", "latch_dword",
];
// struct VgaRegs in src/rust/cpu/vga_legacy.rs: the register ports' registers, the events for sync_from_core at 32,
// the other CRT controller registers at 136
const VGA_REG_FIELDS = [
    "attribute_controller_index", "palette_source", "attribute_mode", "color_plane_enable", "horizontal_panning",
    "color_select", "miscellaneous_output_register", "sequencer_index", "clocking_mode", "character_map_select",
    "dac_mask", "dac_color_index_read", "dac_color_index_write", "dac_state", "dispi_enable_value", "graphics_index",
    "index_crtc", "cursor_scanline_start", "cursor_scanline_end", "cursor_address", "horizontal_display_enable_end",
    "horizontal_blank_start", "vertical_display_enable_end", "vertical_blank_start", "line_compare",
    "preset_row_scan", "max_scan_line", "start_address", "offset_register", "underline_location_register",
    "crtc_mode", "port_3DA_value",
];
// struct Svga in src/rust/cpu/vga_legacy.rs: the Bochs VBE (dispi) registers, whose ports the core answers
const VGA_SVGA_FIELDS = [
    "dispi_index", "svga_version", "svga_width", "svga_height", "svga_bpp", "svga_bank_offset", "svga_offset",
    "svga_offset_x", "svga_offset_y", "screen_width", "screen_height", "virtual_width", "virtual_height",
    "start_address_latched", "max_cols", "max_rows", "font_page_ab_enabled",
];
// (then the answer of vga_update_size, vga_cursor, vga_cursor_scanline, vga_font, vga_font_page)
const VGA_SVGA_SIZE = 17;
const VGA_REG_EVENTS = 32;
const VGA_EVENT_REDRAW = 1, VGA_EVENT_REPLOT = 2, VGA_EVENT_CURSOR = 4, VGA_EVENT_CURSOR_SCANLINE = 8,
    VGA_EVENT_SIZE = 16, VGA_EVENT_LAYERS = 32, VGA_EVENT_MODE = 64, VGA_EVENT_FONT = 128, VGA_EVENT_FONT_PLANE = 256,
    VGA_EVENT_FONT_PAGE = 512, VGA_EVENT_SVGA_OFF = 1024, VGA_EVENT_SVGA_SIZE = 2048;
const VGA_CORE_DIRTY_MIN = 14, VGA_CORE_DIRTY_MAX = 15, VGA_CORE_TEXT_DIRTY = 16;
const VGA_CORE_TEXT_BITS = 72;
const VGA_CORE_MEMORY = 72 + 4096;

/**
 * @constructor
 * @implements {DisplaySource}
 * @param {CPU} cpu
 * @param {BusConnector} bus
 * @param {ScreenAdapter|DummyScreenAdapter|DisplayHub} screen
 * @param {number} vga_memory_size
 * @param {{pci: (boolean|undefined), display_source: (boolean|undefined)}=} options
 *     A display adapter plugin's VGA (src/graphics_adapter.js, core_vga) draws through the display hub
 *     (screen): its own PCI function or the adapter's (pci: false), the hub's picture or the adapter's
 *     (display_source: false)
 */
export function VGAScreen(cpu, bus, screen, vga_memory_size, options)
{
    this.cpu = cpu;

    // The planar memory and the registers its host interface uses are in the core (struct VgaLegacy in
    // src/rust/cpu/vga_legacy.rs), which answers 0xA0000-0xBFFFF; here they are accessors and views, made again
    // when the module's memory has grown. sync_from_core redraws what the core's writes marked.
    cpu.vga_legacy_init();
    const core_base = cpu.get_vga_legacy_addr();
    this.core_base = core_base;
    VGA_CORE_FIELDS.forEach((name, index) => {
        Object.defineProperty(this, name, {
            get: () => new Int32Array(cpu.wasm_memory.buffer, core_base, VGA_CORE_FIELDS.length)[index],
            set: value => { new Int32Array(cpu.wasm_memory.buffer, core_base, VGA_CORE_FIELDS.length)[index] = value; },
        });
    });
    const svga_base = cpu.get_svga_addr();
    VGA_SVGA_FIELDS.forEach((name, index) => {
        Object.defineProperty(this, name, {
            get: () => new Int32Array(cpu.wasm_memory.buffer, svga_base, VGA_SVGA_FIELDS.length)[index],
            set: value => { new Int32Array(cpu.wasm_memory.buffer, svga_base, VGA_SVGA_FIELDS.length)[index] = value; },
        });
    });
    let views_of = null, views = null;
    const current_views = () => {
        const buffer = cpu.wasm_memory.buffer;
        if(views_of !== buffer)
        {
            const memory = core_base + VGA_CORE_MEMORY;
            views = [new Uint8Array(buffer, memory, 4 * VGA_BANK_SIZE)];
            for(let i = 0; i < 4; i++) views.push(new Uint8Array(buffer, memory + i * VGA_BANK_SIZE, VGA_BANK_SIZE));
            views_of = buffer;
        }
        return views;
    };
    ["vga_memory", "plane0", "plane1", "plane2", "plane3"].forEach((name, index) => {
        Object.defineProperty(this, name, { get: () => current_views()[index] });
    });
    cpu.slice_hooks.push(() => this.sync_from_core());

    // the register ports' registers (struct VgaRegs), the palettes and the CRT controller's other registers
    cpu.vga_regs_init();
    const regs_base = cpu.get_vga_regs_addr();
    this.regs_base = regs_base;
    VGA_REG_FIELDS.forEach((name, index) => {
        Object.defineProperty(this, name, {
            get: () => new Int32Array(cpu.wasm_memory.buffer, regs_base, VGA_REG_FIELDS.length)[index],
            set: value => { new Int32Array(cpu.wasm_memory.buffer, regs_base, VGA_REG_FIELDS.length)[index] = value; },
        });
    });
    for(const [name, type, address, length] of [
        ["vga256_palette", Int32Array, cpu.vga_palette_addr(), 256],
        ["dac_map", Uint8Array, cpu.vga_dac_map_addr(), 16],
        ["crtc", Uint8Array, regs_base + 136, 0x19],
    ])
    {
        let of = null, array = null;
        Object.defineProperty(this, name, {
            get: () => {
                if(of !== cpu.wasm_memory.buffer)
                {
                    of = cpu.wasm_memory.buffer;
                    array = new type(of, address, length);
                }
                return array;
            },
            // (a snapshot's array: copied in)
            set: value => { new type(cpu.wasm_memory.buffer, address, length).set(value); },
        });
    }

    /** @const */
    this.bus = bus;

    /** @const */
    this.screen = screen;

    this.vga_memory_size = vga_memory_size;

    /** @type {number} */
    this.cursor_address = 0;

    /** @type {number} */
    this.cursor_scanline_start = 0xE;

    /** @type {number} */
    this.cursor_scanline_end = 0xF;

    /**
     * Number of columns in text mode
     * @type {number}
     */
    this.max_cols = 80;

    /**
     * Number of rows in text mode
     * @type {number}
     */
    this.max_rows = 25;

    /**
     * Width in pixels in graphical mode
     * @type {number}
     */
    this.screen_width = 0;

    /**
     * Height in pixels in graphical mode
     * @type {number}
     */
    this.screen_height = 0;

    /**
     * Logical width in pixels of virtual buffer available for panning
     * @type {number}
     */
    this.virtual_width = 0;

    /**
     * Logical height in pixels of virtual buffer available for panning
     * @type {number}
     */
    this.virtual_height = 0;

    /**
     * The rectangular fragments of the image buffer, and their destination
     * locations, to be drawn every screen_fill_buffer during VGA modes.
     * @type {Array<Object<string, number>>}
     */
    this.layers = [];

    /**
     * video memory start address
     * @type {number}
     */
    this.start_address = 0;

    /**
     * Start address - a copy of start_address that only gets updated
     * during VSync, used for panning and page flipping
     * @type {number}
     */
    this.start_address_latched = 0;

    /**
     * Unimplemented CRTC registers go here
     */
    // (this.crtc: in the core, see the constructor's top)

    // Implemented CRTC registers:

    /** @type {number} */
    this.crtc_mode = 0;

    /** @type {number} */
    this.horizontal_display_enable_end = 0;

    /** @type {number} */
    this.horizontal_blank_start = 0;

    /** @type {number} */
    this.vertical_display_enable_end = 0;

    /** @type {number} */
    this.vertical_blank_start = 0;

    /** @type {number} */
    this.underline_location_register = 0;

    /** @type {number} */
    this.preset_row_scan = 0;

    /** @type {number} */
    this.offset_register = 0;

    /** @type {number} */
    this.line_compare = 0;

    // End of CRTC registers

    /** @type {boolean} */
    this.graphical_mode = false;

    /*
     * VGA palette containing 256 colors for video mode 13, svga 8bpp, etc.
     * Needs to be initialised by the BIOS
     */
    // (this.vga256_palette: in the core, see the constructor's top)

    /**
     * VGA read latches
     * @type{number}
     */
    this.latch_dword = 0;

    /** @type {number} */
    this.svga_version = 0xB0C5;

    /** @type {number} */
    this.svga_width = 0;

    /** @type {number} */
    this.svga_height = 0;

    this.svga_enabled = false;

    /** @type {number} */
    this.svga_bpp = 32;

    /** @type {number} */
    this.svga_bank_offset = 0;

    /**
     * The video buffer offset created by VBE_DISPI_INDEX_Y_OFFSET
     * In bytes
     * @type {number}
     */
    this.svga_offset = 0;
    this.svga_offset_x = 0;
    this.svga_offset_y = 0;

    if(this.vga_memory_size === undefined || this.vga_memory_size < VGA_MIN_MEMORY_SIZE)
    {
        this.vga_memory_size = VGA_MIN_MEMORY_SIZE;
    }
    else if(this.vga_memory_size > VGA_MAX_MEMORY_SIZE)
    {
        this.vga_memory_size = VGA_MAX_MEMORY_SIZE;
    }
    else
    {
        // required for pci code
        this.vga_memory_size = round_up_to_next_power_of_2(this.vga_memory_size);
    }
    dbg_log("effective vga memory size: " + this.vga_memory_size, LOG_VGA);

    const pci_revision = 0; // set to 2 for qemu extended registers

    // Experimental, could probably need some changes
    // 01:00.0 VGA compatible controller: NVIDIA Corporation GT216 [GeForce GT 220] (rev a2)
    this.pci_space = [
        0x34, 0x12, 0x11, 0x11, 0x03, 0x01, 0x00, 0x00, pci_revision, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00,
        0x08, VGA_LFB_ADDRESS >>> 8, VGA_LFB_ADDRESS >>> 16, VGA_LFB_ADDRESS >>> 24,
                                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xbf, 0xfe, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf4, 0x1a, 0x00, 0x11,
        0x00, 0x00, 0xbe, 0xfe, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    this.pci_id = 0x12 << 3;
    this.pci_bars = [
        {
            size: this.vga_memory_size,
            on_move: base => this.move_lfb(base),
        },
    ];
    this.lfb_address = VGA_LFB_ADDRESS;

    // TODO: Should be matched with vga bios size and mapping address
    // Seabios config for this device:
    // CONFIG_VGA_PCI=y
    // CONFIG_OVERRIDE_PCI_ID=y
    // CONFIG_VGA_VID=0x10de
    // CONFIG_VGA_DID=0x0a20

    this.pci_rom_size = 0x10000;
    this.pci_rom_address = 0xFEB00000;

    this.name = "vga";

    this.index_crtc = 0;

    // index for setting colors through port 3C9h
    this.dac_color_index_write = 0;
    this.dac_color_index_read = 0;
    this.dac_state = 0;

    this.dac_mask = 0xFF;

    // (this.dac_map: in the core, see the constructor's top)

    this.attribute_controller_index = -1;
    this.palette_source = 0x20;
    this.attribute_mode = 0;
    this.color_plane_enable = 0;
    this.horizontal_panning = 0;
    this.color_select = 0;

    this.sequencer_index = -1;

    // bitmap of planes 0-3
    this.plane_write_bm = 0xF;
    this.sequencer_memory_mode = 0;
    this.clocking_mode = 0;
    this.graphics_index = -1;
    this.character_map_select = 0;

    this.plane_read = 0; // value 0-3, which plane to read
    this.planar_mode = 0;
    this.planar_rotate_reg = 0;
    this.planar_bitmap = 0xFF;
    this.planar_setreset = 0;
    this.planar_setreset_enable = 0;
    this.miscellaneous_graphics_register = 0;

    this.color_compare = 0;
    this.color_dont_care = 0;

    this.max_scan_line = 0;

    this.miscellaneous_output_register = 0xff;
    this.port_3DA_value = 0xFF;

    this.font_page_ab_enabled = false;

    var io = cpu.io;

    io.register_write(0x3C0, this, this.port3C0_write);
    io.register_read(0x3C0, this, this.port3C0_read, this.port3C0_read16);

    io.register_read(0x3C1, this, this.port3C1_read);
    io.register_write(0x3C2, this, this.port3C2_write);

    io.register_write_consecutive(0x3C4, this, this.port3C4_write, this.port3C5_write);

    io.register_read(0x3C4, this, this.port3C4_read);
    io.register_read(0x3C5, this, this.port3C5_read);

    io.register_write_consecutive(0x3CE, this, this.port3CE_write, this.port3CF_write);

    io.register_read(0x3CE, this, this.port3CE_read);
    io.register_read(0x3CF, this, this.port3CF_read);

    io.register_read(0x3C6, this, this.port3C6_read);
    io.register_write(0x3C6, this, this.port3C6_write);
    io.register_write(0x3C7, this, this.port3C7_write);
    io.register_read(0x3C7, this, this.port3C7_read);
    io.register_write(0x3C8, this, this.port3C8_write, this.port3C8_write16);
    io.register_read(0x3C8, this, this.port3C8_read);
    io.register_write(0x3C9, this, this.port3C9_write);
    io.register_read(0x3C9, this, this.port3C9_read);

    io.register_read(0x3CC, this, this.port3CC_read);

    io.register_write(0x3D4, this, this.port3D4_write, this.port3D4_write16);
    io.register_write(0x3D5, this, this.port3D5_write, this.port3D5_write16);

    io.register_read(0x3D4, this, this.port3D4_read);
    io.register_read(0x3D5, this, this.port3D5_read, this.port3D5_read16);

    // use same handlers for monochrome text-mode's alternate port addresses 0x3B4/0x3B5 as for the regular addresses (0x3D4/0x3D5)
    io.register_write(0x3B4, this, this.port3D4_write, this.port3D4_write16);
    io.register_write(0x3B5, this, this.port3D5_write, this.port3D5_write16);

    io.register_read(0x3B4, this, this.port3D4_read);
    io.register_read(0x3B5, this, this.port3D5_read, this.port3D5_read16);

    io.register_read(0x3CA, this, function() { dbg_log("3CA read", LOG_VGA); return 0; });

    // use same handler for monochrome text-mode's alternate port address 0x3BA as for its regular address (0x3DA)
    io.register_read(0x3DA, this, this.port3DA_read);
    io.register_read(0x3BA, this, this.port3DA_read);


    // Bochs VBE Extensions
    // http://wiki.osdev.org/Bochs_VBE_Extensions
    this.dispi_index = 0;
    this.dispi_enable_value = 0;

    io.register_write(0x1CE, this, undefined, this.port1CE_write);
    io.register_read(0x1CE, this, undefined, this.port1CE_read);

    io.register_write(0x1CF, this, undefined, this.port1CF_write);
    io.register_read(0x1CF, this, undefined, this.port1CF_read);

    // the data register's aligned alias, as QEMU decodes it (OVMF's QemuVideoDxe uses it)
    io.register_write(0x1D0, this, undefined, this.port1CF_write);
    io.register_read(0x1D0, this, undefined, this.port1CF_read);


    const vga_offset = cpu.svga_allocate_memory(this.vga_memory_size) >>> 0;
    this.svga_memory = view(Uint8Array, cpu.wasm_memory, vga_offset, this.vga_memory_size);

    this.diff_addr_min = this.vga_memory_size;
    this.diff_addr_max = 0;
    this.diff_plot_min = this.vga_memory_size;
    this.diff_plot_max = 0;

    this.image_data = null;
    /** @type {?Uint8Array} */
    this.image_source = null;
    /** @type {?Uint8ClampedArray} */
    this.image_mirror = null;

    // (vga_memory and plane0..3: views of the core's memory, see the top)
    // (the palette indices of the pixels: in the core, which draws them, see vga_replot)
    let pixels_of = null, pixels = null;
    Object.defineProperty(this, "pixel_buffer", {
        get: () => {
            if(pixels_of !== cpu.wasm_memory.buffer)
            {
                pixels_of = cpu.wasm_memory.buffer;
                pixels = new Uint8Array(pixels_of, cpu.vga_pixel_buffer_addr(), VGA_PIXEL_BUFFER_SIZE);
            }
            return pixels;
        },
    });

    io.mmap_register(0xA0000, 0x20000,
        addr => this.vga_memory_read(addr),
        (addr, value) => this.vga_memory_write(addr, value),
    );

    if(!options || options.pci !== false)
    {
        cpu.devices.pci.register_device(this);
    }
    if(options && options.display_source)
    {
        /** @type {DisplayHub} */ (screen).add_source(this);
    }
}

/**
 * The frame buffer's device memory (an mmio_ram region of the core)
 * @return {number}
 */
VGAScreen.prototype.lfb_region = function()
{
    return this.cpu.svga_lfb_region();
};

// As the display hub's source (a display adapter plugin's VGA, see the constructor)

/** @return {number} milliseconds */
VGAScreen.prototype.vblank_period = function()
{
    if(this.svga_enabled)
    {
        return 1000 / 60;
    }
    const clock = (this.miscellaneous_output_register >> 2 & 3) === 1 ? 28.322e6 : 25.175e6;
    const dot_clock = this.clocking_mode & 0x08 ? clock / 2 : clock;
    const char_width = this.clocking_mode & 0x01 ? 8 : 9;
    const crtc = this.crtc;
    const vertical_total = (crtc[6] | (crtc[7] & 0x01) << 8 | (crtc[7] & 0x20) << 4) + 2;
    const hz = dot_clock / ((crtc[0] + 5) * char_width * vertical_total);
    // not programmed yet
    return hz >= 40 && hz <= 120 ? 1000 / hz : 1000 / 70;
};

VGAScreen.prototype.on_vblank = function()
{
    this.update_vertical_retrace();
};

VGAScreen.prototype.render = function()
{
    if(this.graphical_mode && this.image_data)
    {
        this.screen_fill_buffer();
    }
};

VGAScreen.prototype.invalidate = function()
{
    this.complete_redraw();
};

VGAScreen.prototype.get_state = function()
{
    var state = [];

    state[0] = this.vga_memory_size;
    state[1] = this.cursor_address;
    state[2] = this.cursor_scanline_start;
    state[3] = this.cursor_scanline_end;
    state[4] = this.max_cols;
    state[5] = this.max_rows;
    state[6] = this.vga_memory.slice();
    state[7] = this.dac_state;
    state[8] = this.start_address;
    state[9] = this.graphical_mode;
    state[10] = this.vga256_palette.slice();
    state[11] = this.latch_dword;
    state[12] = this.color_compare;
    state[13] = this.color_dont_care;
    state[14] = this.miscellaneous_graphics_register;
    state[15] = this.svga_width;
    state[16] = this.svga_height;
    state[17] = this.crtc_mode;
    state[18] = this.svga_enabled;
    state[19] = this.svga_bpp;
    state[20] = this.svga_bank_offset;
    state[21] = this.svga_offset;
    state[22] = this.index_crtc;
    state[23] = this.dac_color_index_write;
    state[24] = this.dac_color_index_read;
    state[25] = this.dac_map.slice();
    state[26] = this.sequencer_index;
    state[27] = this.plane_write_bm;
    state[28] = this.sequencer_memory_mode;
    state[29] = this.graphics_index;
    state[30] = this.plane_read;
    state[31] = this.planar_mode;
    state[32] = this.planar_rotate_reg;
    state[33] = this.planar_bitmap;
    state[34] = this.max_scan_line;
    state[35] = this.miscellaneous_output_register;
    state[36] = this.port_3DA_value;
    state[37] = this.dispi_index;
    state[38] = this.dispi_enable_value;
    state[39] = this.svga_memory;
    // this.graphical_mode_is_linear
    state[41] = this.attribute_controller_index;
    state[42] = this.offset_register;
    state[43] = this.planar_setreset;
    state[44] = this.planar_setreset_enable;
    state[45] = this.start_address_latched;
    state[46] = this.crtc.slice();
    state[47] = this.horizontal_display_enable_end;
    state[48] = this.horizontal_blank_start;
    state[49] = this.vertical_display_enable_end;
    state[50] = this.vertical_blank_start;
    state[51] = this.underline_location_register;
    state[52] = this.preset_row_scan;
    state[53] = this.offset_register;
    state[54] = this.palette_source;
    state[55] = this.attribute_mode;
    state[56] = this.color_plane_enable;
    state[57] = this.horizontal_panning;
    state[58] = this.color_select;
    state[59] = this.clocking_mode;
    state[60] = this.line_compare;
    state[61] = this.pixel_buffer.slice();
    state[62] = this.dac_mask;
    state[63] = this.character_map_select;
    state[64] = this.font_page_ab_enabled;
    state[65] = this.lfb_address;

    return state;
};

/**
 * Decode the linear frame buffer at `base`, where the guest put BAR0 (the
 * core leaves it unmapped over RAM or below 1 MiB: a cleared BAR)
 * @param {number} base
 */
VGAScreen.prototype.move_lfb = function(base)
{
    this.lfb_address = base >>> 0;
    this.cpu.svga_move_lfb(this.lfb_address);
};

VGAScreen.prototype.set_state = function(state)
{
    this.vga_memory_size = state[0];
    this.cursor_address = state[1];
    this.cursor_scanline_start = state[2];
    this.cursor_scanline_end = state[3];
    this.max_cols = state[4];
    this.max_rows = state[5];
    state[6] && this.vga_memory.set(state[6]);
    this.dac_state = state[7];
    this.start_address = state[8];
    this.graphical_mode = state[9];
    this.vga256_palette = state[10];
    this.latch_dword = state[11];
    this.color_compare = state[12];
    this.color_dont_care = state[13];
    this.miscellaneous_graphics_register = state[14];
    this.svga_width = state[15];
    this.svga_height = state[16];
    this.crtc_mode = state[17];
    this.svga_enabled = state[18];
    this.svga_bpp = state[19];
    this.svga_bank_offset = state[20];
    this.svga_offset = state[21];
    this.index_crtc = state[22];
    this.dac_color_index_write = state[23];
    this.dac_color_index_read = state[24];
    this.dac_map = state[25];
    this.sequencer_index = state[26];
    this.plane_write_bm = state[27];
    this.sequencer_memory_mode = state[28];
    this.graphics_index = state[29];
    this.plane_read = state[30];
    this.planar_mode = state[31];
    this.planar_rotate_reg = state[32];
    this.planar_bitmap = state[33];
    this.max_scan_line = state[34];
    this.miscellaneous_output_register = state[35];
    this.port_3DA_value = state[36];
    this.dispi_index = state[37];
    this.dispi_enable_value = state[38];
    this.svga_memory.set(state[39]);
    // state[40];
    this.attribute_controller_index = state[41];
    this.offset_register = state[42];
    this.planar_setreset = state[43];
    this.planar_setreset_enable = state[44];
    this.start_address_latched = state[45];
    this.crtc.set(state[46]);
    this.horizontal_display_enable_end = state[47];
    this.horizontal_blank_start = state[48];
    this.vertical_display_enable_end = state[49];
    this.vertical_blank_start = state[50];
    this.underline_location_register = state[51];
    this.preset_row_scan = state[52];
    this.offset_register = state[53];
    this.palette_source = state[54];
    this.attribute_mode = state[55];
    this.color_plane_enable = state[56];
    this.horizontal_panning = state[57];
    this.color_select = state[58];
    this.clocking_mode = state[59];
    this.line_compare = state[60];
    state[61] && this.pixel_buffer.set(state[61]);
    this.dac_mask = state[62] === undefined ? 0xFF : state[62];
    this.character_map_select = state[63] === undefined ? 0 : state[63];
    this.font_page_ab_enabled = state[64] === undefined ? 0 : state[64];
    this.move_lfb(state[65] === undefined ? VGA_LFB_ADDRESS : state[65]);

    this.redisplay();
};

/**
 * Send the whole screen to the sink again: after a restore, or when an adapter's own mode ends
 */
VGAScreen.prototype.redisplay = function()
{
    this.screen.set_mode(this.graphical_mode);

    // Ensure set_size_graphical/set_size_graphical_text will update
    this.screen_width = 0;
    this.screen_height = 0;

    if(this.graphical_mode)
    {
        if(this.svga_enabled)
        {
            this.set_size_graphical(this.svga_width, this.svga_height, this.svga_width, this.svga_height, this.svga_bpp);
            this.update_layers();
        }
        else
        {
            this.update_vga_size();
            this.update_layers();
            this.complete_replot();
        }
    }
    else
    {
        this.screen.clear_text_state();
        this.set_font_bitmap(true);
        this.set_size_text(this.max_cols, this.max_rows);
        this.set_font_page();
        this.update_cursor_scanline();
        this.update_cursor();
    }
    this.complete_redraw();
};

// (the window's reads and writes are the core's, src/rust/cpu/vga_legacy.rs: the core answers them itself except
// for the parallel vCPU workers' accesses, which reach these handlers through the main thread)
VGAScreen.prototype.vga_memory_read = function(addr)
{
    return this.cpu.vga_host_read8(addr);
};

VGAScreen.prototype.vga_memory_write = function(addr, value)
{
    this.cpu.vga_host_write8(addr, value);
};

VGAScreen.prototype.text_mode_redraw = function()
{
    this.put_text_cells(this.cpu.vga_text_cells(1, 0));
};

/**
 * The text cells the core listed (src/rust/cpu/vga_legacy.rs vga_text_cells) to the screen
 * @param {number} count
 */
VGAScreen.prototype.put_text_cells = function(count)
{
    if(!count) return;
    // (a copy: a listener could grow the module's memory)
    const cells = new Int32Array(this.cpu.wasm_memory.buffer, this.cpu.vga_text_cells_addr() >>> 0, 6 * count).slice();
    const FLAG_BLINKING = DISPLAY_FLAG_BLINKING;
    const FLAG_FONT_PAGE_B = DISPLAY_FLAG_FONT_PAGE_B;
    for(let i = 0; i < 6 * count; i += 6)
    {
        const row = cells[i], col = cells[i + 1], chr = cells[i + 2], flags = cells[i + 3];
        this.bus.send("screen-put-char", [row, col, chr]);
        this.screen.put_char(row, col, chr,
            (flags & 1 ? FLAG_BLINKING : 0) | (flags & 2 ? FLAG_FONT_PAGE_B : 0), cells[i + 4], cells[i + 5]);
    }
};

/**
 * The core's answer of vga_update_size, vga_cursor, vga_cursor_scanline, vga_font, vga_font_page
 * @return {Int32Array}
 */
VGAScreen.prototype.core_answer = function()
{
    return new Int32Array(this.cpu.wasm_memory.buffer, (this.cpu.get_svga_addr() >>> 0) + 4 * VGA_SVGA_SIZE, 6);
};
VGAScreen.prototype.vga_memory_write_text_mode = function(addr, value)
{
    this.vga_memory[addr] = value;
    this.text_cell_update(addr);
};

/**
 * What the core's writes to the legacy window marked since the last call: text cells to draw again, a range of
 * graphics addresses to plot again. After each slice of the main loop.
 */
VGAScreen.prototype.sync_from_core = function()
{
    // what the core's answers to the register ports asked for
    const regs = new Int32Array(this.cpu.wasm_memory.buffer, this.regs_base, VGA_REG_EVENTS + 1);
    const events = regs[VGA_REG_EVENTS];
    if(events)
    {
        regs[VGA_REG_EVENTS] = 0;
        // (the register writes are the core's, src/rust/cpu/vga_legacy.rs: here what the display follows, in the
        // order the handlers here did it)
        if(events & VGA_EVENT_MODE) this.screen.set_mode(!!this.graphical_mode);
        if(events & VGA_EVENT_SVGA_SIZE)
        {
            this.set_size_graphical(this.svga_width, this.svga_height, this.svga_width, this.svga_height, this.svga_bpp);
        }
        if(events & VGA_EVENT_SIZE) this.update_vga_size();
        if(events & VGA_EVENT_LAYERS) this.update_layers();
        if(events & VGA_EVENT_REPLOT) this.complete_replot();
        else if(events & VGA_EVENT_REDRAW) this.complete_redraw();
        if(events & VGA_EVENT_CURSOR) this.update_cursor();
        if(events & VGA_EVENT_CURSOR_SCANLINE) this.update_cursor_scanline();
        if(events & VGA_EVENT_FONT_PLANE) this.set_font_bitmap(true);
        else if(events & VGA_EVENT_FONT) this.set_font_bitmap(false);
        if(events & VGA_EVENT_FONT_PAGE) this.set_font_page();
    }

    const fields = new Int32Array(this.cpu.wasm_memory.buffer, this.core_base, 17);
    // the text cells written (the core lists them, src/rust/cpu/vga_legacy.rs vga_text_cells)
    if(fields[VGA_CORE_TEXT_DIRTY])
    {
        this.put_text_cells(this.cpu.vga_text_cells(0, 0));
    }
    const min = fields[VGA_CORE_DIRTY_MIN], max = fields[VGA_CORE_DIRTY_MAX];
    if(max >= min)
    {
        fields[VGA_CORE_DIRTY_MIN] = 0x7FFFFFFF;
        fields[VGA_CORE_DIRTY_MAX] = -1;
        if((this.crtc_mode & 3) === 3)
        {
            // (one pixel range: without substituted address bits the address order is the pixel order)
            this.partial_replot(this.cpu.vga_addr_to_pixel(min), this.cpu.vga_addr_to_pixel(max) + 7);
        }
        else
        {
            this.partial_replot(0, VGA_PIXEL_BUFFER_SIZE);
        }
    }
};

/**
 * Draws the text cell of plane 0's address addr (the character at the even byte, its colour at the odd one)
 * @param {number} addr
 */
VGAScreen.prototype.text_cell_update = function(addr)
{
    this.put_text_cells(this.cpu.vga_text_cells(2, addr));
};
VGAScreen.prototype.update_cursor = function()
{
    this.cpu.vga_cursor();
    const answer = this.core_answer();
    // (may be off screen)
    this.screen.update_cursor(answer[0], answer[1]);
};
VGAScreen.prototype.complete_redraw = function()
{
    dbg_log("complete redraw", LOG_VGA);

    if(this.graphical_mode)
    {
        if(this.svga_enabled)
        {
            this.cpu.svga_mark_dirty();
        }
        else
        {
            this.diff_addr_min = 0;
            this.diff_addr_max = VGA_PIXEL_BUFFER_SIZE;
        }
    }
    else
    {
        this.text_mode_redraw();
    }
};

VGAScreen.prototype.complete_replot = function()
{
    dbg_log("complete replot", LOG_VGA);

    if(!this.graphical_mode || this.svga_enabled)
    {
        return;
    }

    this.diff_plot_min = 0;
    this.diff_plot_max = VGA_PIXEL_BUFFER_SIZE;

    this.complete_redraw();
};

VGAScreen.prototype.partial_redraw = function(min, max)
{
    if(min < this.diff_addr_min) this.diff_addr_min = min;
    if(max > this.diff_addr_max) this.diff_addr_max = max;
};

VGAScreen.prototype.partial_replot = function(min, max)
{
    if(min < this.diff_plot_min) this.diff_plot_min = min;
    if(max > this.diff_plot_max) this.diff_plot_max = max;

    this.partial_redraw(min, max);
};

VGAScreen.prototype.reset_diffs = function()
{
    this.diff_addr_min = this.vga_memory_size;
    this.diff_addr_max = 0;
    this.diff_plot_min = this.vga_memory_size;
    this.diff_plot_max = 0;
};

VGAScreen.prototype.destroy = function()
{

};

/**
 * @param {number} cols_count
 * @param {number} rows_count
 */
VGAScreen.prototype.set_size_text = function(cols_count, rows_count)
{
    dbg_assert(!this.graphical_mode);
    this.max_cols = cols_count;
    this.max_rows = rows_count;

    this.screen.set_size_text(cols_count, rows_count);
    this.bus.send("screen-set-size", [cols_count, rows_count, 0]);
};

VGAScreen.prototype.set_size_graphical = function(width, height, virtual_width, virtual_height, bpp)
{
    dbg_assert(this.graphical_mode);

    virtual_width = Math.max(virtual_width, 1);
    virtual_height = Math.max(virtual_height, 1);

    const needs_update =
        this.screen_width !== width ||
        this.screen_height !== height ||
        this.virtual_width !== virtual_width ||
        this.virtual_height !== virtual_height;

    if(needs_update)
    {
        this.screen_width = width;
        this.screen_height = height;
        this.virtual_width = virtual_width;
        this.virtual_height = virtual_height;

        if(typeof ImageData !== "undefined")
        {
            const size = virtual_width * virtual_height;
            const offset = this.cpu.svga_allocate_dest_buffer(size) >>> 0;

            this.dest_buffet_offset = offset;
            this.image_data = this.make_image_data(offset, size, virtual_width, virtual_height);

            this.cpu.svga_mark_dirty();
        }
        else
        {
            // TODO: nodejs
        }

        this.screen.set_size_graphical(width, height, virtual_width, virtual_height);
        this.bus.send("screen-set-size", [width, height, bpp]);
    }
};

VGAScreen.prototype.update_vga_size = function()
{
    // (the size from the registers is the core's: src/rust/cpu/vga_legacy.rs vga_update_size)
    const kind = this.cpu.vga_update_size();
    if(!kind) return;
    const size = this.core_answer();
    if(kind === 1)
    {
        this.set_size_text(size[0], size[1]);
    }
    else
    {
        this.set_size_graphical(size[0], size[1], size[2], size[3], size[4]);
        this.update_vertical_retrace();
        this.update_layers();
    }
};

VGAScreen.prototype.update_layers = function()
{
    if(!this.graphical_mode)
    {
        this.text_mode_redraw();
    }

    // (the layers from the registers are the core's: src/rust/cpu/vga_legacy.rs vga_update_layers)
    const count = this.cpu.vga_update_layers();
    if(count === -2)
    {
        // no size yet
        return;
    }
    this.layers = [];
    if(count === -3)
    {
        // palette source off or the screen disabled: nothing drawn
        this.screen.clear_screen();
        return;
    }
    if(count < 0)
    {
        return;
    }
    const numbers = new Int32Array(this.cpu.wasm_memory.buffer, this.cpu.vga_layers_addr() >>> 0, 5 * count);
    for(let i = 0; i < 5 * count; i += 5)
    {
        this.layers.push({
            image_data: this.image_data,
            screen_x: numbers[i],
            screen_y: numbers[i + 1],
            buffer_x: 0,
            buffer_y: numbers[i + 2],
            buffer_width: numbers[i + 3],
            buffer_height: numbers[i + 4],
        });
    }
};

VGAScreen.prototype.update_vertical_retrace = function()
{
    // (the status bit and the latched start address: the core's)
    if(this.cpu.vga_vertical_retrace())
    {
        this.update_layers();
    }
};

VGAScreen.prototype.update_cursor_scanline = function()
{
    this.cpu.vga_cursor_scanline();
    const answer = this.core_answer();
    this.screen.update_cursor_scanline(answer[0], answer[1], !!answer[2]);
};
/**
 * Attribute controller register / index write
 * @see {@link http://www.osdever.net/FreeVGA/vga/attrreg.htm}
 * @see {@link http://www.mcamafia.de/pdf/ibm_vgaxga_trm2.pdf} page 89
 * @see {@link https://01.org/sites/default/files/documentation/intel-gfx-prm-osrc-hsw-display_0.pdf} page 48
 */
VGAScreen.prototype.port3C0_write = function(value)
{
    if(this.attribute_controller_index === -1)
    {
        dbg_log("attribute controller index register: " + h(value), LOG_VGA);
        this.attribute_controller_index = value & 0x1F;
        dbg_log("attribute actual index: " + h(this.attribute_controller_index), LOG_VGA);

        if(this.palette_source !== (value & 0x20))
        {
            // A method of blanking the screen.
            // See http://www.phatcode.net/res/224/files/html/ch29/29-05.html#Heading6
            this.palette_source = value & 0x20;
            this.update_layers();
        }
    }
    else
    {
        if(this.attribute_controller_index < 0x10)
        {
            dbg_log("internal palette: " + h(this.attribute_controller_index) + " -> " + h(value), LOG_VGA);
            this.dac_map[this.attribute_controller_index] = value;

            if(!(this.attribute_mode & 0x40))
            {
                this.complete_redraw();
            }
        }
        else
        switch(this.attribute_controller_index)
        {
            case 0x10:
                dbg_log("3C0 / attribute mode control: " + h(value), LOG_VGA);
                if(this.attribute_mode !== value)
                {
                    var previous_mode = this.attribute_mode;
                    this.attribute_mode = value;

                    if(this.svga_enabled && !(this.dispi_enable_value & 1))
                    {
                        // Commit the deferred VBE disable (see port1CF_write case 4)
                        this.svga_enabled = false;
                        this.svga_bank_offset = 0;
                    }

                    const is_graphical = (value & 0x1) !== 0;
                    if(!this.svga_enabled && this.graphical_mode !== is_graphical)
                    {
                        this.graphical_mode = is_graphical;
                        this.screen.set_mode(this.graphical_mode);
                    }

                    if((previous_mode ^ value) & 0x40)
                    {
                        // PEL width changed. Pixel Buffer now invalidated
                        this.complete_replot();
                    }

                    this.update_vga_size();

                    // Data stored in image buffer are invalidated
                    this.complete_redraw();

                    this.set_font_bitmap(false);
                }
                break;
            case 0x12:
                dbg_log("3C0 / color plane enable: " + h(value), LOG_VGA);
                if(this.color_plane_enable !== value)
                {
                    this.color_plane_enable = value;

                    // Data stored in image buffer are invalidated
                    this.complete_redraw();
                }
                break;
            case 0x13:
                dbg_log("3C0 / horizontal panning: " + h(value), LOG_VGA);
                if(this.horizontal_panning !== value)
                {
                    this.horizontal_panning = value & 0xF;
                    this.update_layers();
                }
                break;
            case 0x14:
                dbg_log("3C0 / color select: " + h(value), LOG_VGA);
                if(this.color_select !== value)
                {
                    this.color_select = value;

                    // Data stored in image buffer are invalidated
                    this.complete_redraw();
                }
                break;
            default:
                dbg_log("3C0 / attribute controller write " + h(this.attribute_controller_index) + ": " + h(value), LOG_VGA);
        }

        this.attribute_controller_index = -1;
    }
};

VGAScreen.prototype.port3C0_read = function()
{
    dbg_log("3C0 read", LOG_VGA);
    return (this.attribute_controller_index | this.palette_source) & 0xFF;
};

VGAScreen.prototype.port3C0_read16 = function()
{
    dbg_log("3C0 read16", LOG_VGA);
    return this.port3C0_read() | this.port3C1_read() << 8 & 0xFF00;
};

VGAScreen.prototype.port3C1_read = function()
{
    if(this.attribute_controller_index < 0x10)
    {
        dbg_log("3C1 / internal palette read: " + h(this.attribute_controller_index) +
            " -> " + h(this.dac_map[this.attribute_controller_index]), LOG_VGA);
        return this.dac_map[this.attribute_controller_index] & 0xFF;
    }

    switch(this.attribute_controller_index)
    {
        case 0x10:
            dbg_log("3C1 / attribute mode read: " + h(this.attribute_mode), LOG_VGA);
            return this.attribute_mode;
        case 0x12:
            dbg_log("3C1 / color plane enable read: " + h(this.color_plane_enable), LOG_VGA);
            return this.color_plane_enable;
        case 0x13:
            dbg_log("3C1 / horizontal panning read: " + h(this.horizontal_panning), LOG_VGA);
            return this.horizontal_panning;
        case 0x14:
            dbg_log("3C1 / color select read: " + h(this.color_select), LOG_VGA);
            return this.color_select;
        default:
            dbg_log("3C1 / attribute controller read " + h(this.attribute_controller_index), LOG_VGA);
    }
    return 0xFF;

};

VGAScreen.prototype.port3C2_write = function(value)
{
    dbg_log("3C2 / miscellaneous output register = " + h(value), LOG_VGA);
    this.miscellaneous_output_register = value;
};

VGAScreen.prototype.port3C4_write = function(value)
{
    this.sequencer_index = value;
};

VGAScreen.prototype.port3C4_read = function()
{
    return this.sequencer_index;
};

/**
 * Sequencer register writes
 * @see {@link http://www.osdever.net/FreeVGA/vga/seqreg.htm}
 * @see {@link http://www.mcamafia.de/pdf/ibm_vgaxga_trm2.pdf} page 47
 * @see {@link https://01.org/sites/default/files/documentation/intel-gfx-prm-osrc-hsw-display_0.pdf} page 19
 */
VGAScreen.prototype.port3C5_write = function(value)
{
    switch(this.sequencer_index)
    {
        case 0x01:
            dbg_log("clocking mode: " + h(value), LOG_VGA);
            var previous_clocking_mode = this.clocking_mode;
            this.clocking_mode = value;
            if((previous_clocking_mode ^ value) & 0x20)
            {
                // Screen disable bit modified
                this.update_layers();
            }
            this.set_font_bitmap(false);
            break;
        case 0x02:
            dbg_log("plane write mask: " + h(value), LOG_VGA);
            var previous_plane_write_bm = this.plane_write_bm;
            this.plane_write_bm = value;
            if(!this.graphical_mode && previous_plane_write_bm & 0x4 && !(this.plane_write_bm & 0x4))
            {
                // End of font plane 2 write access
                this.set_font_bitmap(true);
            }
            break;
        case 0x03:
            dbg_log("character map select: " + h(value), LOG_VGA);
            var previous_character_map_select = this.character_map_select;
            this.character_map_select = value;
            if(!this.graphical_mode && previous_character_map_select !== value)
            {
                this.set_font_page();
            }
            break;
        case 0x04:
            dbg_log("sequencer memory mode: " + h(value), LOG_VGA);
            this.sequencer_memory_mode = value;
            break;
        default:
            dbg_log("3C5 / sequencer write " + h(this.sequencer_index) + ": " + h(value), LOG_VGA);
    }
};

VGAScreen.prototype.port3C5_read = function()
{
    dbg_log("3C5 / sequencer read " + h(this.sequencer_index), LOG_VGA);

    switch(this.sequencer_index)
    {
        case 0x01:
            return this.clocking_mode;
        case 0x02:
            return this.plane_write_bm;
        case 0x03:
            return this.character_map_select;
        case 0x04:
            return this.sequencer_memory_mode;
        case 0x06:
            return 0x12;
        default:
    }
    return 0;
};

VGAScreen.prototype.port3C6_write = function(data)
{
    if(this.dac_mask !== data)
    {
        this.dac_mask = data;
        this.complete_redraw();
    }
};

VGAScreen.prototype.port3C6_read = function()
{
    return this.dac_mask;
};

VGAScreen.prototype.port3C7_write = function(index)
{
    // index for reading the DAC
    dbg_log("3C7 write: " + h(index), LOG_VGA);
    this.dac_color_index_read = index * 3;
    this.dac_state &= 0x0;
};

VGAScreen.prototype.port3C7_read = function()
{
    // prepared to accept reads or writes
    return this.dac_state;
};

VGAScreen.prototype.port3C8_write = function(index)
{
    this.dac_color_index_write = (index & 0xFF) * 3;
    this.dac_state |= 0x3;
};

VGAScreen.prototype.port3C8_write16 = function(data)
{
    this.port3C8_write(data & 0xFF);
    this.port3C9_write(data >> 8 & 0xFF);
};

VGAScreen.prototype.port3C8_read = function()
{
    return this.dac_color_index_write / 3 & 0xFF;
};

/**
 * DAC color palette register writes
 * @see {@link http://www.osdever.net/FreeVGA/vga/colorreg.htm}
 * @see {@link http://www.mcamafia.de/pdf/ibm_vgaxga_trm2.pdf} page 104
 * @see {@link https://01.org/sites/default/files/documentation/intel-gfx-prm-osrc-hsw-display_0.pdf} page 57
 */
VGAScreen.prototype.port3C9_write = function(color_byte)
{
    var index = this.dac_color_index_write / 3 & 0xFF,
        offset = this.dac_color_index_write % 3,
        color = this.vga256_palette[index];

    if((this.dispi_enable_value & 0x20) === 0)
    {
        color_byte &= 0x3F;
        const b = color_byte & 1;
        color_byte = color_byte << 2 | b << 1 | b;
    }

    if(offset === 0)
    {
        color = color & ~0xFF0000 | color_byte << 16;
    }
    else if(offset === 1)
    {
        color = color & ~0xFF00 | color_byte << 8;
    }
    else
    {
        color = color & ~0xFF | color_byte;
        dbg_log("dac set color, index=" + h(index) + " value=" + h(color), LOG_VGA);
    }

    if(this.vga256_palette[index] !== color)
    {
        this.vga256_palette[index] = color;
        this.complete_redraw();
    }
    this.dac_color_index_write = (this.dac_color_index_write + 1) % (256 * 3);
};

VGAScreen.prototype.port3C9_read = function()
{
    dbg_log("3C9 read", LOG_VGA);

    var index = this.dac_color_index_read / 3 & 0xFF;
    var offset = this.dac_color_index_read % 3;
    var color = this.vga256_palette[index];
    var color8 = color >> (2 - offset) * 8 & 0xFF;

    this.dac_color_index_read = (this.dac_color_index_read + 1) % (256 * 3);

    if(this.dispi_enable_value & 0x20)
    {
        return color8;
    }
    else
    {
        return color8 >> 2;
    }
};

VGAScreen.prototype.port3CC_read = function()
{
    dbg_log("3CC read", LOG_VGA);
    return this.miscellaneous_output_register;
};

VGAScreen.prototype.port3CE_write = function(value)
{
    this.graphics_index = value;
};

VGAScreen.prototype.port3CE_read = function()
{
    return this.graphics_index;
};

/**
 * Graphics controller register writes
 * @see {@link http://www.osdever.net/FreeVGA/vga/graphreg.htm}
 * @see {@link http://www.mcamafia.de/pdf/ibm_vgaxga_trm2.pdf} page 78
 * @see {@link https://01.org/sites/default/files/documentation/intel-gfx-prm-osrc-hsw-display_0.pdf} page 29
 */
VGAScreen.prototype.port3CF_write = function(value)
{
    switch(this.graphics_index)
    {
        case 0:
            this.planar_setreset = value;
            dbg_log("plane set/reset: " + h(value), LOG_VGA);
            break;
        case 1:
            this.planar_setreset_enable = value;
            dbg_log("plane set/reset enable: " + h(value), LOG_VGA);
            break;
        case 2:
            this.color_compare = value;
            dbg_log("color compare: " + h(value), LOG_VGA);
            break;
        case 3:
            this.planar_rotate_reg = value;
            dbg_log("plane rotate: " + h(value), LOG_VGA);
            break;
        case 4:
            this.plane_read = value;
            dbg_log("plane read: " + h(value), LOG_VGA);
            break;
        case 5:
            var previous_planar_mode = this.planar_mode;
            this.planar_mode = value;
            dbg_log("planar mode: " + h(value), LOG_VGA);
            if((previous_planar_mode ^ value) & 0x60)
            {
                // Shift mode modified. Pixel buffer invalidated
                this.complete_replot();
            }
            break;
        case 6:
            dbg_log("miscellaneous graphics register: " + h(value), LOG_VGA);
            if(this.miscellaneous_graphics_register !== value)
            {
                this.miscellaneous_graphics_register = value;
                this.update_vga_size();
            }
            break;
        case 7:
            this.color_dont_care = value;
            dbg_log("color don't care: " + h(value), LOG_VGA);
            break;
        case 8:
            this.planar_bitmap = value;
            dbg_log("planar bitmap: " + h(value), LOG_VGA);
            break;
        default:
            dbg_log("3CF / graphics write " + h(this.graphics_index) + ": " + h(value), LOG_VGA);
    }
};

VGAScreen.prototype.port3CF_read = function()
{
    dbg_log("3CF / graphics read " + h(this.graphics_index), LOG_VGA);

    switch(this.graphics_index)
    {
        case 0:
            return this.planar_setreset;
        case 1:
            return this.planar_setreset_enable;
        case 2:
            return this.color_compare;
        case 3:
            return this.planar_rotate_reg;
        case 4:
            return this.plane_read;
        case 5:
            return this.planar_mode;
        case 6:
            return this.miscellaneous_graphics_register;
        case 7:
            return this.color_dont_care;
        case 8:
            return this.planar_bitmap;
        default:
    }
    return 0;
};

VGAScreen.prototype.port3D4_write = function(register)
{
    dbg_log("3D4 / crtc index: " + register, LOG_VGA);
    this.index_crtc = register;
};

VGAScreen.prototype.port3D4_write16 = function(register)
{
    this.port3D4_write(register & 0xFF);
    this.port3D5_write(register >> 8 & 0xFF);
};

VGAScreen.prototype.port3D4_read = function()
{
    dbg_log("3D4 read / crtc index: " + this.index_crtc, LOG_VGA);
    return this.index_crtc;
};

/**
 * CRT controller register writes
 * @see {@link http://www.osdever.net/FreeVGA/vga/crtcreg.htm}
 * @see {@link http://www.mcamafia.de/pdf/ibm_vgaxga_trm2.pdf} page 55
 * @see {@link https://01.org/sites/default/files/documentation/intel-gfx-prm-osrc-hsw-display_0.pdf} page 63
 */
VGAScreen.prototype.port3D5_write = function(value)
{
    switch(this.index_crtc)
    {
        case 0x1:
            dbg_log("3D5 / hdisp enable end write: " + h(value), LOG_VGA);
            if(this.horizontal_display_enable_end !== value)
            {
                this.horizontal_display_enable_end = value;
                this.update_vga_size();
            }
            break;
        case 0x2:
            if(this.horizontal_blank_start !== value)
            {
                this.horizontal_blank_start = value;
                this.update_vga_size();
            }
            break;
        case 0x7:
            dbg_log("3D5 / overflow register write: " + h(value), LOG_VGA);
            var previous_vertical_display_enable_end = this.vertical_display_enable_end;
            this.vertical_display_enable_end &= 0xFF;
            this.vertical_display_enable_end |= (value << 3 & 0x200) | (value << 7 & 0x100);
            if(previous_vertical_display_enable_end !== this.vertical_display_enable_end)
            {
                this.update_vga_size();
            }
            this.line_compare = (this.line_compare & 0x2FF) | (value << 4 & 0x100);

            var previous_vertical_blank_start = this.vertical_blank_start;
            this.vertical_blank_start = (this.vertical_blank_start & 0x2FF) | (value << 5 & 0x100);
            if(previous_vertical_blank_start !== this.vertical_blank_start)
            {
                this.update_vga_size();
            }
            this.update_layers();
            break;
        case 0x8:
            dbg_log("3D5 / preset row scan write: " + h(value), LOG_VGA);
            this.preset_row_scan = value;
            this.update_layers();
            break;
        case 0x9:
            dbg_log("3D5 / max scan line write: " + h(value), LOG_VGA);
            var previous_max_scan_line = this.max_scan_line;
            this.max_scan_line = value;
            this.line_compare = (this.line_compare & 0x1FF) | (value << 3 & 0x200);

            var previous_vertical_blank_start = this.vertical_blank_start;
            this.vertical_blank_start = (this.vertical_blank_start & 0x1FF) | (value << 4 & 0x200);
            if(((previous_max_scan_line ^ this.max_scan_line) & 0x9F) || previous_vertical_blank_start !== this.vertical_blank_start)
            {
                this.update_vga_size();
            }

            this.update_cursor_scanline();
            this.update_layers();

            this.set_font_bitmap(false);
            break;
        case 0xA:
            dbg_log("3D5 / cursor scanline start write: " + h(value), LOG_VGA);
            this.cursor_scanline_start = value;
            this.update_cursor_scanline();
            break;
        case 0xB:
            dbg_log("3D5 / cursor scanline end write: " + h(value), LOG_VGA);
            this.cursor_scanline_end = value;
            this.update_cursor_scanline();
            break;
        case 0xC:
            if((this.start_address >> 8 & 0xFF) !== value)
            {
                this.start_address = this.start_address & 0xff | value << 8;
                this.update_layers();
                if(~this.crtc_mode &  0x3)
                {
                    // Address substitution implementation depends on the
                    // starting row and column, so the pixel buffer is invalidated.
                    this.complete_replot();
                }
            }
            dbg_log("3D5 / start addr hi write: " + h(value) + " -> " + h(this.start_address, 4), LOG_VGA);
            break;
        case 0xD:
            if((this.start_address & 0xFF) !== value)
            {
                this.start_address = this.start_address & 0xff00 | value;
                this.update_layers();
                if(~this.crtc_mode &  0x3)
                {
                    // Address substitution implementation depends on the
                    // starting row and column, so the pixel buffer is invalidated.
                    this.complete_replot();
                }
            }
            dbg_log("3D5 / start addr lo write: " + h(value) + " -> " + h(this.start_address, 4), LOG_VGA);
            break;
        case 0xE:
            dbg_log("3D5 / cursor address hi write: " + h(value), LOG_VGA);
            this.cursor_address = this.cursor_address & 0xFF | value << 8;
            this.update_cursor();
            break;
        case 0xF:
            dbg_log("3D5 / cursor address lo write: " + h(value), LOG_VGA);
            this.cursor_address = this.cursor_address & 0xFF00 | value;
            this.update_cursor();
            break;
        case 0x12:
            dbg_log("3D5 / vdisp enable end write: " + h(value), LOG_VGA);
            if((this.vertical_display_enable_end & 0xFF) !== value)
            {
                this.vertical_display_enable_end = (this.vertical_display_enable_end & 0x300) | value;
                this.update_vga_size();
            }
            break;
        case 0x13:
            dbg_log("3D5 / offset register write: " + h(value), LOG_VGA);
            if(this.offset_register !== value)
            {
                this.offset_register = value;
                this.update_vga_size();

                if(~this.crtc_mode & 0x3)
                {
                    // Address substitution implementation depends on the
                    // virtual width, so the pixel buffer is invalidated.
                    this.complete_replot();
                }
            }
            break;
        case 0x14:
            dbg_log("3D5 / underline location write: " + h(value), LOG_VGA);
            if(this.underline_location_register !== value)
            {
                var previous_underline = this.underline_location_register;

                this.underline_location_register = value;
                this.update_vga_size();

                if((previous_underline ^ value) & 0x40)
                {
                    // Doubleword addressing changed. Pixel buffer invalidated.
                    this.complete_replot();
                }
            }
            break;
        case 0x15:
            dbg_log("3D5 / vertical blank start write: " + h(value), LOG_VGA);
            if((this.vertical_blank_start & 0xFF) !== value)
            {
                this.vertical_blank_start = (this.vertical_blank_start & 0x300) | value;
                this.update_vga_size();
            }
            break;
        case 0x17:
            dbg_log("3D5 / crtc mode write: " + h(value), LOG_VGA);
            if(this.crtc_mode !== value)
            {
                var previous_mode = this.crtc_mode;

                this.crtc_mode = value;
                this.update_vga_size();

                if((previous_mode ^ value) & 0x43)
                {
                    // Word/byte addressing changed or address substitution changed.
                    // Pixel buffer invalidated.
                    this.complete_replot();
                }
            }
            break;
        case 0x18:
            dbg_log("3D5 / line compare write: " + h(value), LOG_VGA);
            this.line_compare = (this.line_compare & 0x300) | value;
            this.update_layers();
            break;
        default:
            if(this.index_crtc < this.crtc.length)
            {
                this.crtc[this.index_crtc] = value;
            }
            dbg_log("3D5 / CRTC write " + h(this.index_crtc) + ": " + h(value), LOG_VGA);
    }

};

VGAScreen.prototype.port3D5_write16 = function(register)
{
    dbg_log("16-bit write to 3D5: " + h(register, 4), LOG_VGA);
    this.port3D5_write(register & 0xFF);
};

VGAScreen.prototype.port3D5_read = function()
{
    dbg_log("3D5 read " + h(this.index_crtc), LOG_VGA);

    switch(this.index_crtc)
    {
        case 0x1:
            return this.horizontal_display_enable_end;
        case 0x2:
            return this.horizontal_blank_start;
        case 0x7:
            return (this.vertical_display_enable_end >> 7 & 0x2) |
                (this.vertical_blank_start >> 5 & 0x8) |
                (this.line_compare >> 4 & 0x10) |
                (this.vertical_display_enable_end >> 3 & 0x40);
        case 0x8:
            return this.preset_row_scan;
        case 0x9:
            return this.max_scan_line;
        case 0xA:
            return this.cursor_scanline_start;
        case 0xB:
            return this.cursor_scanline_end;
        case 0xC:
            return this.start_address & 0xFF;
        case 0xD:
            return this.start_address >> 8;
        case 0xE:
            return this.cursor_address >> 8;
        case 0xF:
            return this.cursor_address & 0xFF;
        case 0x12:
            return this.vertical_display_enable_end & 0xFF;
        case 0x13:
            return this.offset_register;
        case 0x14:
            return this.underline_location_register;
        case 0x15:
            return this.vertical_blank_start & 0xFF;
        case 0x17:
            return this.crtc_mode;
        case 0x18:
            return this.line_compare & 0xFF;
    }

    if(this.index_crtc < this.crtc.length)
    {
        return this.crtc[this.index_crtc];
    }
    else
    {
        return 0;
    }
};

VGAScreen.prototype.port3D5_read16 = function()
{
    dbg_log("Warning: 16-bit read from 3D5", LOG_VGA);
    return this.port3D5_read();
};

VGAScreen.prototype.port3DA_read = function()
{
    dbg_log("3DA read - status 1 and clear attr index", LOG_VGA);

    var value = this.port_3DA_value;

    // Status register, bit 3 set by update_vertical_retrace
    // during screen-fill-buffer
    if(!this.graphical_mode)
    {
        // But screen-fill-buffer may not get triggered in text mode
        // so toggle it manually here
        if(this.port_3DA_value & 1)
        {
            this.port_3DA_value ^= 8;
        }
        this.port_3DA_value ^= 1;
    }
    else
    {
        this.port_3DA_value ^= 1;
        this.port_3DA_value &= 1;
    }
    this.attribute_controller_index = -1;
    return value;
};

// The Bochs VBE (dispi) ports are the core's (src/rust/cpu/vga_legacy.rs dispi_port_read/write); these are for
// the accesses it leaves to this instance (a worker's)
VGAScreen.prototype.port1CE_read = function()
{
    return this.cpu.dispi_port_read(0x1CE);
};

VGAScreen.prototype.port1CE_write = function(value)
{
    this.cpu.dispi_port_write(0x1CE, value);
};

VGAScreen.prototype.port1CF_write = function(value)
{
    this.cpu.dispi_port_write(0x1CF, value);
};

VGAScreen.prototype.port1CF_read = function()
{
    return this.cpu.dispi_port_read(0x1CF);
};

/**
 * Transfers graphics from VGA Planes to the Pixel Buffer
 * VGA Planes represent data stored on actual hardware.
 * Pixel Buffer caches the 4-bit or 8-bit color indices for each pixel.
 */
VGAScreen.prototype.vga_replot = function()
{
    // Round to multiple of 8 towards extreme
    var start = this.diff_plot_min & ~0xF;
    var end = Math.min((this.diff_plot_max | 0xF), VGA_PIXEL_BUFFER_SIZE - 1);
    if(end < start)
    {
        return;
    }
    // (the planes to palette indices: in the core, src/rust/cpu/vga_legacy.rs)
    this.cpu.vga_replot(start, end, this.cpu.vga_addr_shift_count(), ~this.crtc_mode & 0x3, this.planar_mode & 0x60,
        !!(this.attribute_mode & 0x40), this.virtual_width, this.start_address);
};

/** The palettes to the core before it draws (1 KiB; they change through ports handled here) */
VGAScreen.prototype.sync_palette_to_core = function()
{
    // (nothing to copy: vga256_palette and dac_map are the core's)
};

/**
 * Transfers graphics from Pixel Buffer to Destination Image Buffer.
 * The 4-bit/8-bit color indices in the Pixel Buffer are passed through
 * the internal palette (dac_map) and the DAC palette (vga256_palette) to
 * obtain the final 32 bit color that the Canvas API uses.
 */
VGAScreen.prototype.vga_redraw = function()
{
    var start = this.diff_addr_min;
    // (the screen's buffer holds virtual_width * virtual_height pixels: nothing past it is drawn)
    var end = Math.min(this.diff_addr_max, VGA_PIXEL_BUFFER_SIZE - 1, this.virtual_width * this.virtual_height - 1);
    // (no screen buffer yet: without ImageData none is made)
    if(end < start || !this.dest_buffet_offset)
    {
        return;
    }

    var mask = 0xFF;
    var colorset = 0x00;
    if(this.attribute_mode & 0x80)
    {
        // Palette bits 5/4 select
        mask &= 0xCF;
        colorset |= this.color_select << 4 & 0x30;
    }
    const eight_bit = !!(this.attribute_mode & 0x40);
    if(!eight_bit)
    {
        // 4 bit mode: palette bits 7/6 select
        mask &= 0x3F;
        colorset |= this.color_select << 4 & 0xC0;
    }
    // (the palette indices to RGBA: in the core, src/rust/cpu/vga_legacy.rs)
    this.sync_palette_to_core();
    this.cpu.vga_redraw(start, end, this.dest_buffet_offset, mask, colorset, eight_bit, this.color_plane_enable);
};

/**
 * ImageData over the pixel buffer in the wasm memory. A shared memory (the parallel build) cannot back an ImageData: the picture is drawn
 * from a private copy that sync_image refreshes before each update
 * @param {number} offset
 * @param {number} size pixels
 * @param {number} width
 * @param {number} height
 */
VGAScreen.prototype.make_image_data = function(offset, size, width, height)
{
    const buffer = this.cpu.wasm_memory.buffer;
    if(typeof SharedArrayBuffer !== "undefined" && buffer instanceof SharedArrayBuffer)
    {
        this.image_source = new Uint8Array(buffer, offset, 4 * size);
        this.image_mirror = new Uint8ClampedArray(4 * size);
        return new ImageData(this.image_mirror, width, height);
    }
    this.image_source = null;
    return new ImageData(new Uint8ClampedArray(buffer, offset, 4 * size), width, height);
};

/** @param {number} min_y @param {number} max_y */
VGAScreen.prototype.sync_image = function(min_y, max_y)
{
    if(this.image_source)
    {
        const stride = 4 * this.virtual_width;
        const from = Math.max(0, min_y) * stride;
        const to = Math.min(max_y * stride, this.image_source.length);
        this.image_mirror.set(this.image_source.subarray(from, to), from);
    }
};

VGAScreen.prototype.screen_fill_buffer = function()
{
    if(!this.graphical_mode)
    {
        // text mode
        // Update retrace behaviour anyway - programs waiting for signal before
        // changing to graphical mode
        this.update_vertical_retrace();
        return;
    }

    if(this.image_data.data.byteLength === 0)
    {
        // wasm memory resized
        this.image_data = this.make_image_data(this.dest_buffet_offset, this.virtual_width * this.virtual_height, this.virtual_width, this.virtual_height);
        this.update_layers();
    }

    if(this.svga_enabled)
    {
        let min_y = 0;
        let max_y = this.svga_height;

        if(this.svga_bpp === 8)
        {
            // (through the DAC's palette in the core, src/rust/cpu/vga_legacy.rs)
            // svga_offset selects the visible part of svga_memory, used for page flipping (e.g. Master of Orion 2)
            const base = this.svga_offset;
            const end = Math.min(this.screen_width * this.screen_height, this.vga_memory_size - base);
            if(end > 0 && this.dest_buffet_offset)
            {
                this.sync_palette_to_core();
                this.cpu.vga_svga8_fill(this.dest_buffet_offset, this.svga_memory.byteOffset, base, end);
            }
        }
        else
        {
            this.cpu.svga_fill_pixel_buffer(this.svga_bpp, this.svga_offset);

            const bytes_per_pixel = this.svga_bpp === 15 ? 2 : this.svga_bpp / 8;
            min_y = (((this.cpu.svga_dirty_bitmap_min_offset[0] / bytes_per_pixel | 0) - this.svga_offset) / this.svga_width | 0);
            max_y = (((this.cpu.svga_dirty_bitmap_max_offset[0] / bytes_per_pixel | 0) - this.svga_offset) / this.svga_width | 0) + 1;
        }

        if(min_y < max_y)
        {
            min_y = Math.max(min_y, 0);
            max_y = Math.min(max_y, this.svga_height);

            this.sync_image(min_y, max_y);
            this.screen.update_buffer([{
                image_data: this.image_data,
                screen_x: 0, screen_y: min_y,
                buffer_x: 0, buffer_y: min_y,
                buffer_width: this.svga_width,
                buffer_height: max_y - min_y,
            }]);
        }
    }
    else
    {
        this.vga_replot();
        this.vga_redraw();
        this.sync_image(0, this.virtual_height);
        this.screen.update_buffer(this.layers);
    }

    this.reset_diffs();
    this.update_vertical_retrace();
};

VGAScreen.prototype.set_font_bitmap = function(font_plane_dirty)
{
    if(this.cpu.vga_font())
    {
        const answer = this.core_answer();
        this.screen.set_font_bitmap(
            answer[0],          // int height, font height 1..32px
            !!answer[1],        // bool width_9px, True: font width 9px, else 8px
            !!answer[2],        // bool width_dbl, True: font width 16px (overrides width_9px)
            !!answer[3],        // bool copy_8th_col, True: duplicate 8th into 9th column in ASCII chars 0xC0-0xDF
            this.plane2,        // Uint8Array font_bitmap[64k], static
            font_plane_dirty    // bool bitmap_changed, True: content of this.plane2 has changed
        );
    }
};
VGAScreen.prototype.set_font_page = function()
{
    this.cpu.vga_font_page();
    const answer = this.core_answer();
    this.screen.set_font_page(answer[0], answer[1]);
    this.complete_redraw();
};
