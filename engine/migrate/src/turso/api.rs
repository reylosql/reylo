//! The binding to Turso's C API (`sdk-kit/turso.h`), as the library of a release exports it.

use super::library::{self, Locked};
use crate::sql::split_statements;
use crate::Dialect;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

// turso_status_code_t
const OK: i32 = 0;
const DONE: i32 = 1;
const ROW: i32 = 2;
const IO: i32 = 3;
// turso_type_t
const INTEGER: i32 = 1;
const REAL: i32 = 2;
const TEXT: i32 = 3;
const BLOB: i32 = 4;

/// turso_database_config_t, as it has been since 0.8.0. A later release may add a field at its end,
/// which it reads as unset from the zeros after these.
#[repr(C)]
struct Config {
    async_io: u64,
    path: *const c_char,
    experimental_features: *const c_char,
    vfs: *const c_char,
    encryption_cipher: *const c_char,
    encryption_hexkey: *const c_char,
    page_codec: *const c_void,
    open_flags: u32,
    later: [u32; 33],
}

type Error = *mut *const c_char;

/// The functions of the C API this binding calls.
struct Api {
    database_new: unsafe extern "C" fn(*const Config, *mut *const c_void, Error) -> i32,
    database_open: unsafe extern "C" fn(*const c_void, Error) -> i32,
    database_connect: unsafe extern "C" fn(*const c_void, *mut *mut c_void, Error) -> i32,
    database_deinit: unsafe extern "C" fn(*const c_void),
    connection_prepare_single: unsafe extern "C" fn(*const c_void, *const c_char, *mut *mut c_void, Error) -> i32,
    connection_prepare_first: unsafe extern "C" fn(*const c_void, *const c_char, *mut *mut c_void, *mut usize, Error) -> i32,
    connection_close: unsafe extern "C" fn(*const c_void, Error) -> i32,
    connection_deinit: unsafe extern "C" fn(*const c_void),
    statement_step: unsafe extern "C" fn(*const c_void, Error) -> i32,
    statement_run_io: unsafe extern "C" fn(*const c_void, Error) -> i32,
    statement_finalize: unsafe extern "C" fn(*const c_void, Error) -> i32,
    statement_deinit: unsafe extern "C" fn(*const c_void),
    statement_column_count: unsafe extern "C" fn(*const c_void) -> i64,
    statement_column_name: unsafe extern "C" fn(*const c_void, usize) -> *const c_char,
    statement_row_value_kind: unsafe extern "C" fn(*const c_void, usize) -> i32,
    statement_row_value_bytes_count: unsafe extern "C" fn(*const c_void, usize) -> i64,
    statement_row_value_bytes_ptr: unsafe extern "C" fn(*const c_void, usize) -> *const c_char,
    statement_row_value_int: unsafe extern "C" fn(*const c_void, usize) -> i64,
    statement_row_value_double: unsafe extern "C" fn(*const c_void, usize) -> f64,
    statement_bind_positional_text: unsafe extern "C" fn(*const c_void, usize, *const c_char, usize) -> i32,
    str_deinit: unsafe extern "C" fn(*const c_char),
}

impl Api {
    fn load(library: &'static libloading::Library) -> Result<Api, String> {
        macro_rules! f {
            ($name:literal) => {
                // SAFETY: each symbol's type is its declaration in turso.h.
                *unsafe { library.get(concat!("turso_", $name, "\0").as_bytes()) }.map_err(|e| format!("Turso's library has no turso_{}: {e}", $name))?
            };
        }
        Ok(Api {
            database_new: f!("database_new"),
            database_open: f!("database_open"),
            database_connect: f!("database_connect"),
            database_deinit: f!("database_deinit"),
            connection_prepare_single: f!("connection_prepare_single"),
            connection_prepare_first: f!("connection_prepare_first"),
            connection_close: f!("connection_close"),
            connection_deinit: f!("connection_deinit"),
            statement_step: f!("statement_step"),
            statement_run_io: f!("statement_run_io"),
            statement_finalize: f!("statement_finalize"),
            statement_deinit: f!("statement_deinit"),
            statement_column_count: f!("statement_column_count"),
            statement_column_name: f!("statement_column_name"),
            statement_row_value_kind: f!("statement_row_value_kind"),
            statement_row_value_bytes_count: f!("statement_row_value_bytes_count"),
            statement_row_value_bytes_ptr: f!("statement_row_value_bytes_ptr"),
            statement_row_value_int: f!("statement_row_value_int"),
            statement_row_value_double: f!("statement_row_value_double"),
            statement_bind_positional_text: f!("statement_bind_positional_text"),
            str_deinit: f!("str_deinit"),
        })
    }

    /// The message an error parameter holds, freed, else the status's number.
    fn error(&self, status: i32, message: *const c_char) -> String {
        if message.is_null() {
            return format!("Turso's engine failed with status {status}");
        }
        // SAFETY: a string Turso's engine allocated, which it frees.
        let text = unsafe { CStr::from_ptr(message) }.to_string_lossy().into_owned();
        unsafe { (self.str_deinit)(message) };
        text
    }
}

