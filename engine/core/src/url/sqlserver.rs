//! A SQL Server connection, as Reylo reads it in either of its two spellings: a URL,
//! `sqlserver://user:password@host:port/database?encrypt=true` (or `mssql://`), with the settings
//! the `mssql` package takes, and an ADO.NET connection string,
//! `Server=host,port;Database=app;User ID=sa;Password=…`, as .NET apps keep one in
//! `ConnectionStrings:Default`. Both are the one setting, `DATABASE_URL` or `direct_url`, and both
//! are read here and nowhere else: what the engine opens, the name the cache keeps analyses
//! under, what a message shows with the password hidden, and the shadow database the migrations
//! open are each a function of the [`Connection`] this reads.
//!
//! A connection string is read as `Microsoft.Data.SqlClient` reads one: its keywords and their
//! synonyms in any case, a value in single or double quotes with the quote doubled inside it, the
//! last of a keyword written twice. A keyword that changes where the connection goes or how it
//! signs in, and that Reylo can't honor, is refused by name rather than passed over; one that
//! only tunes a driver's pool or its commands is read and has nothing to do.

use std::fmt::Write as _;

/// A SQL Server connection, read from either spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    /// Which spelling it was written in, which a message shows it in.
    pub spelling: Spelling,
    pub server: Server,
    /// The database a session starts in, or the login's default.
    pub database: Option<String>,
    pub login: Login,
    pub encrypt: Encrypt,
    /// Accept the server's certificate without checking it.
    pub trust_server_certificate: bool,
    /// The name the server's certificate is checked against in place of the host's.
    pub host_name_in_certificate: Option<String>,
    /// The application's name the server sees, `reylo` by default.
    pub application_name: Option<String>,
    /// The client's machine name the server sees.
    pub workstation: Option<String>,
    /// `ApplicationIntent=ReadOnly`: a session an availability group may route to a readable secondary.
    pub read_only: bool,
    /// Try every address a name resolves to at once, as an availability group's listener across
    /// subnets needs.
    pub multi_subnet_failover: bool,
    pub ip_preference: IpPreference,
    /// The TDS packet size to ask for, in bytes.
    pub packet_size: Option<u32>,
    /// How long a connection may take to open, in seconds.
    pub connect_timeout: Option<u32>,
    /// The service principal name a Windows sign-in asks Kerberos for, in place of
    /// `MSSQLSvc/<host>:<port>`.
    pub server_spn: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spelling {
    /// `sqlserver://` or `mssql://`, the scheme as written.
    Url { mssql: bool },
    /// An ADO.NET connection string.
    ConnectionString,
}

/// Where the connection goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Server {
    /// A server over TCP: at `port` where one is given, else at the port SQL Server Browser gives
    /// `instance` (UDP 1434), else at 1433.
    Tcp { host: String, port: Option<u16>, instance: Option<String> },
    /// A named pipe, as Windows opens it: `\\host\pipe\sql\query`.
    Pipe(String),
    /// A SQL Server Express LocalDB instance, `(localdb)\MSSQLLocalDB`, which LocalDB starts and
    /// reaches over a named pipe of its own.
    LocalDb(String),
}

impl Server {
    /// The port of a TCP server, where its instance's port is not looked up.
    pub fn port(&self) -> Option<u16> {
        match self {
            Server::Tcp { port: Some(port), .. } => Some(*port),
            Server::Tcp { instance: None, .. } => Some(1433),
            _ => None,
        }
    }

    /// The server as SQL Server's own tools name it: `host,port`, `host\instance`, a pipe's path,
    /// or `(localdb)\instance`.
    pub fn data_source(&self) -> String {
        match self {
            Server::Tcp { host, port: Some(port), .. } => format!("{host},{port}"),
            Server::Tcp { host, instance: Some(instance), .. } => format!("{host}\\{instance}"),
            Server::Tcp { host, .. } => host.clone(),
            Server::Pipe(path) => format!("np:{path}"),
            Server::LocalDb(instance) => format!("(localdb)\\{instance}"),
        }
    }
}

/// How the connection signs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Login {
    /// A SQL Server login, by user and password.
    SqlServer { user: String, password: String },
    /// Windows integrated authentication: the signed-in Windows user.
    Integrated,
    /// Microsoft Entra ID: a token the connection gets as it opens. `user` and `password` are a
    /// service principal's client id and secret, or a user-assigned managed identity's client id.
    Entra { method: Entra, user: String, password: String, tenant: Option<String> },
}

/// How a token for Microsoft Entra ID is got, as `Authentication=` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entra {
    Default,
    AzureCli,
    ManagedIdentity,
    WorkloadIdentity,
    ServicePrincipal,
}

impl Entra {
    pub fn name(self) -> &'static str {
        match self {
            Entra::Default => "ActiveDirectoryDefault",
            Entra::AzureCli => "ActiveDirectoryAzureCli",
            Entra::ManagedIdentity => "ActiveDirectoryManagedIdentity",
            Entra::WorkloadIdentity => "ActiveDirectoryWorkloadIdentity",
            Entra::ServicePrincipal => "ActiveDirectoryServicePrincipal",
        }
    }
}

/// Whether the connection is encrypted, as `Encrypt=` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encrypt {
    /// `false`: the login alone is encrypted, and the rest only where the server asks for it.
    Optional,
    /// `true`, the default: all of it.
    Mandatory,
    /// `strict`: TDS 8.0, with TLS before any of SQL Server's own messages.
    Strict,
}

/// Which addresses of a name are tried first, as `IP Address Preference=` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IpPreference {
    #[default]
    Ipv4First,
    Ipv6First,
    /// The order the system's resolver gives.
    PlatformDefault,
}

/// Whether `text` is written as a connection string, not a URL: no scheme, and its first setting a
/// keyword of letters, spaces and `_` before a `=`, as `Server=` and `Data Source=`. The dialect of
/// every other setting is its URL's scheme's. (`dialectOf` in src/project.ts reads it the same way.)
pub fn is_connection_string(text: &str) -> bool {
    let first = text.trim_start_matches(|c: char| c == ';' || c.is_whitespace());
    let Some((key, _)) = first.split_once('=') else { return false };
    scheme(text).is_none() && key.starts_with(|c: char| c.is_ascii_alphabetic()) && key.chars().all(|c| c.is_ascii_alphabetic() || c == ' ' || c == '_') && !settings_line(text)
}

/// Whether `text` is libpq's `key=value key=value` line, settings parted by spaces with no `;`:
/// no connection string of SQL Server's, which parts them by `;`.
fn settings_line(text: &str) -> bool {
    let word = |s: &str| s.find('=').filter(|n| *n > 0 && s[..*n].chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    let first = text.trim_start();
    let Some(n) = word(first) else { return false };
    let rest = &first[n + 1..];
    !text.contains(';') && rest.find(char::is_whitespace).is_some_and(|at| word(rest[at..].trim_start()).is_some())
}

/// A URL's scheme: letters, digits, `+`, `.` and `-` before the first `:`, a letter first.
pub fn scheme(text: &str) -> Option<&str> {
    let scheme = text.split_once(':')?.0;
    (scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))).then_some(scheme)
}

impl Connection {
    /// The connection `text` names, in either spelling, or why it can't be read. A message names
    /// the connection as [`shown`] does, never with its password.
    pub fn parse(text: &str) -> Result<Connection, String> {
        if is_connection_string(text) {
            from_connection_string(text)
        } else {
            from_url(text)
        }
    }

