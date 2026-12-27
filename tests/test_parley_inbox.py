"""Izolowane testy odbiornika, bez Hermesa, demona i modeli."""
import concurrent.futures
import fcntl
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/parley-inbox.py"


class Inbox(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir=ROOT, prefix="SECRET ?#")
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        state = self.home / ".local/state/parley"
        self.service = state / "service"
        self.service.mkdir(mode=0o700, parents=True)
        self.cursor = state / "inbox/cursor.json"
        self.policy = self.service / "policy.json"
        self.allow()
        self.path = self.service / "state.sqlite"
        self.db = sqlite3.connect(self.path, isolation_level=None)
        self.addCleanup(self.db.close)
        self.path.chmod(0o600)
        self.db.executescript("""
            PRAGMA user_version=1;
            PRAGMA journal_mode=WAL;
            CREATE TABLE events(seq INTEGER PRIMARY KEY AUTOINCREMENT,id,team,status,ms);
            CREATE TABLE jobs(id TEXT PRIMARY KEY,team,status,project,task,request,spec,result,launch,turn);
            CREATE TABLE launches(token PRIMARY KEY,team,cwd,native);
        """)
        self.db.execute("INSERT INTO launches VALUES('SECRET_TOKEN','team',?,'SECRET_NATIVE')",
                        (str(self.home),))

    def allow(self, observe=True):
        agent = dict(name="a", backend="codex", task="SECRET_PROMPT")
        plan = dict(agents=[agent], mcp="read")
        project = dict(path=str(self.home), observe=observe, tasks={"audit": plan})
        self.policy.write_text(json.dumps({"demo": project}))
        self.policy.chmod(0o600)

    def event(self, n, status, *, chat=False, project="demo", task="audit"):
        job = f"{n:012x}"
        team = "team" if chat else job
        meta = (None, None, None, "SECRET_TOKEN") if chat else (project, task, "SECRET_KEY", None)
        self.db.execute("""INSERT OR REPLACE INTO jobs
            (id,team,status,project,task,request,launch,spec,result,turn)
            VALUES(?,?,?,?,?,?,?,'SECRET_SPEC','SECRET_RESULT','SECRET_TURN')""",
                        (job, team, status, *meta))
        self.db.execute("INSERT INTO events(id,team,status,ms) VALUES(?,?,?,123)",
                        (job, team, status))
        return job

    def invoke(self, error=False):
        r = subprocess.run([sys.executable, "-I", "-B", str(SCRIPT)], cwd=self.home,
                           env={"HOME": str(self.home)}, capture_output=True, timeout=5)
        self.assertEqual(r.returncode != 0, error, r.stderr)
        self.assertNotIn(b"SECRET", r.stdout + r.stderr)
        self.assertNotIn(b"Traceback", r.stderr)
        if not error:
            self.assertEqual(r.stderr, b"")
        return r.stdout.decode()

    def test_baseline_wal_filter_and_coalescing(self):
        self.event(1, "failed")
        self.assertEqual(self.invoke(), "")
        self.assertEqual(self.cursor.stat().st_mode & 0o777, 0o600)
        self.assertEqual(self.cursor.parent.stat().st_mode & 0o777, 0o700)
        for status in ("queued", "launching", "running", "idle", "awaiting_coordinator",
                       "cancelling", "superseded", "turn_finished", "unknown"):
            self.event(2, status)
        self.event(3, "needs_decision", chat=True)
        self.event(3, "running", chat=True)
        self.assertEqual(self.invoke(), "")
        self.assertEqual(json.loads(self.cursor.read_text())["seq"], 12)
        self.event(4, "needs_decision")
        done = self.event(4, "done")
        self.event(4, "done")
        turn = self.event(5, "coordinator_finished", chat=True)
        self.event(6, "done", chat=True)
        self.event(7, "coordinator_finished")
        self.path.chmod(0o400)
        before = self.db.execute("PRAGMA data_version").fetchone()
        self.assertEqual(self.invoke().splitlines(), [
            f"Parley · demo · {done} · zadanie zakończone",
            f"Parley · demo · {turn} · koordynator zakończył turę",
        ])
        self.event(4, "done")
        self.assertEqual(self.db.execute("PRAGMA data_version").fetchone(), before)
        self.assertEqual(self.invoke(), "")

    def test_coordinator_queue_and_revocation(self):
        self.invoke()
        policy = json.loads(self.policy.read_text())
        tasks = policy["demo"]["tasks"]
        tasks["edit"] = dict(coordinator=dict(write=True, prompt="SECRET_PROMPT"))
        tasks["disabled"] = dict(coordinator=dict(write=False, prompt="SECRET_PROMPT"))
        self.policy.write_text(json.dumps(policy))
        done = self.event(1, "coordinator_finished", task="edit")
        ask = self.event(2, "needs_decision", task="edit")
        denied = self.event(3, "denied", task="edit")
        self.event(4, "done", task="edit")
        self.event(5, "coordinator_finished", task="disabled")
        self.assertEqual(self.invoke().splitlines(), [
            f"Parley · demo · {done} · koordynator zakończył turę",
            f"Parley · demo · {ask} · potrzebna decyzja",
            f"Parley · demo · {denied} · odmowa wykonania",
        ])
        self.event(6, "coordinator_finished", task="edit")
        self.allow()
        self.assertEqual(self.invoke(), "")

    def test_future_database_does_not_move_cursor(self):
        self.invoke()
        old = self.cursor.read_bytes()
        self.event(1, "done")
        self.db.execute("PRAGMA user_version=2")
        self.db.close()
        before = self.path.read_bytes()
        self.assertEqual(self.invoke(error=True), "")
        self.assertEqual(self.cursor.read_bytes(), old)
        self.assertEqual(self.path.read_bytes(), before)

    def test_denied_projects_and_revocation(self):
        self.invoke()
        self.event(1, "done", project="SECRET_BAD")
        self.event(2, "failed", task="SECRET_OTHER")
        self.event(3, "coordinator_finished", chat=True)
        self.allow(observe=False)
        self.assertEqual(self.invoke(), "")
        self.allow()
        self.assertEqual(self.invoke(), "")
        self.assertEqual(json.loads(self.cursor.read_text())["seq"], 3)

    def test_parallel_runs_and_lock(self):
        self.invoke()
        states = ("failed", "needs_decision", "limit", "denied", "uncertain", "interrupted", "cancelled")
        ids = [self.event(i, status) for i, status in enumerate(states)]
        with self.cursor.with_name("inbox.lock").open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            self.assertEqual(self.invoke(), "")
        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            outputs = list(pool.map(lambda _: self.invoke(), range(4)))
        self.assertEqual(sum(bool(x) for x in outputs), 1)
        self.assertEqual([s.split(" · ")[2] for s in "".join(outputs).splitlines()], ids)
        self.assertEqual(self.invoke(), "")

    def test_private_files_and_no_replay_after_database_reset(self):
        self.event(1, "done")
        self.invoke()
        old = self.cursor.read_bytes()
        self.event(2, "limit")
        for path in (self.path, self.policy, self.cursor):
            path.chmod(0o644)
            self.assertEqual(self.invoke(error=True), "")
            self.assertEqual(self.cursor.read_bytes(), old)
            path.chmod(0o600)
        self.db.execute("DELETE FROM events")
        self.db.execute("DELETE FROM sqlite_sequence")
        self.event(3, "failed")
        self.assertEqual(self.invoke(), "")
        self.assertIn(self.event(4, "done"), self.invoke())
        self.cursor.write_text("SECRET_INVALID")
        self.assertEqual(self.invoke(error=True), "")
        self.cursor.unlink()
        self.cursor.symlink_to(self.policy)
        self.assertEqual(self.invoke(error=True), "")
        self.assertTrue(self.cursor.is_symlink())

    def test_missing_database_does_not_create_it(self):
        self.db.close()
        self.path.unlink()
        self.assertEqual(self.invoke(), "")
        self.assertFalse(self.path.exists())

    def test_decision_returns_after_progress_and_clean_shutdown(self):
        self.invoke()
        job = self.event(1, "needs_decision", chat=True)
        self.assertIn(job, self.invoke())
        self.event(1, "running", chat=True)
        self.event(1, "needs_decision", chat=True)
        self.assertEqual(self.db.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()[0], 0)
        self.db.close()
        # macOS może zachować puste pliki pomocnicze po zamknięciu.
        for suffix in ("-wal", "-shm"):
            Path(str(self.path) + suffix).unlink(missing_ok=True)
        self.path.chmod(0o400)
        self.assertIn(job, self.invoke())
        self.assertEqual(self.invoke(), "")

    def test_ambiguous_alias_is_not_disclosed(self):
        self.invoke()
        self.event(1, "coordinator_finished", chat=True)
        policy = json.loads(self.policy.read_text())
        policy["alias"] = policy["demo"]
        self.policy.write_text(json.dumps(policy))
        self.assertEqual(self.invoke(), "")

    def test_delivery_failure_does_not_replay(self):
        self.invoke()
        self.event(1, "done")
        with open(os.devnull, "rb") as readonly:
            result = subprocess.run([sys.executable, "-I", "-B", str(SCRIPT)],
                                    env={"HOME": str(self.home)}, stdout=readonly,
                                    stderr=subprocess.PIPE, timeout=5)
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn(b"SECRET", result.stderr)
        self.assertEqual(self.invoke(), "")


if __name__ == "__main__":
    unittest.main()
