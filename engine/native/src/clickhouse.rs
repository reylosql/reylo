//! The ClickHouse program: a server's HTTP interface, reached from the URL an app gives
//! `@clickhouse/client`, which a project writes after `clickhouse+`, with each statement analyzed by the replay loop of `reylo-engine`, which
//! keeps the connection's answers between statements. HTTP keeps no session, so a connection here
//! is the server's address and its login, checked once when it is opened.

use crate::clients::clickhouse::{self as answers, Describe, Outcome, Server};
use crate::{AnswerCache, Failure, Program, ReplayError};
use reylo_engine_core::api::Analysis;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};

/// The errors a server answers a login it refuses with: no such user, a wrong password, a password
/// the login needs, and no right to connect.
const REFUSED: &[&str] = &["192", "193", "194", "516"];

#[derive(Default)]
pub struct Clickhouse {
    connections: HashMap<u64, Connection>,
    next: u64,
}

struct Connection {
    server: Server,
    /// The server's `version()`, which the schema's fingerprint is written for.
    version: String,
    /// The engine's answers, kept between statements as the loader's session keeps them.
    answers: AnswerCache<Describe>,
    /// The fingerprint each server answered the schema's fingerprint with last, by the name it
    /// answers with ([`Server::answered`]).
    shown: HashMap<Option<String>, String>,
    /// The fingerprint every answer `answers` holds was shown to be of, by an analysis kept under it.
    confirmed: Option<String>,
    /// Whether the server has listed an executable function's signature, so that the fingerprint is
    /// read in the one request that lists the signatures too.
    executables: std::cell::Cell<bool>,
    /// The UUID each server name answered the fingerprint with ([`Connection::read`]).
    uuids: HashMap<Option<String>, String>,
    /// Whether one name has answered for two servers, as replicas that share a `display_name`, or
    /// a proxy that sets the header, make them: nothing is kept on such a connection.
    ambiguous: bool,
    /// Whether an answer on this connection has named the server that gave it: where none has, the
    /// header is dropped on the way, and no try of an analysis tells its servers apart.
    named: bool,
}

/// The most reads of the schema's fingerprint after an analysis, to hear again from each server it
/// heard from: a load balancer that sends each request to another replica reaches each in turn.
const CONFIRM_READS: usize = 12;

/// What the analysis of a statement the loader would keep under a fingerprint comes to: whether it
/// may be kept under it ([`judged`]), the fingerprint read after it, which the loader takes as its
/// own read after the analysis, and whether an analysis not kept might be on another try: not where
/// the servers that answer the connection are not told apart, which no try changes.
struct Judged {
    kept: bool,
    after: Option<String>,
    again: bool,
}

impl Connection {
    fn new(server: Server, version: String) -> Connection {
        Connection { server, version, answers: AnswerCache::until_cleared(), shown: HashMap::new(), confirmed: None, executables: std::cell::Cell::new(false), uuids: HashMap::new(), ambiguous: false, named: false }
    }

    /// Drops the engine's answers.
    fn clear(&mut self) {
        self.answers.clear();
        self.confirmed = None;
    }

    /// The schema's fingerprint read once, and the server that answered it where one did, noted as
    /// the one that server showed.
    fn read(&mut self) -> (Result<crate::Schema, Value>, Option<Option<String>>) {
        self.server.answered();
        let read = self.fingerprint();
        let by = self.server.answered();
        self.named |= by.iter().any(Option::is_some);
        let server = (by.len() == 1).then(|| by.into_iter().next()).flatten();
        if let (Ok((schema, uuid)), Some(server)) = (&read, &server) {
            self.shown.insert(server.clone(), schema.fingerprint.clone());
            if let Some(uuid) = uuid {
                if self.uuids.insert(server.clone(), uuid.clone()).is_some_and(|before| before != *uuid) {
                    self.ambiguous = true;
                }
            }
        }
        (read.map(|(schema, _)| schema), server)
    }

    /// The schema's fingerprint; a failure is the answer the program gives for it.
    fn schema(&mut self) -> Result<crate::Schema, Value> {
        self.read().0
    }