    /// The connection as a message names it, in the spelling it was written in, with no password
    /// or secret: `sqlserver://sa@db:1433/app`, or `Server=db,1433;Database=app;User ID=sa`.
    pub fn shown(&self) -> String {
        let user = match &self.login {
            Login::SqlServer { user, .. } => Some(user.as_str()),
            Login::Entra { user, .. } if !user.is_empty() => Some(user.as_str()),
            _ => None,
        };
        match self.spelling {
            Spelling::Url { mssql } => {
                let mut out = format!("{}://", if mssql { "mssql" } else { "sqlserver" });
                if let Some(user) = user {
                    let _ = write!(out, "{}@", encode(user));
                }
                out += &self.url_server();
                if let Some(database) = &self.database {
                    let _ = write!(out, "/{}", encode(database));
                }
                match &self.login {
                    Login::Integrated => out += "?integratedSecurity=true",
                    Login::Entra { method, .. } => {
                        let _ = write!(out, "?authentication={}", method.name());
                    }
                    Login::SqlServer { .. } => {}
                }
                out
            }
            Spelling::ConnectionString => {
                let mut out = format!("Server={}", quoted(&self.server.data_source()));
                if let Some(database) = &self.database {
                    let _ = write!(out, ";Database={}", quoted(database));
                }
                if let Some(user) = user {
                    let _ = write!(out, ";User ID={}", quoted(user));
                }
                match &self.login {
                    Login::Integrated => out += ";Integrated Security=true",
                    Login::Entra { method, .. } => {
                        let _ = write!(out, ";Authentication={}", method.name());
                    }
                    Login::SqlServer { .. } => {}
                }
                out
            }
        }
    }

    /// The name the cache keeps this connection's analyses under, the same in either spelling and
    /// with no secret: the login's user, the server and the database. A server's statements read
    /// tables through the login's default schema, so a login of its own reads them apart.
    pub fn name(&self) -> String {
        let user = match &self.login {
            Login::SqlServer { user, .. } => user.clone(),
            Login::Entra { method, user, .. } => format!("{}:{user}", method.name()),
            Login::Integrated => "(integrated)".to_string(),
        };
        let server = match &self.server {
            Server::Tcp { host, port: Some(port), .. } => format!("{}:{port}", host.to_ascii_lowercase()),
            Server::Tcp { host, port: None, instance: Some(instance) } => format!("{}\\{}", host.to_ascii_lowercase(), instance.to_ascii_lowercase()),
            Server::Tcp { host, .. } => format!("{}:1433", host.to_ascii_lowercase()),
            Server::Pipe(path) => format!("np:{}", path.to_ascii_lowercase()),
            Server::LocalDb(instance) => format!("(localdb)\\{}", instance.to_ascii_lowercase()),
        };
        format!("sqlserver://{}@{server}/{}", encode(&user), encode(self.database.as_deref().unwrap_or("")))
    }

    /// The server as the URL's authority writes it: `host:port`, `host\instance`, or the pipe or
    /// LocalDB instance as a connection string names it.
    fn url_server(&self) -> String {
        match &self.server {
            Server::Tcp { host, port, instance } => {
                let host = if host.contains(':') { format!("[{host}]") } else { host.clone() };
                match (port, instance) {
                    (Some(port), _) => format!("{host}:{port}"),
                    (None, Some(instance)) => format!("{host}\\{instance}"),
                    (None, None) => host,
                }
            }
            other => other.data_source(),
        }
    }
}

/// The connection `text` names as a message shows it ([`Connection::shown`]), or, where it can't
/// be read, as much of it as holds no password: a URL's scheme and host, a connection string's
/// server and database.
pub fn shown(text: &str) -> String {
    match Connection::parse(text) {
        Ok(connection) => connection.shown(),
        Err(_) => redacted(text),
    }
}

/// As much of a connection as holds no password, read without reading the connection itself,
/// which a message about why it can't be read names it by.
fn redacted(text: &str) -> String {
    if is_connection_string(text) {
        let Ok(pairs) = pairs(text) else { return "the connection string".to_string() };
        let mut out = vec![];
        for (name, k) in [("Server", Keyword::DataSource), ("Database", Keyword::InitialCatalog), ("User ID", Keyword::UserId)] {
            // A value with a space or an `=` in it may run on into the next setting, a password
            // included, where a `;` is missing: it is left out.
            if let Some(pair) = pairs.iter().rev().find(|p| keyword(&p.key) == Some(k)).filter(|p| !p.value.contains(|c: char| c == '=' || c.is_whitespace())) {
                out.push(format!("{name}={}", quoted(&pair.value)));
            }
        }
        return if out.is_empty() { "the connection string".to_string() } else { out.join(";") };
    }
    let Some((scheme, rest)) = text.split_once("://") else { return "the URL".to_string() };
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    // A password may hold a raw `?` or `#`, so an `@` past either may end the login; and a `;key=value`
    // list may hold a user with an `@` in it, beside a password holding a `;`. Where which `@` ends
    // the login can't be told, nothing past the scheme is shown.
    if rest[end..].contains('@') || (rest[..end].contains(';') && rest[..end].contains('@')) {
        return format!("{scheme}://…");
    }
    let rest = &rest[..end];
    let authority = &rest[..rest.find(['/', ';']).unwrap_or(rest.len())];
    // With no `@`, a `user:password` whose host was left out reads as a host and a port: one that
    // is no number is not shown.
    if !rest.contains('@') && authority.rsplit_once(':').is_some_and(|(_, port)| !port.is_empty() && !port.chars().all(|c| c.is_ascii_digit())) && !authority.starts_with('[') {
        return format!("{scheme}://…");
    }
    let host = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    format!("{scheme}://{}", &host[..host.find(['/', ';']).unwrap_or(host.len())])
}

/// `text` with its database replaced by `name`, in the spelling it was written in, every other
/// setting as written: the shadow database a migration's check opens beside the project's.
pub fn with_database(text: &str, name: &str) -> String {
    if is_connection_string(text) {
        let Ok(pairs) = pairs(text) else { return text.to_string() };
        let mut out = String::new();
        for pair in pairs.iter().filter(|p| keyword(&p.key) != Some(Keyword::InitialCatalog)) {
            out += text[pair.span.0..pair.span.1].trim();
            out.push(';');
        }
        return format!("{out}Database={}", quoted(name));
    }
    let Some(scheme_end) = text.find("://") else { return text.to_string() };
    let rest = &text[scheme_end + 3..];
    let (base, query) = rest.split_once('?').map_or((rest, None), |(b, q)| (b, Some(q)));
    // A login's password may hold a `/`, so the path starts after the last `@`.
    let host_start = base.rfind('@').map_or(0, |at| at + 1);
    let (authority, path) = base[host_start..].split_once('/').map_or((base, ""), |(a, p)| (&base[..host_start + a.len()], p));
    // mssql's `/instance/database`: the instance stays.
    let instance = path.split_once('/').map(|(instance, _)| instance).filter(|i| !i.is_empty());
    let kept: Vec<&str> = query.unwrap_or("").split('&').filter(|pair| !pair.is_empty() && !super::percent_decode(pair.split('=').next().unwrap_or_default()).eq_ignore_ascii_case("database")).collect();
    let query = if kept.is_empty() { String::new() } else { format!("?{}", kept.join("&")) };
    let instance = instance.map_or(String::new(), |i| format!("{i}/"));
    format!("{}://{authority}/{instance}{}{query}", &text[..scheme_end], encode(name))
}

