'use strict';

// bookjs-vibe.js: the additions to this mdBook, in one file (the styles are in css/bookcss-vibe.css).
//
//   1. The table of contents starts closed (the reader's own choice is remembered by mdBook).
//   2. Runnable C and C++ code blocks: clang and lld run as WebAssembly in the reader's browser.
//   3. A "Formatting" button next to the theme button: font, font size, line spacing, page width, paragraph style
//      and justification. The choices are kept in the browser. Colours are the book's themes (the paintbrush button).
//
// theme/head.hbs loads it with data-root="{{ path_to_root }}". The compiler and its worker are in
// wasm-clang/, the fonts of the Formatting button (Google Fonts, see fonts/CREDITS.txt) in fonts/.

(function sidebarClosedByDefault() {
    // mdBook shows the sidebar unless the reader has chosen. This runs before mdBook's own script reads the choice.
    try {
        if (localStorage.getItem('mdbook-sidebar') === null) {
            localStorage.setItem('mdbook-sidebar', 'hidden');
        }
    } catch (e) { /* no storage: mdBook's default applies */ }
})();

const vibe_script = document.currentScript;
const vibe_root = new URL((vibe_script && vibe_script.dataset.root) || './', document.baseURI).href;
// data-run="off" on the script tag: the compiler is not part of this book, so the code blocks have no Run, Stop, Edit or Reset buttons.
const vibe_run = !(vibe_script && vibe_script.dataset.run === 'off');

(function virtualMachineButton() {
    // The button for the virtual machine of the page this book is embedded in (the book is an <iframe> of that page, which has a toggleShow()
    // function that shows and hides the machine). It sits in the menu bar between the table of contents button and the search button, and stays
    // hidden when the book is opened on its own. A theme that has the button itself (id mdbook-vm-toggle) keeps its own.
    function build() {
        const left = document.querySelector('#mdbook-menu-bar .left-buttons');
        if (!left || document.getElementById('mdbook-vm-toggle')) {
            return;
        }
        const button = document.createElement('button');
        button.id = 'mdbook-vm-toggle';
        button.className = 'icon-button';
        button.type = 'button';
        button.title = 'Show or hide the virtual machine';
        button.setAttribute('aria-label', 'Show or hide the virtual machine');
        button.hidden = true;
        button.innerHTML = '<span class="fa-svg"><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 512">'
            + '<!--! Font Awesome Free 6.2.0 by @fontawesome - https://fontawesome.com License - https://fontawesome.com/license/free (Icons: CC BY 4.0, Fonts: SIL OFL 1.1, Code: MIT License) Copyright 2022 Fonticons, Inc. -->'
            + '<path d="M41.4 86.6c-12.5-12.5-12.5-32.8 0-45.3s32.8-12.5 45.3 0l192 192c12.5 12.5 12.5 32.8 0 45.3l-192 192c-12.5 12.5-32.8 12.5-45.3 0s-12.5-32.8 0-45.3L210.7 256 41.4 86.6zM288 416H576c17.7 0 32 14.3 32 32s-14.3 32-32 32H288c-17.7 0-32-14.3-32-32s14.3-32 32-32z"/></svg></span>';
        const sidebar_toggle = document.getElementById('mdbook-sidebar-toggle');
        if (sidebar_toggle && sidebar_toggle.parentNode === left) {
            sidebar_toggle.after(button);
        } else {
            left.prepend(button);
        }
        try {
            if (window.parent !== window && typeof window.parent.toggleShow === 'function') {
                button.hidden = false;
                button.addEventListener('click', () => window.parent.toggleShow());
            }
        } catch (e) { /* the page around the book is on another site: no access, no button */ }
    }

    if (document.readyState === 'loading') {
        document.addEventListener('DOMContentLoaded', build);
    } else {
        build();
    }
})();

