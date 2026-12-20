//! How a SQL Server connection reaches its server ([`reylo_engine_core::url::sqlserver::Server`]):
//! over TCP, at the port given, at the port SQL Server Browser gives a named instance, or at 1433;
//! and on Windows over a named pipe, which is also how a LocalDB instance, started first, is
//! reached.

use reylo_engine_core::url::sqlserver::{IpPreference, Server};
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpStream, UdpSocket};

/// SQL Server Browser's port, UDP.
const BROWSER_PORT: u16 = 1434;

/// How long SQL Server Browser has to answer each of its two asks.
const BROWSER_WAIT: Duration = Duration::from_secs(1);

/// The stream a connection runs over.
pub enum Stream {
    Tcp(TcpStream),
    #[cfg(windows)]
    Pipe(tokio::net::windows::named_pipe::NamedPipeClient),
}

impl AsyncRead for Stream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Tcp(s) => Pin::new(s).poll_read(cx, buf),
            #[cfg(windows)]
            Stream::Pipe(p) => Pin::new(p).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Stream::Tcp(s) => Pin::new(s).poll_write(cx, buf),
            #[cfg(windows)]
            Stream::Pipe(p) => Pin::new(p).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Tcp(s) => Pin::new(s).poll_flush(cx),
            #[cfg(windows)]
            Stream::Pipe(p) => Pin::new(p).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Tcp(s) => Pin::new(s).poll_shutdown(cx),
            #[cfg(windows)]
            Stream::Pipe(p) => Pin::new(p).poll_shutdown(cx),
        }
    }
}

/// A server reached: the stream, and the host and port the login names it by, which its
/// certificate is checked against and Windows signs in to.
pub struct Reached {
    pub stream: Stream,
    pub host: String,
    pub port: u16,
}

/// The server `server` names, reached. `preference` orders the addresses a name resolves to, and
/// with `every_address` they are all tried at once, the first to answer taken, as an availability
/// group's listener across subnets needs.
pub async fn reach(server: &Server, preference: IpPreference, every_address: bool) -> Result<Reached, String> {
    match server {
        Server::Tcp { host, port, instance } => {
            let (stream, port) = match (port, instance) {
                (None, Some(instance)) => named(host, instance, BROWSER_PORT, preference, every_address).await?,
                (port, _) => {
                    let port = port.unwrap_or(1433);
                    (tcp(host, port, preference, every_address).await.map_err(|e| local_hint(host, e))?, port)
                }
            };
            Ok(Reached { stream: Stream::Tcp(stream), host: host.clone(), port })
        }
        Server::Pipe(path) => pipe(path).await,
        Server::LocalDb(instance) => local_db(instance).await,
    }
}

/// The service principal name a Windows sign-in asks Kerberos for, as Microsoft.Data.SqlClient
/// names it: `given`, from `Server SPN`, else `MSSQLSvc/<host>` with the host by the canonical name
/// DNS gives it, since a domain registers its SQL Servers by their fully qualified names, and then
/// what SQL Server registers after it: the port of a server reached over TCP, and the instance of
/// one reached over a named pipe, which a default instance's pipe has none of. Where Kerberos has no
/// ticket for it, the sign-in is NTLM's.
#[cfg(windows)]
pub async fn service_principal_name(given: Option<&str>, server: &Server, host: &str, port: u16) -> String {
    if let Some(spn) = given {
        return spn.to_string();
    }
    let name = host.to_string();
    let canonical = tokio::task::spawn_blocking(move || canonical_name(&name)).await.ok().flatten();
    let host = canonical.as_deref().unwrap_or(host);
    match server {
        Server::Tcp { .. } => format!("MSSQLSvc/{host}:{port}"),
        Server::Pipe(path) => match pipe_instance(path) {
            Some(instance) => format!("MSSQLSvc/{host}:{instance}"),
            None => format!("MSSQLSvc/{host}"),
        },
        Server::LocalDb(_) => format!("MSSQLSvc/{host}"),
    }
}

/// The instance a named pipe's path names, as `\\host\pipe\MSSQL$SQLEXPRESS\sql\query` names
/// SQLEXPRESS; none for a default instance's, `\\host\pipe\sql\query`.
#[cfg(any(windows, test))]
fn pipe_instance(path: &str) -> Option<&str> {
    path.split('\\').find_map(|part| part.get(..6).filter(|p| p.eq_ignore_ascii_case("MSSQL$")).map(|_| &part[6..])).filter(|i| !i.is_empty())
}