/// Turso's engine at one release, its library loaded.
#[derive(Clone, Copy)]
pub struct Turso {
    api: &'static Api,
}

/// Each release this process loaded, by its library's path, and keeps loaded until it ends.
static LOADED: LazyLock<Mutex<HashMap<PathBuf, Turso>>> = LazyLock::new(Default::default);

impl Turso {
    /// The engine at the release `locked` names, its library fetched where it must be.
    pub fn load(locked: &Locked) -> Result<Turso, String> {
        if (0..8).any(|minor| locked.version.starts_with(&format!("0.{minor}."))) {
            return Err(format!("{} locks Turso {}, older than the 0.8.0 Reylo Migrate reads", locked.lockfile.display(), locked.version));
        }
        let path = library::provide(locked)?;
        let mut loaded = LOADED.lock().unwrap();
        if let Some(turso) = loaded.get(&path) {
            return Ok(*turso);
        }
        // SAFETY: the library Turso published for this release, checked as it was fetched; its
        // initializers run as any library's do. It is never unloaded.
        let library: &'static libloading::Library = Box::leak(Box::new(unsafe { libloading::Library::new(&path) }.map_err(|e| format!("cannot load {}: {e}", path.display()))?));
        let turso = Turso { api: Box::leak(Box::new(Api::load(library)?)) };
        loaded.insert(path, turso);
        Ok(turso)
    }
}

/// One connection to a database file on Turso's engine, the file opened for it alone.
pub struct Connection {
    api: &'static Api,
    database: *const c_void,
    connection: *mut c_void,
}

// SAFETY: Turso's handles are safe to use from any thread, one call at a time, which `&mut self`
// on every call that runs a statement keeps to.
unsafe impl Send for Connection {}

/// A statement prepared on a connection, finalized and freed when it goes.
struct Statement {
    api: &'static Api,
    handle: *mut c_void,
}

impl Drop for Statement {
    fn drop(&mut self) {
        let api = self.api;
        let mut error = std::ptr::null();
        // SAFETY: a statement this binding prepared, finalized once, then freed.
        unsafe {
            let status = (api.statement_finalize)(self.handle, &mut error);
            if !error.is_null() {
                api.error(status, error);
            }
            (api.statement_deinit)(self.handle);
        }
    }
}

impl Statement {
    /// One step: true where it made a row, false where the statement is done.
    fn step(&mut self) -> Result<bool, String> {
        let api = self.api;
        loop {
            let mut error = std::ptr::null();
            // SAFETY: a live statement.
            match unsafe { (api.statement_step)(self.handle, &mut error) } {
                ROW => return Ok(true),
                DONE => return Ok(false),
                IO => {
                    let status = unsafe { (api.statement_run_io)(self.handle, &mut error) };
                    if status != OK {
                        return Err(api.error(status, error));
                    }
                }
                status => return Err(api.error(status, error)),
            }
        }
    }

    fn columns(&self) -> Vec<String> {
        let api = self.api;
        // SAFETY: a live statement; each name is Turso's to free.
        let count = unsafe { (api.statement_column_count)(self.handle) }.max(0) as usize;
        (0..count)
            .map(|i| unsafe {
                let name = (api.statement_column_name)(self.handle, i);
                if name.is_null() {
                    return String::new();
                }
                let text = CStr::from_ptr(name).to_string_lossy().into_owned();
                (api.str_deinit)(name);
                text
            })
            .collect()
    }

    /// The row a step made, every value as text as SQLite's are read: an integer and a real as Rust
    /// writes them, a blob's bytes in hexadecimal after `\x`.
    fn row(&self, columns: usize) -> Vec<Option<String>> {
        let api = self.api;
        (0..columns)
            .map(|i| unsafe {
                // SAFETY: a statement on a row; the bytes are valid until its next step.
                match (api.statement_row_value_kind)(self.handle, i) {
                    INTEGER => Some((api.statement_row_value_int)(self.handle, i).to_string()),
                    REAL => Some((api.statement_row_value_double)(self.handle, i).to_string()),
                    kind @ (TEXT | BLOB) => {
                        let len = (api.statement_row_value_bytes_count)(self.handle, i).max(0) as usize;
                        let ptr = (api.statement_row_value_bytes_ptr)(self.handle, i);
                        let bytes = if ptr.is_null() { &[][..] } else { std::slice::from_raw_parts(ptr as *const u8, len) };
                        Some(if kind == TEXT { String::from_utf8_lossy(bytes).into_owned() } else { bytes.iter().fold(String::from("\\x"), |hex, b| hex + &format!("{b:02x}")) })
                    }
                    _ => None,
                }
            })
            .collect()
    }
}

/// The text of `sql` as C reads it: a statement holding a NUL can't be one.
fn c_string(text: &str) -> Result<CString, String> {
    CString::new(text).map_err(|_| "a statement can't hold a NUL character".to_string())
}