    /// The schema's fingerprint. An executable function's result is the server's configuration's,
    /// which only a server of 26.2 or later lists: where the configuration defines one and the server
    /// can't list it, there is no fingerprint to keep an analysis by. The signatures are read where the
    /// server lists such a function, which reading them needs a grant for, and from then on in one
    /// request, so that one server answers it.
    fn fingerprint(&self) -> Result<(crate::Schema, Option<String>), Value> {
        use crate::engines::clickhouse::schema_fingerprint as fingerprint;
        let rows = |sql: &str| match self.server.ask(sql) {
            Ok(Outcome::Rows(rows)) => Ok(rows),
            Ok(outcome) => Err(failure(&self.server, outcome)),
            // A server that doesn't answer even this in time is one that cannot be reached.
            Err(message) => Err(json!({ "status": "unreachable", "message": message })),
        };
        // The fingerprint is the row's first two columns; the third is the server's UUID.
        let of = |rows: Vec<Vec<Value>>| {
            let uuid = rows.first().and_then(|row| row.get(2)).and_then(Value::as_str).map(String::from);
            let hashed: Vec<Vec<Value>> = rows.into_iter().map(|row| row.into_iter().take(2).collect()).collect();
            (crate::Schema::of(&hashed, None), uuid)
        };
        // The question is written for the version the connection opened on; a replica of another
        // version may answer it, during an upgrade, and where that one names a materialized view's
        // target and the question does not, or the other way about, it is asked again as written
        // for the version that answered.
        let ask = |signatures: bool| -> Result<Vec<Vec<Value>>, Value> {
            let first = rows(&fingerprint::query(signatures, &self.version))?;
            let answered = first.first().and_then(|row| row.first()).and_then(Value::as_str).and_then(|text| text.split(' ').next()).unwrap_or_default().to_string();
            if fingerprint::names_targets(&answered) == fingerprint::names_targets(&self.version) {
                return Ok(first);
            }
            rows(&fingerprint::query(signatures, &answered))
        };
        // Where the signatures were read before and can't be now, the base query says whether any is left to read.
        if self.executables.get() {
            match ask(true) {
                Ok(signed) => return Ok(of(signed)),
                Err(_) => self.executables.set(false),
            }
        }
        let base = ask(false)?;
        let executable = base.first().and_then(|row| row.get(1)).and_then(|n| n.as_u64().or_else(|| n.as_str()?.parse().ok())).unwrap_or(0) > 0;
        if !executable {
            return Ok(of(base));
        }
        if !fingerprint::lists_signatures(&self.version) {
            return Err(json!({ "status": "error", "message": format!("ClickHouse {} lists no executable function's arguments and result, which 26.2 and later do", self.version) }));
        }
        let signed = ask(true)?;
        self.executables.set(true);
        Ok(of(signed))
    }

    /// The analysis of one statement, and, where the loader names the fingerprint it would keep it
    /// under (`label`), what it comes to ([`Judged`]); a failure is the answer the program gives for it.
    fn analyze(&mut self, sql: &str, label: Option<&str>) -> Result<(Analysis, Option<Judged>), Value> {
        if let Some(label) = label {
            // Answers the engine holds for another schema are none for this one.
            if self.confirmed.as_deref() != Some(label) {
                self.clear();
            }
            // A connection opened since the loader read the fingerprint has seen no server show it.
            if self.shown.is_empty() {
                let _ = self.read();
            }
        }
        let before = self.shown.clone();
        self.server.answered();
        let analyzed = answers::analyze(&self.server, sql, &mut self.answers);
        let by = self.server.answered();
        self.named |= by.iter().any(Option::is_some);
        // A failed analysis is kept nowhere, and leaves no answer of a server unjudged.
        let judged = label.filter(|_| analyzed.is_ok()).map(|label| {
            let (kept, after) = judged(label, &before, &by, || match self.read() {
                (Ok(schema), server) => Some(server.map(|server| (server, schema.fingerprint))),
                (Err(_), _) => None,
            });
            // An answer that named no server, where others on the connection name theirs, is one try's.
            Judged { kept: kept && !self.ambiguous, after, again: !self.ambiguous && (self.named || !by.contains(&None)) }
        });
        match (&judged, label) {
            (Some(Judged { kept: true, .. }), Some(label)) => self.confirmed = Some(label.to_string()),
            // Answers a replica gave for another schema are no answers for the next statement either.
            (_, Some(_)) => self.clear(),
            // Answers no analysis judged are of no schema shown.
            (_, None) => self.confirmed = None,
        }
        match analyzed {
            Ok(analysis) => Ok((analysis, judged)),
            Err(e) => Err(crate::failed(&e, false)),
        }
    }
}