/// The canonical name DNS gives `host`, as `Dns.GetHostEntry(host).HostName` reads it; none for an
/// address, or a name that doesn't resolve.
#[cfg(windows)]
fn canonical_name(host: &str) -> Option<String> {
    use windows_sys::Win32::Networking::WinSock::{FreeAddrInfoW, GetAddrInfoW, WSACleanup, WSAStartup, ADDRINFOW, AF_UNSPEC, AI_CANONNAME, WSADATA};
    if host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    let wide: Vec<u16> = host.encode_utf16().chain([0]).collect();
    unsafe {
        // Winsock counts its starts, each to be ended by a cleanup: a connection over a pipe has
        // made none of its own.
        let mut data: WSADATA = std::mem::zeroed();
        if WSAStartup(0x0202, &mut data) != 0 {
            return None;
        }
        let mut hints: ADDRINFOW = std::mem::zeroed();
        hints.ai_flags = AI_CANONNAME as i32;
        hints.ai_family = i32::from(AF_UNSPEC);
        let mut found: *mut ADDRINFOW = std::ptr::null_mut();
        let canonical = if GetAddrInfoW(wide.as_ptr(), std::ptr::null(), &hints, &mut found) != 0 || found.is_null() {
            None
        } else {
            let name = (*found).ai_canonname;
            let canonical = (!name.is_null()).then(|| {
                let len = (0..).take_while(|&i| *name.add(i) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(name, len))
            });
            FreeAddrInfoW(found);
            canonical
        };
        WSACleanup();
        canonical.filter(|c| !c.is_empty())
    }
}

/// A failure to reach this machine's own server, with what a Windows developer's SQL Server
/// usually lacks: SQL Server Express and Developer edition install with TCP/IP off, taking
/// connections over shared memory alone, which only Microsoft's own drivers speak.
fn local_hint(host: &str, failure: String) -> String {
    let local = ["localhost", "127.0.0.1", "::1"].iter().any(|l| host.eq_ignore_ascii_case(l));
    if cfg!(windows) && local {
        format!("{failure}: SQL Server Express and Developer edition take no TCP connection until TCP/IP is enabled for the instance in SQL Server Configuration Manager; Reylo connects over TCP or a named pipe, as np:.")
    } else {
        failure
    }
}

/// A TCP connection to `host` at `port`, its addresses tried in turn in the order `preference`
/// gives them, or all at once.
async fn tcp(host: &str, port: u16, preference: IpPreference, every_address: bool) -> Result<TcpStream, String> {
    let mut addresses = addresses(host, port, preference).await?;
    if every_address && addresses.len() > 1 {
        let mut attempts = tokio::task::JoinSet::new();
        for address in addresses {
            attempts.spawn(async move { TcpStream::connect(address).await.map_err(|e| format!("{address}: {e}")) });
        }
        let mut failures = vec![];
        while let Some(attempt) = attempts.join_next().await {
            match attempt {
                Ok(Ok(stream)) => {
                    attempts.abort_all();
                    let _ = stream.set_nodelay(true);
                    return Ok(stream);
                }
                Ok(Err(e)) => failures.push(e),
                Err(e) => failures.push(e.to_string()),
            }
        }
        return Err(format!("no address of {host} took a connection at port {port}: {}", failures.join("; ")));
    }
    let mut last = None;
    for address in addresses.drain(..) {
        match TcpStream::connect(address).await {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(e) => last = Some(e),
        }
    }
    Err(last.map_or_else(|| format!("{host} resolves to no address"), |e| e.to_string()))
}

/// The addresses `host` resolves to, in the order `preference` puts them.
async fn addresses(host: &str, port: u16, preference: IpPreference) -> Result<Vec<SocketAddr>, String> {
    let mut addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await.map_err(|e| format!("cannot resolve {host}: {e}"))?.collect();
    match preference {
        IpPreference::Ipv4First => addresses.sort_by_key(|a| !a.is_ipv4()),
        IpPreference::Ipv6First => addresses.sort_by_key(|a| !a.is_ipv6()),
        IpPreference::PlatformDefault => {}
    }
    Ok(addresses)
}