(function codeBlocks() {
    // Lines starting with "//~ " are hidden on the page but part of the program (like mdBook's "# " lines for Rust).
    // Lines starting with "//@ " are settings for the run and not part of the program:
    //   //@ args: one "two words" three      the program's arguments
    //   //@ stdin: first line\nsecond line    its standard input (\n is a new line)
    //   //@ env: NAME=value                  an environment variable (repeat the line for more)
    // Other options, as classes or data attributes: editable, ignore, no_run, noplayground, exceptions (C++ throw/catch), std=c11 (the language
    // standard: C23 and C++23 with the GNU extensions unless this says otherwise), O0 O1 O2 O3 Os Oz (the optimization level, O2 unless this says
    // otherwise; data-opt="0"), data-stdin, data-timeout (seconds), data-wasm3="off".
    // The program runs without a file system: it has standard input, output and error, arguments, environment, clocks and random numbers.
    const HIDDEN = '//~ ';
    const SETTING = '//@ ';
    const LANGS = { c: 'c', cpp: 'c++', 'c++': 'c++', cc: 'c++', cxx: 'c++' };
    const base = vibe_root + 'wasm-clang/';

    function unescape_text(text) {
        return text.replace(/\\(n|t|\\)/g, (_, c) => (c === 'n' ? '\n' : c === 't' ? '\t' : '\\'));
    }

    function split_args(text) {
        const args = [];
        let current = null;
        let quote = null;
        for (const c of text) {
            if (quote) {
                if (c === quote) {
                    quote = null;
                } else {
                    current += c;
                }
            } else if (c === '"' || c === '\'') {
                quote = c;
                current = current ?? '';
            } else if (/\s/.test(c)) {
                if (current !== null) {
                    args.push(current);
                    current = null;
                }
            } else {
                current = (current ?? '') + c;
            }
        }
        if (current !== null) {
            args.push(current);
        }
        return args;
    }

    // Splits a block's text into the program and its settings; |display| is what the page shows.
    function parse_source(text) {
        const parsed = { program: [], display: [], args: [], stdin: null, env: {} };
        for (const line of text.split('\n')) {
            if (line.startsWith(SETTING) || line === '//@') {
                const match = /^(\w+):\s?(.*)$/.exec(line.slice(SETTING.length));
                if (!match) {
                    continue;
                }
                const [, key, value] = match;
                if (key === 'args') {
                    parsed.args.push(...split_args(value));
                } else if (key === 'stdin') {
                    parsed.stdin = (parsed.stdin === null ? '' : parsed.stdin + '\n') + unescape_text(value);
                } else if (key === 'env') {
                    const eq = value.indexOf('=');
                    if (eq > 0) {
                        parsed.env[value.slice(0, eq)] = value.slice(eq + 1);
                    }
                }
            } else if (line.startsWith(HIDDEN) || line === '//~') {
                parsed.program.push(line.slice(HIDDEN.length));
            } else {
                parsed.program.push(line);
                parsed.display.push(line);
            }
        }
        parsed.program = parsed.program.join('\n');
        parsed.display = parsed.display.join('\n');
        return parsed;
    }

    const is_hidden_line = line => line.startsWith(HIDDEN) || line.startsWith(SETTING) || line === '//~' || line === '//@';
    const escape_html = text => text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');

    // The text as one piece of HTML per line, highlighted like the rest of the book's code (highlight.js, when the page has it). Spans that
    // run over a line break are closed and opened again on each line, so every line can be shown, hidden or dimmed on its own.
    function highlight_lines(text, lang) {
        const name = lang === 'c' ? 'c' : 'cpp';
        let html = null;
        if (window.hljs && window.hljs.getLanguage && window.hljs.getLanguage(name)) {
            // highlight.js 11 has highlight(code, { language }), older ones highlight(language, code)
            const modern = parseInt(window.hljs.versionString, 10) >= 11;
            try {
                html = (modern ? window.hljs.highlight(text, { language: name, ignoreIllegals: true }) : window.hljs.highlight(name, text, true)).value;
            } catch (e) { /* shown without colours */ }
        }
        if (html === null) {
            html = escape_html(text);
        }
        const lines = [];
        const open = [];
        let current = '';
        for (const token of html.match(/<span[^>]*>|<\/span>|\n|[^<\n]+/g) || []) {
            if (token === '\n') {
                lines.push(current + '</span>'.repeat(open.length));
                current = open.join('');
            } else {
                if (token === '</span>') {
                    open.pop();
                } else if (token.startsWith('<span')) {
                    open.push(token);
                }
                current += token;
            }
        }
        lines.push(current);
        return lines;
    }

    // The code as mdBook shows the hidden lines of a Rust block: every line is there, the hidden ones in <span class="boring"> (dimmed by
    // mdBook's style sheet, and not shown with class "hide-boring" on the code element).
    function lines_html(text, lang, dim_hidden) {
        const lines = text.split('\n');
        const numbers = number_lines(lines);
        return highlight_lines(text, lang).map((h, i) => {
            const n = numbers[i];
            const line = `<span class="wc-line"${n.all ? ` data-n="${n.all}"` : ''}${n.shown ? ` data-v="${n.shown}"` : ''}>${h}</span>` + (i < lines.length - 1 ? '\n' : '');
            return dim_hidden && is_hidden_line(lines[i]) ? `<span class="boring">${line}</span>` : line;
        }).join('');
    }

    // Line numbers, when the book asks for them ([output.html.playground] line-numbers = true in book.toml, which makes mdBook set
    // window.playground_line_numbers). With every line shown, they are the compiler's: the line of the program (the //@ lines are not part of it
    // and have none). While the hidden lines are hidden, the lines on the page are numbered 1, 2, 3 ... and a compiler message uses those.
    const line_numbers_on = () => window.playground_line_numbers === true;

    function number_lines(lines) {
        let program = 0;
        let shown = 0;
        return lines.map(line => {
            if (line.startsWith(SETTING) || line === '//@') {
                return { all: 0, shown: 0 };
            }
            program++;
            if (is_hidden_line(line)) {
                return { all: program, shown: 0 };
            }
            shown++;
            return { all: program, shown };
        });
    }

    // The compiler's messages in the numbering of the page: "main.c:5:13: error" becomes "main.c:2:13: error", the excerpt of the line gets the
    // same number, and a message about a hidden line says so.
    function renumber_messages(text, source) {
        const by_program = [null];
        const lines = source.split('\n');
        number_lines(lines).forEach((n, i) => {
            if (n.all) {
                by_program[n.all] = n.shown || -n.all;
            }
        });
        const number = n => by_program[n] || n;
        return text
            .replace(/\b(main\.cc?):(\d+)(:\d+)?/g, (all, file, n, column) => {
                const shown = number(+n);
                return `${file}:${shown < 0 ? `(hidden line ${-shown})` : shown}${column || ''}`;
            })
            .replace(/^(\s*)(\d+)( \| )/gm, (all, indent, n, bar) => {
                const shown = number(+n);
                const width = indent.length + n.length;
                return (shown < 0 ? '~' : String(shown)).padStart(width) + bar;
            });
    }

    // The editor can show the program without its hidden lines. The text that comes back from it is merged with the hidden lines again:
    // each run of hidden lines stays next to the line it followed, found by comparing the old and the new visible lines.
    function visible_text(source) {
        return source.split('\n').filter(l => !is_hidden_line(l)).join('\n');
    }

    function merge_visible(source, new_text) {
        const old_lines = source.split('\n');
        const old_visible = [];
        const groups = [[]]; // groups[k]: the hidden lines before visible line k (the last group: after all of them)
        for (const line of old_lines) {
            if (is_hidden_line(line)) {
                groups[groups.length - 1].push(line);
            } else {
                old_visible.push(line);
                groups.push([]);
            }
        }
        const new_visible = new_text.split('\n');
        const n = old_visible.length;
        const m = new_visible.length;
        // Longest common subsequence of the visible lines
        const table = Array.from({ length: n + 1 }, () => new Int32Array(m + 1));
        for (let i = n - 1; i >= 0; i--) {
            for (let j = m - 1; j >= 0; j--) {
                table[i][j] = old_visible[i] === new_visible[j] ? table[i + 1][j + 1] + 1 : Math.max(table[i + 1][j], table[i][j + 1]);
            }
        }
        const matches = [[-1, -1]];
        for (let i = 0, j = 0; i < n && j < m;) {
            if (old_visible[i] === new_visible[j]) {
                matches.push([i, j]);
                i++;
                j++;
            } else if (table[i + 1][j] >= table[i][j + 1]) {
                i++;
            } else {
                j++;
            }
        }
        matches.push([n, m]);
        // Where each group goes, as the number of new lines before it
        const place = new Array(n + 1);
        for (let a = 0; a + 1 < matches.length; a++) {
            const [i1, j1] = matches[a];
            const [i2, j2] = matches[a + 1];
            for (let k = i1 + 1; k <= i2; k++) {
                place[k] = k === i1 + 1 ? j1 + 1 : (k === i2 ? j2 : Math.min(j1 + 1 + (k - i1 - 1), j2));
            }
        }
        const result = [];
        const at = Array.from({ length: m + 1 }, () => []);
        groups.forEach((group, k) => at[Math.min(place[k], m)].push(...group));
        for (let g = 0; g <= m; g++) {
            result.push(...at[g]);
            if (g < m) {
                result.push(new_visible[g]);
            }
        }
        return result.join('\n');
    }

    // The worker is started on the first Run; requests are handled one at a time.
    let worker = null;
    let next_id = 1;
    let busy = null;
    const queue = [];

    function start_worker() {
        worker = new Worker(base + 'vibe.worker.js');
        worker.onmessage = event => {
            const data = event.data;
            if (!busy || data.requestId !== busy.requestId) {
                return;
            }
            if (data.id === 'output') {
                busy.on_output(data.text);
            } else if (data.id === 'result') {
                const done = busy;
                busy = null;
                done.resolve(data);
                run_next();
            }
        };
        worker.onerror = event => {
            if (busy) {
                const done = busy;
                busy = null;
                done.resolve({
                    ok: false,
                    diagnostics: 'The compiler failed to load: ' + (event.message || 'is wasm-clang/ next to the page?'),
                });
            }
            worker = null;
            run_next();
        };
    }

    function run_next() {
        if (busy || !queue.length) {
            return;
        }
        busy = queue.shift();
        if (!worker) {
            start_worker();
        }
        worker.postMessage(busy.msg);
    }

    function request(msg, on_output) {
        return new Promise(resolve => {
            const requestId = next_id++;
            queue.push({ requestId, msg: { ...msg, requestId }, on_output, resolve });
            run_next();
        });
    }

    function stop_current(reason) {
        if (!busy) {
            return;
        }
        const done = busy;
        busy = null;
        if (worker) {
            worker.terminate();
            worker = null;
        }
        done.resolve({ ok: true, stopped: reason, diagnostics: '', exitCode: 0 });
        run_next();
    }

    // The WebAssembly 3.0 features this browser accepts (tail calls, SIMD, ...), for the compiler.
    let features = [];
    const features_ready = new Promise(resolve => {
        if (!vibe_run || window.WasmFeatures) {
            return resolve();
        }
        const el = document.createElement('script');
        el.src = base + 'wasmfeatures.js';
        el.onload = el.onerror = resolve;
        document.head.append(el);
    }).then(() => {
        if (window.WasmFeatures) {
            features = window.WasmFeatures.codegen();
        }
    });

    function language_of(el) {
        if (el.dataset.wasmClang) {
            return LANGS[el.dataset.wasmClang.toLowerCase()] || 'c';
        }
        for (const cls of el.classList) {
            const match = /^language-(.+)$/.exec(cls);
            if (match && LANGS[match[1].toLowerCase()]) {
                return LANGS[match[1].toLowerCase()];
            }
        }
        return null;
    }

    // The language standard asked for on a block: a class std=c11 (a fence like ```c,std=c11) or data-std="c11".
    function std_of(el) {
        for (const cls of el.classList) {
            const match = /^std=(.+)$/.exec(cls);
            if (match) {
                return match[1];
            }
        }
        return el.dataset.std || undefined;
    }

    // The optimization level asked for on a block: a class O0, O1, O2, O3, Os or Oz (a fence like ```c,O0) or data-opt="0".
    function opt_of(el) {
        for (const cls of el.classList) {
            const match = /^O([0-3sz])$/.exec(cls);
            if (match) {
                return match[1];
            }
        }
        const data = el.dataset.opt && /^O?([0-3sz])$/.exec(el.dataset.opt);
        return data ? data[1] : undefined;
    }

    function add_buttons(code) {
        if (code.dataset.wcDone) {
            return;
        }
        const lang = language_of(code);
        if (!lang || ['noplayground', 'ignore', 'no_run'].some(c => code.classList.contains(c))) {
            return;
        }
        const original = code.textContent.replace(/\n$/, '');
        const has_hidden = original.split('\n').some(l => l.startsWith(HIDDEN) || l.startsWith(SETTING) || l === '//~');
        // Without the compiler a block only gets buttons when it has hidden lines to show (mdBook's own copy button does the rest).
        if (!vibe_run && !has_hidden && !line_numbers_on()) {
            return;
        }
        code.dataset.wcDone = '1';

        const pre = code.closest('pre') || code;
        let source = original;
        let editor = null;
        let editor_box = null;
        let backdrop = null;
        let backdrop_code = null;
        let showing_all = false;
        let running = false;

        const wrap = document.createElement('div');
        wrap.className = 'wc-block';
        pre.replaceWith(wrap);
        wrap.append(pre);

        const bar = document.createElement('div');
        bar.className = 'wc-bar';
        const button = (text, title, cls) => {
            const b = document.createElement('button');
            b.type = 'button';
            b.textContent = text;
            b.title = title;
            if (cls) {
                b.className = cls;
            }
            bar.append(b);
            return b;
        };
        const run_button = button('▶ Run', 'Compile and run (Ctrl+Enter)', 'wc-run');
        const stop_button = button('■ Stop', 'Stop the program', 'wc-stop');
        const edit_button = button('✎ Edit', 'Edit the code');
        const reset_button = button('↺ Reset', 'Go back to the original code');
        const copy_button = button('⧉ Copy', 'Copy the code (with the hidden lines)');
        const eye_button = button('', '', 'wc-eye');
        stop_button.hidden = true;
        reset_button.hidden = true;
        eye_button.hidden = !has_hidden;
        if (!vibe_run) {
            run_button.hidden = true;
            edit_button.hidden = true;
        }

        // Like mdBook's button for Rust: it toggles, and says what the next click does.
        function update_eye() {
            // The icons are mdBook's own (the page has them as templates): an eye to show, a crossed-out eye to hide again.
            const icon = document.getElementById(showing_all ? 'fa-eye-slash' : 'fa-eye');
            eye_button.replaceChildren();
            if (icon) {
                eye_button.append(icon.content.cloneNode(true));
            }
            eye_button.append(showing_all ? ' Hide lines' : ' Show hidden');
            eye_button.title = showing_all ? 'Hide the hidden lines (//~ ) and the run settings (//@ ) again' : 'Show the hidden lines (//~ ) and the run settings (//@ )';
            eye_button.setAttribute('aria-label', eye_button.title);
            eye_button.setAttribute('aria-pressed', showing_all);
        }
        update_eye();
        wrap.prepend(bar);

        const out = document.createElement('pre');
        out.className = 'wc-out';
        out.hidden = true;
        wrap.append(out);

        // The code on the page: every line is there, the hidden ones dimmed (mdBook's "boring" style) or, as long as "hide-boring" is on, not shown.
        function show_visible() {
            if (!has_hidden && !line_numbers_on()) {
                return;
            }
            code.innerHTML = lines_html(source, lang, true);
            code.classList.add('hljs');
            code.classList.toggle('hide-boring', !showing_all);
            code.classList.toggle('wc-numbered', line_numbers_on());
            code.style.setProperty('--wc-digits', String(source.split('\n').length).length);
        }
        show_visible();

        // The editor is a text box over a copy of the code in the same place: the copy is what gives the colours and dims the hidden lines.
        function editor_text() {
            return showing_all ? source : visible_text(source);
        }

        function show_editor() {
            const text = editor.value;
            backdrop_code.innerHTML = lines_html(text, lang, showing_all) + '\n';
            editor_box.classList.toggle('wc-numbered', line_numbers_on());
            editor_box.style.setProperty('--wc-digits', String(text.split('\n').length).length);
            editor.rows = Math.min(30, Math.max(5, text.split('\n').length + 1));
            backdrop.scrollTop = editor.scrollTop;
            backdrop.scrollLeft = editor.scrollLeft;
        }

        function start_editing() {
            if (editor) {
                return;
            }
            editor = document.createElement('textarea');
            editor.className = 'wc-edit';
            editor.spellcheck = false;
            editor.wrap = 'off';
            editor.value = editor_text();
            editor_box = document.createElement('div');
            editor_box.className = 'wc-editor';
            backdrop = document.createElement('pre');
            backdrop.className = 'wc-edit-back';
            backdrop.setAttribute('aria-hidden', 'true');
            backdrop_code = document.createElement('code');
            backdrop_code.className = 'hljs';
            backdrop.append(backdrop_code);
            editor_box.append(backdrop, editor);
            editor.addEventListener('keydown', e => {
                if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
                    e.preventDefault();
                    run();
                } else if (e.key === 'Tab' && !e.shiftKey) {
                    e.preventDefault();
                    editor.setRangeText('  ', editor.selectionStart, editor.selectionEnd, 'end');
                    editor.dispatchEvent(new Event('input'));
                }
            });
            editor.addEventListener('input', () => {
                source = showing_all ? editor.value : merge_visible(source, editor.value);
                show_editor();
            });
            editor.addEventListener('scroll', () => {
                backdrop.scrollTop = editor.scrollTop;
                backdrop.scrollLeft = editor.scrollLeft;
            });
            pre.hidden = true;
            pre.after(editor_box);
            show_editor();
            edit_button.hidden = true;
            reset_button.hidden = false;
            editor.focus();
        }

        async function run() {
            if (running) {
                return;
            }
            running = true;
            run_button.disabled = true;
            stop_button.hidden = false;
            out.hidden = false;
            out.className = 'wc-out';
            out.textContent = '';
            const note = document.createElement('span');
            note.className = 'wc-note';
            note.textContent = worker ? 'Compiling…' : 'Loading the compiler (first run only)…';
            out.append(note);
            await features_ready;

            const parsed = parse_source(source);
            const numbering = showing_all ? null : source; // the numbers on the page, for the messages
            const text_node = document.createTextNode('');
            const seconds = +(code.dataset.timeout || 0);
            let started = false;
            const pending = request({
                source: parsed.program,
                lang,
                exceptions: code.hasAttribute('data-exceptions') || code.classList.contains('exceptions'),
                wasm3: code.dataset.wasm3 === 'off' ? [] : features,
                stdin: parsed.stdin !== null ? parsed.stdin : (code.dataset.stdin || ''),
                args: [...(code.dataset.args ? split_args(code.dataset.args) : []), ...parsed.args],
                env: parsed.env,
                std: std_of(code),
                opt: opt_of(code),
            }, text => {
                if (!started) {
                    started = true;
                    out.textContent = '';
                    out.append(text_node);
                }
                text_node.data += text;
                out.scrollTop = out.scrollHeight;
            });
            const timer = seconds > 0 ? setTimeout(() => stop_current(`stopped after ${seconds} seconds`), seconds * 1000) : null;
            const result = await pending;
            clearTimeout(timer);
            running = false;
            run_button.disabled = false;
            stop_button.hidden = true;
            if (!started) {
                out.textContent = '';
            }
            const messages = result.diagnostics && numbering !== null ? renumber_messages(result.diagnostics, numbering) : result.diagnostics;
            if (!result.ok) {
                out.classList.add('wc-error');
                out.textContent = messages || 'The build failed.';
                return;
            }
            if (result.diagnostics) {
                const warnings = document.createElement('span');
                warnings.className = 'wc-diag';
                warnings.textContent = messages;
                out.prepend(warnings);
            }
            const tail = document.createElement('span');
            tail.className = 'wc-note';
            if (result.stopped) {
                tail.textContent = `(${result.stopped})`;
            } else if (result.runError) {
                out.classList.add('wc-error');
                tail.textContent = `(the program failed: ${result.runError.split('\n')[0]})`;
            } else if (result.exitCode) {
                out.classList.add('wc-error');
                tail.textContent = `(exit code ${result.exitCode})`;
            } else if (!started) {
                tail.textContent = '(the program printed nothing)';
            }
            if (tail.textContent) {
                out.append(tail);
            }
        }

        copy_button.addEventListener('click', async () => {
            try {
                await navigator.clipboard.writeText(parse_source(source).program);
                copy_button.textContent = '✓ Copied';
            } catch (e) {
                copy_button.textContent = 'Copy failed';
            }
            setTimeout(() => {
                copy_button.textContent = '⧉ Copy';
            }, 1200);
        });
        eye_button.addEventListener('click', () => {
            showing_all = !showing_all;
            show_visible();
            if (editor) {
                editor.value = editor_text();
                show_editor();
            }
            update_eye();
        });
        edit_button.addEventListener('click', start_editing);
        reset_button.addEventListener('click', () => {
            source = original;
            show_visible();
            if (editor) {
                editor.value = editor_text();
                show_editor();
            }
            out.hidden = true;
        });
        stop_button.addEventListener('click', () => stop_current('stopped'));
        run_button.addEventListener('click', run);
        if (vibe_run && code.classList.contains('editable')) {
            start_editing();
        }
    }

    function init(root) {
        (root || document).querySelectorAll('code[class*="language-"], [data-wasm-clang]').forEach(add_buttons);
    }
    window.WasmClangEmbed = { init, base };
    if (document.readyState === 'loading') {
        document.addEventListener('DOMContentLoaded', () => init());
    } else {
        init();
    }
})();

