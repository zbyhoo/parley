#!/usr/bin/env python3
"""Restart the Parley sessions open in Rex, so they run the installed version.

A session is restarted only when nothing can be lost: its manager and agents
are idle, no question waits for the user and the input line is empty. Busy
sessions are checked again until they finish. Run it in its own Rex tab, because
it also restarts the session that started it:

    rex run --label 'Restart Parley' --focus=false --keep-open -- \
        python3 .claude/skills/release/restart-sessions.py

Options: --dry-run (only show states), --only PROJECT, --hours N (default 12).
"""
import argparse, json, os, re, subprocess, sys, time

PROMPT = "\u276f"
DIM = re.compile(r"\x1b\[2m.*?\x1b\[0m")  # a suggestion of Claude Code, not a draft
CODES = re.compile(r"\x1b\[[0-9;:]*m")


class Gone(Exception):
    """The session was closed or replaced, so there is nothing to restart."""


def out(*cmd, cwd=None, check=True):
    r = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, timeout=30)
    if check and r.returncode:
        raise RuntimeError(f"{' '.join(cmd[:3])}: {r.stderr.strip()[:200]}")
    return r.stdout


def processes():
    rows = {}
    for line in out("ps", "-Awwo", "pid=,ppid=,command=").splitlines():
        pid, ppid, cmd = line.split(None, 2) if line.count(" ") else (0, 0, "")
        rows[int(pid)] = (int(ppid), cmd)
    return rows


def border(line):
    return bool(line.strip()) and set(line.strip()) <= {"\u2500"}


def session_id(cwd):
    """The only open session of this directory. It changes after /clear."""
    rows = [l for l in out("parley", "sessions", cwd=cwd).splitlines() if l.startswith("\u25cf")]
    ids = {i for l in rows for i in re.findall(r"\b[0-9a-f]{12}\b", l)}
    return ids.pop() if len(ids) == 1 else None


class Pane:
    def __init__(self, session, block, manager, server, shell, cwd):
        self.at = ["-s", session, "-b", block]
        self.manager, self.server, self.shell, self.cwd = manager, server, shell, cwd
        self.name, self.calm, self.state = os.path.basename(cwd), 0, ""

    def screen(self, dim=True):
        """Visible lines without colors, optionally without dimmed suggestions."""
        text = out("rex", "capture", *self.at, "--trim", "--format=vt")
        lines = (CODES.sub("", l if dim else DIM.sub("", l)).replace("\xa0", " ").rstrip() for l in text.splitlines())
        return [l for l in lines if l.strip()]

    def foreground(self):
        return json.loads(out("rex", "block", "call", *self.at, "process")).get("foreground") or {}

    def mode(self):
        line = next((l for l in self.screen()[-4:] if "mode on" in l or "edits on" in l), "")
        return re.sub(r"\(.*", "", line).strip()

    def input_empty(self):
        """One empty input line between two borders. Anything else counts as in use."""
        tail = self.screen(dim=False)[-14:]
        at = [i for i, l in enumerate(tail) if l.strip() == PROMPT]
        return any(0 < i < len(tail) - 1 and border(tail[i - 1]) and border(tail[i + 1]) for i in at[-1:])

    def busy(self):
        """Why the session must not be restarted now, or None."""
        rows = processes()
        if self.manager not in rows or self.foreground().get("pid") != self.manager:
            raise Gone
        # The tab name helper lives as long as the session, so it is not an agent.
        if any(ppid == self.server and not cmd.endswith(" team rex-tab") for ppid, cmd in rows.values()):
            return "pracują agenci"
        if any("esc to interrupt" in l for l in self.screen()[-14:]):
            return "zarządca pracuje"
        if not self.input_empty():
            return "czeka na Twoją odpowiedź albo ma wpisany tekst"
        return None

    def line(self):
        """The line being typed: the input of Claude Code or the last shell line."""
        lines = self.screen(dim=False)
        if self.foreground().get("pid") == self.shell:
            return lines[-1].strip() if lines else ""
        return next((l.strip() for l in reversed(lines[-14:]) if l.strip().startswith(PROMPT)), "")

    def send(self, text, pid):
        """Type into this very process. Confirm only if nothing else is on the line."""
        before = self.line()
        if self.foreground().get("pid") != pid:
            return False
        out("rex", "send", *self.at, text)
        time.sleep(0.4)
        if self.foreground().get("pid") != pid or self.line() != f"{before} {text}":
            return False
        out("rex", "send-key", *self.at, "enter")
        return True

    def restart(self):
        ident, mode = session_id(self.cwd), self.mode()
        if not ident:
            return "nie da się ustalić jednej sesji, zostawiam ją"
        if self.busy():
            return None
        if not self.send("/exit", self.manager):
            return "ktoś pisze w tym oknie, zostawiam ją"
        end = time.time() + 25
        while time.time() < end and self.foreground().get("pid") != self.shell:
            time.sleep(0.5)
        if self.foreground().get("pid") != self.shell:
            return "nie zamknęła się po /exit, zajrzyj do niej"
        time.sleep(1.5)
        if not self.send(f"parley resume {ident}", self.shell):
            return f"zamknięta. Wpisz w niej: parley resume {ident}"
        end = time.time() + 60
        while time.time() < end:
            time.sleep(1)
            if self.foreground().get("name") == "claude" and self.input_empty():
                time.sleep(2)
                now = self.mode()
                return "zrestartowana" + ("" if now == mode else f", UWAGA, inny tryb: {now or 'zwykły'}")
        return f"zamknięta, ale nie widać powrotu. Zajrzyj do niej, ID {ident}"