/// A named instance on `host`, reached: each address the name resolves to asks its own SQL Server
/// Browser for the instance's port and is connected to at that port, in the order `preference`
/// gives them, or all at once, as SqlClient reaches one. A port one address's Browser gives is
/// never tried on another address.
async fn named(host: &str, instance: &str, browser_port: u16, preference: IpPreference, every_address: bool) -> Result<(TcpStream, u16), String> {
    let addresses = addresses(host, browser_port, preference).await?;
    let attempt = |address: SocketAddr| {
        let (host, instance) = (host.to_string(), instance.to_string());
        async move {
            let port = ask(address, &host, &instance).await?;
            // The address the Browser answered on, its IPv6 scope kept, at the port it gave.
            let mut to = address;
            to.set_port(port);
            let stream = TcpStream::connect(to).await.map_err(|e| Missed::Other(format!("{to}: {e}")))?;
            let _ = stream.set_nodelay(true);
            Ok::<_, Missed>((stream, port))
        }
    };
    let mut missed = vec![];
    if every_address && addresses.len() > 1 {
        let mut attempts = tokio::task::JoinSet::new();
        for address in addresses {
            attempts.spawn(attempt(address));
        }
        while let Some(done) = attempts.join_next().await {
            match done {
                Ok(Ok(reached)) => {
                    attempts.abort_all();
                    return Ok(reached);
                }
                Ok(Err(why)) => missed.push(why),
                Err(e) => missed.push(Missed::Other(e.to_string())),
            }
        }
    } else {
        for address in addresses {
            match attempt(address).await {
                Ok(reached) => return Ok(reached),
                Err(why) => missed.push(why),
            }
        }
    }
    // What the addresses said, the one that knew of the instance first: a Browser that answered
    // says more than one that didn't.
    Err(match missed.into_iter().find(|m| !matches!(m, Missed::NoAnswer)) {
        Some(Missed::Other(why)) => why,
        _ => format!("SQL Server Browser on {host} (UDP port {browser_port}) gave no port for the instance {instance}: start the SQL Server Browser service there, or name the instance's port, as Server={host},port"),
    })
}

/// Why an address of a named instance's host was not reached.
enum Missed {
    /// Its SQL Server Browser gave no answer, or none for the instance.
    NoAnswer,
    Other(String),
}

/// The TCP port of `instance` that the SQL Server Browser at `address` gives (the SQL Server
/// Resolution Protocol, MC-SQLR): one `CLNT_UCAST_INST` ask, sent again once if no answer comes.
async fn ask(address: SocketAddr, host: &str, instance: &str) -> Result<u16, Missed> {
    let socket = UdpSocket::bind(if address.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).await.map_err(|e| Missed::Other(e.to_string()))?;
    let question = [&[0x04u8][..], instance.as_bytes(), &[0]].concat();
    let mut buf = vec![0u8; 4096];
    for _ in 0..2 {
        socket.send_to(&question, address).await.map_err(|e| Missed::Other(format!("cannot ask SQL Server Browser on {host}: {e}")))?;
        let Ok(Ok(len)) = tokio::time::timeout(BROWSER_WAIT, socket.recv(&mut buf)).await else { continue };
        return match instance_port(&buf[..len], instance) {
            Some(Some(port)) => Ok(port),
            Some(None) => Err(Missed::Other(format!("SQL Server Browser on {host} knows the instance {instance}, but it takes no TCP connections: enable TCP/IP for it in SQL Server Configuration Manager, and restart it"))),
            None => Err(Missed::NoAnswer),
        };
    }
    Err(Missed::NoAnswer)
}

/// The TCP port SQL Server Browser's answer (`SVR_RESP`) gives `instance`: none where the answer
/// is not SQL Server Browser's, or names no such instance; `Some(None)` where it names the
/// instance with no `tcp` port.
fn instance_port(answer: &[u8], instance: &str) -> Option<Option<u16>> {
    let &[0x05, low, high] = answer.get(..3)? else { return None };
    let rest = &answer[3..];
    let text = String::from_utf8_lossy(rest.get(..usize::from(u16::from_le_bytes([low, high]))).unwrap_or(rest)).into_owned();
    // One `;`-separated record per instance, each ending in `;;`.
    for record in text.split(";;") {
        let fields: Vec<&str> = record.split(';').collect();
        let value = |key: &str| fields.chunks(2).find(|kv| kv[0].eq_ignore_ascii_case(key)).and_then(|kv| kv.get(1).copied());
        if value("InstanceName").is_some_and(|name| name.eq_ignore_ascii_case(instance)) {
            return Some(value("tcp").and_then(|port| port.parse().ok()));
        }
    }
    None
}