/// A connection string's value as it is written back: as it is, or in double quotes where it
/// holds a `;`, a quote or space at either end, with a `"` in it doubled, or in single quotes
/// where it holds a `"` and no `'`.
pub fn quoted(value: &str) -> String {
    // A value that opens with `=` reads as the keyword's own `==` unless it is quoted.
    let plain = !value.is_empty() && !value.contains([';', '"', '\'']) && value.trim() == value && !value.starts_with(['"', '\'', '=']);
    if plain {
        value.to_string()
    } else if value.contains('"') && !value.contains('\'') {
        format!("'{value}'")
    } else {
        format!("\"{}\"", value.replace('"', "\"\""))
    }
}

/// Percent-encodes what a URL's user, path or database can't hold as written.
fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'$' | b'(' | b')' | b'\\') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// One `keyword=value` of a connection string, its keyword as written and its value unquoted,
/// with the span of its text.
struct Pair {
    key: String,
    value: String,
    span: (usize, usize),
}

/// A connection string's `keyword=value` pairs, as `DbConnectionOptions` reads them: a keyword
/// runs to its `=`, with `==` a `=` of its own, and is trimmed; a value runs to the next `;`, its
/// spaces at either end trimmed, or is quoted in `"` or `'`, the quote doubled inside it, with
/// nothing but space between the closing quote and the `;`.
fn pairs(text: &str) -> Result<Vec<Pair>, String> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let at = |i: usize| chars.get(i).map(|(_, c)| *c);
    let offset = |i: usize| chars.get(i).map_or(text.len(), |(o, _)| *o);
    let mut out = vec![];
    let mut i = 0;
    // A message names a setting by its place, never by its text, which may be a password's tail
    // where a value holding a `;` went unquoted.
    let place = |n: usize| format!("setting {n} of the connection string");
    loop {
        while at(i).is_some_and(|c| c == ';' || c.is_whitespace()) {
            i += 1;
        }
        let Some(_) = at(i) else { break };
        let start = i;
        let mut key = String::new();
        loop {
            match at(i) {
                None | Some(';') => return Err(format!("{} has no =: write each setting as keyword=value, separated by ;, and quote a value that holds a ;, as Password=\"a;b\"", place(out.len() + 1))),
                Some('=') if at(i + 1) == Some('=') => {
                    key.push('=');
                    i += 2;
                }
                Some('=') => {
                    i += 1;
                    break;
                }
                Some(c) => {
                    key.push(c);
                    i += 1;
                }
            }
        }
        let key = key.trim().to_string();
        while at(i).is_some_and(|c| c.is_whitespace() && c != ';') {
            i += 1;
        }
        let mut value = String::new();
        match at(i) {
            Some(quote @ ('"' | '\'')) => {
                i += 1;
                loop {
                    match at(i) {
                        None => return Err(format!("{} opens a {quote} and never closes it", place(out.len() + 1))),
                        Some(c) if c == quote && at(i + 1) == Some(quote) => {
                            value.push(quote);
                            i += 2;
                        }
                        Some(c) if c == quote => {
                            i += 1;
                            break;
                        }
                        Some(c) => {
                            value.push(c);
                            i += 1;
                        }
                    }
                }
                while at(i).is_some_and(|c| c.is_whitespace()) {
                    i += 1;
                }
                if at(i).is_some_and(|c| c != ';') {
                    return Err(format!("{} has more after its closing quote: end it with ;", place(out.len() + 1)));
                }
            }
            _ => {
                while let Some(c) = at(i).filter(|c| *c != ';') {
                    value.push(c);
                    i += 1;
                }
                value = value.trim_end().to_string();
            }
        }
        if key.is_empty() {
            return Err(format!("{} has no keyword before its =", place(out.len() + 1)));
        }
        out.push(Pair { key, value, span: (offset(start), offset(i)) });
    }
    Ok(out)
}

/// The keywords of `Microsoft.Data.SqlClient`'s connection strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keyword {
    ApplicationIntent,
    ApplicationName,
    AttachDbFilename,
    AttestationProtocol,
    Authentication,
    ColumnEncryptionSetting,
    CommandTimeout,
    ConnectionReset,
    ConnectRetryCount,
    ConnectRetryInterval,
    ConnectTimeout,
    ContextConnection,
    CurrentLanguage,
    DataSource,
    Driver,
    EnclaveAttestationUrl,
    Encrypt,
    Enlist,
    FailoverPartner,
    FailoverPartnerSpn,
    HostNameInCertificate,
    IdleTimeout,
    InitialCatalog,
    IntegratedSecurity,
    IpAddressPreference,
    LoadBalanceTimeout,
    MaxPoolSize,
    MinPoolSize,
    MultipleActiveResultSets,
    MultiSubnetFailover,
    NetworkLibrary,
    PacketSize,
    Password,
    PersistSecurityInfo,
    PoolBlockingPeriod,
    Pooling,
    Replication,
    ServerCertificate,
    ServerSpn,
    TransactionBinding,
    TransparentNetworkIpResolution,
    TrustServerCertificate,
    TypeSystemVersion,
    UserId,
    UserInstance,
    VectorTypeSupport,
    WorkstationId,
}

/// The keyword a connection string's key names, in any case, by its name or a synonym, as
/// `SqlConnectionStringBuilder` lists them.
fn keyword(key: &str) -> Option<Keyword> {
    use Keyword::*;
    Some(match key.to_ascii_lowercase().as_str() {
        "application intent" | "applicationintent" => ApplicationIntent,
        "application name" | "app" => ApplicationName,
        "attachdbfilename" | "extended properties" | "initial file name" => AttachDbFilename,
        "attestation protocol" => AttestationProtocol,
        "authentication" => Authentication,
        "column encryption setting" | "columnencryption" => ColumnEncryptionSetting,
        "command timeout" => CommandTimeout,
        "connection reset" => ConnectionReset,
        "connect retry count" | "connectretrycount" => ConnectRetryCount,
        "connect retry interval" | "connectretryinterval" => ConnectRetryInterval,
        "connect timeout" | "connection timeout" | "connecttimeout" | "timeout" => ConnectTimeout,
        "context connection" => ContextConnection,
        "current language" | "language" => CurrentLanguage,
        "data source" | "server" | "address" | "addr" | "network address" => DataSource,
        "driver" => Driver,
        "enclave attestation url" => EnclaveAttestationUrl,
        "encrypt" => Encrypt,
        "enlist" => Enlist,
        "failover partner" | "failoverpartner" => FailoverPartner,
        "failover partner spn" | "failoverpartnerspn" => FailoverPartnerSpn,
        "host name in certificate" | "hostnameincertificate" => HostNameInCertificate,
        "connection idle timeout" => IdleTimeout,
        "initial catalog" | "database" => InitialCatalog,
        "integrated security" | "trusted_connection" => IntegratedSecurity,
        "ip address preference" | "ipaddresspreference" => IpAddressPreference,
        "load balance timeout" | "connection lifetime" => LoadBalanceTimeout,
        "max pool size" => MaxPoolSize,
        "min pool size" => MinPoolSize,
        "multiple active result sets" | "multipleactiveresultsets" => MultipleActiveResultSets,
        "multi subnet failover" | "multisubnetfailover" => MultiSubnetFailover,
        "network library" | "network" | "net" => NetworkLibrary,
        "packet size" | "packetsize" => PacketSize,
        "password" | "pwd" => Password,
        "persist security info" | "persistsecurityinfo" => PersistSecurityInfo,
        "pool blocking period" | "poolblockingperiod" => PoolBlockingPeriod,
        "pooling" => Pooling,
        "replication" => Replication,
        "server certificate" | "servercertificate" => ServerCertificate,
        "server spn" | "serverspn" => ServerSpn,
        "transaction binding" => TransactionBinding,
        "transparent network ip resolution" | "transparentnetworkipresolution" => TransparentNetworkIpResolution,
        "trust server certificate" | "trustservercertificate" => TrustServerCertificate,
        "type system version" => TypeSystemVersion,
        "user id" | "uid" | "user" => UserId,
        "user instance" => UserInstance,
        "vector type support" | "vectortypesupport" => VectorTypeSupport,
        "workstation id" | "wsid" | "workstationid" => WorkstationId,
        _ => return None,
    })
}

