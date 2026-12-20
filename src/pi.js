// Parley session extension for Pi. Generated per peer; do not edit.
import { execFile } from "node:child_process";
import { readdirSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const PARLEY = __PARLEY__;
const INBOX = __INBOX__;

export default function (pi) {
	let timer;
	let alive = false;
	let busy = false;
	let retryAt = 0;

	const poll = () => {
		if (busy || Date.now() < retryAt) return;
		try {
			if (!readdirSync(INBOX).some((n) => n.endsWith(".json") && !n.startsWith("."))) return;
		} catch {
			return;
		}
		busy = true;
		execFile(PARLEY, ["__pi"], { encoding: "utf8" }, (err, stdout) => {
			busy = false;
			// A replaced session has its own instance. This one must not send or acknowledge.
			if (!alive) return;
			try {
				if (err) throw err;
				const msg = JSON.parse(stdout);
				if (!msg) return;
				// Starts a turn when idle. Queued behind the current run otherwise.
				pi.sendUserMessage(msg.text, { deliverAs: "followUp" });
				unlinkSync(msg.path);
			} catch {
				retryAt = Date.now() + 3000;
			}
		});
	};

	pi.on("session_start", (_event, ctx) => {
		alive = true;
		clearInterval(timer);
		timer = setInterval(poll, 150);
		timer.unref?.();
		try {
			const file = ctx.sessionManager.getSessionFile();
			const id = file ? ctx.sessionManager.getSessionId() : "";
			writeFileSync(join(INBOX, "..", "resume-id"), id, { mode: 0o600 });
			writeFileSync(join(INBOX, "..", "resume-transcript"), file ?? "", { mode: 0o600 });
		} catch {
			// Session recovery is optional. Keep polling even if storage is unavailable.
		}
	});
	pi.on("session_shutdown", () => {
		alive = false;
		clearInterval(timer);
	});
}
