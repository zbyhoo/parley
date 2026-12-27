//! Small, synchronous binding to the system SQLite. All application data is
//! bound, SQL is static. A connection is confined to its owning thread.
use anyhow::{Result, bail, ensure};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr::{null, null_mut};

type Handle = *mut c_void;
#[link(name = "sqlite3")]
unsafe extern "C" {
    fn sqlite3_open_v2(
        path: *const c_char,
        db: *mut Handle,
        flags: c_int,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close(db: Handle) -> c_int;
    fn sqlite3_errmsg(db: Handle) -> *const c_char;
    fn sqlite3_extended_errcode(db: Handle) -> c_int;
    fn sqlite3_busy_timeout(db: Handle, ms: c_int) -> c_int;
    fn sqlite3_prepare_v2(
        db: Handle,
        sql: *const c_char,
        n: c_int,
        s: *mut Handle,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_bind_text(
        s: Handle,
        i: c_int,
        value: *const c_char,
        n: c_int,
        dtor: Option<unsafe extern "C" fn(Handle)>,
    ) -> c_int;
    fn sqlite3_step(s: Handle) -> c_int;
    fn sqlite3_column_text(s: Handle, i: c_int) -> *const u8;
    fn sqlite3_column_bytes(s: Handle, i: c_int) -> c_int;
    fn sqlite3_finalize(s: Handle) -> c_int;
}

#[derive(Debug)]
pub(super) struct Busy;
impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SQLite busy")
    }
}
impl std::error::Error for Busy {}
pub(super) struct Db(Handle);
struct Statement(Handle);
impl Drop for Db {
    fn drop(&mut self) {
        unsafe {
            sqlite3_close(self.0);
        }
    }
}
impl Drop for Statement {
    fn drop(&mut self) {
        unsafe {
            sqlite3_finalize(self.0);
        }
    }
}
impl Db {
    pub fn private_file(path: &Path, create: bool) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        // SQLite derives WAL and SHM permissions from the database. Publish a
        // closed 0600 file before opening it: closing another descriptor later
        // could release a concurrent SQLite connection's POSIX locks.
        let meta = match std::fs::symlink_metadata(path) {
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => {
                let empty =
                    tempfile::NamedTempFile::new_in(path.parent().expect("database directory"))?
                        .into_temp_path();
                if let Err(e) = empty.persist_noclobber(path)
                    && e.error.kind() != std::io::ErrorKind::AlreadyExists
                {
                    return Err(e.error.into());
                }
                std::fs::symlink_metadata(path)?
            }
            result => result?,
        };
        ensure!(
            meta.is_file() && meta.nlink() == 1 && meta.uid() == unsafe { libc::geteuid() },
            "unsafe database file"
        );
        Ok(())
    }

    // Probe existing files read-only. Even closing the last writable WAL
    // connection can checkpoint pages into a database we must leave alone.
    pub fn open_v1(path: &Path, wait: i32, create: bool) -> Result<Self> {
        let db = if !create || path.try_exists()? {
            let probe = Self::read_only(path, wait)?;
            // Only a hot rollback journal needs a writable handle to restore
            // the committed state before SQLite can tell us its version.
            const SQLITE_READONLY_ROLLBACK: c_int = 8 | (3 << 8);
            if let Err(error) = probe.version_v1()
                && unsafe { sqlite3_extended_errcode(probe.0) } != SQLITE_READONLY_ROLLBACK
            {
                return Err(error);
            }
            drop(probe);
            Self::open_existing(path, wait)?
        } else {
            Self::open(path, wait)?
        };
        db.version_v1()?;
        Ok(db)
    }

    pub fn version_v1(&self) -> Result<i32> {
        let rows = self.rows("PRAGMA user_version", &[])?;
        match rows.first().map(String::as_str) {
            Some("0") => Ok(0),
            Some("1") => Ok(1),
            Some(version) => bail!("Unsupported SQLite schema version {version} (expected 0 or 1)"),
            None => bail!("Missing SQLite schema version"),
        }
    }

    pub fn init_v1(&self, setup: impl FnOnce() -> Result<()>) -> Result<()> {
        if self.version_v1()? == 0 {
            self.transaction(|| {
                if self.version_v1()? == 0 {
                    setup()?;
                    self.run("PRAGMA user_version=1", &[])?;
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    pub fn open(path: &Path, wait: i32) -> Result<Self> {
        Self::connect(path, wait, 2 | 4)
    }
    pub fn open_existing(path: &Path, wait: i32) -> Result<Self> {
        Self::connect(path, wait, 2) // READWRITE, never CREATE
    }
    pub fn read_only(path: &Path, wait: i32) -> Result<Self> {
        Self::connect(path, wait, 1)
    }
    fn connect(path: &Path, wait: i32, flags: i32) -> Result<Self> {
        let path = path
            .parent()
            .unwrap()
            .canonicalize()?
            .join(path.file_name().unwrap());
        let name = CString::new(path.as_os_str().as_encoded_bytes())?;
        Self::connect_name(name, wait, flags)
    }

    // Only for a standalone database. The caller must check for WAL and
    // concurrent changes both before and after reading the snapshot.
    pub fn immutable(path: &Path) -> Result<Self> {
        use std::fmt::Write;
        let mut uri = String::from("file:");
        let path = path
            .parent()
            .unwrap()
            .canonicalize()?
            .join(path.file_name().unwrap());
        for &b in path.as_os_str().as_encoded_bytes() {
            if b.is_ascii_alphanumeric() || b"/._-".contains(&b) {
                uri.push(b as char);
            } else {
                write!(uri, "%{b:02X}")?;
            }
        }
        uri.push_str("?immutable=1");
        Self::connect_name(CString::new(uri)?, 0, 1 | 0x40) // READONLY | URI
    }

    fn connect_name(name: CString, wait: i32, flags: i32) -> Result<Self> {
        let mut p = null_mut();
        // SQLITE_OPEN_NOFOLLOW. Caller owns the private parent directory.
        let rc = unsafe { sqlite3_open_v2(name.as_ptr(), &mut p, flags | 0x01000000, null()) };
        ensure!(!p.is_null(), "SQLite allocation failed");
        let db = Self(p);
        db.check(rc)?;
        db.check(unsafe { sqlite3_busy_timeout(p, wait) })?;
        Ok(db)
    }

    fn check(&self, rc: i32) -> Result<()> {
        if matches!(rc, 5 | 6) {
            return Err(Busy.into());
        } // SQLITE_BUSY / SQLITE_LOCKED
        if rc != 0 {
            let msg = unsafe { CStr::from_ptr(sqlite3_errmsg(self.0)) };
            bail!("SQLite: {}", msg.to_string_lossy())
        }
        Ok(())
    }

    pub fn scan(
        &self,
        sql: &str,
        params: &[&str],
        mut visit: impl FnMut(&str) -> bool,
    ) -> Result<()> {
        let sql = CString::new(sql)?;
        let mut ptr = null_mut();
        // Parameter strings live until the statement guard is dropped (SQLITE_STATIC).
        unsafe {
            self.check(sqlite3_prepare_v2(
                self.0,
                sql.as_ptr(),
                -1,
                &mut ptr,
                null_mut(),
            ))?;
            ensure!(!ptr.is_null(), "empty SQL");
            let s = Statement(ptr);
            for (i, p) in params.iter().enumerate() {
                self.check(sqlite3_bind_text(
                    s.0,
                    i as i32 + 1,
                    p.as_ptr().cast(),
                    p.len().try_into()?,
                    None,
                ))?;
            }
            loop {
                match sqlite3_step(s.0) {
                    101 => return Ok(()),
                    100 => {
                        let p = sqlite3_column_text(s.0, 0);
                        ensure!(!p.is_null(), "expected non-null text");
                        let len = sqlite3_column_bytes(s.0, 0) as usize;
                        // This slice is consumed before advancing or finalizing the statement.
                        if !visit(std::str::from_utf8(std::slice::from_raw_parts(p, len))?) {
                            return Ok(());
                        }
                    }
                    rc => return self.check(rc),
                }
            }
        }
    }

    pub fn run(&self, sql: &str, p: &[&str]) -> Result<()> {
        self.scan(sql, p, |_| true)
    }
    pub fn rows(&self, sql: &str, p: &[&str]) -> Result<Vec<String>> {
        let mut rows = vec![];
        self.scan(sql, p, |s| {
            rows.push(s.to_owned());
            true
        })?;
        Ok(rows)
    }
    pub fn transaction<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        self.with_transaction("BEGIN IMMEDIATE", f)
    }
    pub fn snapshot<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        self.with_transaction("BEGIN", f)
    }
    fn with_transaction<T>(&self, begin: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
        self.run(begin, &[])?;
        let outcome = f().and_then(|v| {
            self.run("COMMIT", &[])?;
            Ok(v)
        });
        if outcome.is_err() {
            let _ = self.run("ROLLBACK", &[]);
        }
        outcome
    }
}