/// A truth value as SqlClient reads one: `true`, `yes`, `false` or `no`, in any case.
fn truth(key: &str, value: &str) -> Result<bool, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" => Ok(true),
        "false" | "no" => Ok(false),
        _ => Err(format!("{key}={value} is not true or false")),
    }
}

fn from_connection_string(text: &str) -> Result<Connection, String> {
    use Keyword as K;
    let pairs = pairs(text)?;
    // The setting right after a password may be the password's own tail, where a `;` in it went
    // unquoted: a message never shows its keyword or its value.
    let after_password = |n: usize| n > 0 && keyword(&pairs[n - 1].key) == Some(K::Password);
    let hidden = "the setting after the password is no setting Reylo can read: quote a password that holds a ;, as Password=\"a;b\"";
    // The last of a keyword written twice, under any of its names, as SqlClient reads it.
    let mut settings: Vec<(Keyword, usize)> = vec![];
    for (n, pair) in pairs.iter().enumerate() {
        let Some(k) = keyword(&pair.key) else {
            // A key is named only where it reads as one, after a value that didn't run on: a
            // missing `;` or an unquoted one can make any text a key, a password's included.
            let ran_on = n > 0 && pairs[n - 1].value.contains(|c: char| c == '=' || c.is_whitespace());
            if after_password(n) || ran_on || !pair.key.chars().all(|c| c.is_ascii_alphabetic() || c == ' ' || c == '_') {
                return Err(hidden.replace("the setting after the password", "a setting of the connection string"));
            }
            return Err(format!(
                "{} is not a keyword of SQL Server's connection strings, so Reylo can't read {}: an ADO.NET connection string is SQL Server's, and every other database is named by its URL",
                pair.key,
                redacted(text)
            ));
        };
        settings.retain(|(other, _)| *other != k);
        settings.push((k, n));
    }
    let get = |k: Keyword| settings.iter().find(|(other, _)| *other == k).map(|(_, n)| (*n, &pairs[*n]));
    // A known keyword right after the password is named, its value never: `Failover Partner=…`.
    let value = |n: usize| if after_password(n) { "…".to_string() } else { pairs[n].value.clone() };
    // Why the server's own value can't be read, which only the whole message can say: hidden after the password.
    let wrong = |n: usize, why: String| if after_password(n) { hidden.to_string() } else { why };
    let truth_of = |n: usize, p: &Pair| truth(&p.key, &p.value).map_err(|_| format!("{}={} is not true or false", p.key, value(n)));
    let refused = |n: usize, p: &Pair, why: &str| Err(format!("{}={} is not a setting Reylo can connect with: {why}", p.key, value(n)));
    for (k, n) in &settings {
        let p = &pairs[*n];
        match k {
            K::AttachDbFilename => return refused(*n, p, "Reylo reads a database the server already has attached; attach it, and name it with Database="),
            K::FailoverPartner | K::FailoverPartnerSpn => return refused(*n, p, "Reylo connects to the one server Server= names, and fails over to no partner"),
            K::ServerCertificate => return refused(*n, p, "Reylo checks the server's certificate against the system's roots; trust a self-signed one with TrustServerCertificate=true"),
            K::EnclaveAttestationUrl | K::AttestationProtocol => return refused(*n, p, "Reylo reads no column under Always Encrypted"),
            K::ColumnEncryptionSetting if !p.value.eq_ignore_ascii_case("disabled") => return refused(*n, p, "Reylo reads no column under Always Encrypted"),
            K::Driver => return refused(*n, p, "it is ODBC's; write the connection string as Microsoft.Data.SqlClient takes it"),
            K::UserInstance | K::ContextConnection | K::Replication if truth_of(*n, p)? => return refused(*n, p, "Reylo opens an ordinary session"),
            K::NetworkLibrary if !p.value.eq_ignore_ascii_case("dbmssocn") => return refused(*n, p, "Reylo connects over TCP, or a named pipe as np:\\\\host\\pipe\\sql\\query"),
            _ => {}
        }
    }
    let server = match get(K::DataSource) {
        Some((n, p)) => data_source(&p.value).map_err(|why| wrong(n, why))?,
        None => return Err(format!("{} names no server: add Server=host, Server=host,port or Server=host\\instance", redacted(text))),
    };
    let database = get(K::InitialCatalog).map(|(_, p)| p.value.clone()).filter(|d| !d.is_empty());
    let integrated = match get(K::IntegratedSecurity) {
        Some((_, p)) if p.value.eq_ignore_ascii_case("sspi") => true,
        Some((n, p)) => truth_of(n, p)?,
        None => false,
    };
    let user = get(K::UserId).map_or("", |(_, p)| p.value.as_str()).to_string();
    let password = get(K::Password).map_or("", |(_, p)| p.value.as_str()).to_string();
    let login = match (get(K::Authentication), integrated) {
        (Some((n, p)), true) => return Err(format!("{}={} and Integrated Security=true each name a sign-in: keep one", p.key, value(n))),
        (_, true) => Login::Integrated,
        (Some((n, p)), false) => match entra(&p.value).map_err(|why| wrong(n, why))? {
            Some(method) => Login::Entra { method, user, password, tenant: None },
            None => sql_login(user, password, text)?,
        },
        (None, false) => sql_login(user, password, text)?,
    };
    let encrypt = match get(K::Encrypt) {
        None => Encrypt::Mandatory,
        Some((n, p)) => match p.value.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "mandatory" => Encrypt::Mandatory,
            "false" | "no" | "optional" => Encrypt::Optional,
            "strict" => Encrypt::Strict,
            _ => return Err(format!("{}={} is not true, false or strict", p.key, value(n))),
        },
    };
    let number = |k: Keyword| -> Result<Option<u32>, String> { get(k).map(|(n, p)| p.value.trim().parse::<u32>().map_err(|_| format!("{}={} is not a number", p.key, value(n)))).transpose() };
    let flag = |k: Keyword| -> Result<bool, String> { get(k).map(|(n, p)| truth_of(n, p)).transpose().map(|b| b.unwrap_or(false)) };
    let read_only = match get(K::ApplicationIntent) {
        None => false,
        Some((n, p)) => match p.value.trim().to_ascii_lowercase().as_str() {
            "readonly" => true,
            "readwrite" => false,
            _ => return Err(format!("{}={} is not ReadOnly or ReadWrite", p.key, value(n))),
        },
    };
    let ip_preference = match get(K::IpAddressPreference) {
        None => IpPreference::Ipv4First,
        Some((n, p)) => match p.value.trim().to_ascii_lowercase().as_str() {
            "ipv4first" => IpPreference::Ipv4First,
            "ipv6first" => IpPreference::Ipv6First,
            "useplatformdefault" => IpPreference::PlatformDefault,
            _ => return Err(format!("{}={} is not IPv4First, IPv6First or UsePlatformDefault", p.key, value(n))),
        },
    };
    let text_of = |k: Keyword| get(k).map(|(_, p)| p.value.clone()).filter(|v| !v.is_empty());
    Ok(Connection {
        spelling: Spelling::ConnectionString,
        server,
        database,
        login,
        encrypt,
        trust_server_certificate: flag(K::TrustServerCertificate)?,
        host_name_in_certificate: text_of(K::HostNameInCertificate),
        application_name: text_of(K::ApplicationName),
        workstation: text_of(K::WorkstationId),
        read_only,
        multi_subnet_failover: flag(K::MultiSubnetFailover)?,
        ip_preference,
        packet_size: number(K::PacketSize)?,
        connect_timeout: number(K::ConnectTimeout)?,
        server_spn: text_of(K::ServerSpn),
    })
}