/// Whether an analysis may be kept under `label`, the fingerprint the loader would keep it under,
/// and the fingerprint read after it: where each server that answered it (`by`) had answered the
/// schema's fingerprint with `label` before it began (`before`), and answers it with `label` again
/// after, read until each has (`read`, at least once and at most [`CONFIRM_READS`] times, a read two
/// servers answered telling nothing, and a failed one ending it). A load
/// balancer may send each request to another replica, and replicas apply a migration one after
/// another; a replica's schema only moves forward, so one that showed the label's schema before and
/// after the analysis answered for it throughout, where one that had not may answer for the schema
/// before, as by refusing a table the migration just made, or for the one after. The answers the
/// engine reused were given in an analysis kept under the same label (`Connection::confirmed`). On
/// one server it costs the one read the loader would make itself. Replicas are told apart by the name
/// each answers with, its `display_name`, the host's name by default; where one name answers the
/// fingerprint with two servers' UUIDs, the connection keeps nothing (`Connection::ambiguous`). Every
/// server the program reaches names itself, so an answer that carries no name, as a proxy that drops
/// the header gives, is of a server not told apart, and the analysis is not kept.
fn judged(label: &str, before: &HashMap<Option<String>, String>, by: &BTreeSet<Option<String>>, mut read: impl FnMut() -> Option<Option<(Option<String>, String)>>) -> (bool, Option<String>) {
    let kept = by.iter().all(|server| server.is_some() && before.get(server).is_some_and(|f| f == label));
    let mut heard = BTreeSet::new();
    let mut after: Option<String> = None;
    for _ in 0..CONFIRM_READS {
        let Some(read) = read() else { return (false, None) };
        let Some((server, fingerprint)) = read else { continue };
        let theirs = by.contains(&server);
        if theirs && fingerprint != label {
            return (false, Some(fingerprint));
        }
        // The read after the analysis is one of a server it heard from, where there is one.
        if after.is_none() || theirs {
            after = Some(fingerprint);
        }
        if theirs {
            heard.insert(server);
        }
        if by.iter().all(|server| heard.contains(server)) {
            return (kept, after);
        }
    }
    (false, after)
}

/// The statements of one command line's run, analyzed on one server, which keeps the engine's
/// answers between them.
pub struct Session {
    connection: Connection,
    /// The server's `version()`, as `26.9.23.15`.
    pub version: String,
}

impl Session {
    pub fn open(url: &str) -> Result<Session, Failure> {
        let (server, version) = connect(url).map_err(|answer| Failure::of(&answer))?;
        Ok(Session { connection: Connection::new(server, version.clone()), version })
    }

    /// Drops the answers kept from earlier statements, for a caller that outlives a schema change.
    pub fn forget(&mut self) {
        self.connection.clear();
    }

    pub fn analyze(&mut self, sql: &str) -> Result<Analysis, Failure> {
        self.connection.analyze(sql, None).map(|(analysis, _)| analysis).map_err(|answer| Failure::of(&answer))
    }

    /// Analyzes `sql` against schema fingerprint `label`, returning `(analysis, kept, after, again)`.
    pub fn analyze_for(&mut self, sql: &str, label: Option<&str>) -> Result<(Analysis, bool, Option<String>, bool), Failure> {
        let (analysis, judged) = self.connection.analyze(sql, label).map_err(|answer| Failure::of(&answer))?;
        Ok(match judged {
            Some(Judged { kept, after, again }) => (analysis, kept, after, again),
            None => (analysis, true, None, true),
        })
    }

    /// The schema's fingerprint ([`crate::engines::clickhouse::schema_fingerprint`]).
    pub fn schema(&mut self) -> Result<crate::Schema, Failure> {
        self.connection.schema().map_err(|answer| Failure::of(&answer))
    }

    /// Runs a catalog query on this server and returns its rows as JSON values.
    pub fn query(&mut self, sql: &str) -> Result<Vec<Vec<Value>>, Failure> {
        match self.connection.server.answer(sql) {
            Ok(Outcome::Rows(rows)) => Ok(rows),
            Ok(outcome) => Err(Failure::of(&failure(&self.connection.server, outcome))),
            Err(e) => Err(Failure::of(&crate::failed(&ReplayError::Host(e), false))),
        }
    }
}

