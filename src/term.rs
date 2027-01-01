use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use ws::{Frame, Host, Session, now};
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
const STORE: &str = "hexu-term-state.json";
fn load(p: &Paths) -> Json {
    read(p.home.join(STORE))
        .and_then(|s| serde_json::from_str::<Json>(&s).ok())
        .filter(|j| j["terminals"].is_object())
        .unwrap_or_else(|| json!({"version":1,"terminals":{}}))
}
/// Records from before `serverId` was saved count only for the local daemon.
fn owns(host: &Host, meta: &Json) -> bool {
    match meta.s("serverId") {
        "" => host.local,
        id => id == host.server_id,
    }
}
/// The saved terminals of one host, by terminal ID.
fn saved(p: &Paths, host: &Host) -> Json {
    load(p)["terminals"]
        .as_object()
        .into_iter()
        .flat_map(|items| items.values())
        .filter(|m| owns(host, m))
        .map(|m| (m.s("id").to_owned(), m.clone()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}
/// Saves `entry` for a terminal of `host`, or removes its record if `entry` is null.
fn update(p: &Paths, host: &Host, id: &str, mut entry: Json) {
    if host.server_id.is_empty() && !host.local {
        return;
    }
    let mut save = || -> Result {
        let file = p.home.join(STORE);
        let _lock = Lock::acquire(&p.home.join(".hexu-term-state.lock"), &file)?;
        let mut store = load(p);
        if store["version"].as_u64().unwrap_or(1) > 1 {
            return Ok(());
        }
        store["version"] = json!(1);
        let items = store["terminals"].as_object_mut().unwrap();
        items.retain(|_, m| m.s("id") != id || !owns(host, m));
        if !entry.is_null() {
            if !host.server_id.is_empty() {
                entry["serverId"] = json!(host.server_id);
            }
            // Older releases look up local terminals by their plain ID.
            let key = if host.local {
                id.into()
            } else {
                format!("{}/{id}", host.server_id)
            };
            items.insert(key, entry.take());
        }
        if items.len() > 200 {
            let mut ordered = items.iter().collect::<Vec<_>>();
            ordered.sort_by(|(_, a), (_, b)| {
                (b["status"] == "running", b.s("createdAt"))
                    .cmp(&(a["status"] == "running", a.s("createdAt")))
            });
            let dropped = ordered
                .iter()
                .skip(200)
                .map(|(k, _)| (*k).clone())
                .collect::<Vec<_>>();
            for k in dropped {
                if let Some(j) = items.shift_remove(&k)
                    && let Some(f) = exit_path(p, &j)
                {
                    let _ = fs::remove_file(f);
                }
            }
        }
        files::save(&file, &store)
    };
    let _ = save();
}
fn exit_path(p: &Paths, meta: &Json) -> Option<PathBuf> {
    let path = PathBuf::from(meta["exitFile"].as_str()?);
    (path.parent() == Some(&p.home.join("hexu-term-exits"))
        && path.extension().is_some_and(|s| s == "exit"))
    .then_some(path)
}
fn exit_code(p: &Paths, meta: &Json, ms: u64) -> Option<i32> {
    if let Some(path) = exit_path(p, meta) {
        let until = Instant::now() + Duration::from_millis(ms);
        loop {
            if let Some(n) = files::tag(&path).and_then(|s| s.parse().ok()) {
                return Some(n);
            }
            if Instant::now() >= until {
                break;
            }
            thread::sleep(Duration::from_millis(15))
        }
    }
    meta["exitCode"].as_i64().map(|n| n as i32)
}
fn label<'a>(info: &'a Json, meta: &'a Json) -> Option<&'a str> {
    [meta.s("label"), info.s("title"), info.s("name")]
        .into_iter()
        .find(|s| !s.is_empty())
}
fn display(j: &Json) -> String {
    let id = j.s("id");
    if j.s("label").is_empty() {
        id.into()
    } else {
        format!("{id} ({})", j.s("label"))
    }
}
fn resolve_target<'a>(query: &str, rows: &'a [Json]) -> Result<Option<&'a Json>> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Ok(None);
    }
    if let Some(r) = rows.iter().find(|r| r.s("id") == query.trim()) {
        return Ok(Some(r));
    }
    for priority in 0..3 {
        let hits = rows
            .iter()
            .filter(|r| {
                let id = r.s("id").to_lowercase();
                if priority == 0 {
                    return id.strip_prefix("trm_").unwrap_or(&id).starts_with(&q)
                        || q.len() > 4 && id.starts_with(&q);
                }
                ["label", "title", "name"].iter().any(|k| {
                    let v = r.s(k).to_lowercase();
                    if priority == 1 {
                        v == q
                    } else {
                        v.contains(&q)
                    }
                })
            })
            .collect::<Vec<_>>();
        if hits.len() > 1 {
            return Err(error(
                "conflict",
                format!(
                    "terminal \"{query}\" matches multiple terminals: {}",
                    hits.iter()
                        .map(|j| display(j))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )
            .hint("specify a fuller terminal ID"));
        }
        if !hits.is_empty() {
            return Ok(Some(hits[0]));
        }
    }
    Ok(None)
}
fn attached(t: &Json, m: &Json) -> bool {
    t.yes("attached")
        || ["subscriberCount", "attachedClients"]
            .iter()
            .any(|k| t[*k].as_i64().unwrap_or(0) > 0)
        || m["attachedPid"]
            .as_u64()
            .is_some_and(|n| files::alive(n as u32))
}
fn orphan(t: &Json, m: &Json, active: Option<&Json>, status: &str) -> Option<&'static str> {
    if t.yes("isScript") || attached(t, m) {
        return None;
    }
    if t.yes("orphaned")
        || t["attached"] == false
        || t["subscriberCount"] == 0
        || t["attachedClients"] == 0
    {
        return Some("daemon_orphaned");
    }
    if m["attachedPid"].is_number() {
        return Some("dead_client");
    }
    if let Some(a) = active
        && !t.s("workspaceId").is_empty()
        && a["workspaces"].is_array()
        && !a
            .arr("workspaces")
            .iter()
            .any(|w| w["id"] == t["workspaceId"])
    {
        return Some("missing_workspace");
    }
    (!m.s("detachedAt").is_empty() || m.yes("createdByHexu") && matches!(status, "idle" | "exited"))
        .then_some("detached")
}
fn row(p: &Paths, t: &Json, m: &Json) -> Json {
    let exit = t["exitCode"]
        .as_i64()
        .or_else(|| exit_code(p, m, 0).map(i64::from));
    let status = if !t.s("status").is_empty() {
        t.s("status")
    } else if exit.is_some() {
        "exited"
    } else {
        match t["activity"].s("state") {
            s @ ("idle" | "attention") => s,
            _ => "running",
        }
    };
    json!({
        "id": t["id"],
        "label": label(t,m),
        "name": t.s("name"),
        "title": t["title"],
        "workspace_id": t["workspaceId"].as_str().or(m["workspaceId"].as_str()),
        "cwd": t.s("cwd"),
        "status": status,
        "exit_code": exit,
        "command": m["command"],
        "attached": attached(t,m),
        "orphaned": orphan(t,m,None,status).is_some(),
        "created_at": t["createdAt"].as_str().or(m["createdAt"].as_str()),
    })
}
pub fn table(headers: &[&str], rows: Vec<Vec<String>>) -> String {
    let mut lines = vec![headers.iter().map(|v| v.to_string()).collect::<Vec<_>>()];
    lines.extend(rows);
    let widths = (0..headers.len())
        .map(|i| lines.iter().map(|l| l[i].chars().count()).max().unwrap())
        .collect::<Vec<_>>();
    lines
        .iter()
        .map(|line| {
            line.iter()
                .enumerate()
                .map(|(i, v)| {
                    format!(
                        "{:width$}",
                        v,
                        width = if i + 1 == headers.len() { 0 } else { widths[i] }
                    )
                })
                .collect::<Vec<_>>()
                .join("  ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}
/// A table without headers.
pub fn columns(rows: Vec<Vec<String>>) -> String {
    let headers = vec![""; rows.first().map_or(0, Vec::len)];
    table(&headers, rows)
        .lines()
        .skip(1)
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}
fn list_text(rows: &[Json]) -> String {
    if rows.is_empty() {
        return "no active terminals".into();
    }
    table(
        &["ID", "LABEL", "STATUS", "EXIT", "CWD", "WORKSPACE"],
        rows.iter()
            .map(|j| {
                let col = |k: &str| {
                    j[k].as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("-")
                        .to_string()
                };
                vec![
                    col("id"),
                    col("label"),
                    col("status") + if j.yes("attached") { "*" } else { "" },
                    j["exit_code"]
                        .as_i64()
                        .map_or("-".into(), |v| v.to_string()),
                    col("cwd"),
                    col("workspace_id"),
                ]
            })
            .collect(),
    )
}
fn keys(words: &[String], literal: bool) -> String {
    if literal {
        return words.join(" ");
    }
    let mut out = String::new();
    let mut plain = false;
    for word in words {
        let token = match word.as_str() {
            "Enter" => "\r",
            "Tab" => "\t",
            "Escape" | "Esc" => "\x1b",
            "Space" => " ",
            "BSpace" => "\x7f",
            "Up" => "\x1b[A",
            "Down" => "\x1b[B",
            "Right" => "\x1b[C",
            "Left" => "\x1b[D",
            "C-c" => "\x03",
            "C-d" => "\x04",
            "C-z" => "\x1a",
            "C-l" => "\x0c",
            "C-a" => "\x01",
            "C-e" => "\x05",
            "C-u" => "\x15",
            "C-k" => "\x0b",
            _ => {
                if plain {
                    out.push(' ')
                }
                out += word;
                plain = true;
                continue;
            }
        };
        plain = false;
        out += token
    }
    out
}
fn wrapped(words: &[String], exit: &Path) -> Vec<String> {
    #[cfg(windows)]
    {
        let line = if words.len() == 1 {
            words[0].clone()
        } else {
            words
                .iter()
                .map(|w| {
                    if w.contains(|c: char| c.is_whitespace() || "\"&|<>^()".contains(c)) {
                        format!("\"{}\"", w.replace('"', "\"\""))
                    } else {
                        w.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        return vec![
            "cmd.exe".into(),
            "/v:on".into(),
            "/d".into(),
            "/s".into(),
            "/c".into(),
            format!(
                r#"({line}) & set "__hexu_rc=!ERRORLEVEL!" & (echo !__hexu_rc!>"{}") & exit /b !__hexu_rc!"#,
                exit.display()
            ),
        ];
    }
    #[cfg(unix)]
    {
        let shell = words.len() == 1
            && words[0]
                .contains(|c: char| c.is_whitespace() || ";&|<>()$\u{60}\"'\\*?[]{}~".contains(c))
            && !Path::new(&words[0]).exists();
        let run = if shell {
            r#"__hexu_cmd="$2"; /bin/sh -c "$__hexu_cmd""#
        } else {
            r#"shift; "$@""#
        };
        let script = format!(
            r#"__hexu_ef="$1"; {run}; __hexu_rc=$?; umask 077; printf "%d\n" "$__hexu_rc" > "$__hexu_ef.tmp" && mv -f "$__hexu_ef.tmp" "$__hexu_ef"; exit "$__hexu_rc""#
        );
        let mut args = vec![
            "/bin/sh".into(),
            "-c".into(),
            script,
            "hexu-term".into(),
            exit.display().to_string(),
        ];
        args.extend_from_slice(words);
        args
    }
}
fn create(c: &Cli, p: &Paths, s: &mut Session) -> Result {
    let dir = c.get("cwd").unwrap_or(".");
    let cwd = if s.remote {
        dir.into()
    } else {
        resolve(dir).display().to_string()
    };
    let workspace = if let Some(w) = c.get("workspace") {
        w.to_owned()
    } else {
        let j = s.request("open_project", json!({"cwd":cwd}))?;
        if !j.s("error").is_empty() {
            return Err(error(
                "daemon",
                format!("could not open workspace for {cwd}: {}", j.s("error")),
            ));
        }
        j["workspace"]["id"]
            .as_str()
            .ok_or_else(|| {
                error(
                    "daemon",
                    format!("daemon did not return a workspace for {cwd}"),
                )
                .hint("pass --workspace <id>")
            })?
            .to_owned()
    };
    let exit = if !s.remote && !c.words.is_empty() {
        let d = p.home.join("hexu-term-exits");
        files::mkdir(&d)?;
        Some(d.join(format!(
            "{}-{}.exit",
            chrono::Utc::now().timestamp_millis(),
            ws::nonce()
        )))
    } else {
        None
    };
    let mut body = json!({"cwd":cwd,"workspaceId":workspace});
    if c.has("label") {
        body["name"] = json!(c.arg("label"))
    }
    let cmd = exit
        .as_ref()
        .map_or_else(|| c.words.clone(), |e| wrapped(&c.words, e));
    if !cmd.is_empty() {
        body["command"] = json!(cmd[0]);
        if cmd.len() > 1 {
            body["args"] = json!(cmd[1..])
        }
    }
    let j = s.request("create_terminal", body)?;
    if !j.s("error").is_empty() {
        return Err(error(
            "daemon",
            format!("failed to start terminal: {}", j.s("error")),
        ));
    }
    let t = &j["terminal"];
    let id = t["id"]
        .as_str()
        .ok_or_else(|| error("daemon", "daemon did not create a terminal"))?;
    let name = t["name"].as_str().unwrap_or(c.arg("label"));
    let label = c.get("label").or_else(|| label(t, &Json::Null));
    let cwd = t["cwd"].as_str().unwrap_or(&cwd);
    let w = t["workspaceId"].as_str().unwrap_or(&workspace);
    let command = (!c.words.is_empty()).then(|| c.words.join(" "));
    if !s.remote {
        update(
            p,
            &s.host,
            id,
            json!({
                "id": id,
                "label": label,
                "workspaceId": w,
                "cwd": cwd,
                "command": command,
                "exitFile": exit,
                "status": "running",
                "exitCode": null,
                "createdAt": now(),
                "finishedAt": null,
                "attachedPid": null,
                "attachedAt": null,
                "detachedAt": null,
                "createdByHexu": true,
            }),
        )
    }
    c.emit(
        json!({
            "id": id,
            "label": label,
            "name": name,
            "workspace_id": w,
            "cwd": cwd,
            "command": command,
            "status": "running",
            "exit_code": null,
        }),
        label
            .filter(|l| *l != id)
            .map_or(id.into(), |l| format!("{id} ({l})")),
    )
}
fn wait(
    c: &Cli,
    p: &Paths,
    s: &mut Session,
    info: &Json,
    mut meta: Json,
    live: bool,
) -> Result<i32> {
    let id = info.s("id");
    let mut code = None;
    if live {
        let req = s.id("hexu");
        s.send(json!({
            "type": "subscribe_terminal_request",
            "requestId": req,
            "terminalId": id,
            "restore": {"mode":"live"},
        }))?;
        let mut sub = json!({"type":"subscribe_terminals_request","requestId":s.id("sub-terms")});
        if info["workspace_id"].is_string() {
            sub["workspaceId"] = info["workspace_id"].clone()
        }
        s.send(sub)?;
        let start = Instant::now();
        let timeout = c.arg("timeout").parse::<f64>().ok();
        loop {
            if INTERRUPTED.load(Ordering::Relaxed) {
                // The terminal keeps running, so nothing about it is recorded.
                c.note(format!("stopped waiting; {} is still running", display(info)));
                return Ok(130);
            }
            let mut delay = Duration::from_millis(100);
            if let Some(limit) = timeout {
                let left = limit - start.elapsed().as_secs_f64();
                if left <= 0. {
                    return Err(error(
                        "timeout",
                        format!("timed out waiting for {id} after {limit}s"),
                    ));
                }
                delay = Duration::from_secs_f64(left.min(0.1))
            }
            let j = match s.next(delay)? {
                Frame::Closed => {
                    return Err(error(
                        "daemon",
                        "daemon connection closed before terminal finished",
                    ));
                }
                Frame::Json(j) => j,
                _ => continue,
            };
            let r = &j["payload"];
            match j.s("type") {
                "terminal_stream_exit" if r["terminalId"] == id => {
                    if !r.s("error").is_empty() {
                        return Err(stream_failed(id, r.s("error"), "wait"));
                    }
                    code = r["exitCode"].as_i64().map(|n| n as i32);
                    break;
                }
                "terminals_changed" if !r.arr("terminals").iter().any(|t| t["id"] == id) => break,
                "subscribe_terminal_response"
                    if r["requestId"] == req && !r.s("error").is_empty() =>
                {
                    if r.s("error").to_lowercase().contains("not found") {
                        break;
                    }
                    return Err(error("daemon", r.s("error")));
                }
                _ => {}
            }
        }
    }
    let code = code.or_else(|| exit_code(p, &meta, if live { 250 } else { 150 }));
    if !meta.is_object() {
        meta = metadata(info)
    }
    let killed = meta["status"] == "killed";
    if !killed {
        meta["status"] = json!("exited");
    }
    meta["exitCode"] = json!(code);
    if live || meta["finishedAt"].is_null() {
        meta["finishedAt"] = json!(now())
    }
    update(p, &s.host, id, meta);
    let Some(code) = code else {
        // Reporting 0 here would tell scripts the command succeeded.
        return Err(error(
            "daemon",
            if killed {
                format!("{} was killed, so it has no exit code", display(info))
            } else {
                format!("{} ended, but its exit code is unknown", display(info))
            },
        )
        .hint("exit codes are recorded for commands that hexu term run starts on this host"));
    };
    c.emit(
        json!({"id":id,"label":info["label"],"status":"exited","exit_code":code}),
        format!("{} exited with code {code}", display(info)),
    )?;
    Ok(code)
}
/// The daemon stopped sending a terminal's output. Its process may still be running.
fn stream_failed(id: &str, cause: &str, action: &str) -> Error {
    error("daemon", format!("terminal stream failed for {id}: {cause}")).hint(format!(
        "the terminal may still be running; retry with: hexu term {action} {id}"
    ))
}
fn metadata(j: &Json) -> Json {
    json!({
        "id": j["id"],
        "label": j["label"],
        "workspaceId": j["workspace_id"],
        "cwd": j["cwd"],
        "command": null,
        "exitFile": null,
        "status": "running",
        "exitCode": null,
        "createdAt": j["created_at"].as_str().map(String::from).unwrap_or_else(now),
        "finishedAt": null,
        "attachedPid": null,
        "attachedAt": null,
        "detachedAt": null,
        "createdByHexu": false,
    })
}

fn snapshot(bytes: &[u8]) -> String {
    let state: Json = serde_json::from_slice(bytes).unwrap_or_default();
    let mut rows = vec![];
    for row in state.arr("scrollback").iter().chain(state.arr("grid")) {
        if let Some(cells) = row.as_array() {
            rows.push(
                cells
                    .iter()
                    .map(|j| j["char"].as_str().unwrap_or(" "))
                    .collect::<String>()
                    .trim_end()
                    .to_string(),
            )
        }
    }
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    if rows.is_empty() {
        String::new()
    } else {
        rows.join("\r\n") + "\r\n"
    }
}
fn size() -> Json {
    let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
    json!({"cols":cols,"rows":rows})
}
fn attach(c: &Cli, p: &Paths, s: &mut Session, j: &Json, mut meta: Json) -> Result<i32> {
    struct Raw(bool);
    impl Drop for Raw {
        fn drop(&mut self) {
            if self.0 {
                let _ = crossterm::terminal::disable_raw_mode();
            }
        }
    }
    let _raw = Raw(io::stdin().is_terminal() && crossterm::terminal::enable_raw_mode().is_ok());
    let id = j.s("id");
    let name = j["label"]
        .as_str()
        .filter(|l| *l != id)
        .map_or(id.into(), |l| format!("{l} ({id})"));
    if !meta.is_object() {
        meta = metadata(j)
    }
    meta["attachedPid"] = json!(process::id());
    meta["attachedAt"] = json!(now());
    meta["detachedAt"] = Json::Null;
    meta["status"] = json!("running");
    meta["exitCode"] = Json::Null;
    meta["finishedAt"] = Json::Null;
    update(p, &s.host, id, meta.clone());
    let (tx, rx) = std::sync::mpsc::sync_channel(64);
    thread::spawn(move || {
        let mut buf = [0; 8192];
        let mut stdin = io::stdin().lock();
        while let Ok(n) = stdin.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    // `None` is a detach; `Some` is an exit, with its code if the daemon sent one.
    let mut drive = || -> Result<Option<Option<i32>>> {
        let mut reconnect = false;
        c.note(format!("attached to {name} (detach with Ctrl-])"));
        loop {
            let mut last = size();
            let response=s.request("subscribe_terminal",json!({
                "terminalId": id,
                "restore": {"mode":if reconnect{"visible-snapshot"}else{"full-snapshot"},"size":last},
            }))?;
            if !response.s("error").is_empty() {
                return Err(error("daemon", response.s("error")));
            }
            let slot = response["slot"].as_u64().unwrap_or(0) as u8;
            let mut claim = true;
            loop {
                if INTERRUPTED.load(Ordering::Relaxed) {
                    return Ok(None);
                }
                let mut dimensions = size();
                if claim || dimensions != last {
                    last = dimensions.clone();
                    dimensions["intent"] = json!(if claim { "claim" } else { "update" });
                    claim = false;
                    s.binary(3, slot, dimensions.to_string().as_bytes())?
                }
                match rx.try_recv() {
                    Ok(b) => {
                        let end = b.iter().position(|v| *v == 29).unwrap_or(b.len());
                        if end > 0 {
                            s.binary(2, slot, &b[..end])?
                        }
                        if end < b.len() {
                            return Ok(None);
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(None),
                    _ => {}
                }
                match s.next(Duration::from_millis(15)) {
                    Ok(Frame::Json(m))
                        if m["type"] == "terminal_stream_exit"
                            && m["payload"]["terminalId"] == id =>
                    {
                        let cause = m["payload"].s("error");
                        if !cause.is_empty() {
                            return Err(stream_failed(id, cause, "attach"));
                        }
                        return Ok(Some(m["payload"]["exitCode"].as_i64().map(|n| n as i32)));
                    }
                    Ok(Frame::Binary(b)) if b.len() >= 2 && b[1] == slot => {
                        let mut out = io::stdout().lock();
                        match b[0] {
                            1 | 5 | 7 => out.write_all(&b[2..])?,
                            4 => out.write_all(snapshot(&b[2..]).as_bytes())?,
                            _ => {}
                        }
                        out.flush()?
                    }
                    Ok(Frame::Closed) | Err(_) => break,
                    _ => {}
                }
            }
            let until = Instant::now() + Duration::from_secs(15);
            loop {
                if Instant::now() >= until {
                    return Err(error(
                        "unavailable",
                        format!("lost connection to terminal {name} and could not reconnect"),
                    ));
                }
                if INTERRUPTED.load(Ordering::Relaxed) {
                    return Ok(None);
                }
                thread::sleep(Duration::from_millis(250));
                // Another host may have taken over the address.
                if let Ok(next) = Session::connect(c, p, false)
                    && next.host.server_id == s.host.server_id
                {
                    *s = next;
                    reconnect = true;
                    c.note(format!("\r\nreattached to {name}"));
                    break;
                }
            }
        }
    };
    let result = drive();
    meta["attachedPid"] = Json::Null;
    if let Ok(Some(code)) = result {
        let code = exit_code(p, &meta, 250).or(code);
        meta["exitCode"] = json!(code);
        meta["finishedAt"] = json!(now());
        meta["status"] = json!("exited");
        update(p, &s.host, id, meta);
        if code.is_none() {
            c.note(format!("\r\n{name} ended; its exit code is unknown"));
        }
        return Ok(code.unwrap_or(0));
    }
    meta["detachedAt"] = json!(now());
    update(p, &s.host, id, meta);
    result?;
    let _ = s.send(json!({"type":"unsubscribe_terminal_request","terminalId":id}));
    let _ = s.flush(500);
    c.note(format!("\r\ndetached from {name}"));
    Ok(0)
}
fn kill(s: &mut Session, id: &str) -> Result<bool> {
    s.request("kill_terminal", json!({"terminalId":id}))?["success"]
        .as_bool()
        .ok_or_else(|| {
            error(
                "daemon",
                format!("daemon did not confirm whether terminal {id} was killed"),
            )
            .hint("check terminal status with hexu term list")
        })
}
fn orphans(c: &Cli, p: &Paths, s: &mut Session, live: &[Json], store: &Json) -> Result {
    let active = s
        .request(
            "fetch_workspaces",
            json!({"includeBackground":true,"page":{"limit":200}}),
        )
        .ok();
    let dry = c.has("dry-run");
    let mut items = vec![];
    let mut count = 0;
    let mut lines = vec![];
    for t in live {
        let id = t.s("id");
        let m = &store[id];
        let j = row(p, t, m);
        let Some(reason) = orphan(t, m, active.as_ref(), j.s("status")) else {
            continue;
        };
        let killed = !dry && kill(s, id)?;
        if killed {
            count += 1;
            update(p, &s.host, id, Json::Null)
        }
        lines.push(format!(
            "{} {} [{reason}]",
            if dry {
                "would kill"
            } else if killed {
                "killed"
            } else {
                "failed to kill"
            },
            display(&j)
        ));
        items.push(json!({
            "id": id,
            "label": j["label"],
            "workspace_id": j["workspace_id"],
            "cwd": j["cwd"],
            "reason": reason,
            "killed": killed,
        }))
    }
    if items.is_empty() {
        lines.push("no orphaned terminals found".into())
    }
    c.emit(
        json!({"orphans":true,"dry_run":dry,"killed_count":count,"items":items}),
        lines.join("\n"),
    )
}
pub fn run(c: &Cli, p: &Paths) -> Result<i32> {
    let action = c.command.as_str();
    if action == "term kill" {
        if c.has("dry-run") && !c.has("orphans") {
            return Err(usage("--dry-run requires --orphans")
                .hint("preview orphaned terminals with hexu term kill --orphans --dry-run"));
        }
        if c.has("orphans") && c.has("target") {
            return Err(usage("cannot combine <target> with --orphans")
                .hint("use either: hexu term kill <target> or hexu term kill --orphans"));
        }
        if !c.has("orphans") && !c.has("target") {
            return Err(usage("missing <target> or --orphans")
                .hint("usage: hexu term kill <target> or hexu term kill --orphans"));
        }
    }
    if matches!(action, "term wait" | "term attach") {
        ctrlc::set_handler(|| INTERRUPTED.store(true, Ordering::Relaxed))
            .map_err(|e| error("io", e))?
    }
    let mut s = Session::connect(
        c,
        p,
        matches!(action, "term list" | "term wait" | "term capture"),
    )?;
    if action == "term run" {
        create(c, p, &mut s)?;
        return Ok(0);
    }
    let mut body = json!({});
    if let Some(workspace) = c.get("workspace") {
        body["workspaceId"] = json!(workspace)
    }
    let data = s.request("list_terminals", body)?;
    let live = data["terminals"].as_array().ok_or_else(|| {
        error("daemon", "daemon returned an invalid terminal list")
            .hint("run hexu doctor on the daemon host")
    })?;
    let store = &saved(p, &s.host);
    if c.has("orphans") {
        orphans(c, p, &mut s, live, store)?;
        return Ok(0);
    }
    let rows = live
        .iter()
        .filter(|t| t["id"].is_string())
        .map(|t| row(p, t, &store[t.s("id")]))
        .collect::<Vec<_>>();
    if action == "term list" {
        c.emit(json!({"items":rows}), list_text(&rows))?;
        return Ok(0);
    }
    let target = c.arg("target");
    let Some(j) = resolve_target(target, &rows)? else {
        if action == "term wait" {
            let old = store
                .as_object()
                .unwrap()
                .values()
                .cloned()
                .collect::<Vec<_>>();
            if let Some(m) = resolve_target(target, &old)? {
                return wait(c, p, &mut s, m, m.clone(), false);
            }
        }
        return Err(error(
            "not_found",
            format!(
                "no {}terminal matches \"{target}\"",
                if action == "term wait" { "" } else { "active " }
            ),
        )
        .hint("list terminals with: hexu term list"));
    };
    let id = j.s("id");
    let label = &j["label"];
    let mut meta = store[id].clone();
    match action {
        "term wait" => return wait(c, p, &mut s, j, meta, true),
        "term attach" => return attach(c, p, &mut s, j, meta),
        "term capture" => {
            let n = c.arg("lines").parse::<usize>().ok();
            let raw = c.has("raw");
            let mut lines = vec![];
            let mut total = 0;
            if n != Some(0) {
                let mut body = json!({"terminalId":id,"stripAnsi":!raw});
                if let Some(n) = n {
                    body["start"] = json!(-(n as i64))
                }
                let result = s.request("capture_terminal", body)?;
                let all = result.arr("lines");
                total = result["totalLines"].as_u64().unwrap_or(all.len() as u64);
                lines = all
                    .iter()
                    .skip(all.len().saturating_sub(n.unwrap_or(all.len())))
                    .map(|v| {
                        v.as_str()
                            .map(String::from)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .collect()
            }
            if c.json || !lines.is_empty() {
                c.emit(
                    json!({"id":id,"label":label,"lines":lines,"total_lines":total,"raw":raw}),
                    lines.join("\n"),
                )?
            }
        }
        "term send" => {
            let data = keys(&c.words, c.has("literal"));
            s.send(json!({
                "type": "terminal_input",
                "terminalId": id,
                "message": {"type":"input","data":data},
            }))?;
            s.flush(3000)
                .map_err(|e| e.hint("check the terminal with hexu term list before retrying"))?;
            c.emit(
                json!({"id":id,"label":label,"bytes_sent":data.len()}),
                format!("sent {} bytes to {}", data.len(), display(j)),
            )?
        }
        "term kill" => {
            if !kill(&mut s, id)? {
                return Err(error("daemon", format!("failed to kill terminal {id}")));
            }
            if meta.is_object() {
                meta["status"] = json!("killed");
                meta["attachedPid"] = Json::Null;
                meta["finishedAt"] = json!(now());
                update(p, &s.host, id, meta)
            }
            c.emit(
                json!({"id":id,"label":label,"killed":true}),
                format!("killed {}", display(j)),
            )?
        }
        _ => unreachable!(),
    }
    Ok(0)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn host(server_id: &str, local: bool) -> Host {
        Host {
            server_id: server_id.into(),
            local,
        }
    }
    fn paths(root: &Path) -> Paths {
        Paths {
            prefix: root.into(),
            opt: root.join("opt"),
            bin: root.join("bin"),
            home: root.into(),
        }
    }
    #[test]
    fn hosts_sharing_a_terminal_id_keep_separate_records() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let (here, a, b) = (host("here", true), host("a", false), host("b", false));
        files::save(
            &p.home.join(STORE),
            &json!({"version":1,"terminals":{"t":{"id":"t","label":"build","exitCode":0}}}),
        )
        .unwrap();
        assert_eq!(saved(&p, &here)["t"]["exitCode"], 0);
        assert_eq!(saved(&p, &a), json!({}));

        update(&p, &a, "t", json!({"id":"t","label":"build","exitCode":1}));
        assert_eq!(saved(&p, &here)["t"]["exitCode"], 0);
        assert_eq!(saved(&p, &a)["t"]["exitCode"], 1);
        assert_eq!(saved(&p, &b), json!({}));

        update(&p, &here, "t", json!({"id":"t","label":"build","exitCode":2}));
        let store = load(&p);
        assert_eq!(store["terminals"].as_object().unwrap().len(), 2);
        assert_eq!(store["terminals"]["t"]["serverId"], "here");
        assert_eq!(store["terminals"]["a/t"]["serverId"], "a");

        update(&p, &a, "t", Json::Null);
        assert_eq!(saved(&p, &a), json!({}));
        assert_eq!(saved(&p, &here)["t"]["exitCode"], 2);
    }
    #[test]
    fn a_remote_host_without_an_identity_has_no_records() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        update(&p, &host("", false), "t", json!({"id":"t"}));
        assert!(!p.home.join(STORE).exists());
        update(&p, &host("", true), "t", json!({"id":"t"}));
        assert_eq!(saved(&p, &host("", false)), json!({}));
        assert_eq!(saved(&p, &host("", true))["t"]["id"], "t");
    }
    #[test]
    fn pruning_drops_the_oldest_record_of_any_host() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let mut items = serde_json::Map::new();
        for i in 0..199 {
            let id = format!("t{i}");
            items.insert(id.clone(), json!({"id":id,"createdAt":"2"}));
        }
        items.insert("a/t0".into(), json!({"id":"t0","serverId":"a","createdAt":"1"}));
        files::save(&p.home.join(STORE), &json!({"version":1,"terminals":items})).unwrap();
        update(&p, &host("here", true), "new", json!({"id":"new","createdAt":"3"}));
        let store = load(&p);
        let items = store["terminals"].as_object().unwrap();
        assert_eq!(items.len(), 200);
        assert!(items.contains_key("t0") && items.contains_key("new"));
        assert!(!items.contains_key("a/t0"));
    }
    #[test]
    fn tokens() {
        let a = ["hello", "world", "Enter", "C-c", "Esc"].map(String::from);
        assert_eq!(keys(&a, false), "hello world\r\x03\x1b");
        assert_eq!(keys(&a, true), "hello world Enter C-c Esc")
    }
    #[test]
    fn targets() {
        let rows = [
            json!({"id":"trm_123","label":"build"}),
            json!({"id":"trm_124","label":"test"}),
        ];
        assert!(resolve_target("12", &rows).is_err());
        assert_eq!(resolve_target("123", &rows).unwrap(), Some(&rows[0]));
        assert_eq!(resolve_target("tes", &rows).unwrap(), Some(&rows[1]))
    }
    #[test]
    fn orphan_guard() {
        for t in [
            json!({"isScript":true}),
            json!({"attached":true}),
            json!({"subscriberCount":1}),
        ] {
            assert!(orphan(&t, &json!({"detachedAt":"a"}), None, "idle").is_none())
        }
    }
    #[test]
    fn render() {
        assert_eq!(
            snapshot(br#"{"grid":[[{"char":"x"},{"char":" "}],[]]}"#),
            "x\r\n"
        )
    }
}