impl Connection {
    /// Opens `path` (`:memory:` for a database of its own) with the experimental features named.
    pub fn open(turso: Turso, path: &str, experimental: &[String]) -> Result<Connection, String> {
        let api = turso.api;
        let path_c = c_string(path)?;
        let features = c_string(&experimental.join(","))?;
        let config = Config {
            async_io: 0,
            path: path_c.as_ptr(),
            experimental_features: if experimental.is_empty() { std::ptr::null() } else { features.as_ptr() },
            vfs: std::ptr::null(),
            encryption_cipher: std::ptr::null(),
            encryption_hexkey: std::ptr::null(),
            page_codec: std::ptr::null(),
            open_flags: 0,
            later: [0; 33],
        };
        let mut database = std::ptr::null();
        let mut error = std::ptr::null();
        // SAFETY: the config and the strings it points to outlive the call, which copies them.
        let status = unsafe { (api.database_new)(&config, &mut database, &mut error) };
        if status != OK {
            return Err(api.error(status, error));
        }
        let status = unsafe { (api.database_open)(database, &mut error) };
        if status != OK {
            let message = api.error(status, error);
            unsafe { (api.database_deinit)(database) };
            return Err(message);
        }
        let mut connection = std::ptr::null_mut();
        let status = unsafe { (api.database_connect)(database, &mut connection, &mut error) };
        if status != OK {
            let message = api.error(status, error);
            unsafe { (api.database_deinit)(database) };
            return Err(message);
        }
        Ok(Connection { api, database, connection })
    }

    fn prepare(&mut self, sql: &str) -> Result<Statement, String> {
        let api = self.api;
        let text = c_string(sql)?;
        let mut handle = std::ptr::null_mut();
        let mut error = std::ptr::null();
        // SAFETY: a live connection, and the statement's text for the call.
        let status = unsafe { (api.connection_prepare_single)(self.connection, text.as_ptr(), &mut handle, &mut error) };
        if status != OK || handle.is_null() {
            return Err(api.error(status, error));
        }
        Ok(Statement { api, handle })
    }

    /// Runs every statement in `sql`, each to its end. They are split first, since Turso's engine
    /// reads all the text it is given for each one, and each piece is run until none of its text is
    /// left, since Turso would pass over in silence what it reads as a statement of its own.
    pub fn execute(&mut self, sql: &str) -> Result<(), String> {
        for piece in split_statements(sql, Dialect::Sqlite) {
            let mut rest = piece.text.as_str();
            while let Some((mut statement, tail)) = self.prepare_first(rest)? {
                while statement.step()? {}
                rest = rest.get(tail..).unwrap_or_default();
            }
        }
        Ok(())
    }

    /// The first statement of `sql`, and where the text after it begins; none where there is none.
    fn prepare_first(&mut self, sql: &str) -> Result<Option<(Statement, usize)>, String> {
        let api = self.api;
        let text = c_string(sql)?;
        let (mut handle, mut tail, mut error) = (std::ptr::null_mut(), 0, std::ptr::null());
        // SAFETY: a live connection, and the text for the call.
        let status = unsafe { (api.connection_prepare_first)(self.connection, text.as_ptr(), &mut handle, &mut tail, &mut error) };
        match status {
            OK if handle.is_null() => Ok(None),
            OK if tail == 0 => Err("Turso's engine read a statement of no length".into()),
            OK => Ok(Some((Statement { api, handle }, tail))),
            _ => Err(api.error(status, error)),
        }
    }

    /// Runs one statement with its parameters bound as text, in order.
    pub fn run(&mut self, sql: &str, params: &[&str]) -> Result<(), String> {
        let api = self.api;
        let mut statement = self.prepare(sql)?;
        for (i, value) in params.iter().enumerate() {
            // SAFETY: the value is copied by the call.
            let status = unsafe { (api.statement_bind_positional_text)(statement.handle, i + 1, value.as_ptr() as *const c_char, value.len()) };
            if status != OK {
                return Err(api.error(status, std::ptr::null()));
            }
        }
        while statement.step()? {}
        Ok(())
    }

    /// Runs one statement, and gives its columns and every row it returns.
    pub fn query(&mut self, sql: &str) -> Result<(Vec<String>, Vec<Vec<Option<String>>>), String> {
        let mut statement = self.prepare(sql)?;
        let columns = statement.columns();
        let mut rows = Vec::new();
        while statement.step()? {
            rows.push(statement.row(columns.len()));
        }
        Ok((columns, rows))
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let api = self.api;
        let mut error = std::ptr::null();
        // SAFETY: no statement of the connection's outlives the call that made it; the connection,
        // then its database, freed once.
        unsafe {
            let status = (api.connection_close)(self.connection, &mut error);
            if !error.is_null() {
                api.error(status, error);
            }
            (api.connection_deinit)(self.connection);
            (api.database_deinit)(self.database);
        }
    }
}
