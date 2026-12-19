//! The analysis engine, for a Postgres backend.
//!
//! The engine is a replay: it answers, or it names what it still needs from the database, a
//! statement to describe or a catalog query to run. On a client each need crosses the network.
//! Here the replay every native host runs ([`reylo_engine_core::replay::run`]) runs in a process the
//! backend forks for one analysis (`pgreylo.c`), and the backend, the only one that may call
//! Postgres, answers each need over a socket between the two. So none of the engine's work happens
//! in the backend. An allocation the system refuses, which Rust answers by ending the process, ends
//! this one, and the backend reports it as out of memory; in a backend an abort restarts the whole
//! server, and a session whose memory is capped meets one on a large enough statement. A cancel
//! ends the process at once, wherever the engine is. And all the analysis took goes back to the
//! system with it, where a backend's `malloc` keeps it for the rest of the session, against any
//! limit on the session's memory.
//!
//! The socket carries frames, each a length (`u32`, in the machine's order) and that many bytes.
//! The engine sends a need, `D` and a statement, or `Q`, a catalog query and its parameters, and
//! reads the backend's [`Reply`] in JSON. Its last frame is `A` and its answer.

use reylo_engine_core::api::DbError;
use reylo_engine_core::replay::{self, AnswerCache, Answerer, ReplayError};
use reylo_engine_core::stack;
use reylo_engine_postgres::api::{Postgres, RawDescribe};
use reylo_engine_postgres::extension::PROBE_QUERY;
use serde::Deserialize;
use serde_json::{json, Value};
use std::alloc::{GlobalAlloc, Layout, System};
use std::any::Any;
use std::ffi::{c_char, c_int, CStr};
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Duration;

/// The status the engine's process ends with when the system refuses it memory, which `pgreylo.c`
/// reports as out of memory.
const OUT_OF_MEMORY: c_int = 3;

/// The system's allocator, but for a refusal, which ends the process ([`OUT_OF_MEMORY`]). Rust
/// would abort, which a backend can't tell from any other crash.
struct Allocator;

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

extern "C" {
    fn _exit(status: c_int) -> !;
}

fn granted(memory: *mut u8) -> *mut u8 {
    if memory.is_null() {
        // SAFETY: the process is the analysis's alone, and has nothing left to finish.
        unsafe { _exit(OUT_OF_MEMORY) }
    }
    memory
}

// SAFETY: the system's own, which holds to the contract.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        granted(System.alloc(layout))
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        granted(System.alloc_zeroed(layout))
    }
    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        System.dealloc(memory, layout)
    }
    unsafe fn realloc(&self, memory: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        granted(System.realloc(memory, layout, size))
    }
}

/// The backend's answer to one need: one of the three.
#[derive(Deserialize)]
struct Reply {
    describe: Option<RawDescribe>,
    rows: Option<Vec<Vec<Value>>>,
    error: Option<DbError>,
}

/// The backend stopped answering.
struct Stop;

/// The engine's end of the socket.
struct Server {
    socket: UnixStream,
}

impl Server {
    fn send(&mut self, kind: u8, body: &[u8]) -> std::io::Result<()> {
        let length = u32::try_from(body.len() + 1).map_err(std::io::Error::other)?;
        self.socket.write_all(&length.to_ne_bytes())?;
        self.socket.write_all(&[kind])?;
        self.socket.write_all(body)
    }

    fn ask(&mut self, kind: u8, body: &[u8]) -> Result<Result<Reply, DbError>, Stop> {
        self.send(kind, body).map_err(|_| Stop)?;
        let mut length = [0; 4];
        self.socket.read_exact(&mut length).map_err(|_| Stop)?;
        let mut reply = vec![0; u32::from_ne_bytes(length) as usize];
        self.socket.read_exact(&mut reply).map_err(|_| Stop)?;
        Ok(serde_json::from_slice(&reply).map_err(|e| refused(&format!("the server's answer does not read: {e}"))))
    }
}

impl Answerer<RawDescribe> for Server {
    type Error = Stop;

    fn describe(&mut self, sql: &str) -> Result<Result<RawDescribe, DbError>, Stop> {
        if sql.contains('\0') {
            return Ok(Err(holds_nul()));
        }
        let reply = self.ask(b'D', sql.as_bytes())?;
        Ok(reply.and_then(|r| r.describe.ok_or_else(|| r.error.unwrap_or_else(|| refused("the server described nothing")))))
    }

