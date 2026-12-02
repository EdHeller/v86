// v86-grapheme-terminal.js: an xterm.js Terminal for v86's serial console that joins emoji
// sequences (flags, skin tones, ZWJ families, keycaps) into one 2-cell character.
// Load after xterm.min.js and addon-unicode-graphemes.js, then pass the class to v86:
//   serial_console: { type: "xtermjs", container: ..., xterm_lib: V86GraphemeTerminal }
// v86 writes serial output one byte per write(); the add-on cannot join a sequence split
// over writes, so single bytes are collected and written once per tick.
"use strict";
window.V86GraphemeTerminal = class extends window.Terminal {
    constructor(options) {
        super(Object.assign({ allowProposedApi: true }, options));
        this.v86Pending = [];
        try {
            this.loadAddon(new window.UnicodeGraphemesAddon.UnicodeGraphemesAddon());
            this.unicode.activeVersion = "15-graphemes";
        } catch (e) {
            console.warn("xterm.js grapheme add-on not active:", e);
        }
    }
    write(data, callback) {
        if (data instanceof Uint8Array && data.length === 1 && !callback) {
            if (!this.v86Pending.length) setTimeout(() => this.v86Flush(), 0);
            this.v86Pending.push(data[0]);
            return;
        }
        this.v86Flush();
        super.write(data, callback);
    }
    v86Flush() {
        if (!this.v86Pending.length) return;
        const bytes = Uint8Array.from(this.v86Pending);
        this.v86Pending = [];
        super.write(bytes);
    }
};