def panes():
    rows = processes()
    servers = {ppid: pid for pid, (ppid, cmd) in rows.items() if "parley team serve" in cmd}
    found = []
    listing = json.loads(out("rex", "ls", "--json"))
    listing = listing.get("sessions", listing) if isinstance(listing, dict) else listing
    for session in (s["session_id"] for s in listing):
        blocks = json.loads(out("rex", "block", "ls", "-s", session, "--json"))
        blocks = blocks.get("blocks", blocks) if isinstance(blocks, dict) else blocks
        for b in blocks:
            block = b.get("block_id") or b.get("id")
            try:
                fg = json.loads(out("rex", "block", "call", "-s", session, "-b", block, "process"))
            except (RuntimeError, ValueError):
                continue
            fg = fg.get("foreground") or {}
            if fg.get("pid") not in servers:
                continue
            cwd = out("lsof", "-a", "-p", str(fg["pid"]), "-d", "cwd", "-Fn").split("\nn")[-1].strip()
            if fg["name"] != "claude":
                print(f"{os.path.basename(cwd)}: pomijam, zarządcą nie jest Claude Code", flush=True)
                continue
            shell = rows[fg["pid"]][0]
            if not re.search(r"(^|[-/])(zsh|bash|fish)\b", rows.get(shell, (0, ""))[1]):
                print(f"{os.path.basename(cwd)}: pomijam, nie działa w zwykłej powłoce", flush=True)
                continue
            found.append(Pane(session, block, fg["pid"], servers[fg["pid"]], shell, cwd))
    return found


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--dry-run", action="store_true")
    p.add_argument("--only")
    p.add_argument("--hours", type=float, default=12)
    a = p.parse_args()
    todo = [x for x in panes() if not a.only or x.name == a.only]
    if a.dry_run:
        for x in todo:
            print(f"{x.name}  {session_id(x.cwd)}  {x.busy() or 'gotowa do restartu'}")
        return
    rows, pid, parents = processes(), os.getpid(), set()
    while pid in rows and pid not in parents:
        parents.add(pid)
        pid = rows[pid][0]
    if any(x.manager in parents for x in todo):
        sys.exit("Uruchom mnie w osobnej karcie Rex, bo restartuję też tę sesję (patrz opis na górze pliku).")
    end = time.time() + a.hours * 3600
    while todo and time.time() < end:
        for x in list(todo):
            done = False
            try:
                why = x.busy()
                x.calm = 0 if why else x.calm + 1
                state = why or "bezczynna"
                # Two calm checks in a row, so a pause between steps does not count.
                if x.calm >= 2:
                    result = x.restart()
                    done, state = result is not None, result or "znów pracuje"
            except Gone:
                done, state = True, "zamknięta lub otwarta na nowo przez Ciebie"
            except Exception as e:  # one broken pane must not stop the others
                x.errors = getattr(x, "errors", 0) + 1
                done, state = x.errors > 4, f"błąd: {e}"
            if state != x.state:
                print(f"{time.strftime('%H:%M')}  {x.name}: {state}", flush=True)
                x.state = state
            if done:
                todo.remove(x)
        time.sleep(15)
    print("Koniec." if not todo else "Nie zrestartowano: " + ", ".join(x.name for x in todo))


if __name__ == "__main__":
    main()