fn sql_login(user: String, password: String, text: &str) -> Result<Login, String> {
    if user.is_empty() {
        return Err(format!("{} names no login: add User ID= and Password=, Integrated Security=true to sign in as the Windows user, or Authentication=ActiveDirectoryDefault for Microsoft Entra ID", redacted(text)));
    }
    Ok(Login::SqlServer { user, password })
}

/// The Entra ID sign-in `Authentication=` names, or none for `SqlPassword`.
fn entra(method: &str) -> Result<Option<Entra>, String> {
    Ok(Some(match method.to_ascii_lowercase().replace([' ', '-'], "").as_str() {
        "sqlpassword" => return Ok(None),
        "activedirectorydefault" => Entra::Default,
        "activedirectoryazurecli" => Entra::AzureCli,
        "activedirectorymanagedidentity" | "activedirectorymsi" => Entra::ManagedIdentity,
        "activedirectoryworkloadidentity" => Entra::WorkloadIdentity,
        "activedirectoryserviceprincipal" => Entra::ServicePrincipal,
        "activedirectorypassword" | "activedirectoryinteractive" | "activedirectorydevicecodeflow" | "activedirectoryintegrated" => {
            return Err(format!(
                "authentication={method} is not one Reylo signs in with: use ActiveDirectoryDefault, ActiveDirectoryAzureCli (after az login), ActiveDirectoryManagedIdentity, ActiveDirectoryWorkloadIdentity or ActiveDirectoryServicePrincipal"
            ))
        }
        _ => return Err(format!("authentication={method} names no sign-in: write SqlPassword, ActiveDirectoryDefault, ActiveDirectoryAzureCli, ActiveDirectoryManagedIdentity, ActiveDirectoryWorkloadIdentity or ActiveDirectoryServicePrincipal")),
    }))
}

/// A connection string's `Server=`, as SqlClient reads it: `host`, `host,port`, `host\instance`
/// (whose port SQL Server Browser gives; with `,port` too, the port), `tcp:` before any of them,
/// `np:` or `\\` for a named pipe, and `(localdb)\instance`. `.`, `(local)` and no host at all
/// are this machine.
fn data_source(text: &str) -> Result<Server, String> {
    let written = text.trim();
    // No server name holds either, and a password may follow one where a `;` is missing: the value
    // is never shown.
    // SqlClient trims the spaces around a `,`, a `\\` and a `:`, as in `localhost, 1433`.
    if written.contains('=') || written.split([',', '\\', ':']).any(|token| token.trim().contains(char::is_whitespace)) {
        return Err("Server= holds a space or an =, which no server's name does: separate each setting with ;".to_string());
    }
    let bad = |why: &str| format!("Server={written} {why}");
    let (protocol, rest) = match written.split_once(':') {
        Some((p, rest)) if ["tcp", "np", "lpc", "admin"].iter().any(|k| p.trim().eq_ignore_ascii_case(k)) => (Some(p.trim().to_ascii_lowercase()), rest.trim()),
        _ => (None, written),
    };
    if rest.get(..9).is_some_and(|p| p.eq_ignore_ascii_case("(localdb)")) {
        if protocol.is_some() {
            return Err(bad("puts a protocol before a LocalDB instance: write Server=(localdb)\\MSSQLLocalDB"));
        }
        let instance = rest[9..].strip_prefix('\\').unwrap_or(&rest[9..]).trim();
        if instance.is_empty() {
            return Err(bad("names no LocalDB instance: write Server=(localdb)\\MSSQLLocalDB"));
        }
        return Ok(Server::LocalDb(instance.to_string()));
    }
    match protocol.as_deref() {
        Some("lpc") => return Err(bad("connects over shared memory, which Reylo doesn't: write Server=tcp:host or Server=np:host")),
        Some("admin") => return Err(bad("opens the dedicated administrator connection, which Reylo doesn't: write Server=host")),
        _ => {}
    }
    if rest.contains('/') {
        return Err(bad("holds a /, which no server name or pipe does: a pipe's path takes \\"));
    }
    if protocol.as_deref() == Some("np") || rest.starts_with("\\\\") {
        if rest.starts_with("\\\\") {
            let parts: Vec<&str> = rest[2..].split('\\').collect();
            if parts.len() < 3 || parts[0].is_empty() || !parts[1].eq_ignore_ascii_case("pipe") || parts[2..].iter().any(|p| p.is_empty()) {
                return Err(bad("is no pipe's path: write \\\\host\\pipe\\sql\\query"));
            }
            return Ok(Server::Pipe(rest.to_string()));
        }
        let (host, instance) = rest.split_once('\\').map_or((rest, None), |(h, i)| (h, Some(i)));
        let host = local(host);
        let host = if host == "localhost" { "." } else { host.as_str() };
        return Ok(Server::Pipe(match instance {
            Some(instance) if !instance.is_empty() => format!("\\\\{host}\\pipe\\MSSQL${instance}\\sql\\query"),
            Some(_) => return Err(bad("names no instance after its \\")),
            None => format!("\\\\{host}\\pipe\\sql\\query"),
        }));
    }
    // An IPv6 address's colons are its own; one in brackets is too.
    let (host, after) = match rest.strip_prefix('[') {
        Some(inner) => match inner.split_once(']') {
            Some((_, after)) if !after.is_empty() && !after.starts_with([',', '\\']) => return Err(bad("has more after its ]: write a port as [address],port")),
            Some((h, after)) => (h, after),
            None => return Err(bad("opens a [ and never closes it")),
        },
        None => {
            let end = rest.find(['\\', ',']).unwrap_or(rest.len());
            (&rest[..end], &rest[end..])
        }
    };
    let host = local(host.trim());
    let (instance, port) = match after.split_once(',') {
        Some((instance, port)) => (instance, Some(port.trim())),
        None => (after, None),
    };
    let instance = instance.strip_prefix('\\').map(str::trim);
    if instance.is_some_and(str::is_empty) {
        return Err(bad("names no instance after its \\"));
    }
    let port = match port {
        Some(p) => Some(p.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| bad("has a port that is no number from 1 to 65535"))?),
        None => None,
    };
    // A port given beside an instance is the one SqlClient connects to, with no lookup.
    Ok(Server::Tcp { host, port, instance: if port.is_some() { None } else { instance.map(str::to_string) } })
}

/// A host as a connection string names it: `.`, `(local)` and nothing at all are this machine.
fn local(host: &str) -> String {
    if host.is_empty() || host == "." || host.eq_ignore_ascii_case("(local)") {
        "localhost".to_string()
    } else {
        host.to_string()
    }
}

