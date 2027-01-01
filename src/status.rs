use super::*;
mod checks;
mod skills;
use checks::Finding;
use chrono::{DateTime, SecondsFormat, Utc};
use daemon::{basic, pid, release_of};
use std::io::{Seek, SeekFrom};
pub fn executable(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let path = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
        Some(PathBuf::from(
            path.to_string_lossy().trim_end_matches(" (deleted)"),
        ))
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .output()
            .ok()?;
        let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        path.is_absolute().then_some(path)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::*};
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
            CloseHandle(h);
            if ok == 0 {
                return None;
            }
        }
        Some(std::ffi::OsString::from_wide(&buf[..len as usize]).into())
    }
}
pub fn listener(endpoint: &str, pid: Option<u32>, worker: Option<u32>) -> &'static str {
    if cfg!(windows) && pid.is_none() && daemon::occupied_address(endpoint).is_some() {
        return "occupied";
    }
    if !cfg!(target_os = "linux") || endpoint.starts_with('/') || endpoint.starts_with("unix:") {
        return "unknown";
    }
    let Some(port) = endpoint
        .rsplit(':')
        .next()
        .and_then(|port| port.parse::<u16>().ok())
        .filter(|n| *n > 0)
    else {
        return "unknown";
    };
    let mut sockets = vec![];
    for table in ["tcp", "tcp6"] {
        let Some(body) = read(format!("/proc/net/{table}")) else {
            return "unknown";
        };
        for line in body.lines().skip(1) {
            let f = line.split_whitespace().collect::<Vec<_>>();
            if f.len() >= 10 && f[3] == "0A" && f[1].ends_with(&format!(":{port:04X}")) {
                sockets.push(PathBuf::from(format!("socket:[{}]", f[9])))
            }
        }
    }
    if sockets.is_empty() {
        return "no_listener";
    }
    let Some(pid) = pid else { return "occupied" };
    let mut ids = vec![pid];
    if let Some(w) = worker {
        ids.push(w)
    } else if let Some(children) = read(format!("/proc/{pid}/task/{pid}/children")) {
        ids.extend(
            children
                .split_whitespace()
                .filter_map(|s| s.parse::<u32>().ok()),
        )
    }
    for id in ids {
        for fd in files::list(format!("/proc/{id}/fd")) {
            if let Ok(path) = fs::read_link(fd) {
                sockets.retain(|v| v != &path)
            }
        }
    }
    if sockets.is_empty() {
        "daemon"
    } else {
        "unverified"
    }
}
#[cfg(all(test, windows))]
#[test]
fn doctor_detects_an_occupied_windows_listener_without_a_daemon() {
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = held.local_addr().unwrap();
    let port = address.port();
    for endpoint in [address.to_string(), format!("localhost:{port}"), port.to_string()] {
        assert_eq!(listener(&endpoint, None, None), "occupied");
        assert_eq!(listener(&endpoint, Some(std::process::id()), None), "unknown");
    }
}

