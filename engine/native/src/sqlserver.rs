//! The SQL Server program: connections over tiberius, opened from either spelling of a SQL Server
//! connection, a `sqlserver://` (or `mssql://`) URL or an ADO.NET connection string, as
//! [`reylo_engine_core::url::sqlserver`] reads both, and each statement analyzed over a connection by
//! the replay loop of `reylo-engine`, which keeps the connection's answers between statements. A
//! connection the server dropped while it sat idle is opened again for the request that finds it
//! dropped.
//!
//! A connection reaches its server over TCP, at its port or at the one SQL Server Browser gives a
//! named instance, or on Windows over a named pipe, LocalDB's included ([`crate::sqlserver_net`]).
//! It signs in with a SQL Server login, as the Windows user (on Windows), or with Microsoft Entra ID
//! ([`crate::entra`]).

use crate::{Failure, Program};
use crate::clients::tiberius::{self as answers};
use crate::{AnswerCache, HostErrorKind, ReplayError};
use reylo_engine_core::api::{Analysis, NoDescribe};
use serde_json::{json, Value};
use std::collections::HashMap;
use crate::sqlserver_net::{self as net, Stream};
use reylo_engine_core::url::sqlserver::{Connection as Setting, Encrypt, Login, Server};
use std::time::Duration;
use tiberius::{AuthMethod, Client, Config, EncryptionLevel};
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

/// How long a connection attempt may take, as the `mssql` package's default `connectionTimeout`.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// The error a server answers a refused login with.
const LOGIN_FAILED: u32 = 18456;

/// What every analysis connection runs once it opens: a `lock_timeout` as long as a connection may
/// take to open, as the other programs' bound, so that a session holding a lock on a table a statement
/// names (an `alter table` left open in another session's transaction) ends the analysis with a
/// message rather than stalling the type check until its transaction ends. SQL Server's own waits
/// forever.
const LOCK_WAIT: &str = "set lock_timeout 10000";

/// A connection to SQL Server, as the program and the migrations open one.
pub type Conn = Client<Compat<Stream>>;

#[derive(Default)]
pub struct Sqlserver {
    connections: HashMap<u64, Connection>,
    next: u64,
}

struct Connection {
    client: Conn,
    /// The URL it was opened from, to open it again.
    url: String,
    /// The engine's answers, kept between statements as the loader's session keeps them.
    answers: AnswerCache<NoDescribe>,
    /// Settings run on the connection, and again on one that replaces it.
    setup: Option<String>,
}

impl Connection {
    /// Whether the connection is gone, after a call failed with something other than the server's
    /// answer.
    async fn lost(&mut self) -> bool {
        match self.client.simple_query("select 1").await {
            Ok(stream) => stream.into_results().await.is_err(),
            Err(_) => true,
        }
    }

    async fn reopen(&mut self) -> Result<(), Value> {
        let mut client = connect(&self.url).await?.0;
        if let Some(setup) = &self.setup {
            batch(&mut client, setup).await.map_err(|e| json!({ "status": "unreachable", "message": e }))?;
        }
        self.client = client;
        Ok(())
    }

    /// The analysis of one statement over the connection, opened again once where the server
    /// dropped it; a failure is the answer the program gives for it.
    async fn analyze(&mut self, sql: &str) -> Result<Analysis, Value> {
        let mut result = answers::analyze(&mut self.client, sql, &mut self.answers).await;
        if matches!(result, Err(ReplayError::Host(_))) && self.lost().await {
            self.reopen().await?;
            result = answers::analyze(&mut self.client, sql, &mut self.answers).await;
        }
        // Another session's lock: the database answers, and the next analysis asks again. A
        // connection that went while the engine asked: the database cannot be reached.
        match result {
            Ok(analysis) => Ok(analysis),
            Err(e) => {
                let gone = matches!(&e, ReplayError::Host(h) if h.kind != HostErrorKind::Locked) && self.lost().await;
                Err(crate::failed(&e, gone))
            }
        }
    }