fn from_url(url: &str) -> Result<Connection, String> {
    let mssql = match scheme(url).map(str::to_ascii_lowercase).as_deref() {
        Some("sqlserver") => false,
        Some("mssql") => true,
        _ => return Err(format!("a SQL Server URL starts with sqlserver:// or mssql://, and {} does not: write it as sqlserver://user:password@host:port/database, or as an ADO.NET connection string, Server=host;Database=database;…", redacted(url))),
    };
    let Some(rest) = url.split_once("://").map(|(_, rest)| rest) else {
        return Err(format!("{} is no URL: write it as sqlserver://user:password@host:port/database", redacted(url)));
    };
    // A `#` is a password's or a database's, as the `mssql` package's URLs and Reylo's have read
    // it: a SQL Server URL has no fragment.
    let (base, query) = rest.split_once('?').unwrap_or((rest, ""));
    // A `/` between two `@`s leaves it unknown which `@` ends the login: a password's `/` or a
    // database's `@` unencoded. Taking either would send the password to a host it wasn't meant for.
    if base.find('@').zip(base.rfind('@')).is_some_and(|(first, last)| base[first..last].contains('/')) {
        return Err(format!("{} holds an @ on both sides of a /: percent-encode a / in the password as %2F, or an @ in the database as %40", redacted(url)));
    }
    let host_start = base.rfind('@').map_or(0, |at| at + 1);
    let (authority, path) = base[host_start..].split_once('/').map_or((&base[host_start..], ""), |(a, p)| (a, p));
    let credentials = &base[..host_start.saturating_sub(1)];
    let (user, password) = credentials.split_once(':').unwrap_or((credentials, ""));
    let (user, password) = (super::percent_decode(user), super::percent_decode(password));
    // A `;key=value` list after the host, as Prisma and JDBC write a SQL Server URL.
    if authority.contains(';') || path.contains(';') {
        return Err(format!("{} is written as ;key=value settings, which Reylo doesn't read: write it as sqlserver://user:password@host:port/database, or as an ADO.NET connection string, Server=host;Database=database;…", redacted(url)));
    }
    // A bracketed host is an IPv6 address, whose colons are its own.
    let (host, port) = match authority.strip_prefix('[') {
        Some(rest) => match rest.split_once(']') {
            Some((_, p)) if !p.is_empty() && !p.starts_with(':') => return Err(format!("{} has more after its ]: write a port as [address]:port", redacted(url))),
            Some((h, p)) => (h, p.strip_prefix(':')),
            None => (rest, None),
        },
        None => match authority.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        },
    };
    let port = port.map(|p| p.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| format!("the port of {} is no number from 1 to 65535", redacted(url)))).transpose()?;
    let host = super::percent_decode(host);
    // `host\instance`, as a connection string writes it, or mssql's `/instance/database`.
    let (host, mut instance) = host.split_once('\\').map_or((host.clone(), None), |(h, i)| (h.to_string(), Some(i.to_string())));
    let mut database = None;
    match path.split_once('/') {
        Some((inst, db)) => {
            instance = Some(super::percent_decode(inst));
            database = Some(super::percent_decode(db));
        }
        None if !path.is_empty() => database = Some(super::percent_decode(path)),
        None => {}
    }
    let mut encrypt = Encrypt::Mandatory;
    let mut trust = false;
    let mut authentication = None;
    let mut tenant = None;
    let mut integrated = false;
    let mut server_spn = None;
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, "true"));
        let (key, value) = (super::percent_decode(key), super::percent_decode(value));
        let truth = |v: &str| match v.to_ascii_lowercase().as_str() {
            "true" | "yes" | "1" => Ok(true),
            "false" | "no" | "0" => Ok(false),
            other => Err(format!("{key}={other} is not true or false")),
        };
        match key.to_ascii_lowercase().as_str() {
            "encrypt" => {
                encrypt = match value.to_ascii_lowercase().as_str() {
                    "strict" => Encrypt::Strict,
                    other if truth(other)? => Encrypt::Mandatory,
                    _ => Encrypt::Optional,
                }
            }
            "trustservercertificate" => trust = truth(&value)?,
            "database" => database = Some(value),
            "instancename" => instance = Some(value),
            "integratedsecurity" => integrated = truth(&value)?,
            "authentication" => authentication = Some(value),
            "tenantid" => tenant = Some(value),
            // As JDBC's driver names it.
            "serverspn" => server_spn = Some(value).filter(|v| !v.is_empty()),
            // The package's other options are its own: timeouts, pool sizes, its app name.
            _ => {}
        }
    }
    let lower = host.to_ascii_lowercase();
    let server = if lower == "(localdb)" {
        match instance.filter(|i| !i.is_empty()) {
            Some(instance) => Server::LocalDb(instance),
            None => return Err(format!("{} names no LocalDB instance: write sqlserver://(localdb)/MSSQLLocalDB/database", redacted(url))),
        }
    } else {
        Server::Tcp { host: if host.is_empty() { "localhost".to_string() } else { host }, port, instance: if port.is_some() { None } else { instance.filter(|i| !i.is_empty()) } }
    };
    let login = match (authentication, integrated) {
        (Some(method), true) => return Err(format!("authentication={method} and integratedSecurity=true each name a sign-in: keep one")),
        (_, true) => Login::Integrated,
        (Some(method), false) => match entra(&method)? {
            Some(method) => Login::Entra { method, user, password, tenant },
            None => url_login(user, password, url)?,
        },
        (None, false) => url_login(user, password, url)?,
    };
    Ok(Connection {
        spelling: Spelling::Url { mssql },
        server,
        database: database.filter(|d| !d.is_empty()),
        login,
        encrypt,
        trust_server_certificate: trust,
        host_name_in_certificate: None,
        application_name: None,
        workstation: None,
        read_only: false,
        multi_subnet_failover: false,
        ip_preference: IpPreference::Ipv4First,
        packet_size: None,
        connect_timeout: None,
        server_spn,
    })
}

