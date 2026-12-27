#!/usr/bin/env python3
"""Hermes no_agent: uruchamiaj okresowo przez python3 -I scripts/parley-inbox.py.

Pierwszy odczyt ustala punkt początkowy. Kursor zapisujemy przed wypisaniem
wiadomości, więc awaria odbiorcy może zgubić wiadomość, ale nie ponowi wysyłki.
Lokalny odczyt obejmuje zadania z policy.json niezależnie od ustawienia MCP.
Dla sesji interaktywnych wymagane jest observe=true i jednoznaczna nazwa.
"""
import contextlib
import fcntl
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import sys
import tempfile


MESSAGES = {
    "done": "zadanie zakończone",
    "coordinator_finished": "koordynator zakończył turę",
    "needs_decision": "potrzebna decyzja",
    "failed": "błąd zadania",
    "limit": "osiągnięto limit",
    "denied": "odmowa wykonania",
    "uncertain": "wynik niepewny, sprawdź przed ponowieniem",
    "interrupted": "przerwano",
    "cancelled": "anulowano",
}
NAME = re.compile(r"[A-Za-z0-9_][A-Za-z0-9_-]{0,127}")
JOB = re.compile(r"[0-9a-f]{12}")


def private(info, directory=False):
    valid = stat.S_ISDIR(info.st_mode) if directory else (
        stat.S_ISREG(info.st_mode) and info.st_nlink == 1
    )
    if not valid or info.st_uid != os.geteuid() or info.st_mode & 0o077:
        raise PermissionError


def read_json(path, limit):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as source:
        private(os.fstat(fd))
        data = source.read(limit + 1)
        if len(data) > limit:
            raise ValueError
        return json.loads(data)


def save(path, cursor):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as tmp:
        name = tmp.name
        try:
            tmp.write(json.dumps(cursor).encode("ascii"))
            tmp.flush()
            os.fsync(tmp.fileno())
            os.replace(name, path)
        finally:
            Path(name).unlink(missing_ok=True)
    fd = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def permissions(path):
    try:
        policy = read_json(path, 1024 * 1024)
    except FileNotFoundError:
        return {}, {}
    tasks = {}
    observed = {}
    for name, project in policy.items():
        cwd = project["path"]
        if not NAME.fullmatch(name) or not os.path.isdir(cwd) or os.path.realpath(cwd) != cwd:
            continue
        if project.get("observe") is True:
            # Nie wybieraj przypadkowej nazwy przy kilku aliasach tego samego katalogu.
            observed[cwd] = name if cwd not in observed else None
        for key, plan in project.get("tasks", {}).items():
            if not NAME.fullmatch(key):
                continue
            coordinator = plan.get("coordinator")
            if plan.get("agents") and "coordinator" not in plan:
                tasks[name, key] = "done"
            elif ("agents" not in plan and isinstance(coordinator, dict)
                  and coordinator.get("write") is True
                  and isinstance(coordinator.get("prompt"), str)
                  and coordinator["prompt"].strip()):
                tasks[name, key] = "coordinator_finished"
    return tasks, observed


# Sprawdzaj aktualny stan, aby nie wysłać pytania rozstrzygniętego między odczytami.
# Nigdy nie pobieraj treści zleceń, wyników, kluczy ani identyfikatorów natywnych.
EVENTS = """
SELECT e.id, e.status, j.project, j.task, j.request IS NOT NULL, l.cwd
FROM events e JOIN jobs j ON j.id=e.id AND j.team=e.team
LEFT JOIN launches l ON l.token=j.launch AND l.team=j.team
WHERE e.seq>:after AND e.seq<=:end AND e.status=j.status
  AND e.seq=(SELECT MAX(seq) FROM events WHERE id=e.id)
  AND ((SELECT status FROM events WHERE id=e.id AND seq<=:after
        ORDER BY seq DESC LIMIT 1) IS NOT e.status
       OR EXISTS (SELECT 1 FROM events WHERE id=e.id AND seq>:after AND status<>e.status))
ORDER BY e.seq
"""


def notifications(db, after, end, policy):
    tasks, observed = permissions(policy)
    for job, status, project, task, queued, cwd in db.execute(EVENTS, {"after": after, "end": end}):
        if status not in MESSAGES or not JOB.fullmatch(job):
            continue
        if queued:
            success = tasks.get((project, task))
            if not success or (status in ("done", "coordinator_finished") and status != success):
                continue
        else:
            project = observed.get(cwd)
            if not project or status == "done":
                continue
        yield f"Parley · {project} · {job} · {MESSAGES[status]}"


def standalone_stamp(database):
    for suffix in ("-wal", "-shm", "-journal"):
        try:
            Path(str(database) + suffix).lstat()
        except FileNotFoundError:
            continue
        return None
    info = database.lstat()
    private(info)
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


@contextlib.contextmanager
def snapshot(database):
    uri = database.as_uri() + "?mode=ro"
    # SQLite na macOS może odmówić odczytu po zamknięciu ostatniego pisarza.
    # Nie ignoruj żywego WAL. Odrzuć cały odczyt, jeśli plik zmienił się w trakcie.
    stamp = standalone_stamp(database)
    if stamp is not None:
        uri += "&immutable=1"
    with contextlib.closing(sqlite3.connect(uri, uri=True, timeout=1, isolation_level=None)) as db:
        db.execute("PRAGMA query_only=ON")
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("BEGIN")
        if db.execute("PRAGMA user_version").fetchone() != (1,):
            raise ValueError
        yield db
    if stamp is not None and standalone_stamp(database) != stamp:
        raise ValueError


def collect(database, path):
    try:
        previous = read_json(path, 1024)
        after = previous["seq"]
        if type(after) is not int or after < 0:
            raise ValueError
    except FileNotFoundError:
        previous, after = None, 0

    with snapshot(database) as db:
        last = db.execute("SELECT seq,id,ms FROM events ORDER BY seq DESC LIMIT 1").fetchone()
        end, job, ms = last or (0, "", 0)
        current = {"seq": end, "id": job, "ms": ms}
        if current == previous:
            return []
        # Po wymianie bazy nie odtwarzaj historycznych powiadomień.
        same = previous is not None and (not after or db.execute(
            "SELECT id,ms FROM events WHERE seq=?", (after,)
        ).fetchone() == (previous["id"], previous["ms"]))
        lines = list(notifications(db, after, end, database.with_name("policy.json"))) if same else []
    save(path, current)
    return lines


def main():
    os.umask(0o077)
    root = Path(os.environ["HOME"]) / ".local/state/parley"
    database = root / "service/state.sqlite"
    try:
        private(database.parent.lstat(), directory=True)
        private(database.lstat())
    except FileNotFoundError:
        return
    folder = root / "inbox"
    folder.mkdir(mode=0o700, exist_ok=True)
    private(folder.lstat(), directory=True)
    flags = os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK
    with os.fdopen(os.open(folder / "inbox.lock", flags, 0o600), "r+b") as lock:
        private(os.fstat(lock.fileno()))
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return
        lines = collect(database, folder / "cursor.json")
        if lines:
            sys.stdout.buffer.write(("\n".join(lines) + "\n").encode("utf-8"))
            sys.stdout.buffer.flush()


if __name__ == "__main__":
    try:
        main()
    except Exception:
        sys.exit("Parley · błąd odczytu zdarzeń lub zapisu kursora")