/// What names this program's analyses in `reylo/.cache/` beside the statement and the schema
/// ([`Program::fingerprint`]).
pub fn cache_fingerprint() -> String {
    crate::cache_fingerprint(crate::engines::clickhouse::FINGERPRINT, &[])
}

impl Program for Clickhouse {
    fn call(&self, request: &str) -> String {
        reylo_engine_core::api::call::<crate::engines::clickhouse::Clickhouse>(request)
    }

    fn fingerprint(&self) -> String {
        cache_fingerprint()
    }

    async fn serve_runs(&mut self, _: &[Value]) -> Option<Vec<Value>> {
        None
    }

    async fn serve(&mut self, request: &Value) -> Option<Value> {
        let op = crate::Op::of(request)?;
        let id = request["conn"].as_u64().unwrap_or(0);
        let sql = request["sql"].as_str().unwrap_or_default();
        Some(match op {
            crate::Op::Open => match connect(request["url"].as_str().unwrap_or_default()) {
                Ok((server, version)) => {
                    self.next += 1;
                    self.connections.insert(self.next, Connection { answers: crate::lasting(), ..Connection::new(server, version.clone()) });
                    json!({ "status": "opened", "conn": self.next, "version": version })
                }
                Err(failure) => failure,
            },
            crate::Op::Run => match self.connections.get_mut(&id) {
                None => closed(id),
                Some(c) => match c.analyze(sql, request["label"].as_str()) {
                    Ok((analysis, None)) => json!({ "status": "analysis", "analysis": analysis }),
                    Ok((analysis, Some(Judged { kept, after, again }))) => json!({ "status": "analysis", "analysis": analysis, "kept": kept, "after": after, "again": again }),
                    Err(failure) => failure,
                },
            },
            // A query the host runs itself (a host's own catalog query), its rows as the server's JSON
            // writes them.
            crate::Op::Query => match self.connections.get(&id) {
                None => closed(id),
                Some(c) => match c.server.answer(sql) {
                    Ok(Outcome::Rows(rows)) => json!({ "status": "rows", "rows": rows }),
                    Ok(outcome) => failure(&c.server, outcome),
                    Err(e) => crate::failed(&ReplayError::Host(e), false),
                },
            },
            // The schema's fingerprint ([`crate::engines::clickhouse::schema_fingerprint`]).
            crate::Op::Schema => match self.connections.get_mut(&id) {
                None => closed(id),
                Some(c) => match c.schema() {
                    Ok(schema) => schema.answer(),
                    Err(failure) => failure,
                },
            },
            // The schema changed: what the engine was told about the old one is stale.
            crate::Op::Forget => match self.connections.get_mut(&id) {
                None => closed(id),
                Some(c) => {
                    c.clear();
                    json!({ "status": "ok" })
                }
            },
            crate::Op::Close => {
                self.connections.remove(&id);
                json!({ "status": "ok" })
            }
            // Postgres's alone.
            crate::Op::Describe => return None,
        })
    }
}

fn closed(id: u64) -> Value {
    json!({ "status": "unreachable", "message": format!("connection {id} is closed") })
}

/// The server a URL names, once it has answered as that login, and its `version()`.
fn connect(url: &str) -> Result<(Server, String), Value> {
    let mut server = Server::of(url).map_err(|message| json!({ "status": "error", "message": message }))?;
    match server.ask("SELECT version(), toUInt8(getSetting('readonly')), toUInt64(getSetting('lock_acquire_timeout'))") {
        Ok(Outcome::Rows(rows)) => {
            let row = rows.first().cloned().unwrap_or_default();
            let version = row.first().and_then(Value::as_str).unwrap_or_default().to_string();
            // A number as the server's JSON writes it: a 64-bit one in quotes.
            let number = |at: usize| row.get(at).and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()));
            // Waiting on a table's lock at most as long as a connection may take to open, as every
            // program does, so that a statement whose table a `TRUNCATE` or `DROP` waits on ends with
            // a message: the server's own 120 seconds outlast a request. A shorter wait the user's
            // settings give is kept, and a user who may not change it (read-only, or held to a value
            // by a settings profile's constraint) keeps theirs: a request refused with it goes without.
            if number(1) != Some(1) && number(2).is_none_or(|seconds| seconds == 0 || seconds > LOCK_WAIT) {
                let before = server.set("lock_acquire_timeout", Some(&LOCK_WAIT.to_string()));
                if !matches!(server.ask("SELECT 1"), Ok(Outcome::Rows(_))) {
                    server.set("lock_acquire_timeout", before.as_deref());
                }
            }
            match too_old(&version) {
                Some(message) => Err(json!({ "status": "error", "message": message })),
                None => Ok((server, version)),
            }
        }
        Ok(outcome) => Err(failure(&server, outcome)),
        Err(message) => Err(json!({ "status": "unreachable", "message": message })),
    }
}