fn url_login(user: String, password: String, url: &str) -> Result<Login, String> {
    if user.is_empty() {
        return Err(format!("{} names no user: sign in with a SQL Server login, as sqlserver://user:password@host/database, as the Windows user, with integratedSecurity=true, or with Microsoft Entra ID, as authentication=ActiveDirectoryDefault", redacted(url)));
    }
    Ok(Login::SqlServer { user, password })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tcp(host: &str, port: Option<u16>, instance: Option<&str>) -> Server {
        Server::Tcp { host: host.into(), port, instance: instance.map(Into::into) }
    }

    #[test]
    fn both_spellings_read_as_one_connection() {
        let url = Connection::parse("sqlserver://sa:p%40ss@db.example:14330/app?encrypt=false&trustServerCertificate=true").unwrap();
        let ado = Connection::parse("Server=tcp:db.example,14330;Initial Catalog=app;User ID=sa;Password=p@ss;Encrypt=False;TrustServerCertificate=True").unwrap();
        assert_eq!(url.server, tcp("db.example", Some(14330), None));
        assert_eq!(Connection { spelling: url.spelling, ..ado.clone() }, url);
        assert_eq!(url.name(), ado.name());
        assert_eq!(ado.name(), "sqlserver://sa@db.example:14330/app");
        assert_eq!(url.shown(), "sqlserver://sa@db.example:14330/app");
        assert_eq!(ado.shown(), "Server=db.example,14330;Database=app;User ID=sa");
    }

    #[test]
    fn reads_a_connection_string_as_sqlclient_does() {
        // Synonyms in any case, the last of a keyword written twice, quotes with the quote doubled.
        let c = Connection::parse(r#" data source = .\SQLEXPRESS ; DATABASE=old; initial catalog="a;b" ; uid=sa ; pwd='it''s'; trusted_connection=no "#).unwrap();
        assert_eq!(c.server, tcp("localhost", None, Some("SQLEXPRESS")));
        assert_eq!(c.database.as_deref(), Some("a;b"));
        assert_eq!(c.login, Login::SqlServer { user: "sa".into(), password: "it's".into() });
        assert_eq!(c.encrypt, Encrypt::Mandatory);
        // `==` in a keyword is an `=` of its own: no keyword of SqlClient's has one, so it is refused,
        // unnamed, as text that only a missing `;` makes a keyword.
        assert!(Connection::parse("Server=h;a==b=1;User ID=sa").unwrap_err().starts_with("a setting of the connection string is no setting Reylo can read"));
        let c = Connection::parse("Server=(local);Integrated Security=SSPI;Database=app;User ID=ignored").unwrap();
        assert_eq!((c.server, c.login), (tcp("localhost", None, None), Login::Integrated));
        let c = Connection::parse("Address=10.0.0.5\\INST,1500;Trusted_Connection=yes").unwrap();
        // A port beside an instance is connected to, with no lookup.
        assert_eq!(c.server, tcp("10.0.0.5", Some(1500), None));
        let c = Connection::parse("Server=::1,1433;Integrated Security=true").unwrap();
        assert_eq!(c.server, tcp("::1", Some(1433), None));
        assert_eq!(c.shown(), "Server=::1,1433;Integrated Security=true");
        let c = Connection::parse("Data Source=(localdb)\\MSSQLLocalDB;Integrated Security=true;AttachDBFilename=").unwrap_err();
        assert!(c.starts_with("AttachDBFilename= is not a setting Reylo can connect with"), "{c}");
        let c = Connection::parse("Data Source=(LocalDB)\\MSSQLLocalDB;Integrated Security=true;Database=app").unwrap();
        assert_eq!(c.server, Server::LocalDb("MSSQLLocalDB".into()));
        assert_eq!(c.name(), "sqlserver://(integrated)@(localdb)\\mssqllocaldb/app");
        assert_eq!(Connection::parse("Server=np:dbhost\\SQLEXPRESS;Integrated Security=true").unwrap().server, Server::Pipe("\\\\dbhost\\pipe\\MSSQL$SQLEXPRESS\\sql\\query".into()));
        assert_eq!(Connection::parse("Server=np:(local);Integrated Security=true").unwrap().server, Server::Pipe("\\\\.\\pipe\\sql\\query".into()));
        assert_eq!(Connection::parse("Server=\\\\db\\pipe\\custom\\query;Integrated Security=true").unwrap().server, Server::Pipe("\\\\db\\pipe\\custom\\query".into()));
        let c = Connection::parse("Server=h;User ID=sa;Password=x;Encrypt=Strict;Application Name=app;Workstation ID=ws;ApplicationIntent=ReadOnly;MultiSubnetFailover=True;Packet Size=8000;Connect Timeout=5;IP Address Preference=IPv6First;Host Name In Certificate=cert.example;Pooling=false;Max Pool Size=10;MultipleActiveResultSets=True;Command Timeout=0;Persist Security Info=False").unwrap();
        assert_eq!((c.encrypt, c.application_name.as_deref(), c.workstation.as_deref(), c.read_only, c.multi_subnet_failover), (Encrypt::Strict, Some("app"), Some("ws"), true, true));
        assert_eq!((c.packet_size, c.connect_timeout, c.ip_preference, c.host_name_in_certificate.as_deref()), (Some(8000), Some(5), IpPreference::Ipv6First, Some("cert.example")));
        // A Windows sign-in asks Kerberos for the name `Server SPN` gives, in either spelling, as JDBC names it in a URL.
        assert_eq!(Connection::parse("Server=db;Integrated Security=true;Server SPN=MSSQLSvc/sql.corp.example:1433").unwrap().server_spn.as_deref(), Some("MSSQLSvc/sql.corp.example:1433"));
        assert_eq!(Connection::parse("Server=db;Integrated Security=true;ServerSPN=").unwrap().server_spn, None);
        assert_eq!(Connection::parse("sqlserver://db/app?integratedSecurity=true&serverSpn=MSSQLSvc%2Fsql%3A1433").unwrap().server_spn.as_deref(), Some("MSSQLSvc/sql:1433"));
    }

    #[test]
    fn refuses_what_it_cannot_honor_by_name() {
        let refused = |text: &str| Connection::parse(text).unwrap_err();
        assert_eq!(refused("Host=localhost;Database=app;Username=me"), "Host is not a keyword of SQL Server's connection strings, so Reylo can't read Database=app: an ADO.NET connection string is SQL Server's, and every other database is named by its URL");
        assert!(refused("Server=h;Failover Partner=h2;User ID=sa").starts_with("Failover Partner=h2 is not a setting"));
        // Right after the password, the keyword is named and its value is not.
        assert!(refused("Server=h;User ID=sa;Password=p;Failover Partner=h2").starts_with("Failover Partner=… is not a setting"));
        assert!(refused("Server=h;Column Encryption Setting=Enabled;User ID=sa").starts_with("Column Encryption Setting=Enabled"));
        assert!(Connection::parse("Server=h;Column Encryption Setting=Disabled;User ID=sa").is_ok());
        assert!(refused("Server=h;Network Library=dbnmpntw;User ID=sa").starts_with("Network Library=dbnmpntw"));
        assert!(refused("Server=lpc:.;User ID=sa").contains("shared memory"));
        assert!(refused("Server=h;Authentication=ActiveDirectoryInteractive;User ID=me").starts_with("authentication=ActiveDirectoryInteractive is not one"));
        assert!(refused("Server=h;Authentication=ActiveDirectoryDefault;Integrated Security=true").contains("keep one"));
        assert_eq!(refused("Server=h;Database=app;Password=S3cret"), "Server=h;Database=app names no login: add User ID= and Password=, Integrated Security=true to sign in as the Windows user, or Authentication=ActiveDirectoryDefault for Microsoft Entra ID");
        assert_eq!(refused("Database=app;User ID=sa"), "Database=app;User ID=sa names no server: add Server=host, Server=host,port or Server=host\\instance");
        assert!(refused("Server=h,0;User ID=sa").contains("no number from 1 to 65535"));
        assert!(refused("Server=h;User ID='sa;Password=x").contains("never closes"));
        assert_eq!(refused("Server=h;User ID;Password=x"), "setting 2 of the connection string has no =: write each setting as keyword=value, separated by ;, and quote a value that holds a ;, as Password=\"a;b\"");
        assert!(refused("Server=[::1]:14330;User ID=sa").contains("has more after its ]"));
        // Spaces around a separator are SqlClient's to trim.
        assert_eq!(Connection::parse("Server=tcp: db.example , 1433;User ID=sa").unwrap().server, tcp("db.example", Some(1433), None));
        assert_eq!(Connection::parse("Data Source=(localdb)\\ MSSQLLocalDB;Integrated Security=true").unwrap().server, Server::LocalDb("MSSQLLocalDB".into()));
        assert!(refused("sqlserver://sa:p@db/reports@2026").contains("an @ on both sides of a /"));
        // A password's `/`, with the database's name after it, reads as written.
        assert_eq!(Connection::parse("sqlserver://sa:p/w@db/app").unwrap().login, Login::SqlServer { user: "sa".into(), password: "p/w".into() });
        assert!(refused("sqlserver://sa:x@[::1]junk/app").contains("has more after its ]"));
        // No message holds the password, nor any of its tail where a `;` in it went unquoted.
        for text in [
            "Server=h;Database=app;Password=S3cret",
            "Server=h;Password=S3cret;Bogus=1",
            "Server=h;Password='S3cret",
            "Server=h;User ID=sa;Password=correct;horse S3cret staple",
            "Driver={ODBC Driver 18};Server=h;UID=sa;PWD={Tr0ub;S3cret}",
            "Server=h S3cret=x;Integrated Security=true",
            "Server=h;User ID=sa;Password=a;S3cret=b",
            "Server=h;User ID=sa;Password=p;timeout=S3cret",
            "Server=h;User ID=sa;Password=p;net=S3cret",
            "Server=h;User ID=sa;Password=p;Encrypt=S3cret",
            "Server=h;User ID=sa;Password=p;Server=S3cret x",
            "user=app password=Tr0ub;S3cret host=db dbname=app",
            "Server=h;User ID=sa Password=Tr0ub;S3cret=x",
            "sqlserver://sa:S3cret/app",
            "sqlserver://sa:S3cret@db.internal/reports@2026?trustServerCertificate=true",
            "sqlserver://sa:2026?S3cret@db/app",
            "sqlserver://sa:x#S3cret@db/app",
        ] {
            let message = Connection::parse(text).err().unwrap_or_else(|| shown(text));
            assert!(!message.contains("S3cret"), "{message}");
            assert!(!shown(text).contains("S3cret"), "{}", shown(text));
        }
    }

    #[test]
    fn reads_the_url() {
        let c = Connection::parse("mssql://sa:x@localhost/SQLEXPRESS/app").unwrap();
        assert_eq!((c.server.clone(), c.database.as_deref()), (tcp("localhost", None, Some("SQLEXPRESS")), Some("app")));
        assert_eq!(c.shown(), "mssql://sa@localhost\\SQLEXPRESS/app");
        assert_eq!(Connection::parse("sqlserver://sa:x@localhost/app?instanceName=SQLEXPRESS").unwrap().server, tcp("localhost", None, Some("SQLEXPRESS")));
        assert_eq!(Connection::parse("sqlserver://localhost/app?integratedSecurity=true").unwrap().login, Login::Integrated);
        assert_eq!(Connection::parse("sqlserver://(localdb)/MSSQLLocalDB/app?integratedSecurity=true").unwrap().server, Server::LocalDb("MSSQLLocalDB".into()));
        assert_eq!(
            Connection::parse("sqlserver://app-id:s%40cret@srv.database.windows.net/app?authentication=ActiveDirectoryServicePrincipal&tenantId=t").unwrap().login,
            Login::Entra { method: Entra::ServicePrincipal, user: "app-id".into(), password: "s@cret".into(), tenant: Some("t".into()) }
        );
        assert_eq!(Connection::parse("sqlserver://localhost/app").unwrap_err(), "sqlserver://localhost names no user: sign in with a SQL Server login, as sqlserver://user:password@host/database, as the Windows user, with integratedSecurity=true, or with Microsoft Entra ID, as authentication=ActiveDirectoryDefault");
        assert!(Connection::parse("postgres://u@h/db").unwrap_err().starts_with("a SQL Server URL starts with"));
        let refused = Connection::parse("sqlserver://localhost:1433;database=app;user=sa;password=S3cret;encrypt=true").unwrap_err();
        assert!(refused.starts_with("sqlserver://localhost:1433 is written as ;key=value settings"), "{refused}");
        assert!(!refused.contains("S3cret"));
        // A `#` is the password's or the database's own.
        let c = Connection::parse("sqlserver://sa:Abc#123@db:1433/sales#prod").unwrap();
        assert_eq!((c.login, c.database.as_deref()), (Login::SqlServer { user: "sa".into(), password: "Abc#123".into() }, Some("sales#prod")));
    }

    #[test]
    fn shows_no_secret() {
        assert_eq!(shown("sqlserver://sa:secret@h/db"), "sqlserver://sa@h/db");
        assert_eq!(shown("sqlserver://sa:se/cret@h:1433/db?password=x"), "sqlserver://sa@h:1433/db");
        assert_eq!(shown("sqlserver://sa:secret@h:x/db"), "sqlserver://h:x");
        assert_eq!(shown("Server=h;Password=secret;Nope=1"), "Server=h");
        assert_eq!(shown("Password=secret;Nope"), "the connection string");
        assert_eq!(shown("sqlserver://h:1433;database=app;user=a@b;password=S3cret"), "sqlserver://…");
        assert_eq!(shown("sqlserver://sa:p;w@h:x/db"), "sqlserver://…");
    }

    #[test]
    fn replaces_the_database_in_either_spelling() {
        assert_eq!(with_database("sqlserver://sa:p@h:1433?Database=app&encrypt=true", "reylo_shadow_1"), "sqlserver://sa:p@h:1433/reylo_shadow_1?encrypt=true");
        assert_eq!(with_database("mssql://sa:p/x@h/SQLEXPRESS/app", "s"), "mssql://sa:p/x@h/SQLEXPRESS/s");
        assert_eq!(with_database("Server=h;Initial Catalog=app;User ID=sa;Password=\"a;b\";database=old", "s"), "Server=h;User ID=sa;Password=\"a;b\";Database=s");
        for text in ["Server=h;Database=app;User ID=sa;Password=x", "sqlserver://sa:x@h/app"] {
            assert_eq!(Connection::parse(&with_database(text, "shadow")).unwrap().database.as_deref(), Some("shadow"));
        }
    }

    #[test]
    fn writes_a_value_back_as_it_reads() {
        // `connectionStringValue` in src/project.ts writes them the same way (tests/project.test.ts).
        let written = [("=starts", "\"=starts\""), ("plain", "plain"), ("a;b", "\"a;b\""), ("it's", "\"it's\""), ("say \"hi\"", "'say \"hi\"'"), (" padded ", "\" padded \""), ("", "\"\""), ("both ' and \"", "\"both ' and \"\"\"")];
        for (value, quoted_as) in written {
            assert_eq!(quoted(value), quoted_as);
        }
        for value in ["=starts", "plain", "a;b", "it's", "say \"hi\"", " padded ", "", "both ' and \""] {
            let text = format!("Server=h;User ID=sa;Password={}", quoted(value));
            assert_eq!(Connection::parse(&text).unwrap().login, Login::SqlServer { user: "sa".into(), password: value.into() }, "{text}");
        }
    }

    #[test]
    fn tells_a_connection_string_from_a_url() {
        assert!(is_connection_string("Server=h;Database=app"));
        assert!(is_connection_string("Data Source=tcp:h,1433"));
        assert!(!is_connection_string("sqlserver://sa@h/app?encrypt=true"));
        assert!(!is_connection_string("file:./a=b.db"));
        assert!(!is_connection_string("./app.db"));
        assert!(!is_connection_string("./a=b.db"));
        // libpq's settings line, parted by spaces, is not SQL Server's.
        assert!(!is_connection_string("user=app password=S3cret host=db dbname=app"));
        assert!(is_connection_string("Data Source=(localdb)\\MSSQLLocalDB"));
        assert!(is_connection_string("Server=localhost"));
        assert!(is_connection_string(" ; trusted_connection=yes;server=."));
    }
}