    /// The first result set of a query a host runs itself (the schema's fingerprint), its values
    /// bound as `@P1`, …, over the connection opened again once where the server dropped it; the
    /// statement's error is an answer, and any other failure is the answer the program gives for it.
    async fn rows(&mut self, sql: &str, params: &[Value]) -> Result<Result<Vec<Vec<Value>>, crate::DbError>, Value> {
        let mut result = answers::rows(&mut self.client, sql, params).await;
        if matches!(&result, Err(e) if matches!(e.kind, HostErrorKind::Lost | HostErrorKind::Host)) && self.lost().await {
            self.reopen().await?;
            result = answers::rows(&mut self.client, sql, params).await;
        }
        result.map_err(|e| crate::failed(&ReplayError::Host(e), false))
    }
}

/// The program's answer for what the server refused a host's query with.
fn refused(e: &crate::DbError) -> Value {
    json!({ "status": "error", "message": e.message, "code": e.code })
}

/// The statements of one command line's run, analyzed over one connection, which keeps the engine's
/// answers between them.
pub struct Session {
    connection: Connection,
    /// The server's product version, as `16.0.4315.2`.
    pub version: String,
}

impl Session {
    pub async fn open(url: &str) -> Result<Session, Failure> {
        let (mut client, version) = connect(url).await.map_err(|answer| Failure::of(&answer))?;
        let setup = lock_wait(&mut client).await;
        Ok(Session { connection: Connection { client, url: url.to_string(), answers: AnswerCache::until_cleared(), setup }, version })
    }

    /// Drops the answers kept from earlier statements, for a caller that outlives a schema change.
    pub fn forget(&mut self) {
        self.connection.answers.clear();
    }

    /// Sets the session up for text an editor sends on its own, giving up on a table's lock after `seconds`. A connection that replaces this one is set up the same way. Describing a statement runs none of it, so the session stays as it is otherwise.
    pub async fn for_an_editor(&mut self, seconds: u32) -> Result<(), String> {
        let setup = format!("set lock_timeout {}", u64::from(seconds) * 1000);
        batch(&mut self.connection.client, &setup).await?;
        self.connection.setup = Some(setup);
        Ok(())
    }

    pub async fn analyze(&mut self, sql: &str) -> Result<Analysis, Failure> {
        self.connection.analyze(sql).await.map_err(|answer| Failure::of(&answer))
    }

    /// Runs a catalog query on this session and returns its rows as JSON values.
    pub async fn query(&mut self, sql: &str) -> Result<Vec<Vec<Value>>, Failure> {
        match self.connection.rows(sql, &[]).await {
            Ok(Ok(rows)) => Ok(rows),
            Ok(Err(e)) => Err(Failure::Error(e.message)),
            Err(answer) => Err(Failure::of(&answer)),
        }
    }

    /// The schema's fingerprint ([`crate::engines::sqlserver::schema_fingerprint`]).
    pub async fn schema(&mut self) -> Result<crate::Schema, Failure> {
        let rows = self.query(crate::engines::sqlserver::schema_fingerprint::QUERY).await?;
        Ok(crate::Schema::of(&rows, None))
    }
}

/// Runs [`LOCK_WAIT`] on a connection that analyzes, and keeps it as what a connection that
/// replaces it runs, where the server took it.
async fn lock_wait(client: &mut Conn) -> Option<String> {
    batch(client, LOCK_WAIT).await.ok().map(|()| LOCK_WAIT.to_string())
}

/// Runs statements that return nothing, as a session's settings.
async fn batch(client: &mut Conn, sql: &str) -> Result<(), String> {
    client.simple_query(sql).await.map_err(|e| e.to_string())?.into_results().await.map(drop).map_err(|e| e.to_string())
}

/// A connection to the server a URL names, and the server's product version.
pub async fn open(url: &str) -> Result<(Conn, String), Failure> {
    connect(url).await.map_err(|answer| Failure::of(&answer))
}

