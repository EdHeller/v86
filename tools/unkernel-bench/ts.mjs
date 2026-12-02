// Run a command and stamp each line of its stdout with the seconds since spawn.
// Stops the command once a line matches STOP (default "SELFTEST DONE").
//   node ts.mjs [--stop REGEX] [--timeout s] -- cmd args...
import { spawn } from "node:child_process";
const a = process.argv.slice(2);
const dd = a.indexOf("--");
const o = a.slice(0, dd), cmd = a.slice(dd + 1);
const opt = (n, d) => { const i = o.indexOf(n); return i < 0 ? d : o[i + 1]; };
const stop = new RegExp(opt("--stop", "SELFTEST DONE"));
const timeout = Number(opt("--timeout", "1800"));
const t0 = performance.now();
const p = spawn(cmd[0], cmd.slice(1), { stdio: ["pipe", "pipe", "inherit"], env: process.env });
let buf = "";
const stamp = () => ((performance.now() - t0) / 1000).toFixed(2).padStart(8);
p.stdout.on("data", (d) => {
	buf += d.toString("latin1");
	let i;
	while ((i = buf.search(/[\r\n]/)) >= 0) {
		const line = buf.slice(0, i).replace(/\x1b\[[0-9;?]*[A-Za-z]/g, "").replace(/[\x00-\x08\x0e-\x1f]/g, "");
		buf = buf.slice(i + 1);
		if (!line.trim()) continue;
		console.log(`[${stamp()}] ${line}`);
		if (stop.test(line)) { console.log(`[${stamp()}] STOP`); p.kill("SIGTERM"); setTimeout(() => p.kill("SIGKILL"), 5000); }
	}
});
const timer = setTimeout(() => { console.log(`[${stamp()}] TIMEOUT`); p.kill("SIGKILL"); }, timeout * 1000);
p.on("exit", (code, sig) => { clearTimeout(timer); console.log(`[${stamp()}] exit ${code ?? sig}`); process.exit(0); });