/// A named pipe, opened as Windows opens one: a pipe whose instances are all busy is waited for, for
/// as long as the connection's own deadline, `Connect Timeout`, allows.
#[cfg(windows)]
async fn pipe(path: &str) -> Result<Reached, String> {
    use tokio::net::windows::named_pipe::ClientOptions;
    /// Windows's `ERROR_PIPE_BUSY`.
    const PIPE_BUSY: i32 = 231;
    let client = loop {
        match ClientOptions::new().open(path) {
            Ok(client) => break client,
            Err(e) if e.raw_os_error() == Some(PIPE_BUSY) => tokio::time::sleep(Duration::from_millis(50)).await,
            Err(e) => return Err(format!("cannot open the pipe {path}: {e}")),
        }
    };
    // `\\host\pipe\…`: the server's name, `.` being this machine.
    let host = path.trim_start_matches('\\').split('\\').next().filter(|h| !h.is_empty() && *h != ".").unwrap_or("localhost").to_string();
    Ok(Reached { stream: Stream::Pipe(client), host, port: 1433 })
}

#[cfg(not(windows))]
async fn pipe(path: &str) -> Result<Reached, String> {
    Err(format!("{path} is a named pipe, which Reylo opens on Windows alone: here, connect over TCP, as Server=host or Server=host,port"))
}

/// A LocalDB instance, started if it is not running, and reached over the pipe LocalDB gives it.
/// Starting it waits on LocalDB, so it runs off the connection's task, whose deadline still holds.
#[cfg(windows)]
async fn local_db(instance: &str) -> Result<Reached, String> {
    let instance = instance.to_string();
    let path = tokio::task::spawn_blocking(move || localdb::start(&instance)).await.map_err(|e| format!("cannot start LocalDB: {e}"))??;
    pipe(path.strip_prefix("np:").unwrap_or(&path)).await
}

#[cfg(not(windows))]
async fn local_db(instance: &str) -> Result<Reached, String> {
    Err(format!("(localdb)\\{instance} is a SQL Server Express LocalDB instance, which runs on Windows alone: here, connect to a SQL Server over TCP"))
}