/// What names this program's analyses in `reylo/.cache/` beside the statement and the schema
/// ([`Program::fingerprint`]).
pub fn cache_fingerprint() -> String {
    crate::cache_fingerprint(crate::engines::sqlserver::FINGERPRINT, &[])
}

/// The schema's fingerprint, read over `client` as every host reads it ([`crate::Schema`],
/// [`crate::engines::sqlserver::schema_fingerprint`]).
pub async fn schema(client: &mut Conn) -> Result<crate::Schema, String> {
    match answers::rows(client, crate::engines::sqlserver::schema_fingerprint::QUERY, &[]).await {
        Ok(Ok(rows)) => Ok(crate::Schema::of(&rows, None)),
        Ok(Err(e)) => Err(e.message),
        Err(e) => Err(e.message),
    }
}

impl Program for Sqlserver {
    fn call(&self, request: &str) -> String {
        reylo_engine_core::api::call::<crate::engines::sqlserver::Sqlserver>(request)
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
            crate::Op::Open => {
                let url = request["url"].as_str().unwrap_or_default();
                match connect(url).await {
                    Ok((mut client, version)) => {
                        let setup = lock_wait(&mut client).await;
                        self.next += 1;
                        self.connections.insert(self.next, Connection { client, url: url.to_string(), answers: crate::lasting(), setup });
                        json!({ "status": "opened", "conn": self.next, "version": version })
                    }
                    Err(failure) => failure,
                }
            }
            crate::Op::Run => match self.connections.get_mut(&id) {
                None => closed(id),
                Some(c) => match c.analyze(sql).await {
                    Ok(analysis) => json!({ "status": "analysis", "analysis": analysis }),
                    Err(failure) => failure,
                },
            },
            // A query the host runs itself (the schema's fingerprint), its values bound as `@P1`, …
            crate::Op::Query => match self.connections.get_mut(&id) {
                None => closed(id),
                Some(c) => match c.rows(sql, &request["params"].as_array().cloned().unwrap_or_default()).await {
                    Ok(Ok(rows)) => json!({ "status": "rows", "rows": rows }),
                    Ok(Err(e)) => refused(&e),
                    Err(failure) => failure,
                },
            },
            // The schema's fingerprint, as every host reads it ([`schema`]).
            crate::Op::Schema => match self.connections.get_mut(&id) {
                None => closed(id),
                Some(c) => match c.rows(crate::engines::sqlserver::schema_fingerprint::QUERY, &[]).await {
                    Ok(Ok(rows)) => crate::Schema::of(&rows, None).answer(),
                    Ok(Err(e)) => refused(&e),
                    Err(failure) => failure,
                },
            },
            // The schema changed: what the engine was told about the old one is stale.
            crate::Op::Forget => match self.connections.get_mut(&id) {
                None => closed(id),
                Some(c) => {
                    c.answers.clear();
                    json!({ "status": "ok" })
                }
            },
            crate::Op::Close => {
                if let Some(c) = self.connections.remove(&id) {
                    let _ = c.client.close().await;
                }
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

/// The session as the `mssql` driver (tedious) sets it as it logs in, which the types the engine
/// infers assume: ANSI_WARNINGS on, so that an overflow or a division by zero fails rather than
/// yielding NULL, CONCAT_NULL_YIELDS_NULL on, ANSI_NULLS on, so that `= NULL` matches nothing, and
/// QUOTED_IDENTIFIER on, which an indexed view and a filtered index need.
const SESSION: &str = "set ansi_nulls on; set ansi_null_dflt_on on; set ansi_padding on; set ansi_warnings on; set arithabort on; set concat_null_yields_null on; set datefirst 7; set dateformat mdy; set implicit_transactions off; set language us_english; set numeric_roundabort off; set quoted_identifier on; set textsize 2147483647; set transaction isolation level read committed; set xact_abort off";

/// A connection to the server a URL or a connection string names, in the session `SESSION` sets,
/// and its product version. The future is boxed: tiberius's handshake and an Entra ID sign-in make
/// one far larger than any other database's, which every async function that awaits it inline would
/// otherwise carry, on every dialect's path.
fn connect(url: &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(Conn, String), Value>> + Send + '_>> {
    Box::pin(async move {
        let setting = Setting::parse(url).map_err(|message| json!({ "status": "error", "message": message }))?;
        let (mut config, entra) = configure(&setting).map_err(|message| json!({ "status": "error", "message": message }))?;
        // tiberius takes the process's crypto provider where one is installed: ring's, as every other
        // TLS connection of the program.
        let _ = rustls::crypto::ring::default_provider().install_default();
        if let Some(method) = &entra {
            let token = crate::entra::token(method).await.map_err(|message| json!({ "status": "refused", "message": message }))?;
            config.authentication(AuthMethod::aad_token(token));
        }
        let attempt = async {
            let reached = net::reach(&setting.server, setting.ip_preference, setting.multi_subnet_failover).await.map_err(|message| json!({ "status": "unreachable", "message": message }))?;
            config.host(&reached.host);
            config.port(reached.port);
            #[cfg(windows)]
            if matches!(setting.login, Login::Integrated) {
                config.service_principal_name(net::service_principal_name(setting.server_spn.as_deref(), &setting.server, &reached.host, reached.port).await);
            }
            match Client::connect(config.clone(), reached.stream.compat_write()).await {
                // The server sends the connection on to another, as an availability group routes a
                // read-only session and Azure SQL redirects one: it is opened there, once.
                Err(tiberius::error::Error::Routing { host, port }) => {
                    let to = Server::Tcp { host: host.clone(), port: Some(port), instance: None };
                    let reached = net::reach(&to, setting.ip_preference, setting.multi_subnet_failover).await.map_err(|message| json!({ "status": "unreachable", "message": message }))?;
                    config.host(&host);
                    config.port(port);
                    // The server routed to is signed in to by its own name, `Server SPN` being the first's.
                    #[cfg(windows)]
                    if matches!(setting.login, Login::Integrated) {
                        config.service_principal_name(net::service_principal_name(None, &to, &host, port).await);
                    }
                    Client::connect(config, reached.stream.compat_write()).await.map_err(|e| failure(&e))
                }
                other => other.map_err(|e| failure(&e)),
            }
        };
        // `Connect Timeout=0` waits as long as the connection takes, as SqlClient's does.
        let limit = setting.connect_timeout.map_or(CONNECT_TIMEOUT, |seconds| Duration::from_secs(u64::from(seconds)));
        let mut client = match setting.connect_timeout {
            Some(0) => attempt.await?,
            _ => match tokio::time::timeout(limit, attempt).await {
                Err(_) => return Err(json!({ "status": "unreachable", "message": format!("no answer from {} within {} seconds", setting.shown(), limit.as_secs()) })),
                Ok(result) => result?,
            },
        };
        if let Err(e) = async { client.simple_query(SESSION).await?.into_results().await }.await {
            return Err(failure(&e));
        }
        let version = match client.query("select cast(serverproperty('ProductVersion') as nvarchar(128))", &[]).await {
            Ok(stream) => stream.into_row().await.ok().flatten().and_then(|row| row.get::<&str, _>(0).map(String::from)).unwrap_or_default(),
            Err(e) => return Err(failure(&e)),
        };
        Ok((client, version))
    })
}

/// A failure as the program's answer: a refused login, a server gone or never reached, or an error.
fn failure(e: &tiberius::error::Error) -> Value {
    match e {
        tiberius::error::Error::Server(t) if t.code() == LOGIN_FAILED => json!({ "status": "refused", "message": t.message() }),
        tiberius::error::Error::Server(t) => json!({ "status": "error", "message": t.message() }),
        tiberius::error::Error::Io { message, .. } => json!({ "status": "unreachable", "message": message }),
        tiberius::error::Error::Tls(message) => json!({ "status": "error", "message": format!("{message}: where this machine doesn't trust the server's certificate, add TrustServerCertificate=true, or trustServerCertificate=true in a URL") }),
        other => json!({ "status": "error", "message": other.to_string() }),
    }
}

/// A connection as tiberius's configuration, but for where it reaches the server, which
/// [`net::reach`] settles, and the Entra ID sign-in it names, whose token the connection gets as it
/// opens.
fn configure(setting: &Setting) -> Result<(Config, Option<crate::entra::Entra>), String> {
    let mut config = Config::new();
    if let Some(database) = &setting.database {
        config.database(database);
    }
    config.application_name(setting.application_name.as_deref().unwrap_or("reylo"));
    if let Some(workstation) = &setting.workstation {
        config.client_name(workstation);
    }
    config.readonly(setting.read_only);
    if let Some(size) = setting.packet_size {
        config.packet_size(size);
    }
    // As SqlClient: LocalDB encrypts nothing, so `Encrypt=true` asks it for no more than it has, and
    // a strict connection always checks the server's certificate. A sign-in with Microsoft Entra ID
    // sends an access token, which goes over nothing but TLS, whatever `Encrypt` says.
    let entra = matches!(setting.login, Login::Entra { .. });
    config.encryption(match (setting.encrypt, &setting.server) {
        (Encrypt::Strict, _) => EncryptionLevel::Strict,
        _ if entra => EncryptionLevel::Required,
        (Encrypt::Mandatory, Server::LocalDb(_)) | (Encrypt::Optional, _) => EncryptionLevel::Off,
        (Encrypt::Mandatory, _) => EncryptionLevel::Required,
    });
    // The connection's one deadline is `Connect Timeout`'s, which `connect` holds it to: tiberius's
    // own, 15 seconds for the handshake, would cut a longer one short.
    config.handshake_timeout(None);
    if let Some(name) = &setting.host_name_in_certificate {
        config.hostname_in_certificate(name);
    }
    if setting.trust_server_certificate && setting.encrypt != Encrypt::Strict {
        config.trust_cert();
    }
    let entra = crate::entra::Entra::of(&setting.login)?;
    match &setting.login {
        Login::SqlServer { user, password } => config.authentication(AuthMethod::sql_server(user, password)),
        #[cfg(windows)]
        Login::Integrated => config.authentication(AuthMethod::Integrated),
        #[cfg(not(windows))]
        Login::Integrated => {
            return Err(format!(
                "{} signs in as the Windows user, which Reylo does on Windows alone: here, sign in with a SQL Server login or with Microsoft Entra ID",
                setting.shown()
            ))
        }
        Login::Entra { .. } => {}
    }
    Ok((config, entra))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configures_tiberius_from_either_spelling() {
        let config = |text: &str| configure(&Setting::parse(text).unwrap());
        assert!(config("sqlserver://sa:p%40ss@db.example:14330/app?encrypt=false&trustServerCertificate=true").is_ok());
        assert!(config("Server=tcp:db.example,14330;Database=app;User ID=sa;Password=x;Encrypt=Strict;ApplicationIntent=ReadOnly;Packet Size=8000").is_ok());
        assert_eq!(config("Server=h;Authentication=ActiveDirectoryDefault").unwrap().1, Some(crate::entra::Entra::Default(None)));
        let integrated = config("Server=.\\SQLEXPRESS;Integrated Security=true");
        if cfg!(windows) {
            assert!(integrated.is_ok());
        } else {
            assert_eq!(integrated.unwrap_err(), "Server=localhost\\SQLEXPRESS;Integrated Security=true signs in as the Windows user, which Reylo does on Windows alone: here, sign in with a SQL Server login or with Microsoft Entra ID");
        }
    }
}