#[derive(Default)]
struct Metrics {
    start: Option<i64>,
    uptime: Option<i64>,
    rss: Option<u64>,
    swap: Option<u64>,
    cpu: Option<f64>,
    threads: Option<u64>,
    fds: Option<u64>,
}
#[cfg(target_os = "linux")]
fn metrics(id: u32) -> Metrics {
    let dir = PathBuf::from(format!("/proc/{id}"));
    let stat = read(dir.join("stat")).unwrap_or_default();
    let status = read(dir.join("status")).unwrap_or_default();
    let vals = stat
        .rsplit_once(") ")
        .map_or("", |x| x.1)
        .split_whitespace()
        .collect::<Vec<_>>();
    let val = |i: usize| vals.get(i).and_then(|s| s.parse::<u64>().ok());
    let number = |k: &str| {
        status.lines().find_map(|l| {
            l.strip_prefix(k)?
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        })
    };
    let start = val(19).map(|v| v as i64 * 10);
    let up = read("/proc/uptime").and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok());
    let boot = read("/proc/stat").and_then(|s| {
        s.lines()
            .find_map(|l| l.strip_prefix("btime ")?.parse::<i64>().ok())
    });
    let uptime = start
        .zip(up)
        .map(|(t, u)| (u - t as f64 / 1000.).max(0.) as i64);
    Metrics {
        start: start
            .zip(boot)
            .map(|(t, b)| b * 1000 + t)
            .or_else(|| uptime.map(|u| Utc::now().timestamp_millis() - u * 1000)),
        uptime,
        rss: number("VmRSS:").map(|n| n * 1024),
        swap: number("VmSwap:").map(|n| n * 1024),
        cpu: val(11).zip(val(12)).map(|(a, b)| (a + b) as f64 / 100.),
        threads: number("Threads:").or_else(|| val(17)),
        fds: fs::read_dir(dir.join("fd"))
            .ok()
            .map(|it| it.count() as u64),
    }
}
#[cfg(target_os = "macos")]
fn metrics(id: u32) -> Metrics {
    let Ok(o) = Command::new("ps")
        .args(["-p", &id.to_string(), "-o", "etime=,rss=,time=,lstart="])
        .env("LC_ALL", "C")
        .output()
    else {
        return Metrics::default();
    };
    let text = String::from_utf8_lossy(&o.stdout);
    let mut parts = text.split_whitespace();
    let duration = |v: &str| {
        let (days, time) = v.split_once('-').unwrap_or(("0", v));
        let mut sec = 0.;
        for n in time.split(':') {
            sec = sec * 60. + n.parse::<f64>().ok()?
        }
        Some(sec + days.parse::<f64>().ok()? * 86400.)
    };
    let uptime = parts.next().and_then(duration).map(|s| s as i64);
    let rss = parts
        .next()
        .and_then(|v| v.parse::<u64>().ok())
        .map(|n| n * 1024);
    let cpu = parts.next().and_then(duration);
    let start = chrono::NaiveDateTime::parse_from_str(
        &parts.collect::<Vec<_>>().join(" "),
        "%a %b %e %T %Y",
    )
    .ok()
    .and_then(|d| d.and_local_timezone(chrono::Local).earliest())
    .map(|d| d.timestamp_millis());
    Metrics {
        uptime,
        rss,
        cpu,
        start,
        ..Default::default()
    }
}
#[cfg(windows)]
fn metrics(id: u32) -> Metrics {
    let script = format!(
        r#"$p=Get-Process -Id {id} -ErrorAction SilentlyContinue; if ($p) {{ @{{start=$p.StartTime.ToUniversalTime().ToString('o'); rss=$p.WorkingSet64; cpu=$p.CPU; threads=$p.Threads.Count}} | ConvertTo-Json -Compress }}"#
    );
    let j = files::run(
        Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script]),
        5,
    )
    .ok()
    .and_then(|o| serde_json::from_slice::<Json>(&o.stdout).ok())
    .unwrap_or_default();
    Metrics {
        start: timestamp(j.s("start")),
        rss: j["rss"].as_u64(),
        cpu: j["cpu"].as_f64(),
        threads: j["threads"].as_u64(),
        ..Default::default()
    }
}
fn timestamp(s: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.timestamp_millis())
}
fn url(listen: &str) -> Option<String> {
    let s = listen.trim();
    if s.starts_with('/') || s.starts_with("unix:") || s.contains('@') {
        return None;
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        let uri = s.parse::<ureq::http::Uri>().ok()?;
        if uri.port_u16() == Some(0) {
            return None;
        }
        return Some(format!(
            "{}://{}/api/health",
            uri.scheme_str()?,
            uri.authority()?
        ));
    }
    let (host, port) = s.rsplit_once(':')?;
    if port.parse::<u16>().ok()? == 0
        || host.contains(['?', '/', '#', '\\'])
        || host.contains(char::is_whitespace)
        || host.is_empty()
    {
        return None;
    }
    let host = match host {
        "[::]" => "[::1]",
        "0.0.0.0" => "127.0.0.1",
        v if v.contains(':') && !v.starts_with('[') => return None,
        v => v,
    };
    Some(format!("http://{host}:{port}/api/health"))
}
pub fn health(j: &Json, timeout: Duration) -> (&'static str, Option<u64>, Option<String>) {
    let Some(addr) = url(j.s("listen")) else {
        return match j.s("connectedDaemon") {
            "reachable" if !j["listen"].is_null() => ("healthy", None, None),
            "unreachable" if !j["listen"].is_null() => {
                ("unresponsive", None, Some("unreachable".into()))
            }
            _ => ("not_ready", None, None),
        };
    };
    let start = Instant::now();
    let mut config = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(timeout))
        .http_status_as_error(false);
    // Loading the certificates takes a moment that a plain address does not need.
    if addr.starts_with("https://") {
        config = config.tls_config(trust::tls());
    }
    let agent: ureq::Agent = config.build().into();
    let result = agent
        .get(&addr)
        .header("accept", "application/json")
        .header("user-agent", "hexu")
        .call();
    let elapsed = Some(start.elapsed().as_millis() as u64);
    match result {
        Err(_) if addr.starts_with("https://") && j["connectedDaemon"] == "reachable" => {
            ("healthy", None, None)
        }
        Err(e) => (
            "unresponsive",
            None,
            Some(if matches!(e, ureq::Error::Timeout(_)) {
                "timeout".into()
            } else {
                e.to_string()
            }),
        ),
        Ok(r) if !r.status().is_success() => (
            "unresponsive",
            elapsed,
            Some(format!("HTTP {}", r.status().as_u16())),
        ),
        Ok(mut r) => match r.body_mut().read_to_string() {
            Err(_) => ("unresponsive", None, Some("timeout".into())),
            Ok(s) => match serde_json::from_str::<Json>(&s) {
                Ok(payload) if payload["status"] == "ok" || payload.yes("ok") => {
                    ("healthy", elapsed, None)
                }
                Ok(_) => (
                    "unresponsive",
                    elapsed,
                    Some("unexpected health payload".into()),
                ),
                Err(_) => ("unresponsive", elapsed, Some("invalid health JSON".into())),
            },
        },
    }
}
fn detail(j: &Json, version: Option<&str>) -> Json {
    let mut d = basic(j);
    let mut extra = json!({
        "status": "stopped",
        "version": null,
        "executable": null,
        "worker_pid": null,
        "uptime_seconds": null,
        "started_at": null,
        "rss_bytes": null,
        "swap_bytes": null,
        "cpu_seconds": null,
        "threads": null,
        "open_fds": null,
        "health_latency_ms": null,
        "health_error": null,
        "server_id": null,
        "hostname": null,
        "connected": null,
        "relay_state": null,
        "providers_available": null,
        "providers_total": null,
        "supervisor": null,
        "worker": null,
        "owner_endpoint": null,
        "extra_listeners": [],
        "log_path": null,
        "log_bytes": null,
        "relay": null,
        "tailscale": null,
        "providers": null,
    });
    if let Some(id) = pid(j) {
        let worker = j["workerPid"].as_u64().filter(|n| *n > 0).map(|n| n as u32);
        let m = metrics(id);
        let has_worker = worker.is_some_and(|v| v != id);
        let w = if has_worker {
            worker.map(metrics).unwrap_or_default()
        } else {
            Metrics::default()
        };
        let start = m.start.or_else(|| timestamp(j.s("startedAt")));
        let up = m
            .uptime
            .or_else(|| start.map(|s| ((Utc::now().timestamp_millis() - s) / 1000).max(0)));
        let sum = |a: Option<u64>, b: Option<u64>| a.or(b).map(|_| a.unwrap_or(0) + b.unwrap_or(0));
        let round_cpu = |v: Option<f64>| v.map(|c| (c * 100.).round() / 100.);
        let iso = |ms: Option<i64>| {
            ms.and_then(DateTime::from_timestamp_millis)
                .map(|s| s.to_rfc3339_opts(SecondsFormat::Millis, true))
        };
        let (state, latency, err) = health(j, Duration::from_millis(250));
        let providers = j["providers"].as_array();
        let sup_exe = executable(id);
        let worker_exe = worker
            .filter(|v| *v != id)
            .and_then(executable)
            .or_else(|| {
                let n = j.s("daemonNode");
                (!n.is_empty()).then(|| PathBuf::from(n))
            });
        let log_path = (!j.s("logPath").is_empty()).then(|| j.s("logPath").to_owned());
        let log_bytes = log_path
            .as_deref()
            .and_then(|p| fs::metadata(p).ok())
            .map(|m| m.len());
        let relay = j["relay"].is_object().then(|| {
            json!({
                "enabled": j["relay"].yes("enabled"),
                "state": j["relay"]["state"].as_str(),
                "endpoint": j["relay"]["publicEndpoint"].as_str().or(j["relay"]["endpoint"].as_str()),
                "use_tls": j["relay"]["publicUseTls"].as_bool().or(j["relay"]["useTls"].as_bool()),
                "connected_clients": j["relay"]["connectedClientCount"].as_u64(),
                "last_error": j["relay"]["lastError"].as_str(),
            })
        });
        let tailscale = j["tailscale"].is_object().then(|| {
            json!({
                "state": j["tailscale"]["state"].as_str(),
                "ip": j["tailscale"]["ip"].as_str(),
                "address": j["tailscale"]["address"].as_str(),
            })
        });
        let provider_list = providers.map(|v| {
            v.iter()
                .map(|p| {
                    json!({
                        "name": p.s("provider"),
                        "available": p.yes("available"),
                        "error": p["error"].as_str(),
                    })
                })
                .collect::<Vec<_>>()
        });
        let extra_listeners = j["extraListeners"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let supervisor_obj = json!({
            "pid": id,
            "uptime_seconds": up,
            "started_at": iso(start),
            "rss_bytes": m.rss,
            "swap_bytes": m.swap,
            "cpu_seconds": round_cpu(m.cpu),
            "threads": m.threads,
            "open_fds": m.fds,
            "executable": sup_exe,
        });
        let worker_obj = if has_worker {
            let w_up = w
                .uptime
                .or_else(|| w.start.map(|s| ((Utc::now().timestamp_millis() - s) / 1000).max(0)));
            Some(json!({
                "pid": worker,
                "uptime_seconds": w_up,
                "started_at": iso(w.start),
                "rss_bytes": w.rss,
                "swap_bytes": w.swap,
                "cpu_seconds": round_cpu(w.cpu),
                "threads": w.threads,
                "open_fds": w.fds,
                "executable": worker_exe,
            }))
        } else {
            None
        };
        extra = json!({
            "status": state,
            "version": j["daemonVersion"].as_str().map(str::trim).filter(|s|!s.is_empty()).or(version),
            "executable": sup_exe.or(worker_exe),
            "worker_pid": worker,
            "uptime_seconds": up,
            "started_at": iso(start),
            "rss_bytes": sum(m.rss,w.rss),
            "swap_bytes": sum(m.swap,w.swap),
            "cpu_seconds": m.cpu.or(w.cpu).map(|_|((m.cpu.unwrap_or(0.)+w.cpu.unwrap_or(0.))*100.).round()/100.),
            "threads": sum(m.threads,w.threads),
            "open_fds": sum(m.fds,w.fds),
            "health_latency_ms": latency,
            "health_error": err,
            "server_id": j["serverId"].as_str(),
            "hostname": j["hostname"].as_str(),
            "connected": j["connectedDaemon"].as_str(),
            "relay_state": j["relay"]["state"].as_str().filter(|_|j["relay"].yes("enabled")),
            "providers_available": providers.map(|v|v.iter().filter(|p|p.yes("available")).count()),
            "providers_total": providers.map(Vec::len),
            "supervisor": supervisor_obj,
            "worker": worker_obj,
            "owner_endpoint": (!j.s("ownerEndpoint").is_empty()).then(|| j.s("ownerEndpoint")),
            "extra_listeners": extra_listeners,
            "log_path": log_path,
            "log_bytes": log_bytes,
            "relay": relay,
            "tailscale": tailscale,
            "providers": provider_list,
        });
    }
    d.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    d
}
fn warning(path: Option<&Path>) -> Option<String> {
    let s = path?.to_string_lossy().to_lowercase().replace('\\', "/");
    if s.contains("/hexu/")
        || !matches!(
            s.rsplit('/').next()?.trim_end_matches(".exe"),
            "node" | "nodejs" | "paseo"
        )
    {
        return None;
    }
    Some(format!(
        "Warning: {}",
        env!("HEXU_STANDARD_NOTICE").replace("\\n", "\n")
    ))
}
fn uptime(s: u64) -> String {
    let (d, h, m, sec) = (s / 86400, s / 3600 % 24, s / 60 % 60, s % 60);
    if d > 0 {
        format!("{d}d {h}h {m}m")
    } else if h > 0 {
        format!("{h}h {m}m {sec}s")
    } else if m > 0 {
        format!("{m}m {sec}s")
    } else {
        format!("{sec}s")
    }
}
fn bytes(n: u64) -> String {
    let m = n as f64 / 1048576.;
    if m >= 1024. {
        format!("{:.1} GB", m / 1024.)
    } else if m >= 100. {
        format!("{} MB", m.round())
    } else if m >= 1. {
        format!("{m:.1} MB")
    } else if n >= 1024 {
        format!("{} KB", (m * 1024.).round())
    } else {
        format!("{n} B")
    }
}
#[derive(Clone, Copy)]
struct Style {
    color: bool,
}

impl Style {
    fn detect() -> Self {
        Self::from_env(
            io::stdout().is_terminal(),
            env::var("NO_COLOR").ok().as_deref(),
            env::var("CLICOLOR").ok().as_deref(),
            env::var("CLICOLOR_FORCE").ok().as_deref(),
            env::var("TERM").ok().as_deref(),
        )
    }
    fn from_env(
        is_tty: bool,
        no_color: Option<&str>,
        clicolor: Option<&str>,
        clicolor_force: Option<&str>,
        term: Option<&str>,
    ) -> Self {
        let color = if no_color.is_some_and(|v| !v.is_empty())
            || clicolor == Some("0")
            || term == Some("dumb")
        {
            false
        } else if clicolor_force.is_some_and(|v| !v.is_empty() && v != "0") {
            true
        } else {
            is_tty
        };
        Self { color }
    }
    fn paint(&self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }
    fn bold(&self, text: &str) -> String {
        self.paint("1", text)
    }
    fn dim(&self, text: &str) -> String {
        self.paint("2", text)
    }
    fn green(&self, text: &str) -> String {
        self.paint("32", text)
    }
    fn yellow(&self, text: &str) -> String {
        self.paint("33", text)
    }
    fn red(&self, text: &str) -> String {
        self.paint("31", text)
    }
}

const RULE_WIDTH: usize = 74;
const KEY_WIDTH: usize = 10;

fn short_path(path: &Path) -> String {
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    if let Some(home) = home
        && let Ok(rest) = path.strip_prefix(&home)
    {
        if rest.as_os_str().is_empty() {
            return "~".into();
        }
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

fn section(s: Style, title: &str) -> String {
    let used = title.chars().count() + 1;
    let fill = RULE_WIDTH.saturating_sub(used);
    if fill >= 3 {
        format!("{} {}", s.bold(title), s.dim(&"─".repeat(fill)))
    } else {
        s.bold(title)
    }
}

fn kv(s: Style, key: &str, val: &str) -> String {
    let padded = format!("{key:<KEY_WIDTH$}");
    format!("  {}  {val}", s.dim(&padded))
}

fn cont(val: &str) -> String {
    format!("{}{val}", " ".repeat(KEY_WIDTH + 4))
}

fn fmt_since(s: Style, iso: &str) -> String {
    DateTime::parse_from_rfc3339(iso)
        .ok()
        .map_or(String::new(), |t| {
            format!(
                " {}",
                s.dim(&format!(
                    "(since {})",
                    t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S")
                ))
            )
        })
}

fn fmt_resources(s: Style, obj: &Json) -> Option<String> {
    let mut parts = vec![];
    if let Some(n) = obj["rss_bytes"].as_u64() {
        parts.push(format!("{} RSS", bytes(n)));
    }
    if let Some(n) = obj["swap_bytes"].as_u64().filter(|n| *n > 0) {
        parts.push(format!("{} swap", bytes(n)));
    }
    if let Some(n) = obj["cpu_seconds"].as_f64() {
        let cpu = if n < 60. {
            format!("{n:.1}s")
        } else {
            uptime(n as u64)
        };
        parts.push(format!("{cpu} CPU"));
    }
    if let Some(n) = obj["threads"].as_u64() {
        parts.push(format!("{n} thread{}", if n == 1 { "" } else { "s" }));
    }
    if let Some(n) = obj["open_fds"].as_u64() {
        parts.push(format!("{n} FDs"));
    }
    (!parts.is_empty()).then(|| parts.join(&s.dim(" · ")))
}

fn wrap_items(items: &[&str], width: usize) -> Vec<String> {
    let mut lines = vec![];
    let mut cur = String::new();
    for (i, item) in items.iter().enumerate() {
        let suffix = if i + 1 < items.len() { "," } else { "" };
        let token = format!("{item}{suffix}");
        if cur.is_empty() {
            cur = token;
        } else if cur.len() + 1 + token.len() <= width {
            cur.push(' ');
            cur.push_str(&token);
        } else {
            lines.push(cur);
            cur = token;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

fn is_stale_binary(p: &Paths, exe: Option<&str>) -> bool {
    let Some(exe) = exe else {
        return false;
    };
    let running_rel = release_of(p, Path::new(exe));
    let active_rel = p.current();
    running_rel.is_some() && active_rel.is_some() && running_rel != active_rel
}

fn push_proc_block(
    out: &mut Vec<String>,
    s: Style,
    p: &Paths,
    label: &str,
    obj: &Json,
    installed_tag: Option<&str>,
) {
    let mut head = vec![format!("PID {}", obj["pid"])];
    if let Some(n) = obj["uptime_seconds"].as_u64() {
        head.push(format!("up {}{}", uptime(n), fmt_since(s, obj.s("started_at"))));
    }
    out.push(kv(s, label, &head.join(&s.dim(" · "))));
    if let Some(res) = fmt_resources(s, obj) {
        out.push(cont(&res));
    }
    if let Some(exe) = obj["executable"].as_str() {
        out.push(cont(&s.dim(&short_path(Path::new(exe)))));
        if is_stale_binary(p, Some(exe)) {
            let note = match installed_tag {
                Some(t) => format!("! older than installed {t} (run: hexu restart)"),
                None => "! older than installed release (run: hexu restart)".into(),
            };
            out.push(cont(&s.yellow(&note)));
        }
    }
}

fn format_status(
    s: Style,
    p: &Paths,
    cfg: &settings::DaemonConfig,
    path: Option<&Path>,
    tag: Option<&str>,
    version: Option<&str>,
    target: Option<&Path>,
    ui: Option<(&Path, Option<&str>)>,
    service: &Json,
    d: Option<&Json>,
) -> String {
    let mut out = vec![];
    let header = match d {
        Some(j) if j.yes("running") => {
            let mut tail = vec![];
            if let Some(v) = j["version"].as_str() {
                tail.push(format!("v{v}"));
            }
            if !j.s("hostname").is_empty() {
                let host = if !j.s("server_id").is_empty() {
                    format!("{} ({})", j.s("hostname"), j.s("server_id"))
                } else {
                    j.s("hostname").to_owned()
                };
                tail.push(host);
            } else if !j.s("server_id").is_empty() {
                tail.push(j.s("server_id").to_owned());
            }
            let suffix = if tail.is_empty() {
                String::new()
            } else {
                s.dim(&format!(" · {}", tail.join(" · ")))
            };
            match j.s("status") {
                "healthy" => {
                    let lat = j["health_latency_ms"]
                        .as_u64()
                        .map_or(String::new(), |v| format!(" ({v}ms)"));
                    format!(
                        "{} {}  {}{}{}",
                        s.green("●"),
                        s.bold("hexu"),
                        s.green("healthy"),
                        s.dim(&lat),
                        suffix
                    )
                }
                "unresponsive" => format!(
                    "{} {}  {}{}",
                    s.red("●"),
                    s.bold("hexu"),
                    s.red(&format!("unresponsive: {}", j.s("health_error"))),
                    suffix
                ),
                _ => format!(
                    "{} {}  {}{}",
                    s.yellow("●"),
                    s.bold("hexu"),
                    s.yellow("starting"),
                    suffix
                ),
            }
        }
        Some(_) => format!(
            "{} {}  {}{}",
            s.dim("○"),
            s.bold("hexu"),
            s.dim("stopped"),
            s.dim(&format!(" · {}", cfg.endpoint))
        ),
        None => format!(
            "{} {}  {}",
            s.yellow("○"),
            s.bold("hexu"),
            s.yellow("not installed")
        ),
    };
    out.push(header);

    // Process section (only detailed when running; compact endpoint when stopped/uninstalled)
    if let Some(j) = d.filter(|j| j.yes("running")) {
        out.push(String::new());
        out.push(section(s, "Process"));
        if j["supervisor"].is_object() {
            let label = if j["worker"].is_object() {
                "Supervisor"
            } else {
                "Daemon"
            };
            push_proc_block(&mut out, s, p, label, &j["supervisor"], tag);
            if j["worker"].is_object() {
                push_proc_block(&mut out, s, p, "Worker", &j["worker"], tag);
                if let Some(total) = fmt_resources(s, j) {
                    out.push(kv(s, "Total", &total));
                }
            }
        } else {
            let mut head = vec![format!("PID {}", j["pid"])];
            if let Some(w) = j["worker_pid"].as_u64().filter(|n| j["pid"] != *n) {
                head.push(format!("worker {w}"));
            }
            if let Some(n) = j["uptime_seconds"].as_u64() {
                head.push(format!("up {}{}", uptime(n), fmt_since(s, j.s("started_at"))));
            }
            out.push(kv(s, "Daemon", &head.join(&s.dim(" · "))));
            if let Some(res) = fmt_resources(s, j) {
                out.push(kv(s, "Resources", &res));
            }
            if let Some(exe) = j["executable"].as_str() {
                out.push(kv(s, "Binary", &s.dim(&short_path(Path::new(exe)))));
            }
        }
        if j["limits"].is_object() {
            out.push(kv(s, "Limits", &daemon::limits_text(&j["limits"])));
        }

        // Network section
        out.push(String::new());
        out.push(section(s, "Network"));
        let listen = j["listen"].as_str().unwrap_or(&cfg.endpoint);
        let listen_meta = match j.s("status") {
            "healthy" => j["health_latency_ms"]
                .as_u64()
                .map_or_else(|| s.green("healthy"), |v| format!("{} {}", s.green("healthy"), s.dim(&format!("({v}ms)")))),
            "unresponsive" => s.red(&format!("unresponsive: {}", j.s("health_error"))),
            _ => s.yellow("starting"),
        };
        out.push(kv(
            s,
            "Listen",
            &format!("{listen} {} {listen_meta}", s.dim("·")),
        ));
        if let Some(extras) = j["extra_listeners"].as_array().filter(|a| !a.is_empty()) {
            let vals: Vec<_> = extras.iter().filter_map(|v| v.as_str()).collect();
            out.push(kv(s, "Extra", &vals.join(&s.dim(" · "))));
        }
        if let Some(sock) = j["owner_endpoint"].as_str() {
            out.push(kv(s, "Owner IPC", &s.dim(&short_path(Path::new(sock)))));
        }
        if j["relay"].is_object() {
            let r = &j["relay"];
            let val = if !r.yes("enabled") {
                s.dim("disabled")
            } else {
                let state = r.s("state");
                let mut parts = vec![if state == "connected" {
                    s.green(state)
                } else {
                    s.yellow(if state.is_empty() { "unknown" } else { state })
                }];
                if let Some(ep) = r["endpoint"].as_str() {
                    parts.push(ep.to_owned());
                }
                if r.yes("use_tls") {
                    parts.push(s.dim("TLS"));
                }
                if let Some(n) = r["connected_clients"].as_u64() {
                    parts.push(format!("{n} client{}", if n == 1 { "" } else { "s" }));
                }
                if let Some(err) = r["last_error"].as_str().filter(|e| !e.is_empty()) {
                    parts.push(s.red(err));
                }
                parts.join(&s.dim(" · "))
            };
            out.push(kv(s, "Relay", &val));
        } else if let Some(state) = j["relay_state"].as_str() {
            out.push(kv(
                s,
                "Relay",
                &if state == "connected" {
                    s.green(state)
                } else {
                    s.yellow(state)
                },
            ));
        }
        if j["tailscale"].is_object() {
            let ts = &j["tailscale"];
            let state = ts.s("state");
            let mut parts = vec![match state {
                "connected" | "running" => s.green(state),
                "unavailable" | "disabled" => s.dim(state),
                _ => s.yellow(if state.is_empty() { "unknown" } else { state }),
            }];
            if let Some(ip) = ts["ip"].as_str().filter(|v| !v.is_empty()) {
                parts.push(ip.to_owned());
            }
            if let Some(addr) = ts["address"].as_str().filter(|v| !v.is_empty()) {
                parts.push(s.dim(addr));
            }
            out.push(kv(s, "Tailscale", &parts.join(&s.dim(" · "))));
        }

        // Providers section
        if let Some(total) = j["providers_total"].as_u64() {
            let avail = j["providers_available"].as_u64().unwrap_or(0);
            out.push(String::new());
            out.push(section(s, &format!("Providers ({avail}/{total} available)")));
            if let Some(list) = j["providers"].as_array() {
                let ready: Vec<&str> = list
                    .iter()
                    .filter(|item| item.yes("available"))
                    .map(|item| item.s("name"))
                    .filter(|n| !n.is_empty())
                    .collect();
                let down: Vec<(&str, Option<&str>)> = list
                    .iter()
                    .filter(|item| !item.yes("available"))
                    .map(|item| (item.s("name"), item["error"].as_str()))
                    .filter(|(n, _)| !n.is_empty())
                    .collect();
                if !ready.is_empty() {
                    let wrapped = wrap_items(&ready, RULE_WIDTH.saturating_sub(KEY_WIDTH + 4));
                    for (i, line) in wrapped.iter().enumerate() {
                        if i == 0 {
                            out.push(kv(s, "Ready", line));
                        } else {
                            out.push(cont(line));
                        }
                    }
                }
                for (i, (name, err)) in down.iter().enumerate() {
                    let msg = match err {
                        Some(e) if !e.is_empty() => format!("{} {}", s.yellow(name), s.dim(&format!("({e})"))),
                        _ => s.yellow(name),
                    };
                    if i == 0 {
                        out.push(kv(s, "Offline", &msg));
                    } else {
                        out.push(cont(&msg));
                    }
                }
            }
        }
    }

    // System & Storage section
    out.push(String::new());
    out.push(section(s, "System & Storage"));
    if d.is_none_or(|j| !j.yes("running")) {
        out.push(kv(s, "Endpoint", &cfg.endpoint));
    }
    if service.is_object() {
        let meta = ["manager", "enabled", "active"]
            .iter()
            .filter_map(|k| service[*k].as_str())
            .collect::<Vec<_>>()
            .join(" · ");
        let val = format!("{} {}", service.s("unit"), s.dim(&format!("({meta})")));
        out.push(kv(s, "Service", &val));
        if !service.s("path").is_empty() {
            out.push(cont(&s.dim(&short_path(Path::new(service.s("path"))))));
        }
    }
    let layout = Layout::new(&home());
    let shared = if p.home == layout.home && layout.shared() {
        format!(" {}", s.dim(&format!("(shared with {})", short_path(&layout.upstream))))
    } else {
        String::new()
    };
    out.push(kv(
        s,
        "Home",
        &format!("{}{shared}", short_path(&p.home)),
    ));
    let log_path = d
        .and_then(|j| j["log_path"].as_str())
        .map(PathBuf::from)
        .unwrap_or_else(|| cfg.log.clone());
    let log_size = d
        .and_then(|j| j["log_bytes"].as_u64())
        .or_else(|| fs::metadata(&log_path).ok().map(|m| m.len()));
    let log_val = match log_size {
        Some(n) => format!("{} {}", short_path(&log_path), s.dim(&format!("({})", bytes(n)))),
        None => short_path(&log_path),
    };
    out.push(kv(s, "Log", &log_val));

    let notice = match d {
        Some(j) if j.yes("running") => warning(j["executable"].as_str().map(Path::new)),
        None => unmanaged(p),
        _ => None,
    };
    if let Some(w) = notice {
        out.push(kv(s, "Note", &s.yellow(&w)));
    }

    // Installation section
    out.push(String::new());
    out.push(section(s, "Installation"));
    out.push(kv(s, "hexu", VERSION));
    if let Some(path) = path {
        let t = tag.unwrap_or("unknown");
        let label = version
            .filter(|v| !t.contains(*v))
            .map_or(String::new(), |v| format!(" ({v})"));
        out.push(kv(
            s,
            "Server",
            &format!("{t}{label} {} {}", s.dim("·"), s.dim(&short_path(path))),
        ));
    } else {
        out.push(kv(
            s,
            "Server",
            &format!(
                "{} {} {}",
                s.yellow("not installed"),
                s.dim("·"),
                s.dim(&short_path(&p.prefix))
            ),
        ));
    }
    if let Some((ui_path, ui_tag)) = ui {
        let display = if fs::read_link(p.link("hexu-ui")).ok().as_deref() == Some(ui_path) {
            p.link("hexu-ui")
        } else {
            ui_path.to_path_buf()
        };
        let val = match ui_tag {
            Some(t) => format!("{t} {} {}", s.dim("·"), s.dim(&short_path(&display))),
            None => s.dim(&short_path(&display)),
        };
        out.push(kv(s, "hexu-ui", &val));
    }
    let link = p.link(p.server());
    let link_val = match target {
        Some(t) => format!("{} -> {}", short_path(&link), short_path(t)),
        None => format!("{} -> {}", short_path(&link), s.yellow("missing")),
    };
    out.push(kv(s, "Link", &s.dim(&link_val)));

    out.join("\n")
}

fn scoped_repair(fix: &str, p: &Paths, executable: &Path) -> Option<String> {
    let steps = fix.split(" && ")
        .map(|step| step.strip_prefix("hexu "))
        .collect::<Option<Vec<_>>>()?;
    let prefix = p.prefix.to_str()?;
    let home = p.home.to_str()?;
    let executable = executable.to_str()?;
    if cfg!(windows) {
        let quote = |value: &str| format!("'{}'", value.replace('\'', "''"));
        let prefix = quote(prefix);
        let home = quote(home);
        let executable = quote(executable);
        let steps = steps.iter()
            .map(|args| format!("& {executable} {args}"))
            .collect::<Vec<_>>()
            .join("; if ($LASTEXITCODE -ne 0) { return }; ");
        Some(format!(
            "& {{ $hexuPreviousPrefix = $env:HEXU_PREFIX; $hexuPreviousHome = $env:PASEO_HOME; \
             try {{ $env:HEXU_PREFIX = {prefix}; $env:PASEO_HOME = {home}; {steps} }} \
             finally {{ $env:HEXU_PREFIX = $hexuPreviousPrefix; $env:PASEO_HOME = $hexuPreviousHome }} }}"
        ))
    } else {
        let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
        let script = format!(r#"hexu() {{ "$0" "$@"; }}; {fix}"#);
        Some(format!(
            "HEXU_PREFIX={} PASEO_HOME={} sh -c {} {}",
            quote(prefix),
            quote(home),
            quote(&script),
            quote(executable)
        ))
    }
}

fn doctor(c: &Cli, p: &Paths, cfg: settings::DaemonConfig) -> Result {
    let mut issues: Vec<_> = cfg.issue.into_iter().collect();
    let bin = p.binary();
    let observed = if let Some(b) = &bin {
        let observed = daemon::observe(p)
            .map_err(|e| issues.push(format!("could not read the daemon status: {}", e.message)))
            .ok();
        for name in [p.server(), "paseo"] {
            let target = p.target(name);
            if target.as_ref() != Some(b) && !(name == "paseo" && target == Some(PathBuf::new())) {
                issues.push(format!(
                    "hexu-server launcher missing, broken or points outside this release: {}",
                    p.link(name).display()
                ))
            }
        }
        if let Some(ui) = p.managed_ui() {
            if !p.link("hexu-ui").exists() {
                issues.push(format!(
                    "desktop launcher missing or broken: {}",
                    p.link("hexu-ui").display()
                ))
            }
            if !cfg!(windows)
                && install::template(ui.parent().unwrap()).is_some()
                && !p.desktop().exists()
            {
                issues.push(format!(
                    "desktop menu entry missing: {}",
                    p.desktop().display()
                ))
            }
        }
        observed
    } else {
        // hexu-ui up to 1.1.17 looks for this exact text.
        issues.push("Paseo is not installed".into());
        None
    };
    if let Some(e) = ws::lock_error(&p.home) {
        issues.push(if e.kind == "parse" {
            format!("{}; if no daemon runs for this home, delete that file, then run hexu start", e.message)
        } else {
            e.message
        });
    }
    let d = observed.as_ref().map(basic);
    let j = observed.as_ref().unwrap_or(&Json::Null);
    let id = pid(j);
    let worker = j["workerPid"].as_u64().map(|n| n as u32);
    let exe = id.and_then(executable);
    let worker_exe = worker.and_then(executable);
    let endpoint = d
        .as_ref()
        .and_then(|j| j["listen"].as_str())
        .unwrap_or(&cfg.endpoint);
    let running = exe.as_deref().and_then(|v| release_of(p, v));
    let w = worker_exe.as_deref().and_then(|v| release_of(p, v));
    let active = p.current();
    if j.yes("desktopManaged") || exe.is_some() && running.is_none() {
        let running = exe
            .as_ref()
            .map_or("The running executable is unknown.".into(), |e| {
                format!("The daemon runs {}.", e.display())
            });
        let owner = if j.yes("desktopManaged") {
            "the desktop app that manages it"
        } else {
            "its current launcher or service"
        };
        issues.push(format!("The daemon belongs to another installation. {running} This hexu uses prefix {} and loads releases from {}. To restart when work can pause, stop the daemon with {owner}, then run hexu start for the same home. A reload only replaces the worker.",p.prefix.display(),p.opt.display()))
    } else if let Some(worker) = &w
        && w != active
    {
        issues.push(format!("daemon worker is running {worker}; run hexu restart to switch releases (or hexu reload for worker hot-reload)"))
    } else if let Some(r) = &running
        && running != active
        && w.is_none()
    {
        issues.push(format!(
            "daemon is running {r}; run hexu restart to switch releases"
        ))
    }
    let listener = listener(endpoint, id, worker);
    if listener == "occupied" {
        issues.push(
            if observed.is_some() {
                "the configured port is already in use"
            } else {
                "the configured port has a listener"
            }
            .into(),
        )
    }
    if listener == "unverified" {
        issues.push("could not confirm all listeners on the port belong to this daemon".into())
    }
    if j["connectedDaemon"] == "unreachable" {
        issues.push("the daemon endpoint is unreachable".into())
    }
    if id.is_some() && j["listen"].is_null() {
        issues.push("the daemon has not published a ready endpoint".into())
    }
    if cfg!(target_os = "linux")
        && id.is_some()
        && cfg.data["daemon"]["workspaceSandbox"]["mode"] == "cgroup"
        && d.as_ref()
            .is_some_and(|v| v["limits"]["workspaces_active"].is_null())
    {
        issues.push("workspace-sandbox is set to cgroup, but the running daemon has no delegated workspaces cgroup; run hexu restart".into())
    }
    let tag = bin.as_ref().and_then(|_| p.tag());
    if let Some(release) = bin.as_deref().and_then(Path::parent) {
        issues.extend(skills::outdated(release));
    }
    let mut findings: Vec<_> = issues.iter().map(|issue| Finding::of_issue(issue)).collect();
    findings.extend(checks::all(c, p, &cfg.data, j));
    // Older versions of hexu-ui show only `issues`.
    issues.extend(
        findings[issues.len()..]
            .iter()
            .filter(|f| f.severity != checks::INFO)
            .map(Finding::issue),
    );
    findings.sort_by_key(|f| match f.severity {
        checks::ERROR => 0,
        checks::WARNING => 1,
        _ => 2,
    });
    let checks = computer_use::checks();
    let mut msg = format!(
        "prefix: {}\nrelease: {}\nhome: {}\nconfigured endpoint: {}\ntarget endpoint: {endpoint}\nlistener ownership: {listener}\ndaemon executable: {}",
        p.prefix.display(),
        tag.as_deref().or(active.as_deref()).unwrap_or("none"),
        p.home.display(),
        cfg.endpoint,
        exe.as_ref()
            .map_or("unknown".into(), |e| e.display().to_string())
    );
    if let Some(worker) = &worker_exe {
        msg += &format!("\nworker executable: {}", worker.display())
    }
    if let Some(d) = &d {
        msg += &format!("\n{}", daemon::text(d))
    }
    let notice = if bin.is_none() {
        unmanaged(p)
    } else {
        warning(exe.as_deref())
    };
    if let Some(line) = notice {
        msg += "\n";
        msg += &line
    }
    let executable = env::current_exe().ok();
    let findings_json = findings
        .iter()
        .map(|finding| {
            let scoped = finding.fix.as_deref().zip(executable.as_deref())
                .and_then(|(fix, executable)| scoped_repair(fix, p, executable));
            msg += &format!("\n{}: {}", finding.severity, finding.message);
            if let Some(fix) = scoped.as_deref().or(finding.fix.as_deref()) {
                msg += &format!("\n  fix: {fix}");
            }
            finding.json(scoped.as_deref())
        })
        .collect::<Vec<_>>();
    msg += "\n";
    msg += &computer_use::text(&checks);
    c.emit(
        json!({
            "prefix": p.prefix,
            "tag": tag,
            "home": p.home,
            "endpoint": endpoint,
            "configured_endpoint": cfg.endpoint,
            "daemon": d,
            "executable": exe,
            "worker_executable": worker_exe,
            "listener": listener,
            "issues": issues,
            "findings": findings_json,
            "computer_use": checks,
        }),
        msg,
    )
}
fn unmanaged(p: &Paths) -> Option<String> {
    warning(executable(pid(&ws::lock(&p.home)?)?).as_deref())
}
fn logs(c: &Cli, path: &Path) -> Result {
    if !path.is_file() {
        return Err(
            error("not_found", format!("no daemon log at {}", path.display()))
                .hint("run hexu doctor to check the selected daemon home and log path"),
        );
    }
    let mut file = fs::File::open(path)?;
    let mut stat = file.metadata()?;
    let mut pos = stat.len();
    let mut buf = vec![0; 65536];
    let n = c
        .get("lines")
        .unwrap_or("100")
        .parse::<usize>()
        .unwrap_or(100);
    let mut breaks = 0;
    while pos > 0 && n > 0 && breaks <= n {
        let len = pos.min(65536) as usize;
        pos -= len as u64;
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut buf[..len])?;
        breaks += buf[..len].iter().filter(|&&b| b == 10).count()
    }
    file.seek(SeekFrom::Start(pos))?;
    let mut pending = vec![];
    file.read_to_end(&mut pending)?;
    let mut skip = pending.len();
    if skip > 0 && pending[skip - 1] == 10 && n > 0 {
        skip -= 1
    }
    let mut lines = n;
    while skip > 0 && lines > 0 {
        skip -= 1;
        if pending[skip] == 10 {
            lines -= 1;
            if lines == 0 {
                skip += 1
            }
        }
    }
    pending.drain(..skip);
    let emit = |text: &str| -> Result {
        if c.json {
            c.emit(json!({"path":path,"text":text}), "")
        } else {
            let mut out = io::stdout().lock();
            out.write_all(text.as_bytes())?;
            out.flush()?;
            Ok(())
        }
    };
    let follow = c.has("follow");
    let mut first = true;
    loop {
        let mut end = pending.len();
        if follow
            && let Err(e) = std::str::from_utf8(&pending)
            && e.error_len().is_none()
        {
            end = e.valid_up_to()
        }
        if first || end > 0 {
            emit(&String::from_utf8_lossy(&pending[..end]))?;
            pending.drain(..end);
            first = false
        }
        if !follow {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(250));
        if let Ok(next) = fs::metadata(path) {
            #[cfg(unix)]
            let changed = {
                use std::os::unix::fs::MetadataExt;
                stat.dev() != next.dev() || stat.ino() != next.ino()
            };
            #[cfg(windows)]
            let changed = stat.created().ok() != next.created().ok();
            if changed || next.len() < file.stream_position()? {
                if !pending.is_empty() {
                    emit(&String::from_utf8_lossy(&pending))?;
                    pending.clear()
                }
                file = fs::File::open(path)?;
                stat = next
            }
        }
        let count = file.read(&mut buf)?;
        pending.extend_from_slice(&buf[..count])
    }
}
pub fn run(c: &Cli, p: &Paths) -> Result {
    let cfg = settings::daemon(&p.home);
    if c.command == "logs" {
        if let Some(e) = cfg.issue {
            return Err(settings::daemon_config_error(e));
        }
        return logs(c, &cfg.log);
    }
    if c.command == "doctor" {
        return doctor(c, p, cfg);
    }
    let bin = p.binary();
    let path = bin
        .as_ref()
        .map(|_| p.release().unwrap_or_else(|| p.active()));
    let tag = path.as_ref().and_then(|_| p.tag());
    let version = path
        .as_ref()
        .and_then(|p| read(p.join("package.json")))
        .and_then(|s| serde_json::from_str::<Json>(&s).ok())
        .map(|v| v.s("version").trim().to_owned())
        .filter(|s| !s.is_empty());
    let d = if bin.is_some() {
        Some(detail(&daemon::observe(p)?, version.as_deref()))
    } else {
        None
    };
    let target = p.target(p.server()).filter(|p| !p.as_os_str().is_empty());
    let ui = updates::installed_ui(p);
    let service = service::status(|| d.as_ref().and_then(|daemon| daemon["running"].as_bool()));
    let link = p.link(p.server());
    let text = format_status(
        Style::detect(),
        p,
        &cfg,
        path.as_deref(),
        tag.as_deref(),
        version.as_deref(),
        target.as_deref(),
        ui.as_ref().map(|u| (u.path.as_path(), u.tag.as_deref())),
        &service,
        d.as_ref(),
    );
    c.emit(
        json!({
            "hexu_version": VERSION,
            "tag": tag,
            "version": version,
            "path": path,
            "link": link,
            "link_target": target,
            "hexu_ui": ui.as_ref().map(|u|&u.path),
            "hexu_ui_tag": ui.as_ref().and_then(|u|u.tag.as_ref()),
            "home": p.home,
            "configured_endpoint": cfg.endpoint,
            "service": service,
            "daemon": d,
        }),
        text,
    )?;
    if bin.is_none() {
        c.note("install it with: hexu install")
    } else if let Some(daemon) = d.as_ref() {
        if !daemon.yes("running") {
            c.note("start the daemon with: hexu start")
        } else if daemon.s("status") == "unresponsive" {
            c.note("diagnose the daemon with: hexu doctor")
        } else if is_stale_binary(p, daemon["supervisor"]["executable"].as_str()) {
            match tag.as_deref() {
                Some(t) => c.note(&format!("restart the daemon to apply {t}: hexu restart")),
                None => c.note("restart the daemon to apply the installed release: hexu restart"),
            }
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn test_paths() -> Paths {
        Paths {
            prefix: PathBuf::from("/opt"),
            opt: PathBuf::from("/opt/hexu"),
            bin: PathBuf::from("/usr/local/bin"),
            home: PathBuf::from("/home/tester/.paseo"),
        }
    }
    fn test_cfg() -> settings::DaemonConfig {
        settings::DaemonConfig {
            data: Json::Null,
            endpoint: "127.0.0.1:6767".into(),
            log: PathBuf::from("/home/tester/.paseo/daemon.log"),
            issue: None,
        }
    }
    #[test]
    fn health_urls() {
        assert_eq!(url("[::]:6767").unwrap(), "http://[::1]:6767/api/health");
        assert!(url("unix:///x").is_none());
        assert!(url("http://foo@host").is_none())
    }
    #[test]
    fn notice() {
        assert!(
            warning(Some(Path::new("/usr/bin/node")))
                .unwrap()
                .contains("Unavailable on Standard Paseo")
        );
        assert!(warning(Some(Path::new("/opt/hexu/bin/paseo"))).is_none())
    }
    #[test]
    fn clig_color_env() {
        assert!(Style::from_env(true, None, None, None, Some("xterm-256color")).color);
        assert!(!Style::from_env(false, None, None, None, Some("xterm-256color")).color);
        assert!(!Style::from_env(true, Some("1"), None, Some("1"), Some("xterm")).color);
        assert!(!Style::from_env(true, None, Some("0"), Some("1"), Some("xterm")).color);
        assert!(!Style::from_env(true, None, None, Some("1"), Some("dumb")).color);
        assert!(Style::from_env(false, None, None, Some("1"), Some("xterm")).color);
        assert!(!Style::from_env(false, None, None, Some("0"), Some("xterm")).color);
    }
    #[test]
    fn format_running_structured_plain() {
        let p = test_paths();
        let cfg = test_cfg();
        let d = json!({
            "running": true,
            "status": "healthy",
            "health_latency_ms": 1,
            "listen": "127.0.0.1:6767",
            "hostname": "speedy3.lan",
            "server_id": "srv_abc",
            "version": "0.23.2",
            "pid": 16357,
            "worker_pid": 1950397,
            "uptime_seconds": 3665,
            "providers_available": 2,
            "providers_total": 3,
            "relay_state": "connected",
            "rss_bytes": 1_800_000_000u64,
            "swap_bytes": 867_000_000u64,
            "cpu_seconds": 2668.0,
            "threads": 37,
            "open_fds": 162,
            "executable": "/opt/hexu/paseo-0.23.0-porffor-linux-x64/paseo-daemon",
            "owner_endpoint": "/run/user/1000/paseo/owner.sock",
            "log_path": "/home/tester/.paseo/daemon.log",
            "log_bytes": 4_194_304u64,
            "supervisor": {
                "pid": 16357,
                "uptime_seconds": 3665,
                "rss_bytes": 20_000_000u64,
                "cpu_seconds": 0.4,
                "threads": 4,
                "open_fds": 19,
                "executable": "/opt/hexu/paseo-0.23.0-porffor-linux-x64/paseo-daemon",
            },
            "worker": {
                "pid": 1950397,
                "uptime_seconds": 1200,
                "rss_bytes": 1_780_000_000u64,
                "swap_bytes": 867_000_000u64,
                "cpu_seconds": 2667.6,
                "threads": 33,
                "open_fds": 143,
                "executable": "/opt/hexu/paseo-0.23.2-porffor-linux-x64/paseo-worker",
            },
            "relay": {
                "enabled": true,
                "state": "connected",
                "endpoint": "relay.paseo.sh:443",
                "use_tls": true,
                "connected_clients": 2,
                "last_error": null,
            },
            "tailscale": {
                "state": "unavailable",
                "ip": null,
                "address": null,
            },
            "providers": [
                { "name": "claude", "available": true, "error": null },
                { "name": "codex", "available": true, "error": null },
                { "name": "grok", "available": false, "error": "missing key" },
            ],
        });
        let svc = json!({
            "unit": "paseo.service",
            "manager": "systemd",
            "enabled": "enabled",
            "active": "inactive",
            "path": "/home/tester/.config/systemd/user/paseo.service",
        });
        let ui = (
            Path::new("/opt/hexu/paseo-0.23.2/hexu-ui"),
            Some("hexu-ui-v1.1.14"),
        );
        let out = format_status(
            Style { color: false },
            &p,
            &cfg,
            Some(Path::new("/opt/hexu/paseo-0.23.2")),
            Some("v0.23.2-hexu-11"),
            Some("0.23.2"),
            Some(Path::new("/opt/hexu/current/hexu-server")),
            Some(ui),
            &svc,
            Some(&d),
        );
        assert!(out.starts_with("● hexu  healthy (1ms) · v0.23.2 · speedy3.lan (srv_abc)\n"));
        assert!(out.contains("Process ────"));
        assert!(out.contains("Supervisor  PID 16357 · up 1h 1m 5s"));
        assert!(out.contains("Worker      PID 1950397 · up 20m 0s"));
        assert!(out.contains("Total       "));
        assert!(out.contains("Network ────"));
        assert!(out.contains("Listen      127.0.0.1:6767 · healthy (1ms)"));
        assert!(out.contains("Owner IPC   /run/user/1000/paseo/owner.sock"));
        assert!(out.contains("Relay       connected · relay.paseo.sh:443 · TLS · 2 clients"));
        assert!(out.contains("Tailscale   unavailable"));
        assert!(out.contains("Providers (2/3 available) ────"));
        assert!(out.contains("Ready       claude, codex"));
        assert!(out.contains("Offline     grok (missing key)"));
        assert!(out.contains("System & Storage ────"));
        assert!(out.contains("Service     paseo.service (systemd · enabled · inactive)"));
        assert!(out.contains("Log         /home/tester/.paseo/daemon.log (4.0 MB)"));
        assert!(out.contains("Installation ────"));
        assert!(out.contains("Server      v0.23.2-hexu-11 · /opt/hexu/paseo-0.23.2"));
        let link = p.link("hexu-server");
        assert!(out.contains(&format!("Link        {} -> /opt/hexu/current/hexu-server", link.display())));
        assert!(out.contains("hexu-ui     hexu-ui-v1.1.14 · /opt/hexu/paseo-0.23.2/hexu-ui"));
        assert!(!out.contains("\x1b["));
    }
    #[test]
    fn format_stopped_and_color() {
        let p = test_paths();
        let cfg = test_cfg();
        let d = json!({ "running": false });
        let out = format_status(
            Style { color: true },
            &p,
            &cfg,
            Some(Path::new("/opt/hexu/paseo-0.23.2")),
            Some("v0.23.2-hexu-11"),
            Some("0.23.2"),
            None,
            None,
            &Json::Null,
            Some(&d),
        );
        assert!(out.contains("\x1b["));
        assert!(out.contains("stopped"));
        assert!(out.contains("Endpoint"));
        assert!(out.contains("missing"));
    }
    #[test]
    fn format_not_installed() {
        let p = test_paths();
        let cfg = test_cfg();
        let out = format_status(
            Style { color: false },
            &p,
            &cfg,
            None,
            None,
            None,
            None,
            None,
            &Json::Null,
            None,
        );
        assert!(out.starts_with("○ hexu  not installed\n"));
        assert!(out.contains("Server      not installed · /opt"));
    }
}