/// LocalDB's own API, `LocalDBStartInstance`, from the SqlUserInstance.dll of the newest LocalDB
/// installed, as Microsoft.Data.SqlClient finds it: the `InstanceAPIPath` its version's key holds
/// under `HKLM\SOFTWARE\Microsoft\Microsoft SQL Server Local DB\Installed Versions`.
#[cfg(windows)]
mod localdb {
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, FreeLibrary};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH};
    use windows_sys::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ};

    const VERSIONS: &str = r"SOFTWARE\Microsoft\Microsoft SQL Server Local DB\Installed Versions";

    type Start = unsafe extern "system" fn(*const u16, u32, *mut u16, *mut u32) -> i32;
    type Format = unsafe extern "system" fn(i32, u32, u32, *mut u16, *mut u32) -> i32;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn text(buf: &[u16]) -> String {
        String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())])
    }

    /// The path of the newest LocalDB's SqlUserInstance.dll.
    fn api_path() -> Result<String, String> {
        let not_installed = || "SQL Server Express LocalDB is not installed here: install it with SQL Server Express, or from Visual Studio's installer".to_string();
        unsafe {
            let mut key: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide(VERSIONS).as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS {
                return Err(not_installed());
            }
            let mut newest: Option<((u32, u32), String)> = None;
            let mut index = 0;
            loop {
                let mut name = [0u16; 256];
                let mut len = name.len() as u32;
                if RegEnumKeyExW(key, index, name.as_mut_ptr(), &mut len, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) != ERROR_SUCCESS {
                    break;
                }
                index += 1;
                let name = text(&name);
                let version = name.split_once('.').and_then(|(major, minor)| Some((major.parse().ok()?, minor.parse().ok()?)));
                if let Some(version) = version.filter(|v| newest.as_ref().is_none_or(|(n, _)| v > n)) {
                    newest = Some((version, name));
                }
            }
            let Some((_, version)) = newest else {
                RegCloseKey(key);
                return Err(not_installed());
            };
            let mut path = [0u16; 1024];
            let mut size = (path.len() * 2) as u32;
            let found = RegGetValueW(key, wide(&version).as_ptr(), wide("InstanceAPIPath").as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), path.as_mut_ptr().cast(), &mut size);
            RegCloseKey(key);
            if found != ERROR_SUCCESS {
                return Err(not_installed());
            }
            Ok(text(&path))
        }
    }

    /// Starts `instance`, if it is not running, and gives the pipe it listens on, as
    /// `np:\\.\pipe\LOCALDB#…\tsql\query`.
    pub fn start(instance: &str) -> Result<String, String> {
        let dll = api_path()?;
        unsafe {
            let library = LoadLibraryExW(wide(&dll).as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH);
            if library.is_null() {
                return Err(format!("cannot load LocalDB's {dll}: {}", std::io::Error::last_os_error()));
            }
            let Some(start) = GetProcAddress(library, c"LocalDBStartInstance".as_ptr().cast()) else {
                FreeLibrary(library);
                return Err(format!("{dll} has no LocalDBStartInstance"));
            };
            let start: Start = std::mem::transmute(start);
            let mut pipe = [0u16; 261];
            let mut len = pipe.len() as u32;
            let hr = start(wide(instance).as_ptr(), 0, pipe.as_mut_ptr(), &mut len);
            if hr < 0 {
                let mut message = [0u16; 1024];
                let mut message_len = message.len() as u32;
                // LOCALDB_TRUNCATE_ERR_MESSAGE, in the system's language.
                let why = match GetProcAddress(library, c"LocalDBFormatMessage".as_ptr().cast()) {
                    Some(format) if std::mem::transmute::<_, Format>(format)(hr, 1, 0, message.as_mut_ptr(), &mut message_len) >= 0 => text(&message).trim().to_string(),
                    _ => format!("error {:#010x}", hr as u32),
                };
                FreeLibrary(library);
                return Err(format!("LocalDB could not start the instance {instance}: {why} (sqllocaldb info lists the instances there are)"));
            }
            FreeLibrary(library);
            Ok(text(&pipe))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::pipe_instance;

    #[test]
    fn names_a_pipes_instance() {
        assert_eq!(pipe_instance(r"\\db\pipe\MSSQL$SQLEXPRESS\sql\query"), Some("SQLEXPRESS"));
        assert_eq!(pipe_instance(r"\\.\pipe\mssql$Reports\sql\query"), Some("Reports"));
        assert_eq!(pipe_instance(r"\\db\pipe\sql\query"), None);
        assert_eq!(pipe_instance(r"\\.\pipe\LOCALDB#1A2B3C4D\tsql\query"), None);
    }

    use super::*;

    #[test]
    fn reads_the_browsers_answer() {
        let answer = |text: &str| [&[0x05u8][..], &(text.len() as u16).to_le_bytes(), text.as_bytes()].concat();
        let both = answer("ServerName;DB1;InstanceName;SQLEXPRESS;IsClustered;No;Version;16.0.1000.6;tcp;50123;np;\\\\DB1\\pipe\\MSSQL$SQLEXPRESS\\sql\\query;;ServerName;DB1;InstanceName;OTHER;IsClustered;No;Version;16.0.1000.6;np;\\\\DB1\\pipe\\MSSQL$OTHER\\sql\\query;;");
        assert_eq!(instance_port(&both, "sqlexpress"), Some(Some(50123)));
        // An instance that takes no TCP connections.
        assert_eq!(instance_port(&both, "OTHER"), Some(None));
        assert_eq!(instance_port(&both, "MISSING"), None);
        assert_eq!(instance_port(b"\x04nope", "X"), None);
    }

    /// A stand-in SQL Server Browser on this machine, answering the one instance it knows.
    #[tokio::test]
    async fn asks_the_browser_for_an_instance_port() {
        let browser = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = browser.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            loop {
                let (len, from) = browser.recv_from(&mut buf).await.unwrap();
                assert_eq!(buf[0], 0x04);
                let asked = String::from_utf8_lossy(&buf[1..len]).trim_end_matches('\0').to_string();
                let text = format!("ServerName;H;InstanceName;{asked};IsClustered;No;Version;16.0;tcp;14333;;");
                let answer = [&[0x05u8][..], &(text.len() as u16).to_le_bytes(), text.as_bytes()].concat();
                browser.send_to(&answer, from).await.unwrap();
            }
        });
        let at = |port: u16| SocketAddr::from(([127, 0, 0, 1], port));
        assert!(matches!(ask(at(port), "127.0.0.1", "SQLEXPRESS").await, Ok(14333)));
        // Nothing answers on a port with no browser, and the instance is named with what to do.
        let silent = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let silent_port = silent.local_addr().unwrap().port();
        assert!(matches!(ask(at(silent_port), "127.0.0.1", "SQLEXPRESS").await, Err(Missed::NoAnswer)));
        let none = named("127.0.0.1", "SQLEXPRESS", silent_port, IpPreference::Ipv4First, false).await.err().unwrap();
        assert!(none.starts_with(&format!("SQL Server Browser on 127.0.0.1 (UDP port {silent_port}) gave no port for the instance SQLEXPRESS")), "{none}");
    }
}
