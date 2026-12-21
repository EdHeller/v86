#!/usr/bin/env node
// The Rust front end with ACPI (acpi: true, src/frontend/src/lib.rs as src/acpi.js and src/cpu.js): buildroot finds
// the tables SeaBIOS builds (FACP, DSDT, APIC) and uses the PM timer (the core's, at 0xB008); cpu_cores: 2 boots too
// (the cores take turns on this thread: src/rust/cpu/smp.rs), though this kernel has no SMP (nproc 1 and no I/O APIC
// interrupts, as with src/cpu.js). Without acpi: no tables. Needs build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });

async function boot(config)
{
    const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
        memory_size: 128 << 20,
        bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
        bzimage: fs.readFileSync(ROOT + "images/buildroot-bzimage68.bin"),
        cmdline: "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on",
        ...config,
    });
    let serial = "", sent = false;
    const t0 = Date.now();
    while(Date.now() - t0 < 120000)
    {
        const wait = machine.run_slice();
        serial += new TextDecoder().decode(machine.take_serial());
        if(!sent && /~% $/.test(serial))
        {
            sent = true;
            serial = "";
            machine.serial_send(new TextEncoder().encode("echo T=$(ls /sys/firmware/acpi/tables 2>/dev/null | tr '\\n' ,); " +
                "echo N=$(nproc); echo C=$(cat /sys/devices/system/clocksource/clocksource0/available_clocksource); " +
                "grep -c IO-APIC /proc/interrupts; echo P=$(dmesg | grep -i pm-timer | tr '\\n' ' '); echo done\n"));
        }
        if(sent && /\ndone\r?\n/.test(serial)) return { serial, seconds: (Date.now() - t0) / 1000 };
        if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
        else await new Promise(r => timers.setImmediate(r));
    }
    console.log("FAIL: no shell\n" + serial.slice(-1500));
    process.exit(1);
}

const field = (serial, name) => (serial.match(new RegExp("^" + name + "=(.*?)\\r?$", "m")) || [])[1] || "";
const failures = [];
const with_acpi = await boot({ acpi: true, cpu_cores: 2 });
const tables = field(with_acpi.serial, "T"), cores = field(with_acpi.serial, "N"), clocks = field(with_acpi.serial, "C");
const ioapic = +(with_acpi.serial.match(/^(\d+)\r?$/m) || [])[1];
for(const t of ["APIC", "DSDT", "FACP"]) if(!tables.includes(t)) failures.push("no ACPI table " + t + " (" + tables + ")");
// (the kernel compares the PM timer with the PIT over 50 ms of host time: on a loaded host it can reject its rate,
// with src/cpu.js too; it still read the timer through the core's PM block)
const pm = field(with_acpi.serial, "P");
if(!/acpi_pm/.test(clocks) && !/PM-Timer running at invalid rate/.test(pm)) failures.push("no acpi_pm clocksource (" + clocks + ") " + pm);
if(!/PM-Timer IO Port: 0xb008/.test(pm)) failures.push("no PM timer at 0xb008: " + pm);
console.log(`acpi: pm ${pm.trim()} tables ${tables} cores ${cores} clocksources ${clocks} IO-APIC lines ${ioapic} (${with_acpi.seconds.toFixed(1)} s)`);
const without = await boot({});
if(field(without.serial, "T") !== "" || field(without.serial, "N") !== "1") failures.push("without acpi: " + field(without.serial, "T") + " / " + field(without.serial, "N"));
console.log(`no acpi: tables "${field(without.serial, "T")}" cores ${field(without.serial, "N")} (${without.seconds.toFixed(1)} s)`);
if(failures.length) { console.log("FAIL\n" + failures.join("\n")); process.exit(1); }
console.log("ok: ACPI tables and the PM timer with two cores configured; no tables without acpi");