/// How many seconds a request waits on a table's lock ([`connect`]).
const LOCK_WAIT: u64 = 10;

/// The first release Reylo types statements on: since 25.11 the HTTP interface answers an error
/// with the error alone, whatever format was asked for, and marks one that ends a result after
/// its first rows, which the run time reads a result by (src/drivers-clickhouse.ts).
const OLDEST: (u32, u32) = (25, 11);

/// Why a server of this `version()` is not typed, if it is older than [`OLDEST`]: a version that
/// reads as none, as a fork's may, is taken as it is.
fn too_old(version: &str) -> Option<String> {
    let mut parts = version.split('.').map(|part| part.parse::<u32>().ok());
    let (major, minor) = (parts.next()??, parts.next()??);
    ((major, minor) < OLDEST).then(|| format!("this server is ClickHouse {version}, and Reylo types statements on ClickHouse {}.{} or later, the first whose HTTP interface marks an error that ends a result", OLDEST.0, OLDEST.1))
}

/// What an answer that is no rows means to the host: a refused login, or the server's error.
fn failure(server: &Server, outcome: Outcome) -> Value {
    match outcome {
        Outcome::Refused { message, code, status } if status == 401 || status == 403 || code.as_deref().is_some_and(|c| REFUSED.contains(&c)) => json!({ "status": "refused", "message": message, "code": code }),
        // A table's lock, answered as on every request ([`answers::lock`]).
        Outcome::Refused { code, .. } if answers::lock(code.as_deref()).is_some() => crate::failed(&ReplayError::Host(answers::lock(code.as_deref()).expect("matched")), false),
        Outcome::Refused { message, code, .. } => json!({ "status": "error", "message": message, "code": code }),
        Outcome::Foreign(what) => json!({ "status": "error", "message": format!("the server at {} answered with {what}, which ClickHouse's HTTP interface does not: the URL is the one an app gives @clickhouse/client, after clickhouse+, as clickhouse+http://localhost:8123", server.place()) }),
        Outcome::Rows(_) | Outcome::Typed(..) => json!({ "status": "error", "message": "the server answered with rows where none were asked for" }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A statement, or a host's own query, the server doesn't answer in time fails by itself; one
    /// that doesn't answer the schema's fingerprint, which reads the catalog alone, can't be reached.
    #[test]
    fn only_the_fingerprint_unanswered_in_time_is_an_unreachable_server() {
        // A connection waits in the listener's queue, taken by none.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Server::within(&format!("http://{}", silent.local_addr().unwrap()), std::time::Duration::from_millis(300)).unwrap();
        let mut program = Clickhouse::default();
        program.connections.insert(1, Connection::new(server, "26.8.1.1".to_string()));
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        for (op, status) in [("run", "error"), ("query", "error"), ("schema", "unreachable")] {
            let answer = runtime.block_on(program.serve(&json!({ "op": op, "conn": 1, "sql": "select 1 as one" }))).unwrap();
            assert_eq!(answer["status"], status, "{op}: {answer}");
            assert!(answer["message"].as_str().unwrap().contains("did not answer within 60 seconds"), "{op}: {answer}");
        }
    }

    #[test]
    fn a_server_before_the_oldest_typed_release_is_refused_by_its_version() {
        assert!(too_old("25.10.3.100").is_some_and(|m| m.contains("ClickHouse 25.10.3.100") && m.contains("25.11 or later")));
        assert!(too_old("24.8.1.1").is_some());
        for typed in ["25.11.1.558", "25.12.9.1", "26.8.40.7", "27.1.1.1", "v-next", ""] {
            assert_eq!(too_old(typed), None, "{typed}");
        }
    }

    /// A stand-in for the HTTP interface that answers one request per connection with each of
    /// `answers` in turn, each `(display name, status, body)`, and the URL it listens at.
    fn stand_in(answers: Vec<(&'static str, u16, String)>) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let serving = std::thread::spawn(move || {
            for (name, status, body) in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                // The head, then as much body as it says it has.
                loop {
                    let read = stream.read(&mut chunk).unwrap();
                    request.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text.to_ascii_lowercase().split("content-length: ").nth(1).and_then(|rest| rest.split("\r\n").next()?.trim().parse::<usize>().ok()).unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                    if read == 0 {
                        break;
                    }
                }
                let code = if status == 200 { String::new() } else { "X-ClickHouse-Exception-Code: 497\r\n".to_string() };
                stream.write_all(format!("HTTP/1.1 {status} X\r\nX-ClickHouse-Query-Id: q\r\nX-ClickHouse-Server-Display-Name: {name}\r\n{code}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).unwrap();
            }
        });
        (url, serving)
    }

    /// The fingerprint query's answer from a server of 26.8: the fingerprint, the executable functions, the server's UUID.
    fn row(fingerprint: &str, executables: u32, uuid: &str) -> String {
        answered("26.8.1.1", fingerprint, executables, uuid)
    }

    /// The same, from a server of `version`, which the fingerprint opens with.
    fn answered(version: &str, fingerprint: &str, executables: u32, uuid: &str) -> String {
        format!(r#"{{"meta": [], "data": [["{version} {fingerprint}", {executables}, "{uuid}"]]}}"#)
    }

    #[test]
    fn a_fingerprint_a_replica_of_another_version_answers_is_asked_again_as_written_for_it() {
        // Opened on 26.5, which names no materialized view's target, and answered by 26.6, which does.
        let (url, serving) = stand_in(vec![("r", 200, answered("26.6.8.7", "without", 0, "u")), ("r", 200, answered("26.6.8.7", "with", 0, "u"))]);
        let c = Connection::new(Server::of(&url).unwrap(), "26.5.7.64".to_string());
        let asked_again = c.fingerprint().unwrap().0;
        // Answered by the version the question was written for: asked once. Compared before either
        // stand-in is joined, which waits for every answer to be asked for.
        let (once_url, once) = stand_in(vec![("r", 200, answered("26.6.8.7", "with", 0, "u"))]);
        let c = Connection::new(Server::of(&once_url).unwrap(), "26.6.8.7".to_string());
        assert_eq!(c.fingerprint().unwrap().0, asked_again);
        serving.join().unwrap();
        once.join().unwrap();
    }

    #[test]
    fn one_name_that_answers_for_two_servers_keeps_nothing_on_the_connection() {
        for (names, ambiguous) in [(["r", "r"], true), (["r1", "r2"], false)] {
            let (url, serving) = stand_in(vec![(names[0], 200, row("f", 0, "uuid-a")), (names[1], 200, row("f", 0, "uuid-b"))]);
            let mut c = Connection::new(Server::of(&url).unwrap(), "26.8.1.1".to_string());
            assert!(c.read().0.is_ok() && c.read().0.is_ok());
            serving.join().unwrap();
            assert_eq!(c.ambiguous, ambiguous, "{names:?}");
        }
    }

    #[test]
    fn a_connection_notes_whether_any_answer_named_its_server() {
        for (name, named) in [("", false), ("r", true)] {
            let (url, serving) = stand_in(vec![(name, 200, row("f", 0, "u"))]);
            let mut c = Connection::new(Server::of(&url).unwrap(), "26.8.1.1".to_string());
            assert!(c.read().0.is_ok());
            serving.join().unwrap();
            assert_eq!(c.named, named, "{name:?}");
        }
    }

    #[test]
    fn a_fingerprint_whose_signatures_can_no_longer_be_read_is_the_base_one_where_no_executable_is_left() {
        let denied = || ("r", 403, "Code: 497. DB::Exception: Not enough privileges. (ACCESS_DENIED)".to_string());
        // The signatures read once, then refused: with no executable left, the base query's fingerprint.
        let (url, serving) = stand_in(vec![("r", 200, row("base", 1, "u")), ("r", 200, row("signed", 1, "u")), denied(), ("r", 200, row("base", 0, "u"))]);
        let c = Connection::new(Server::of(&url).unwrap(), "26.8.1.1".to_string());
        let signed = c.fingerprint().unwrap().0;
        assert!(c.executables.get());
        let base = c.fingerprint().unwrap().0;
        serving.join().unwrap();
        assert!(!c.executables.get() && signed != base);
        // With one left, the refusal stands.
        let (url, serving) = stand_in(vec![denied(), ("r", 200, row("base", 1, "u")), denied()]);
        let c = Connection::new(Server::of(&url).unwrap(), "26.8.1.1".to_string());
        c.executables.set(true);
        assert!(c.fingerprint().is_err());
        serving.join().unwrap();
    }

    #[test]
    fn an_analysis_is_kept_where_each_server_it_heard_from_showed_the_schema_before_and_after() {
        let server = |name: &str| Some(name.to_string());
        let set = |names: &[&str]| names.iter().map(|n| server(n)).collect::<BTreeSet<_>>();
        let shown = |pairs: &[(&str, &str)]| pairs.iter().map(|&(n, f)| (server(n), f.to_string())).collect::<HashMap<_, _>>();
        // The reads after the analysis, in turn, "split" for one two servers answered; `None` once they run out.
        let reads = |answers: &[(&str, &str)]| {
            let mut answers: Vec<Option<(Option<String>, String)>> = answers.iter().map(|&(n, f)| (n != "split").then(|| (server(n), f.to_string()))).collect();
            answers.reverse();
            move || answers.pop()
        };
        let after = |f: &str| Some(f.to_string());
        // One server: shown before and after, in the one read the loader would make itself.
        assert_eq!(judged("new", &shown(&[("a", "new")]), &set(&["a"]), reads(&[("a", "new"), ("a", "new")])), (true, after("new")));
        assert_eq!(judged("new", &shown(&[("a", "old")]), &set(&["a"]), reads(&[("a", "new")])), (false, after("new")));
        // Every answer reused, which an analysis kept under the label gave: one read, for the loader.
        assert_eq!(judged("new", &shown(&[("a", "new")]), &set(&[]), reads(&[("b", "new")])), (true, after("new")));
        // Two replicas that showed the schema before and show it again after.
        assert_eq!(judged("new", &shown(&[("a", "new"), ("b", "new")]), &set(&["a", "b"]), reads(&[("a", "new"), ("b", "new")])), (true, after("new")));
        // One that had not shown it, as a replica the migration has not reached.
        assert_eq!(judged("new", &shown(&[("a", "new"), ("b", "old")]), &set(&["a", "b"]), reads(&[("a", "new"), ("b", "new")])), (false, after("new")));
        // One that moved past it while the analysis ran: its read is the one after.
        assert_eq!(judged("old", &shown(&[("a", "old"), ("b", "old")]), &set(&["a", "b"]), reads(&[("b", "old"), ("a", "new")])), (false, after("new")));
        // A replica the analysis did not hear from says nothing of it, and gives way as the read after.
        assert_eq!(judged("new", &shown(&[("a", "new")]), &set(&["a"]), reads(&[("c", "old"), ("a", "new")])), (true, after("new")));
        // One the reads never reach again, or a read that fails.
        assert_eq!(judged("new", &shown(&[("a", "new"), ("b", "new")]), &set(&["a", "b"]), reads(&[("a", "new"); CONFIRM_READS])), (false, after("new")));
        assert_eq!(judged("new", &shown(&[("a", "new"), ("b", "new")]), &set(&["a", "b"]), reads(&[("a", "new")])), (false, None));
        // Answers that carry no name, as through a proxy that drops it, are of no server told apart.
        assert_eq!(judged("new", &[(None, "new".to_string())].into(), &[None].into(), move || Some(Some((None, "new".to_string())))), (false, after("new")));
        // A read two servers answered tells nothing, and the reads go on.
        assert_eq!(judged("new", &shown(&[("a", "new")]), &set(&["a"]), reads(&[("split", ""), ("a", "new")])), (true, after("new")));
    }
}