    /// `Q`, the query and a NUL, then each parameter: `n` for NULL, or `v`, its text and a NUL.
    fn query(&mut self, sql: &str, params: &[Value]) -> Result<Result<Vec<Vec<Value>>, DbError>, Stop> {
        // A client's engine asks this of the server. This one is in it.
        if sql == PROBE_QUERY {
            return Ok(Ok(Vec::new()));
        }
        if sql.contains('\0') {
            return Ok(Err(holds_nul()));
        }
        let mut body = sql.as_bytes().to_vec();
        body.push(0);
        for param in params {
            match param_text(param) {
                None => body.push(b'n'),
                Some(text) if text.contains('\0') => return Ok(Err(holds_nul())),
                Some(text) => {
                    body.push(b'v');
                    body.extend(text.as_bytes());
                    body.push(0);
                }
            }
        }
        let reply = self.ask(b'Q', &body)?;
        Ok(reply.and_then(|r| r.rows.ok_or_else(|| r.error.unwrap_or_else(|| refused("the server answered no rows")))))
    }
}

fn refused(message: &str) -> DbError {
    DbError { message: message.into(), code: None, position: None }
}

fn holds_nul() -> DbError {
    refused("a statement or a parameter holds a NUL character")
}

/// The version of the engine, which is Reylo's.
#[no_mangle]
pub extern "C" fn pgreylo_version() -> *const c_char {
    concat!(env!("REYLO_VERSION"), "\0").as_ptr().cast()
}

/// The stack the analysis runs on: room for the deepest statement the engine reads, in the
/// optimized build the Makefile makes (`test/sql/depth.sql`). All of it counts against a limit on
/// the process's data, used or not.
const STACK: usize = 32 << 20;

/// Analyse `sql`, in the process `pgreylo.c` forked for it, with the backend at the other end of
/// `socket`. Returns the status the process ends with.
///
/// # Safety
/// `socket` is a connected stream socket this process owns, and `sql` a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn pgreylo_engine(socket: c_int, sql: *const c_char) -> c_int {
    // A panic is the answer's to report, not the server log's.
    std::panic::set_hook(Box::new(|_| {}));
    let mut server = Server { socket: UnixStream::from_raw_fd(socket) };
    let sql = CStr::from_ptr(sql).to_string_lossy().into_owned();
    let analysis = stack::spawn(STACK, move || {
        let answer = match catch_unwind(AssertUnwindSafe(|| analyze(&sql, &mut server))) {
            Ok(Ok(answer)) => answer,
            // Nobody is left to tell.
            Ok(Err(Stop)) => return,
            Err(panic) => failure(&*panic),
        };
        let _ = server.send(b'A', answer.to_string().as_bytes());
    });
    match analysis {
        Ok(thread) => thread.join().map_or(1, |()| 0),
        Err(_) => OUT_OF_MEMORY,
    }
}

/// `{"analysis":{…}}`, or `{"error":…}`.
fn analyze(sql: &str, server: &mut Server) -> Result<Value, Stop> {
    let mut cache = AnswerCache::new(Duration::ZERO, Duration::ZERO);
    Ok(match replay::run::<Postgres, _>(sql, server, &mut cache) {
        Ok(analysis) => json!({ "analysis": analysis }),
        Err(ReplayError::Host(stop)) => return Err(stop),
        Err(ReplayError::Engine(message)) => json!({ "error": message }),
        Err(ReplayError::Unsettled) => json!({ "error": "the analysis did not settle" }),
    })
}

fn failure(panic: &(dyn Any + Send)) -> Value {
    let what = panic.downcast_ref::<&str>().copied().or_else(|| panic.downcast_ref::<String>().map(String::as_str));
    json!({ "error": format!("the analysis engine panicked: {}", what.unwrap_or_default()) })
}

/// A JSON parameter in the text form Postgres reads for it: a driver's job on the client side.
fn param_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => Some(array_literal(items)),
        other => Some(other.to_string()),
    }
}

fn array_literal(items: &[Value]) -> String {
    let item = |item: &Value| match item {
        Value::Null => "NULL".into(),
        Value::Array(inner) => array_literal(inner),
        other => format!("\"{}\"", param_text(other).unwrap_or_default().replace('\\', "\\\\").replace('"', "\\\"")),
    };
    format!("{{{}}}", items.iter().map(item).collect::<Vec<String>>().join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_take_postgres_text_form() {
        assert_eq!(param_text(&json!(null)), None);
        assert_eq!(param_text(&json!(7)).as_deref(), Some("7"));
        assert_eq!(param_text(&json!(["users", "a\"b", "c\\d", null])).as_deref(), Some(r#"{"users","a\"b","c\\d",NULL}"#));
        assert_eq!(param_text(&json!([[1, 2], [3, 4]])).as_deref(), Some(r#"{{"1","2"},{"3","4"}}"#));
    }
}