(function formatting() {
    const PREFIX = 'vibe-';
    const FONT_BASE = vibe_root + 'fonts/';
    const is_mobile = window.matchMedia('(max-width: 720px), (pointer: coarse) and (max-width: 1024px)').matches;
    // Ranges and starting values: font size 0.9 to 2 (1), line spacing 1 to 2 (1.8), page width 0.9 to 2 (1.2, a page of 50em x size x width),
    // double-spaced paragraphs, justified text (not on phones).
    const DEFAULTS = { font: 'Open Sans', size: 1, spacing: 1.8, width: 1.2, paragraphs: 'double', justify: is_mobile ? 'none' : 'justify' };
    const JUSTIFY = { none: 'Non-justified', justify: 'Justified', hyphens: 'Justified+Hyphenated' };
    const PARAGRAPHS = { double: 'Double Spaced', indented: 'Indented', both: 'Both' };
    // Fonts: the browser's own generic ones, Open Sans (the book's font, which mdBook already loads) and Google Fonts that come with this
    // drop-in (fonts/, downloaded when picked; credits in fonts/CREDITS.txt). Files are named <file>-<subset>-<weight>-<style>.woff2.
    const LATIN = 'U+0000-00FF,U+0131,U+0152-0153,U+02BB-02BC,U+02C6,U+02DA,U+02DC,U+0304,U+0308,U+0329,U+2000-206F,U+20AC,U+2122,U+2191,U+2193,U+2212,U+2215,U+FEFF,U+FFFD';
    const LATIN_EXT = 'U+0100-02BA,U+02BD-02C5,U+02C7-02CC,U+02CE-02D7,U+02DD-02FF,U+0304,U+0308,U+0329,U+1D00-1DBF,U+1E00-1E9F,U+1EF2-1EFF,U+2020,U+20A0-20AB,U+20AD-20C0,U+2113,U+2C60-2C7F,U+A720-A7FF';
    const GOOGLE_FONTS = { // name -> [file, generic fallback, has italic files]
        'Literata': ['literata', 'serif', true],
        'Lora': ['lora', 'serif', true],
        'Merriweather': ['merriweather', 'serif', true],
        'Source Serif 4': ['source-serif-4', 'serif', true],
        'Roboto': ['roboto', 'sans-serif', true],
        'Inter': ['inter', 'sans-serif', true],
        'Atkinson Hyperlegible': ['atkinson-hyperlegible', 'sans-serif', true],
        'Lexend': ['lexend', 'sans-serif', false], // no italic: the browser slants the upright one
        'Source Code Pro': ['source-code-pro', 'monospace', true],
        'Roboto Mono': ['roboto-mono', 'monospace', true],
    };
    const FONT_GROUPS = {
        'Serif': ['Literata', 'Lora', 'Merriweather', 'Source Serif 4'],
        'Sans Serif': ['Open Sans', 'Roboto', 'Inter'],
        'Easy reading': ['Atkinson Hyperlegible', 'Lexend'],
        'Monospace': ['Source Code Pro', 'Roboto Mono'],
    };
    const BROWSER_DEFAULTS = { 'serif': 'Serif', 'sans-serif': 'Sans Serif', 'monospace': 'Monospace' };

    const font_stack = name => (BROWSER_DEFAULTS[name] ? name : `"${name}", ${GOOGLE_FONTS[name] ? GOOGLE_FONTS[name][1] : 'sans-serif'}`);
    const loaded_fonts = new Set();

    function ensure_font(name) {
        const font = GOOGLE_FONTS[name];
        if (!font || loaded_fonts.has(name) || !window.FontFace) {
            return;
        }
        loaded_fonts.add(name);
        const [file, , has_italic] = font;
        for (const weight of ['400', '700']) {
            for (const style of has_italic ? ['normal', 'italic'] : ['normal']) {
                for (const [subset, range] of [['latin', LATIN], ['latin-ext', LATIN_EXT]]) {
                    const url = `${FONT_BASE}${file}-${subset}-${weight}-${style}.woff2`;
                    const face = new FontFace(name, `url(${url}) format("woff2")`, { weight, style, unicodeRange: range, display: 'swap' });
                    face.load().then(loaded => {
                        document.fonts.add(loaded);
                        if (!has_italic && style === 'normal') {
                            // The same upright file stands in for italic, slanted by the browser.
                            document.fonts.add(new FontFace(name, `url(${url}) format("woff2")`, { weight, style: 'italic', unicodeRange: range, display: 'swap' }));
                        }
                    }).catch(() => {});
                }
            }
        }
    }

    // The settings are kept in localStorage and applied as CSS variables and data attributes on <html>, which css/bookcss-vibe.css uses.
    const store = {
        get(key) {
            try {
                return window.localStorage.getItem(PREFIX + key);
            } catch (e) {
                return null;
            }
        },
        set(key, value) {
            try {
                window.localStorage.setItem(PREFIX + key, value);
            } catch (e) { /* not saved */ }
        },
        remove(key) {
            try {
                window.localStorage.removeItem(PREFIX + key);
            } catch (e) { /* not saved */ }
        },
    };
    const settings = {};

    function load() {
        for (const key of Object.keys(DEFAULTS)) {
            const raw = store.get(key);
            let value = raw === null ? DEFAULTS[key] : (typeof DEFAULTS[key] === 'number' ? parseFloat(raw) : raw);
            if (typeof DEFAULTS[key] === 'number' && !isFinite(value)) {
                value = DEFAULTS[key];
            }
            if ((key === 'justify' && !JUSTIFY[value]) || (key === 'paragraphs' && !PARAGRAPHS[value])) {
                value = DEFAULTS[key];
            }
            settings[key] = value;
        }
    }

    function apply() {
        const root = document.documentElement;
        ensure_font(settings.font);
        root.style.setProperty('--vibe-font', font_stack(settings.font));
        root.style.setProperty('--vibe-size', String(settings.size));
        root.style.setProperty('--vibe-width', String(settings.width));
        root.style.setProperty('--vibe-spacing', String(settings.spacing));
        root.dataset.vibeJustify = settings.justify;
        root.dataset.vibeParagraphs = settings.paragraphs;
    }

    load();
    apply(); // as early as possible, so the page does not flash

    function build() {
        const left = document.querySelector('#mdbook-menu-bar .left-buttons');
        if (!left || document.getElementById('mdbook-formatting-toggle')) {
            return;
        }
        const theme_toggle = document.getElementById('mdbook-theme-toggle');

        const button = document.createElement('button');
        button.id = 'mdbook-formatting-toggle';
        button.className = 'icon-button';
        button.type = 'button';
        button.title = 'Formatting: font, size, width, spacing';
        button.setAttribute('aria-label', 'Formatting');
        button.setAttribute('aria-haspopup', 'true');
        button.setAttribute('aria-expanded', 'false');
        button.setAttribute('aria-controls', 'mdbook-formatting-popup');
        button.innerHTML = '<span class="fa-svg"><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 448 512" aria-hidden="true">'
            + '<path d="M254 52.8C249.3 40.3 237.3 32 224 32s-25.3 8.3-30 20.8L57.8 416H32c-17.7 0-32 14.3-32 32s14.3 32 32 32h96c17.7 0 32-14.3 32-32s-14.3-32-32-32h-1.8l18-48H303.8l18 48H320c-17.7 0-32 14.3-32 32s14.3 32 32 32h96c17.7 0 32-14.3 32-32s-14.3-32-32-32h-25.8L254 52.8zM279.8 304H168.2L224 155.1 279.8 304z"/></svg></span>';
        // After the theme button and its menu (a theme can wrap the two together in .theme-toggle-wrapper: then after the wrapper).
        const theme_popup = theme_toggle && theme_toggle.nextElementSibling && theme_toggle.nextElementSibling.classList.contains('theme-popup')
            ? theme_toggle.nextElementSibling : theme_toggle;
        const anchor = theme_toggle && (theme_toggle.closest('.theme-toggle-wrapper') || theme_popup);
        if (anchor) {
            anchor.after(button);
        } else {
            left.append(button);
        }

        const popup = document.createElement('div');
        popup.id = 'mdbook-formatting-popup';
        popup.className = 'theme-popup formatting-popup';
        popup.setAttribute('role', 'dialog');
        popup.setAttribute('aria-label', 'Formatting');
        button.after(popup);

        const controls = {};

        function refresh() {
            for (const [key, control] of Object.entries(controls)) {
                if (control.refresh) {
                    control.refresh();
                } else {
                    for (const b of control.children) {
                        const active = b.dataset.value === String(settings[key]);
                        b.classList.toggle('active', active);
                        b.setAttribute('aria-pressed', active);
                    }
                }
            }
        }

        function change(key, value) {
            settings[key] = value;
            store.set(key, value);
            apply();
            refresh();
        }

        function add_row(label, control) {
            const row = document.createElement('div');
            row.className = 'mf-row';
            const name = document.createElement('span');
            name.className = 'mf-label';
            name.textContent = label;
            row.append(name, control);
            popup.append(row);
        }

        function segmented(key, options) {
            const wrap = document.createElement('div');
            wrap.className = 'mf-seg';
            wrap.setAttribute('role', 'group');
            for (const [value, label] of Object.entries(options)) {
                const b = document.createElement('button');
                b.type = 'button';
                b.textContent = label;
                b.dataset.value = value;
                b.addEventListener('click', () => change(key, value));
                wrap.append(b);
            }
            return wrap;
        }

        function slider(key, min, max, step, format) {
            const wrap = document.createElement('div');
            wrap.className = 'mf-slider';
            const input = document.createElement('input');
            input.type = 'range';
            input.min = min;
            input.max = max;
            input.step = step;
            input.setAttribute('aria-label', key);
            const output = document.createElement('output');
            input.addEventListener('input', () => change(key, parseFloat(input.value)));
            wrap.append(input, output);
            wrap.refresh = () => {
                input.value = settings[key];
                output.textContent = format(settings[key]);
            };
            return wrap;
        }

        function add_option(parent, value, label) {
            const option = document.createElement('option');
            option.value = value;
            option.textContent = label;
            option.style.fontFamily = font_stack(value);
            parent.append(option);
        }

        const select = document.createElement('select');
        select.className = 'mf-select';
        select.setAttribute('aria-label', 'Font');
        select.addEventListener('change', () => change('font', select.value));
        select.refresh = () => {
            select.value = settings.font;
        };
        controls.font = select;
        const defaults = document.createElement('optgroup');
        defaults.label = 'Browser Defaults';
        for (const [value, label] of Object.entries(BROWSER_DEFAULTS)) {
            add_option(defaults, value, label);
        }
        select.append(defaults);
        for (const [label, names] of Object.entries(FONT_GROUPS)) {
            const group = document.createElement('optgroup');
            group.label = label;
            for (const name of names) {
                add_option(group, name, name);
            }
            select.append(group);
        }
        // A remembered font that this computer does not have stays selectable.
        if (![...select.options].some(o => o.value === settings.font)) {
            add_option(select, settings.font, settings.font);
        }

        // The slider values are shown as plain numbers.
        const number = v => String(parseFloat(v.toFixed(1)));
        controls.size = slider('size', 0.9, 2.0, 0.1, number);
        controls.spacing = slider('spacing', 1.0, 2.0, 0.1, number);
        controls.width = slider('width', 0.9, 2.0, 0.1, number);
        controls.paragraphs = segmented('paragraphs', PARAGRAPHS);
        controls.justify = segmented('justify', JUSTIFY);
        add_row('Font', controls.font);
        add_row('Font size', controls.size);
        add_row('Line spacing', controls.spacing);
        add_row('Page width', controls.width);
        add_row('Paragraph style', controls.paragraphs);
        add_row('Justification', controls.justify);

        const reset = document.createElement('button');
        reset.type = 'button';
        reset.className = 'mf-reset';
        reset.textContent = 'Reset to the defaults';
        reset.addEventListener('click', () => {
            for (const key of Object.keys(DEFAULTS)) {
                store.remove(key);
                settings[key] = DEFAULTS[key];
            }
            apply();
            refresh();
        });
        popup.append(reset);
        const credits = document.createElement('a');
        credits.className = 'mf-credits';
        credits.href = FONT_BASE + 'CREDITS.txt';
        credits.target = '_blank';
        credits.rel = 'noopener';
        credits.textContent = 'Fonts from Google Fonts, SIL Open Font License 1.1: credits and licenses';
        popup.append(credits);
        refresh();

        const is_open = () => popup.style.display === 'block';

        function close() {
            popup.style.display = 'none';
            button.setAttribute('aria-expanded', 'false');
        }

        function open() {
            const theme_popup = document.getElementById('mdbook-theme-list');
            if (theme_popup) {
                theme_popup.style.display = 'none';
            }
            popup.style.display = 'block';
            button.setAttribute('aria-expanded', 'true');
        }

        button.addEventListener('click', () => (is_open() ? close() : open()));
        document.addEventListener('click', e => {
            if (is_open() && !popup.contains(e.target) && !button.contains(e.target)) {
                close();
            }
        });
        document.addEventListener('keydown', e => {
            if (e.key === 'Escape' && is_open()) {
                close();
                button.focus();
            }
        });
    }

    if (document.readyState === 'loading') {
        document.addEventListener('DOMContentLoaded', build);
    } else {
        build();
    }
})();
