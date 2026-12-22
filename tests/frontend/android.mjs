#!/usr/bin/env node
// The site on an Android phone (Playwright's Pixel 7: touch, a mobile Chrome user agent, 412 px wide):
//   1. the list page: no horizontal scroll, the systems' cards there
//   2. FreeDOS: a tap on the screen focuses the phone keyboard, and text typed the way Android's on-screen
//      keyboards send it (input events with no key codes) reaches the guest, with backspace and enter
//   3. windows1 (graphical): a finger moved over the screen moves the guest's mouse
// ENGINE=js runs the JavaScript emulator (engine=js) instead of the Rust front end; PAGE=index.html the built page.
// Uses tools/port/os_server.mjs (images from images/ or i.copy.sh).
import module from "node:module";
import { start } from "../../tools/port/os_server.mjs";

const { chromium, devices } = module.createRequire(import.meta.url)("playwright");
const PAGE = process.env.PAGE || "debug.html";
const ENGINE = process.env.ENGINE === "js" ? "&engine=js" : "";
const server = await start(0);
const base = `http://127.0.0.1:${server.address().port}/`;
const browser = await chromium.launch();
const context = await browser.newContext({ ...devices["Pixel 7"] });
let failed = 0;
const check = (ok, what) => { console.log((ok ? "ok   " : "FAIL ") + what); if(!ok) failed++; };
const screen_text = page => page.evaluate(() => (document.querySelector("#screen_container > div") || {}).innerText || "");
async function wait_for(f, ms)
{
    const end = Date.now() + ms;
    while(Date.now() < end) { if(await f()) return true; await new Promise(r => setTimeout(r, 250)); }
    return false;
}

// 1. the list
{
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    // (the list is index.html's; debug.html has none)
    await page.goto(base + "index.html");
    await page.waitForTimeout(1500);
    const m = await page.evaluate(() => ({
        scroll: document.documentElement.scrollWidth, width: window.innerWidth,
        cards: document.querySelectorAll("a.tr").length,
    }));
    check(m.scroll <= m.width, `list: no horizontal scroll (${m.scroll} <= ${m.width} px)`);
    check(m.cards > 50, `list: ${m.cards} systems`);
    check(!errors.length, "list: no page errors " + errors.join("; "));
    await page.close();
}

// 2. FreeDOS, typed on the phone keyboard
{
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    await page.goto(base + PAGE + "?profile=freedos" + ENGINE);
    const booted = await wait_for(async () => /^A:\\>/m.test(await screen_text(page)), 60000);
    check(booted, "freedos: booted to A:\\>");
    const box = await page.locator("#screen_container").boundingBox();
    await page.touchscreen.tap(box.x + box.width / 2, box.y + 20);
    await page.waitForTimeout(300);
    const focused = await page.evaluate(() => document.activeElement && document.activeElement.classList.contains("phone_keyboard"));
    check(focused, "freedos: a tap on the screen focuses the phone keyboard");
    // (Android's keyboards: insertText input events; a mistyped letter removed with backspace)
    await page.keyboard.insertText("echo phonx");
    await page.evaluate(() => {
        const t = document.activeElement;
        t.dispatchEvent(new InputEvent("input", { inputType: "deleteContentBackward", bubbles: true }));
    });
    await page.keyboard.insertText("e42");
    await page.evaluate(() => {
        const t = document.activeElement;
        t.dispatchEvent(new InputEvent("input", { inputType: "insertLineBreak", bubbles: true }));
    });
    const typed = await wait_for(async () => /^phone42\s*$/m.test(await screen_text(page)), 10000);
    check(typed, "freedos: the typed command ran (phone42)" + (typed ? "" : ": " + JSON.stringify((await screen_text(page)).trim().split("\n").slice(-3))));
    check(!errors.length, "freedos: no page errors " + errors.join("; "));
    await page.close();
}

// 3. windows1: the finger moves the mouse
{
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    await page.goto(base + PAGE + "?profile=windows1" + ENGINE);
    const graphical = await wait_for(() => page.evaluate(() => {
        const c = document.querySelector("#screen_container canvas");
        return c && c.style.display !== "none" && c.width > 0;
    }), 60000);
    check(graphical, "windows1: graphical screen");
    await page.waitForTimeout(3000);
    // the guest's mouse: the moves that reach the emulator (the PS/2 bytes the guest is sent)
    await page.evaluate(() => {
        const e = window.emulator;
        window.__moves = 0;
        if(e.machine) { const m = e.machine, f = m["mouse_move"].bind(m); m["mouse_move"] = (x, y) => { window.__moves++; return f(x, y); }; }
        else e.bus.register("mouse-delta", () => window.__moves++, null);
    });
    const box = await page.locator("#screen_container").boundingBox();
    const cdp = await context.newCDPSession(page);
    const at = (x, y) => [{ x: box.x + x, y: box.y + y }];
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: at(100, 100) });
    for(let i = 1; i <= 10; i++) await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: at(100 + 10 * i, 100 + 5 * i) });
    await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    const moves = await page.evaluate(() => window.__moves);
    check(moves > 0, `windows1: a finger's moves reach the mouse (${moves})`);
    check(!errors.length, "windows1: no page errors " + errors.join("; "));
    await page.close();
}

await browser.close();
server.close();
console.log(failed ? failed + " failed" : "all passed");
process.exit(failed ? 1 : 0);
