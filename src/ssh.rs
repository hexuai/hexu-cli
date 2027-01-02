use super::*;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
struct Block {
    patterns: Vec<String>,
    source: PathBuf,
    values: Json,
}
fn tokens(line: &str) -> Vec<String> {
    let mut words = vec![];
    let mut current = String::new();
    let mut quote = None;
    for ch in line.chars() {
        if let Some(q) = quote {
            if q == ch {
                quote = None
            } else {
                current.push(ch)
            }
            continue;
        }
        if ch == '#' {
            break;
        }
        if matches!(ch, '\'' | '"') {
            quote = Some(ch);
            continue;
        }
        if ch.is_whitespace()
            || ch == '=' && words.len() < 2 && current.is_empty()
            || ch == '=' && words.is_empty()
        {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current))
            }
        } else {
            current.push(ch)
        }
    }
    if !current.is_empty() {
        words.push(current)
    }
    words
}
fn glob(pattern: &str, value: &str) -> bool {
    glob_match(pattern, value, true, true)
}
fn include(p: &str) -> Vec<PathBuf> {
    let path = home().join(".ssh").join(expand(p));
    let mut paths = vec![PathBuf::new()];
    for part in path.components() {
        let s = part.as_os_str().to_string_lossy();
        if s.contains(['*', '?']) {
            paths = paths
                .iter()
                .flat_map(files::list)
                .filter(|p| glob(&s, &p.file_name().unwrap().to_string_lossy()))
                .collect()
        } else {
            for p in &mut paths {
                p.push(part)
            }
        }
    }
    paths
}
fn collect(path: &Path, seen: &mut HashSet<PathBuf>, blocks: &mut Vec<Block>) {
    let path = resolve(path);
    if !seen.insert(path.clone()) {
        return;
    }
    let Some(text) = read(&path) else { return };
    let mut block: Option<usize> = None;
    for line in text.lines() {
        let words = tokens(line);
        if words.len() < 2 {
            continue;
        }
        let values = &words[1..];
        let v = values.join(" ");
        let key = match words[0].to_lowercase().as_str() {
            "include" => {
                for pattern in values {
                    for inc in include(pattern) {
                        collect(&inc, seen, blocks)
                    }
                }
                continue;
            }
            "match" => {
                block = None;
                continue;
            }
            "host" => {
                block = Some(blocks.len());
                blocks.push(Block {
                    patterns: values.into(),
                    source: path.clone(),
                    values: json!({}),
                });
                continue;
            }
            "hostname" => "hostname",
            "user" => "user",
            "port" => "port",
            "identityfile" => "identity_file",
            "proxyjump" => "proxy_jump",
            _ => continue,
        };
        if let Some(i) = block
            && blocks[i].values[key].is_null()
        {
            if key == "port" {
                if let Ok(n @ 1..) = v.parse::<u16>() {
                    blocks[i].values[key] = json!(n)
                }
            } else {
                blocks[i].values[key] = json!(v)
            }
        }
    }
}
fn parse(path: &Path) -> Vec<Json> {
    let mut blocks = vec![];
    collect(path, &mut HashSet::new(), &mut blocks);
    let mut hosts = vec![];
    let mut seen = HashSet::new();
    for b in &blocks {
        for a in &b.patterns {
            if a.starts_with('!') || a.contains(['*', '?']) || !seen.insert(a) {
                continue;
            }
            let mut row = json!({
                "alias": a,
                "hostname": null,
                "user": null,
                "port": null,
                "identity_file": null,
                "proxy_jump": null,
                "source": b.source,
            });
            for item in &blocks {
                if item
                    .patterns
                    .iter()
                    .any(|s| s.strip_prefix('!').is_some_and(|p| glob(p, a)))
                    || !item
                        .patterns
                        .iter()
                        .any(|s| !s.starts_with('!') && glob(s, a))
                {
                    continue;
                }
                for (k, v) in item.values.as_object().unwrap() {
                    if row[k].is_null() {
                        row[k] = v.clone()
                    }
                }
            }
            hosts.push(row)
        }
    }
    hosts
}
fn list(hosts: &[Json], path: &Path) -> String {
    if !path.exists() {
        return format!("no SSH config at {}", path.display());
    }
    if hosts.is_empty() {
        return format!("no Host aliases without wildcards in {}", path.display());
    }
    let rows = hosts
        .iter()
        .map(|h| {
            let alias = h.s("alias");
            let mut target = h["hostname"].as_str().unwrap_or(alias).to_string();
            if let Some(user) = h["user"].as_str() {
                target = format!("{user}@{target}")
            }
            if h["port"].is_number() {
                target += &format!(":{}", h["port"])
            }
            let mut extra = vec![];
            for (k, t) in [("proxy_jump", "via"), ("identity_file", "key")] {
                if let Some(v) = h[k].as_str() {
                    extra.push(format!("{t} {v}"))
                }
            }
            vec![alias.to_owned(), target, extra.join(", ")]
        })
        .collect();
    term::columns(rows)
}
fn register(path: &Path, host: &str, port: u16, server: &str) -> Result<bool> {
    let _lock = Lock::acquire(&path.with_extension("json.lock"), path)?;
    let bad = |detail: &str| {
        error("parse", format!("{}: {detail}", path.display()))
            .hint("repair hosts.json or restore it from a backup, then retry hexu ssh")
    };
    let mut rows: Vec<Json> = match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|_| bad("expected a JSON array of hosts"))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(bad(&format!("could not read host registrations: {e}"))),
    };
    if !rows.iter().all(Json::is_object) {
        return Err(bad("expected each host registration to be a JSON object"));
    }
    let entry = json!({
        "serverId": server,
        "label": format!("{host} (SSH)"),
        "status": "connected",
        "targetDescription": format!("127.0.0.1:{port}"),
        "sshHost": host,
    });
    if let Some(row) = rows.iter_mut().find(|j| {
        ["serverId", "targetDescription", "sshHost"]
            .iter()
            .any(|k| j[*k] == entry[*k])
    }) {
        if entry.as_object().unwrap().iter().all(|(k, v)| &row[k] == v) {
            return Ok(false);
        }
        row.as_object_mut()
            .unwrap()
            .extend(entry.as_object().unwrap().clone());
    } else {
        rows.push(entry)
    }
    files::save(path, &json!(rows))?;
    Ok(true)
}
fn default_port(host: &str) -> u16 {
    let hash = Sha256::digest(host);
    16767 + u16::from_be_bytes([hash[0], hash[1]]) % 1000
}
fn probe(s: &str) -> HashMap<String, String> {
    s.lines()
        .filter_map(|l| l.trim_end().split_once('='))
        .map(|(k, v)| (k.into(), v.into()))
        .collect()
}
/// What to do about a failure that `ssh` reported.
fn ssh_hint(detail: &str, action: &str, host: &str, local: u16) -> Option<String> {
    let says = |text| detail.contains(text);
    if action == "port forward" && (says("Address already in use") || says("cannot listen to port")) {
        Some(format!("local port {local} is taken; pass a free one with --port"))
    } else if says("Host key verification failed") || says("Permission denied (") {
        Some(format!(
            "check that ssh {host} connects, answering any prompt, then retry"
        ))
    } else if says("Could not resolve hostname") {
        Some("check the host name; hexu ssh --list shows the aliases in your SSH config".into())
    } else {
        None
    }
}
fn open_ui(ui: Option<updates::Ui>, url: &str) -> Result {
    let ui = ui.ok_or_else(|| {
        error(
            "not_found",
            "SSH tunnel is ready, but hexu-ui is not installed",
        )
        .hint("install the desktop client with hexu update --only hexu-ui")
    })?;
    let exe = if cfg!(target_os = "macos") {
        ui.path.join("Contents/MacOS/hexu-ui")
    } else {
        ui.path
    };
    let mut command = Command::new(&exe);
    command
        .args(["--url", url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    daemon::detach_background_console(&mut command);
    command
        .spawn()
        .map_err(|e| {
            error(
                "io",
                format!(
                    "SSH tunnel is ready, but could not launch {}: {e}",
                    exe.display()
                ),
            )
            .hint("run hexu doctor to check the desktop client")
        })?;
    Ok(())
}
pub fn run(c: &Cli, p: &Paths) -> Result {
    let config = c
        .get("config")
        .map(String::from)
        .or_else(|| var("HEXU_SSH_CONFIG"));
    let path = config
        .as_deref()
        .map(|path| resolve(expand(path)))
        .unwrap_or_else(|| home().join(".ssh/config"));
    let hosts = parse(&path);
    if c.has("list") {
        if c.has("host") {
            return Err(usage("cannot combine <host> with --list"));
        }
        return c.emit(
            json!({"config_path":path,"exists":path.exists(),"hosts":hosts}),
            list(&hosts, &path),
        );
    }
    let host = c.arg("host").trim();
    if host.is_empty() {
        return Err(usage("missing <host>").hint("usage: hexu ssh <host> [options] or hexu ssh --list"));
    }
    if host.starts_with('-') || host.contains(|v: char| v.is_control() || v.is_whitespace()) {
        return Err(usage(format!(
            "invalid SSH host \"{host}\": {}",
            if host.starts_with('-') {
                "must not start with \"-\""
            } else {
                "contains whitespace or control characters"
            }
        )));
    }
    let port = |k: &str| {
        c.get(k)
            .map(|v| {
                v.parse::<u16>()
                    .ok()
                    .filter(|&p| p > 0)
                    .ok_or_else(|| usage(format!("--{k} must be an integer between 1 and 65535")))
            })
            .transpose()
    };
    let local = port("port")?.unwrap_or_else(|| default_port(host));
    let remote = port("remote-port")?;
    let interactive = !c.json && io::stdout().is_terminal();
    let ssh = |args: &[&str], action: &str, timeout: u64| -> Result<String> {
        let mut cmd = Command::new("ssh");
        cmd.args([
            "-o",
            "ConnectTimeout=15",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
        ]);
        if !interactive {
            cmd.args(["-o", "BatchMode=yes"]);
        }
        if config.is_some() {
            cmd.arg("-F").arg(&path);
        }
        cmd.args(args);
        // The background tunnel can retain inherited pipes after ssh -f exits.
        let output = if args.first() == Some(&"-f") {
            files::background(&mut cmd, timeout)
        } else {
            files::run(&mut cmd, timeout)
        };
        let o = output.map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                error("not_found", "ssh executable not found on PATH")
                    .hint("install an OpenSSH client and try again")
            } else {
                error("unavailable", format!("ssh {action} on {host} failed: {e}"))
            }
        })?;
        if !o.status.success() {
            let detail = String::from_utf8_lossy(if o.stderr.is_empty() {
                &o.stdout
            } else {
                &o.stderr
            });
            let failed = error(
                "unavailable",
                format!("ssh {action} on {host} failed: {}", detail.trim()),
            );
            return Err(match ssh_hint(&detail, action, host, local) {
                Some(hint) => failed.hint(hint),
                None => failed,
            });
        }
        Ok(String::from_utf8_lossy(&o.stdout).into())
    };
    c.note(format!("checking hexu-server on {host}..."));
    let check =
        |action| ssh(&["--", host, include_str!("ssh/probe.sh")], action, 30).map(|s| probe(&s));
    let mut fields = check("probe")?;
    let running = |f: &HashMap<String, String>| f.get("RUNNING").is_some_and(|s| s == "1");
    let bootstrap = !running(&fields);
    if bootstrap {
        let bin = fields.get("PASEO_BIN").filter(|s| !s.is_empty());
        if !c.has("bootstrap") {
            return Err(if let Some(bin) = bin {
                error(
                    "daemon",
                    format!("hexu-server is installed on {host} ({bin}) but not running"),
                )
                .hint(format!("start it remotely with: hexu ssh {host} --bootstrap"))
            } else {
                error("not_found", format!("hexu-server is not installed on {host}")).hint(format!(
                    "install and start it via SSH with: hexu ssh {host} --bootstrap"
                ))
            });
        }
        if bin.is_none() {
            c.note(format!("installing hexu on {host}..."));
            ssh(
                &["--", host, include_str!("ssh/install.sh")],
                "bootstrap install",
                180,
            )?;
        }
        c.note(format!("starting hexu-server on {host}..."));
        ssh(
            &["--", host, include_str!("ssh/start.sh")],
            "bootstrap start",
            60,
        )?;
        fields = check("re-probe")?;
        if !running(&fields) {
            return Err(
                error("daemon", format!("hexu-server failed to start on {host}"))
                    .hint(format!("check remote daemon logs with: ssh {host} hexu logs")),
            );
        }
    }
    let remote = remote
        .or_else(|| fields.get("PORT")?.parse().ok().filter(|p| *p > 0))
        .unwrap_or(6767);
    let health = fields
        .get("HEALTH")
        .and_then(|s| serde_json::from_str::<Json>(s).ok())
        .unwrap_or_default();
    let id = health["serverId"].as_str().filter(|v| !v.is_empty());
    let server = id.map_or_else(|| format!("ssh:{host}"), String::from);
    let reused = ureq::get(format!("http://127.0.0.1:{local}/api/health"))
        .config()
        .proxy(None)
        .timeout_global(Some(Duration::from_millis(1500)))
        .build()
        .call()
        .is_ok_and(|mut r| {
            let j: Json = serde_json::from_reader(r.body_mut().as_reader()).unwrap_or_default();
            id.is_none() || j.s("serverId").is_empty() || id == Some(j.s("serverId"))
        });
    if !reused {
        c.note(format!(
            "forwarding 127.0.0.1:{local} -> {host}:127.0.0.1:{remote}..."
        ));
        ssh(
            &[
                "-f",
                "-N",
                "-o",
                "ExitOnForwardFailure=yes",
                "-L",
                &format!("127.0.0.1:{local}:127.0.0.1:{remote}"),
                "--",
                host,
            ],
            "port forward",
            30,
        )?;
    }
    let url = format!("ws://127.0.0.1:{local}/ws");
    let file = p.home.join("hosts.json");
    let changed = register(&file, host, local, &server)?;
    let opened = if !c.has("no-open") && interactive {
        match open_ui(updates::installed_ui(p), &url) {
            Ok(()) => true,
            Err(e) => {
                warn(e.message);
                if let Some(hint) = e.hint {
                    warn(hint);
                }
                false
            }
        }
    } else {
        false
    };
    let alias = hosts
        .iter()
        .find(|j| j["alias"] == host)
        .unwrap_or(&Json::Null);
    let resolved = alias["hostname"]
        .as_str()
        .or(health["hostname"].as_str())
        .or_else(|| fields.get("HOSTNAME").map(String::as_str))
        .filter(|v| !v.is_empty());
    let mut msg = format!(
        "host: {host}{}\ntunnel: 127.0.0.1:{local} -> remote 127.0.0.1:{remote} ({})\nendpoint: {url}\nregistered: {}",
        resolved
            .filter(|h| *h != host)
            .map_or(String::new(), |s| format!(" ({s})")),
        if reused { "reused" } else { "active" },
        file.display()
    );
    if bootstrap {
        msg += "\nbootstrap: installed/started hexu-server on remote host"
    }
    if opened {
        msg += "\nhexu-ui: opened"
    } else {
        msg += &format!("\nconnect: hexu-ui --url {url}")
    }
    c.emit(
        json!({
            "host": host,
            "config_alias": !alias.is_null(),
            "resolved_hostname": resolved,
            "user": alias["user"],
            "ssh_port": alias["port"],
            "proxy_jump": alias["proxy_jump"],
            "remote_installed": true,
            "remote_running": true,
            "bootstrapped": bootstrap,
            "tunnel_reused": reused,
            "local_port": local,
            "remote_port": remote,
            "ws_url": url,
            "server_id": server,
            "hosts_file": file,
            "opened_hexu_ui": opened,
            "changed": bootstrap||!reused||changed,
        }),
        msg,
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stanzas() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config");
        private(&path,"Host * !bad\n User first\nHost good bad\n User second\n IdentityFile \"key name\"\nMatch all\n Port 77").unwrap();
        let v = parse(&path);
        assert_eq!(v[0]["user"], "first");
        assert_eq!(v[1]["user"], "second");
        assert_eq!(v[1]["identity_file"], "key name");
        assert!(v[1]["port"].is_null())
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn ssh_ui_launch_errors_offer_a_recovery_command() {
    let tmp = tempfile::tempdir().unwrap();
    let p = Paths {
        prefix: tmp.path().into(),
        opt: tmp.path().join("opt"),
        bin: tmp.path().join("bin"),
        home: tmp.path().join("home"),
    };
    let url = "ws://127.0.0.1:19932/ws";
    let missing = open_ui(None, url).unwrap_err();
    assert_eq!(missing.kind, "not_found");
    assert!(missing.hint.unwrap().contains("hexu update --only hexu-ui"));

    let invalid = p.opt.join("hexu-ui/hexu-ui");
    files::mkdir(invalid.parent().unwrap()).unwrap();
    fs::write(&invalid, "invalid executable").unwrap();
    let broken = open_ui(updates::installed_ui(&p), url).unwrap_err();
    assert_eq!(broken.kind, "io");
    assert!(broken.message.contains(&invalid.display().to_string()));
    assert!(broken.hint.unwrap().contains("hexu doctor"));
}
