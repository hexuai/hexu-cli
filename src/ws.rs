use super::*;
use std::net::{TcpStream, ToSocketAddrs};
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};
pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
pub fn nonce() -> String {
    format!("{:012x}", rand::random::<u64>() & 0xffffffffffff)
}
pub fn valid_lock(j: &Json) -> bool {
    if !j["startedAt"].is_string() || !daemon::pid(j).is_some_and(files::alive) {
        return false;
    }
    if let Some(boot) = files::tag("/proc/sys/kernel/random/boot_id")
        && !j.s("bootId").is_empty()
    {
        return boot == j.s("bootId");
    }
    if let Ok(start) = chrono::DateTime::parse_from_rfc3339(j.s("startedAt"))
        && let Some(up) =
            read("/proc/uptime").and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
    {
        return start.timestamp_millis()
            >= chrono::Utc::now().timestamp_millis() - (up * 1000.) as i64 - 5000;
    }
    true
}
pub fn lock(home: &Path) -> Option<Json> {
    read_lock(home).ok().flatten()
}
/// Why the daemon lock cannot be used. hexu-server does not start over such a file.
pub fn lock_error(home: &Path) -> Option<Error> {
    read_lock(home).err()
}
fn read_lock(home: &Path) -> Result<Option<Json>> {
    let path = home.join("paseo.pid");
    let hint = "run hexu doctor for this daemon home, then hexu start if it is stopped";
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(error(
                "io",
                format!("cannot read daemon lock {}: {e}", path.display()),
            )
            .hint(hint));
        }
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let mut j: Json = serde_json::from_str(&raw)
        .ok()
        .filter(|j: &Json| daemon::pid(j).is_some() && j["startedAt"].is_string())
        .ok_or_else(|| {
            error("parse", format!("invalid daemon lock {}", path.display())).hint(
                "run hexu doctor for this daemon home; if no daemon runs there, delete that file, then run hexu start",
            )
        })?;
    if !valid_lock(&j) {
        return Ok(None);
    }
    if j.s("ownerEndpoint").is_empty()
        && !j.s("listen").is_empty()
        && !j.s("serverId").is_empty()
        && let Some(worker) = read(home.join("worker-owner-endpoint.json"))
            .and_then(|s| serde_json::from_str::<Json>(&s).ok())
        && worker["supervisorPid"] == j["pid"]
        && worker["serverId"] == j["serverId"]
        && valid_lock(&worker)
    {
        j["ownerEndpoint"] = worker["ownerEndpoint"].clone()
    }
    Ok(Some(j))
}
#[derive(Debug)]
struct Endpoint {
    uri: String,
    display: String,
    addr: String,
    socket: Option<String>,
    password: Option<String>,
    local: bool,
}
pub(super) fn decode(s: &str) -> Result<String> {
    let mut out = vec![];
    let mut it = s.bytes();
    let invalid = || usage("invalid password encoding in daemon endpoint");
    while let Some(b) = it.next() {
        if b != b'%' {
            out.push(b);
            continue;
        }
        let mut hex = || {
            it.next()
                .and_then(|v| (v as char).to_digit(16))
                .ok_or_else(invalid)
        };
        out.push((hex()? * 16 + hex()?) as u8)
    }
    String::from_utf8(out).map_err(|_| invalid())
}
fn endpoint(raw: &str) -> Result<Endpoint> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(usage("empty daemon host endpoint"));
    }
    if let Some(path) = raw
        .strip_prefix("unix://")
        .or_else(|| raw.strip_prefix("pipe://"))
        .or_else(|| (raw.starts_with('/') || raw.starts_with(r"\\.\pipe\")).then_some(raw))
    {
        if path.is_empty() {
            return Err(usage(format!(
                "invalid {} endpoint: {raw}",
                if raw.starts_with("pipe") {
                    "named pipe"
                } else {
                    "unix socket"
                }
            )));
        }
        return Ok(Endpoint {
            uri: "ws://localhost/ws".into(),
            addr: String::new(),
            display: raw.into(),
            socket: Some(path.into()),
            password: None,
            local: true,
        });
    }
    if raw.contains('#') {
        return Err(usage("daemon endpoints cannot contain a URL fragment"));
    }
    let (scheme, rest) = raw.split_once("://").unwrap_or(("ws", raw));
    let scheme = match scheme {
        "ws" | "http" | "tcp" => "ws",
        "https" | "wss" => "wss",
        _ => {
            return Err(usage("unsupported daemon URL scheme")
                .hint("use ws://, wss://, host:port or a socket path"));
        }
    };
    let index = rest.find(['/', '?']).unwrap_or(rest.len());
    let (auth, path) = rest.split_at(index);
    let (password, host) = if let Some((credentials, host)) = auth.rsplit_once('@') {
        (
            credentials
                .split_once(':')
                .map(|x| x.1)
                .filter(|v| !v.is_empty())
                .map(decode)
                .transpose()?,
            host,
        )
    } else {
        (None, auth)
    };
    let addr = if host.bytes().all(|b| b.is_ascii_digit()) {
        format!("127.0.0.1:{host}")
    } else {
        host.into()
    };
    let invalid = || usage("invalid daemon endpoint");
    let authority = addr
        .parse::<tungstenite::http::uri::Authority>()
        .map_err(|_| invalid())?;
    let host = match authority.host() {
        "0.0.0.0" => "127.0.0.1",
        "[::]" => "[::1]",
        s => s,
    };
    let port = if addr.ends_with(']') || !addr.contains(':') {
        match scheme {
            "wss" => 443,
            _ if raw.contains("://") => 80,
            _ => 6767,
        }
    } else {
        authority
            .port_u16()
            .filter(|v| *v > 0)
            .ok_or_else(|| usage("daemon port must be between 1 and 65535"))?
    };
    let (base, query) = path
        .split_once('?')
        .map_or((path, "".into()), |(p, q)| (p, format!("?{q}")));
    let base = if matches!(base, "" | "/") {
        "/ws"
    } else {
        base
    };
    let addr = format!("{host}:{port}");
    let display = format!("{scheme}://{addr}{base}");
    let uri = format!("{display}{query}");
    uri.parse::<tungstenite::http::Uri>()
        .map_err(|_| invalid())?;
    Ok(Endpoint {
        uri,
        display,
        addr,
        password,
        local: matches!(host, "127.0.0.1" | "[::1]") || host.eq_ignore_ascii_case("localhost"),
        socket: None,
    })
}
trait Transport: Read + Write + std::fmt::Debug + Send {
    fn timeout(&self, d: Duration) -> io::Result<()>;
}
impl Transport for TcpStream {
    fn timeout(&self, d: Duration) -> io::Result<()> {
        self.set_read_timeout(Some(d))
    }
}
#[cfg(unix)]
impl Transport for std::os::unix::net::UnixStream {
    fn timeout(&self, d: Duration) -> io::Result<()> {
        self.set_read_timeout(Some(d))
    }
}
#[cfg(windows)]
#[derive(Debug)]
struct Pipe {
    file: fs::File,
    timeout: std::cell::Cell<Duration>,
}
#[cfg(windows)]
impl Transport for Pipe {
    fn timeout(&self, d: Duration) -> io::Result<()> {
        self.timeout.set(d);
        Ok(())
    }
}
#[cfg(windows)]
impl Write for Pipe {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.file.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
#[cfg(windows)]
impl Read for Pipe {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        use std::os::windows::io::AsRawHandle;
        let start = Instant::now();
        loop {
            let mut n = 0;
            if unsafe {
                windows_sys::Win32::System::Pipes::PeekNamedPipe(
                    self.file.as_raw_handle(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &mut n,
                    std::ptr::null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if n > 0 {
                return self.file.read(b);
            }
            if start.elapsed() >= self.timeout.get() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            thread::sleep(Duration::from_millis(5))
        }
    }
}
type Socket = WebSocket<MaybeTlsStream<Box<dyn Transport>>>;
fn open(e: &Endpoint) -> std::result::Result<Socket, String> {
    let timeout = Duration::from_secs(10);
    let connect = || -> io::Result<Box<dyn Transport>> {
        if let Some(path) = &e.socket {
            #[cfg(unix)]
            {
                let s = std::os::unix::net::UnixStream::connect(path)?;
                s.set_write_timeout(Some(timeout))?;
                return Ok(Box::new(s));
            }
            #[cfg(windows)]
            {
                return Ok(Box::new(Pipe {
                    file: fs::OpenOptions::new().read(true).write(true).open(path)?,
                    timeout: std::cell::Cell::new(timeout),
                }));
            }
        }
        let start = Instant::now();
        let mut last = io::ErrorKind::AddrNotAvailable.into();
        for addr in e.addr.to_socket_addrs()? {
            match TcpStream::connect_timeout(&addr, timeout.saturating_sub(start.elapsed())) {
                Ok(s) => {
                    s.set_write_timeout(Some(timeout))?;
                    s.set_nodelay(true)?;
                    return Ok(Box::new(s));
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    };
    let stream = connect().map_err(|e| e.to_string())?;
    stream.timeout(timeout).map_err(|e| e.to_string())?;
    let connector = e
        .uri
        .starts_with("wss:")
        .then(|| tungstenite::Connector::Rustls(trust::websocket()));
    let (ws, _) = tungstenite::client_tls_with_config(e.uri.as_str(), stream, None, connector)
        .map_err(|e| e.to_string())?;
    Ok(ws)
}
pub enum Frame {
    Json(Json),
    Binary(Vec<u8>),
    Pong,
    Closed,
    Tick,
}
/// The daemon a session reached, by the identity it reported. An address cannot tell:
/// an SSH tunnel to another machine has a loopback address.
#[derive(Clone, Debug, Default)]
pub struct Host {
    /// Empty if the daemon reported none.
    pub server_id: String,
    /// The daemon belongs to this daemon home.
    pub local: bool,
}
impl Host {
    fn new(server_id: &str, home_id: &str, lock: &Json, explicit: bool) -> Self {
        let local = if server_id.is_empty() {
            !explicit
        } else {
            server_id == home_id
                || server_id == lock.s("serverId")
                || !explicit && lock.is_object() && lock.s("serverId").is_empty()
        };
        Self {
            server_id: server_id.into(),
            local,
        }
    }
}
pub struct Session {
    ws: Socket,
    pub host: Host,
    /// The daemon may not share this machine's files.
    pub remote: bool,
    pub events_bus: bool,
    seq: u64,
    queued: std::collections::VecDeque<Frame>,
}
fn failure(e: impl ToString) -> Error {
    error("daemon", e)
}
impl Session {
    pub fn connect(c: &Cli, p: &Paths, readonly: bool) -> Result<Self> {
        let explicit = c
            .get("host")
            .map(String::from)
            .or_else(|| var("PASEO_HOST"))
            .filter(|s| !s.trim().is_empty());
        let local = if explicit.is_none() {
            read_lock(&p.home)?.unwrap_or_default()
        } else {
            Json::Null
        };
        let owner = !local.s("ownerEndpoint").is_empty();
        let configured = if explicit.is_none() && !owner && local.s("listen").is_empty() {
            let cfg = settings::daemon(&p.home);
            if let Some(msg) = cfg.issue {
                return Err(settings::daemon_config_error(msg));
            }
            Some(cfg.endpoint)
        } else {
            None
        };
        let (raw, source) = if let Some(v) = &explicit {
            (
                v.as_str(),
                if c.has("host") {
                    "--host"
                } else {
                    "PASEO_HOST"
                },
            )
        } else if owner {
            (local.s("ownerEndpoint"), "paseo.pid ownerEndpoint")
        } else if let Some(v) = &configured {
            (v.as_str(), "daemon.listen")
        } else {
            (local.s("listen"), "paseo.pid listen")
        };
        let retry = if explicit.is_some() {
            "check the address and port, then try hexu term list --host HOST:PORT"
        } else {
            "run hexu doctor for this daemon home, then hexu start if it is stopped"
        };
        let e = endpoint(raw).map_err(|mut e| {
            e.message = format!("{source}: {}", e.message);
            let hint = match e.hint.take() {
                Some(detail) => format!("{detail}; {retry}"),
                None => retry.into(),
            };
            e.hint(hint)
        })?;
        let ws = open(&e).map_err(|msg| {
            error(
                "unavailable",
                format!(
                    "cannot connect to the daemon at {} ({source}): {msg}",
                    e.display
                ),
            )
            .hint(retry)
        })?;
        let mut s = Self {
            ws,
            host: Host::default(),
            remote: explicit.is_some() && !e.local,
            events_bus: false,
            seq: 0,
            queued: Default::default(),
        };
        let mut hello = json!({
            "type": "hello",
            "clientId": format!("hexu-cli-{}",nonce()),
            "clientType": "cli",
            "protocolVersion": 1,
            "clientInfo": {"appKind":"cli","platform":env::consts::OS},
            "capabilities": {"explicitEventSubscriptions":true,"helloRejection":true,"projectlessWorkspaces":true},
        });
        if let Some(name) = var("COMPUTERNAME")
            .or_else(|| files::tag("/etc/hostname"))
            .or_else(|| var("HOSTNAME"))
        {
            hello["clientInfo"]["name"] = json!(
                name.trim_end_matches(".local")
                    .chars()
                    .take(128)
                    .collect::<String>()
            )
        }
        if readonly {
            hello["sessionPermissions"] = json!(["workspace.read", "daemon.read"])
        }
        if !owner {
            if let Some(password) = e.password.or_else(|| var("PASEO_PASSWORD")) {
                hello["auth"] = json!({"kind":"password","password":password})
            } else if explicit.is_none()
                && let Some(token) = files::tag(p.home.join("local-credential")).filter(|t| {
                    t.len() == 43
                        && t.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                })
            {
                hello["auth"] = json!({"kind":"localCredential","token":token})
            }
        }
        s.ws.send(Message::text(hello.to_string()))
            .map_err(failure)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match s.receive(deadline.saturating_duration_since(Instant::now()))? {
                Frame::Json(j)
                    if j["type"] == "status" && j["payload"]["status"] == "server_info" =>
                {
                    s.host = Host::new(
                        j["payload"].s("serverId"),
                        &files::tag(p.home.join("server-id")).unwrap_or_default(),
                        &lock(&p.home).unwrap_or_default(),
                        explicit.is_some(),
                    );
                    s.remote |= !s.host.server_id.is_empty() && !s.host.local;
                    s.events_bus = j["payload"]["features"]["eventsBus"] == true;
                    return Ok(s);
                }
                Frame::Json(j) if j["type"] == "hello.rejected" => {
                    let r = j["reason"].as_str().unwrap_or("rejected");
                    let hint = match r {
                        "incorrect_password" | "password_required" => {
                            "set PASEO_PASSWORD to the daemon password, or correct the password in the endpoint, then retry"
                        }
                        "incompatible_protocol" => {
                            "run hexu update --check to check for a compatible release"
                        }
                        _ => retry,
                    };
                    let message = j["message"].as_str().map_or_else(
                        || format!("daemon rejected connection ({r})"),
                        |message| format!("daemon rejected connection ({r}): {message}"),
                    );
                    return Err(failure(message).hint(hint));
                }
                Frame::Json(j) if j["type"] == "hello.challenge" => {
                    return Err(failure(
                        "daemon requires paired device key authentication",
                    ).hint("set PASEO_PASSWORD if password access is enabled, or run hexu term list on the daemon host using its local home"));
                }
                Frame::Closed => {
                    return Err(failure("daemon connection closed before handshake").hint(retry));
                }
                Frame::Tick => {
                    return Err(
                        failure(format!("daemon handshake timed out ({})", e.display)).hint(retry),
                    );
                }
                _ => {}
            }
        }
    }
    pub fn id(&mut self, prefix: &str) -> String {
        self.seq += 1;
        format!(
            "{prefix}-{}-{}",
            chrono::Utc::now().timestamp_millis(),
            self.seq
        )
    }
    pub fn send(&mut self, msg: Json) -> Result {
        self.ws
            .send(Message::text(
                json!({"type":"session","message":msg}).to_string(),
            ))
            .map_err(failure)
    }
    pub fn binary(&mut self, op: u8, slot: u8, bytes: &[u8]) -> Result {
        let mut frame = vec![op, slot];
        frame.extend_from_slice(bytes);
        self.ws.send(Message::binary(frame)).map_err(failure)
    }
    fn receive(&mut self, d: Duration) -> Result<Frame> {
        if d.is_zero() {
            return Ok(Frame::Tick);
        }
        match self.ws.get_ref() {
            MaybeTlsStream::Plain(s) => s.timeout(d)?,
            MaybeTlsStream::Rustls(s) => s.sock.timeout(d)?,
            _ => {}
        }
        let message = loop {
            match self.ws.read() {
                Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::Interrupted => {}
                result => break result,
            }
        };
        match message {
            Ok(Message::Text(t)) => {
                let mut j: Json = serde_json::from_str(&t).map_err(|e| {
                    failure(format!("daemon sent invalid WebSocket JSON: {e}"))
                        .hint("check the endpoint and run hexu doctor on the daemon host")
                })?;
                if j["type"] == "session" {
                    j = j["message"].take()
                }
                Ok(Frame::Json(j))
            }
            Ok(Message::Binary(b)) => Ok(Frame::Binary(b.to_vec())),
            Ok(Message::Pong(_)) => Ok(Frame::Pong),
            Ok(Message::Close(_))
            | Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                Ok(Frame::Closed)
            }
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                Ok(Frame::Tick)
            }
            Err(e) => Err(failure(e)),
            _ => Ok(Frame::Json(Json::Null)),
        }
    }
    pub fn next(&mut self, d: Duration) -> Result<Frame> {
        if let Some(f) = self.queued.pop_front() {
            Ok(f)
        } else {
            self.receive(d)
        }
    }
    pub fn flush(&mut self, ms: u64) -> Result {
        self.ws
            .send(Message::Ping(Default::default()))
            .map_err(failure)?;
        let until = Instant::now() + Duration::from_millis(ms);
        loop {
            match self.receive(until.saturating_duration_since(Instant::now()))? {
                Frame::Pong => return Ok(()),
                Frame::Tick => {
                    return Err(error(
                        "timeout",
                        "daemon did not acknowledge the WebSocket ping",
                    ));
                }
                Frame::Closed => {
                    return Err(failure(
                        "daemon connection closed before the WebSocket ping was acknowledged",
                    ));
                }
                _ => {}
            }
        }
    }
    pub fn request(&mut self, name: &str, mut body: Json) -> Result<Json> {
        let id = self.id("hexu");
        body["type"] = json!(format!("{name}_request"));
        body["requestId"] = json!(id);
        self.send(body)?;
        let ms = if name == "fetch_workspaces" {
            5000
        } else {
            15000
        };
        let until = Instant::now() + Duration::from_millis(ms);
        let hint = "run hexu doctor on the daemon host";
        loop {
            match self.receive(until.saturating_duration_since(Instant::now()))? {
                Frame::Json(mut j) if j["payload"]["requestId"] == id => {
                    if j["type"] == format!("{name}_response") {
                        return Ok(j["payload"].take());
                    }
                    if j["type"] == "rpc_error" {
                        return Err(failure(j["payload"].s("error")));
                    }
                }
                Frame::Tick => {
                    return Err(failure(format!(
                        "daemon request {name}_request timed out after {ms}ms"
                    ))
                    .hint(hint));
                }
                Frame::Closed => {
                    return Err(failure(format!(
                        "daemon connection closed while awaiting {name}_request"
                    ))
                    .hint(hint));
                }
                f if name == "subscribe_terminal" => self.queued.push_back(f),
                _ => {}
            }
        }
    }

    pub fn request_dot(&mut self, name: &str, mut body: Json) -> Result<Json> {
        let id = self.id("hexu");
        body["type"] = json!(format!("{name}.request"));
        body["requestId"] = json!(id);
        self.send(body)?;
        let ms = 15_000;
        let until = Instant::now() + Duration::from_millis(ms);
        let hint = "run hexu doctor on the daemon host";
        loop {
            match self.receive(until.saturating_duration_since(Instant::now()))? {
                Frame::Json(mut j) if j["payload"]["requestId"] == id => {
                    if j["type"] == format!("{name}.response") {
                        return Ok(j["payload"].take());
                    }
                    if j["type"] == "rpc_error" {
                        let code = j["payload"].s("code");
                        let msg = j["payload"].s("error");
                        let kind = match code {
                            "access_denied" | "permission_denied" => "permission",
                            "invalid_topic"
                            | "invalid_pattern"
                            | "invalid_payload"
                            | "payload_too_large"
                            | "invalid_ack" => "usage",
                            "unavailable" => "unavailable",
                            _ => "daemon",
                        };
                        return Err(error(kind, if msg.is_empty() { code } else { msg }));
                    }
                }
                Frame::Tick => {
                    return Err(failure(format!(
                        "daemon request {name}.request timed out after {ms}ms"
                    ))
                    .hint(hint));
                }
                Frame::Closed => {
                    return Err(failure(format!(
                        "daemon connection closed while awaiting {name}.request"
                    ))
                    .hint(hint));
                }
                f if name == "events.subscribe" => self.queued.push_back(f),
                _ => {}
            }
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.ws.close(None);
        let _ = self.ws.flush();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_identity_decides_what_is_local() {
        let none = Json::Null;
        let lock = json!({"pid":1,"serverId":"locked"});
        let old_lock = json!({"pid":1});
        for (server, home, lock, explicit, local) in [
            ("home", "home", &none, true, true),
            ("locked", "home", &lock, true, true),
            // A tunnel: the address is explicit and the identity is another one.
            ("other", "home", &lock, true, false),
            ("other", "", &none, true, false),
            ("other", "", &old_lock, true, false),
            // A tunnel can also hold the port that this home is configured for.
            ("other", "home", &none, false, false),
            ("other", "home", &lock, false, false),
            ("new", "home", &old_lock, false, true),
            ("", "home", &none, false, true),
            ("", "home", &none, true, false),
        ] {
            assert_eq!(
                Host::new(server, home, lock, explicit).local,
                local,
                "{server:?} {home:?} {lock} {explicit}"
            );
        }
    }
    #[test]
    fn endpoints() {
        for (s, uri) in [
            ("1234", "ws://127.0.0.1:1234/ws"),
            ("https://a:b%20c@host/foo?x", "wss://host:443/foo?x"),
            ("box", "ws://box:6767/ws"),
            ("ws://box", "ws://box:80/ws"),
            ("tcp://[::]:22", "ws://[::1]:22/ws"),
        ] {
            assert_eq!(endpoint(s).unwrap().uri, uri)
        }
        assert_eq!(endpoint("a:b%20c@host").unwrap().password.unwrap(), "b c");
        assert!(endpoint("ftp://bad").is_err());
        assert!(endpoint("localhost:0").is_err());
        assert!(endpoint("unix:///tmp/sock").unwrap().local)
    }
}
