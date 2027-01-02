use super::*;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;
pub fn pid(reply: &Json) -> Option<u32> {
    reply["pid"]
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v > 0)
}
pub fn basic(reply: &Json) -> Json {
    let id = pid(reply);
    #[cfg(target_os = "linux")]
    let limits = id.map(linux::limits);
    #[cfg(not(target_os = "linux"))]
    let limits = Json::Null;
    json!({
        "running": id.is_some(),
        "pid": id,
        "listen": id.and_then(|_|reply["listen"].as_str()),
        "limits": limits,
    })
}
fn gib(n: u64) -> String {
    if n == 0 {
        "0".into()
    } else if n >= 1 << 30 {
        format!("{:.1}G", n as f64 / 1073741824.)
    } else {
        format!("{}M", (n as f64 / 1048576.).round())
    }
}
pub fn limits_text(l: &Json) -> String {
    let n = |s: &str| l[s].as_u64();
    let mut parts = vec![];
    let mut lines = vec![];
    if let Some(max) = n("memory_bytes") {
        parts.push(format!(
            "memory {} of {}",
            gib(n("memory_used_bytes").unwrap_or(0)),
            gib(max)
        ))
    } else if let Some(used) = n("memory_used_bytes") {
        parts.push(format!("memory {} (unlimited)", gib(used)))
    }
    if let Some(v) = n("swap_bytes") {
        parts.push(format!("swap {}", gib(v)))
    }
    if let Some(v) = l["cpu_cores"].as_f64() {
        parts.push(format!("{v} cores"))
    }
    if let Some(v) = n("tasks") {
        parts.push(format!("{v} tasks"))
    }
    if let Some(v) = n("workspaces_active").filter(|n| *n > 0) {
        parts.push(format!(
            "{v} workspace{}{}",
            if v == 1 { "" } else { "s" },
            n("workspaces_memory_bytes").map_or(String::new(), |m| format!(" ({})", gib(m)))
        ))
    }
    if let Some(v) = n("process_memory_bytes") {
        lines.push(format!("memory {} for each process", gib(v)))
    }
    if !parts.is_empty() {
        lines.push(format!(
            "{} ({})",
            parts.join(", "),
            l["group"].as_str().unwrap_or("null")
        ))
    }
    if lines.is_empty() {
        "none".into()
    } else {
        lines.join("; ")
    }
}
pub fn text(d: &Json) -> String {
    let Some(id) = pid(d) else {
        return "daemon: not running".into();
    };
    let mut msg = format!(
        "daemon: PID {id}, {}",
        d["listen"]
            .as_str()
            .map_or("not ready".into(), |s| format!("listening on {s}"))
    );
    if d["limits"].is_object() {
        msg += &format!("\nlimits: {}", limits_text(&d["limits"]))
    }
    msg
}
fn sandbox(p: &Paths) -> Result<Vec<String>> {
    let saved = settings::saved()?;
    let cfg = settings::daemon(&p.home);
    if let Some(e) = cfg.issue {
        return Err(settings::daemon_config_error(e));
    }
    let mode = cfg.data["daemon"]["workspaceSandbox"].s("mode");
    let wanted = settings::value(&saved, "sandbox");
    let need = match mode {
        "cgroup" | "systemd" if !cfg!(target_os = "linux") => Some("Linux"),
        "job" if !cfg!(windows) => Some("Windows"),
        "process-group" if cfg!(windows) => Some("Linux or macOS"),
        _ => None,
    };
    if let Some(os) = need {
        return Err(error(
            "unsupported",
            format!("workspace-sandbox={mode} needs {os}"),
        )
        .hint("run: hexu config set workspace-sandbox auto"));
    }
    if mode == "cgroup" && wanted == "none" && var("PASEO_WORKSPACE_CGROUP_ROOT").is_none() {
        return Err(error(
            "unsupported",
            "sandbox=none does not delegate a workspace cgroup",
        )
        .hint("set sandbox to auto, systemd, or cgroup"));
    }
    #[cfg(target_os = "linux")]
    {
        linux::sandbox(p, &saved, mode == "cgroup")
    }
    #[cfg(not(target_os = "linux"))]
    {
        for (k, v) in saved.as_object().unwrap() {
            if (k.ends_with("-mount") && v != "none") || (k == shadows::KEY && v != &json!([])) {
                return Err(error("unsupported", format!("{k} needs Linux")));
            }
        }
        if !matches!(wanted, "auto" | "none") {
            return Err(
                error("unsupported", format!("sandbox {wanted} needs Linux"))
                    .hint("run: hexu config unset sandbox"),
            );
        }
        if wanted != "none" {
            warn("limits need Linux, so the daemon starts without them")
        }
        Ok(vec![])
    }
}
/// Keeps Windows background daemon invocations detached from the calling console
/// without creating a visible console window (`CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`).
#[cfg(any(windows, test))]
pub(crate) const WINDOWS_DETACHED_BACKGROUND_FLAGS: u32 = 0x0800_0000 | 0x0000_0200;

pub(crate) fn detach_background_console(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(WINDOWS_DETACHED_BACKGROUND_FLAGS);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

fn cmd(p: &Paths, bin: &Path, prefix: &[String], args: &[&str]) -> Command {
    let mut cmd = if let Some((exe, rest)) = prefix.split_first() {
        let mut c = Command::new(exe);
        c.args(rest).arg(bin);
        c
    } else {
        Command::new(bin)
    };
    cmd.arg("daemon")
        .args(args)
        .arg("--home")
        .arg(&p.home)
        .arg("--json");
    detach_background_console(&mut cmd);
    #[cfg(windows)]
    if args[0] == "start" {
        windows::agent_env(&mut cmd)
    }
    cmd
}
fn invoke(p: &Paths, bin: &Path, prefix: &[String], args: &[&str]) -> Result<Json> {
    let failed = |message: String| {
        error("daemon", message).hint("run hexu doctor for the selected daemon home")
    };
    let action = args[0];
    let out = cmd(p, bin, prefix, args)
        .output()
        .map_err(|e| failed(format!("cannot run hexu-server daemon {action}: {e}")))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        let detail = if stdout.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        let structured: Json = serde_json::from_str(detail).unwrap_or_default();
        let detail = structured["error"]["message"].as_str().unwrap_or(detail);
        let mut message = format!("hexu-server daemon {action} failed ({})", out.status);
        if !detail.is_empty() {
            message += &format!(": {detail}");
        }
        return Err(failed(message));
    }
    let response: Json = serde_json::from_str(stdout.trim())
        .map_err(|_| failed(format!("hexu-server daemon {action} did not answer with JSON")))?;
    if !response.is_object() {
        return Err(failed(format!(
            "hexu-server daemon {action} did not return a JSON object"
        )));
    }
    let _ = io::stderr().write_all(&out.stderr);
    Ok(response)
}
pub fn observe(p: &Paths) -> Result<Json> {
    invoke(p, &p.required()?, &[], &["status"])
}
pub fn ancestor(id: u32) -> bool {
    let mut parent = process::id();
    while parent > 1 {
        if parent == id {
            return true;
        }
        let next = read(format!("/proc/{parent}/status"))
            .and_then(|s| {
                s.lines()
                    .find_map(|l| l.strip_prefix("PPid:")?.trim().parse::<u32>().ok())
            })
            .unwrap_or(0);
        if next == parent {
            break;
        }
        parent = next;
    }
    false
}
pub fn release_of(p: &Paths, exe: &Path) -> Option<String> {
    // Windows process paths may omit the verbatim prefix returned by canonicalize.
    #[cfg(windows)]
    let executable = exe.canonicalize().ok()?;
    #[cfg(windows)]
    let exe = executable.as_path();
    let rest = exe.strip_prefix(p.opt.canonicalize().ok()?).ok()?;
    let mut it = rest.iter();
    let dir = it.next()?.to_str()?;
    it.next()?;
    Some(dir.into())
}

#[cfg(all(test, windows))]
#[test]
fn release_of_accepts_a_normal_windows_process_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let paths = Paths {
        prefix: root.into(),
        opt: root.join("opt").join("hexu"),
        bin: root.join("bin"),
        home: root.join("Server Home"),
    };
    let release = paths.opt.join("release with spaces");
    fs::create_dir_all(&release).unwrap();
    let daemon = release.join("paseo-daemon.exe");
    let outside = root.join("other-daemon.exe");
    fs::write(&daemon, []).unwrap();
    fs::write(&outside, []).unwrap();
    assert_eq!(
        release_of(&paths, &daemon).as_deref(),
        Some("release with spaces")
    );
    assert_eq!(release_of(&paths, &outside), None);
}
fn stop_keep(c: &Cli, p: &Paths, bin: &Path) -> Result {
    if !cfg!(windows) {
        c.note("saving daemon state and leaving active agents and terminals running");
        let o = cmd(
            p,
            bin,
            &[],
            &[
                "stop",
                "--keep-terminals",
                "--keep-agents",
                "--timeout",
                "120",
            ],
        )
        .output()?;
        if o.status.success() {
            return Ok(());
        }
        let detail = format!(
            "{}\n{}",
            String::from_utf8_lossy(&o.stderr),
            String::from_utf8_lossy(&o.stdout)
        );
        if ![
            "AGENTS_KEEP_UNSUPPORTED",
            "unknown option '--keep-agents'",
            "unknown option --keep-agents",
        ]
        .iter()
        .any(|s| detail.contains(s))
        {
            return Err(error(
                "daemon",
                format!("hexu-server daemon stop failed: {}", detail.trim()),
            )
            .hint("run hexu doctor for the selected daemon home"));
        }
        warn(
            "running daemon predates agent survival across supervisor restart; keeping terminals only",
        )
    } else {
        c.note("saving daemon state and leaving terminals running")
    }
    invoke(
        p,
        bin,
        &[],
        &["stop", "--keep-terminals", "--timeout", "120"],
    )?;
    Ok(())
}
/// How long a release that has not run here before may take to answer.
fn window() -> Duration {
    Duration::from_secs(
        var("HEXU_START_WINDOW")
            .and_then(|s| s.parse().ok())
            .filter(|n| (1..=3600).contains(n))
            .unwrap_or(120),
    )
}
/// Waits until the daemon answers, and then sees that it still does a moment later.
fn confirm(p: &Paths, bin: &Path) -> Result<Json> {
    const SETTLE: Duration = Duration::from_secs(2);
    let end = Instant::now() + window();
    let mut since: Option<(u32, Instant)> = None;
    let mut absent = 0;
    loop {
        let mut issue = "no status".to_owned();
        match invoke(p, bin, &[], &["status"]) {
            Err(e) => issue = e.message,
            Ok(j) => {
                if let Some(id) = pid(&j).filter(|id| files::alive(*id)) {
                    absent = 0;
                    let (state, _, detail) = status::health(&j, Duration::from_secs(5));
                    if state != "healthy" {
                        issue = detail.unwrap_or(state.into())
                    } else if let Some((first, at)) = since {
                        if first != id {
                            return Err(error("daemon", "it restarted right after its start"));
                        }
                        if at.elapsed() >= SETTLE {
                            return Ok(j);
                        }
                    } else {
                        since = Some((id, Instant::now()))
                    }
                } else {
                    absent += 1;
                    if absent > 1 {
                        return Err(error("daemon", "it ended right after its start"));
                    }
                }
            }
        }
        if Instant::now() >= end {
            return Err(error(
                "daemon",
                format!("it did not answer in time ({issue})"),
            ));
        }
        thread::sleep(Duration::from_millis(250))
    }
}
/// Ends a daemon that does not answer. `bin` is of a release that works.
fn end_failed(p: &Paths, bin: &Path) {
    for args in [
        &[
            "stop",
            "--keep-terminals",
            "--keep-agents",
            "--timeout",
            "15",
        ][..],
        &["stop", "--keep-terminals", "--timeout", "15"],
        // A daemon that does not answer keeps nothing.
        &["stop", "--force", "--timeout", "15"],
    ] {
        if invoke(p, bin, &[], &["status"]).is_ok_and(|j| pid(&j).is_none()) {
            return;
        }
        let _ = invoke(p, bin, &[], args);
    }
}
/// Goes back to `release` after the active one failed with `cause`, and has `start` run its daemon. The active release stays if neither runs, as it is then not to blame.
fn roll_back(
    c: &Cli,
    p: &Paths,
    release: &str,
    cause: &Error,
    start: impl Fn(&Path) -> Result<Json>,
) -> Error {
    let failed = p.current().unwrap_or_default();
    let label = |dir: &str| {
        files::tag(p.opt.join(dir).join(".hexu-tag"))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| dir.to_owned())
    };
    let (new, old) = (label(&failed), label(release));
    let cause = cause.message.lines().next().unwrap_or_default().to_owned();
    warn(format!("{new} did not start: {cause}. Going back to {old}"));
    let again = |e: Error| {
        error(
            "daemon",
            format!(
                "{new} did not start ({cause}), and going back to {old} failed too ({})",
                e.message
            ),
        )
        .hint("see hexu logs, then start it with: hexu start")
    };
    let started = p
        .go_back(release)
        .and_then(|_| p.required())
        .and_then(|bin| start(&bin).and_then(|_| confirm(p, &bin)));
    match started {
        Ok(j) => {
            let noted = p
                .mark_verified()
                .and_then(|_| versions::skip(p, versions::DAEMON, &new, Some(&old), &cause));
            if let Err(e) = noted.and_then(|_| plugins::auto(c, p, &old).map(|_| ())) {
                warn(e.message)
            }
            error(
                "daemon",
                format!(
                    "{new} did not start ({cause}). Rolled back to {old}, which runs as PID {}",
                    j["pid"]
                ),
            )
            .hint("updates leave it out; to try it again: hexu update --only daemon")
        }
        Err(e) => {
            if let Err(e) = p.activate(&failed) {
                warn(e.message)
            }
            again(e)
        }
    }
}
enum WarmHandoverOutcome {
    Unavailable,
    Completed {
        warm_up_ms: Option<u64>,
        cutover_ms: Option<u64>,
    },
    RolledBack(Error),
}

fn handover_available(p: &Paths, running_pid: u32) -> bool {
    let Some(raw) = read(p.home.join("handover.json")) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Json>(&raw) else {
        return false;
    };
    val["pid"].as_u64() == Some(u64::from(running_pid))
        && val["endpoint"].as_str().is_some_and(|s| !s.is_empty())
        && val["token"].as_str().is_some_and(|s| !s.is_empty())
}

fn try_warm_handover(
    c: &Cli,
    p: &Paths,
    bin: &Path,
    running_pid: u32,
) -> WarmHandoverOutcome {
    if !handover_available(p, running_pid) {
        return WarmHandoverOutcome::Unavailable;
    }
    c.note("warming replacement daemon in the background before atomic handover");
    let limit = window().as_secs().to_string();
    let mut command = Command::new(bin);
    command
        .args(["daemon", "handover", "--home"])
        .arg(&p.home)
        .arg("--binary")
        .arg(bin)
        .args(["--timeout", &limit, "--json"]);
    detach_background_console(&mut command);
    let out = match command.output() {
        Ok(o) => o,
        Err(_) => return WarmHandoverOutcome::Unavailable,
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let parsed: Option<Json> = serde_json::from_str(stdout.trim()).ok();
    if out.status.success()
        && let Some(ref reply) = parsed
        && reply["ok"] == true
    {
        return WarmHandoverOutcome::Completed {
            warm_up_ms: reply["warmUpMs"].as_u64(),
            cutover_ms: reply["cutoverMs"].as_u64(),
        };
    }
    if let Some(ref reply) = parsed
        && reply["rolledBack"] == true
    {
        let reason = reply["error"]
            .as_str()
            .unwrap_or("replacement failed warm-up")
            .to_owned();
        return WarmHandoverOutcome::RolledBack(error("daemon", reason));
    }
    let combined = format!("{stdout}\n{stderr}");
    if [
        "unknown command",
        "no live warm-handover endpoint",
        "Connection refused",
        "No such file",
    ]
    .iter()
    .any(|needle| combined.contains(needle))
    {
        return WarmHandoverOutcome::Unavailable;
    }
    if files::alive(running_pid) {
        let detail = parsed
            .as_ref()
            .and_then(|v| v["error"].as_str())
            .map(str::to_owned)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| combined.trim().to_owned());
        return WarmHandoverOutcome::RolledBack(error("daemon", detail));
    }
    WarmHandoverOutcome::Unavailable
}

fn finish_verified(p: &Paths) {
    let done = p.mark_verified().and_then(|_| match p.tag() {
        Some(tag) if versions::is_skipped(p, versions::DAEMON, &tag) => {
            versions::unskip(p, versions::DAEMON)
        }
        _ => Ok(()),
    });
    if let Err(e) = done {
        warn(e.message)
    }
}

fn roll_back_without_downtime(
    c: &Cli,
    p: &Paths,
    release: &str,
    live_pid: u32,
    cause: &Error,
) -> Error {
    let failed = p.current().unwrap_or_default();
    let label = |dir: &str| {
        files::tag(p.opt.join(dir).join(".hexu-tag"))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| dir.to_owned())
    };
    let (new, old) = (label(&failed), label(release));
    let reason = cause.message.lines().next().unwrap_or_default().to_owned();
    warn(format!(
        "{new} failed warm-up: {reason}. Keeping {old} running as PID {live_pid}"
    ));
    if let Err(e) = p.go_back(release) {
        warn(e.message);
    } else {
        let noted = p
            .mark_verified()
            .and_then(|_| versions::skip(p, versions::DAEMON, &new, Some(&old), &reason));
        if let Err(e) = noted.and_then(|_| plugins::auto(c, p, &old).map(|_| ())) {
            warn(e.message);
        }
    }
    error(
        "daemon",
        format!(
            "{new} failed warm-up ({reason}). Rolled back to {old} with zero downtime (PID {live_pid} stayed running)"
        ),
    )
    .hint("updates leave it out; to try it again: hexu update --only daemon")
}

pub fn change(c: &Cli, p: &Paths, target: &Json, action: &str) -> Result<(Json, bool)> {
    let bin = p.required()?;
    let id = pid(target);
    match action {
        "start" if id.is_some() => Ok((basic(target), false)),
        "stop" => {
            if id.is_some() {
                c.note("stopping the daemon");
                invoke(p, &bin, &[], &["stop"])?;
                #[cfg(target_os = "linux")]
                linux::cleanup()
            }
            Ok((basic(&Json::Null), id.is_some()))
        }
        "reload" => {
            if id.is_none() {
                return Err(
                    error("not_found", "daemon is not running").hint("start it with: hexu start")
                );
            }
            c.note("hot-reloading daemon worker without interrupting active agents or terminals");
            let worker = target["workerPid"].as_u64().map(|n| n as u32);
            let before = worker.or(id).and_then(status::executable);
            let fallback = p.fallback(before.as_deref());
            let reload = |bin: &Path| invoke(p, bin, &[], &["restart", "--timeout", "120"]);
            let checked = reload(&bin).and_then(|result| {
                let after = if fallback.is_some() {
                    confirm(p, &bin)?
                } else {
                    observe(p)?
                };
                if pid(&after).is_none() || after.s("listen").is_empty() {
                    return Err(error(
                        "daemon",
                        "reloaded daemon worker readiness was not confirmed",
                    )
                    .hint("check: hexu status"));
                }
                Ok((result, after))
            });
            let (result, after) = match (checked, fallback) {
                (Err(e), Some(release)) => {
                    let prefix = sandbox(p)?;
                    return Err(roll_back(c, p, &release, &e, |bin| {
                        // The supervisor starts the worker of the active release.
                        reload(bin).or_else(|e| {
                            if id.is_some_and(ancestor) {
                                return Err(e);
                            }
                            end_failed(p, bin);
                            invoke(p, bin, &prefix, &["start"])
                        })
                    }));
                }
                (checked, _) => checked?,
            };
            let mut d = basic(&after);
            d["previous_worker_pid"] = result
                .get("previousWorkerPid")
                .unwrap_or(&target["workerPid"])
                .clone();
            d["worker_pid"] = result
                .get("workerPid")
                .unwrap_or(&after["workerPid"])
                .clone();
            Ok((d, true))
        }
        _ => {
            let previous = id.and_then(status::executable);
            let fallback = p.fallback(previous.as_deref());
            if action == "restart"
                && let Some(old_pid) = id
            {
                match try_warm_handover(c, p, &bin, old_pid) {
                    WarmHandoverOutcome::Completed {
                        warm_up_ms,
                        cutover_ms,
                    } => {
                        let after = observe(p).or_else(|_| confirm(p, &bin))?;
                        finish_verified(p);
                        let mut d = basic(&after);
                        d["warm_handover"] = json!(true);
                        if let Some(ms) = warm_up_ms {
                            d["warm_up_ms"] = json!(ms);
                        }
                        if let Some(ms) = cutover_ms {
                            d["cutover_ms"] = json!(ms);
                        }
                        return Ok((d, true));
                    }
                    WarmHandoverOutcome::RolledBack(cause) => {
                        if let Some(release) = fallback {
                            return Err(roll_back_without_downtime(
                                c, p, &release, old_pid, &cause,
                            ));
                        }
                        return Err(error(
                            "daemon",
                            format!(
                                "replacement daemon failed warm-up ({}); running daemon PID {} stayed live",
                                cause.message, old_pid
                            ),
                        )
                        .hint("check: hexu logs"));
                    }
                    WarmHandoverOutcome::Unavailable => {}
                }
            }
            if id.is_some_and(ancestor) {
                return Err(error(
                    "conflict",
                    "restarting the daemon would stop this command too",
                )
                .hint("run it outside the agent"));
            }
            let prefix = sandbox(p)?;
            if id.is_some() {
                stop_keep(c, p, &bin)?
            }
            let launch = |exe: &Path| -> Result<Json> {
                c.note("starting the daemon");
                let limit = window().as_secs().to_string();
                let args: &[&str] =
                    if fallback.is_some() && exe == bin.as_path() && !p.is_verified() {
                        &["start", "--timeout", &limit]
                    } else {
                        &["start"]
                    };
                let j = invoke(p, exe, &prefix, args)?;
                if action == "restart"
                    && (pid(&j).is_none() || pid(&j) == id || j.s("listen").is_empty())
                {
                    return Err(
                        error("daemon", "replacement daemon readiness was not confirmed")
                            .hint("check: hexu status"),
                    );
                }
                if prefix.iter().any(|s| s == "--user")
                    && var("USER")
                        .is_some_and(|u| !Path::new("/var/lib/systemd/linger").join(u).exists())
                {
                    c.note("it stops when you log out; to keep it running: loginctl enable-linger")
                }
                Ok(j)
            };
            let started = launch(&bin).and_then(|j| match &fallback {
                Some(_) => confirm(p, &bin),
                None => Ok(j),
            });
            if let (Err(e), Some(release)) = (&started, &fallback) {
                return Err(roll_back(c, p, release, e, |bin| {
                    end_failed(p, bin);
                    launch(bin)
                }));
            }
            if started.is_ok() {
                let done = p.mark_verified().and_then(|_| match p.tag() {
                    Some(tag) if versions::is_skipped(p, versions::DAEMON, &tag) => {
                        versions::unskip(p, versions::DAEMON)
                    }
                    _ => Ok(()),
                });
                if let Err(e) = done {
                    warn(e.message)
                }
            }
            let result = started.map_err(|e| {
                let Some(old) = previous.filter(|f| f != &bin && f.exists()) else {return e};
                warn("replacement daemon failed to start; restoring the previous daemon binary");
                match launch(&old) {
                    Ok(j) => error("daemon", format!("replacement daemon failed ({}); restored previous daemon PID {}", e.message, j["pid"])).hint("check: hexu status and hexu logs"),
                    Err(second) => error("daemon", format!("replacement daemon failed ({}) and restoring previous daemon also failed ({})", e.message,second.message)).hint("start manually with: hexu start"),
                }
            });
            #[cfg(target_os = "linux")]
            if action == "restart" {
                linux::cleanup()
            }
            Ok((basic(&result?), true))
        }
    }
}
pub fn apply(c: &Cli, p: &Paths, changed: bool) -> Result<bool> {
    let target = observe(p)?;
    let Some(id) = pid(&target) else {
        return Ok(false);
    };
    let exe = status::executable(id);
    let release = exe.as_deref().and_then(|e| release_of(p, e));
    if target.yes("desktopManaged") || exe.is_some() && release.is_none() {
        warn("running daemon belongs to another installation; skipping automatic handover");
        return Ok(false);
    }
    let restart = if release.is_some() {
        release != p.current()
    } else {
        changed
    };
    change(c, p, &target, if restart { "restart" } else { "reload" })?;
    Ok(true)
}
fn socket_address(endpoint: &str) -> Option<std::net::SocketAddr> {
    if let Ok(address) = endpoint.parse() {
        return Some(address);
    }
    let (host, port) = endpoint.rsplit_once(':').unwrap_or(("", endpoint));
    let port = port.parse::<u16>().ok()?;
    let ip = match host {
        "" | "localhost" => std::net::Ipv4Addr::LOCALHOST.into(),
        _ => host.parse::<std::net::Ipv6Addr>().ok()?.into(),
    };
    Some(std::net::SocketAddr::new(ip, port))
}

pub fn occupied_address(endpoint: &str) -> Option<std::net::SocketAddr> {
    let address = socket_address(endpoint)?;
    std::net::TcpListener::bind(address)
        .is_err_and(|e| e.kind() == io::ErrorKind::AddrInUse)
        .then_some(address)
}

fn port_conflict(endpoint: &str) -> Option<Error> {
    let address = occupied_address(endpoint)?;
    let unit = service::status(|| None);
    let hint = if unit["unit"] == "paseo.service" && unit["active"] == "active" {
        "the old Paseo service holds it. Move it to hexu with: hexu migrate --apply, or stop it with: systemctl --user stop paseo.service".to_owned()
    } else {
        "Stop the program using this port and run hexu start again, or change daemon.listen in the daemon home config.json. See hexu logs for startup details.".to_owned()
    };
    Some(
        error(
            "daemon",
            format!("hexu-server could not start because {address} is already used by another program."),
        )
        .hint(hint),
    )
}
pub fn run(c: &Cli, p: &Paths) -> Result {
    let _lock = p.lock()?;
    p.required()?;
    let cfg = settings::daemon(&p.home);
    let target = observe(p)?;
    let endpoint = pid(&target)
        .and_then(|_| target["listen"].as_str())
        .unwrap_or(&cfg.endpoint);
    c.note(format!("target: {} ({endpoint})", p.home.display()));
    if c.command == "start"
        && pid(&target).is_none()
        && let Some(conflict) = port_conflict(endpoint)
    {
        return Err(conflict);
    }
    if c.command != "start"
        && !c.has("force")
        && (target.yes("desktopManaged")
            || pid(&target)
                .and_then(status::executable)
                .is_some_and(|e| release_of(p, &e).is_none()))
    {
        return Err(error(
            "conflict",
            format!(
                "daemon PID {} for {} belongs to another installation",
                target["pid"],
                p.home.display()
            ),
        )
        .hint(format!(
            "review hexu doctor first; use hexu {} --force to proceed",
            c.command
        )));
    }
    let (mut d, changed) = change(c, p, &target, &c.command).map_err(|e| {
        if c.command == "start"
            && pid(&target).is_none()
            && observe(p).is_ok_and(|now| pid(&now).is_none())
        {
            port_conflict(&cfg.endpoint).unwrap_or(e)
        } else {
            e
        }
    })?;
    if c.command == "start"
        && !changed
        && (target.yes("desktopManaged")
            || pid(&target)
                .and_then(status::executable)
                .is_some_and(|e| release_of(p, &e).is_none()))
    {
        c.note("this daemon belongs to another installation, so hexu did not start its own. See: hexu doctor, or preview moving it to hexu with: hexu migrate")
    }
    let endpoint = d["listen"].as_str().unwrap_or(endpoint).to_owned();
    d["home"] = json!(p.home);
    d["endpoint"] = json!(endpoint);
    d["changed"] = json!(changed);
    let msg = format!(
        "home: {}\nendpoint: {endpoint}\n{}",
        p.home.display(),
        text(&d)
    );
    c.emit(d, msg)
}

#[cfg(test)]
#[test]
fn a_failed_start_names_a_taken_port() {
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = held.local_addr().unwrap().to_string();
    let e = port_conflict(&endpoint).unwrap();
    assert_eq!(
        e.message,
        format!("hexu-server could not start because {endpoint} is already used by another program.")
    );
    assert!(e.hint.is_some());
    drop(held);
    // A program that another test starts has the open files of this process for a moment.
    let end = Instant::now() + Duration::from_secs(5);
    while port_conflict(&endpoint).is_some() {
        assert!(Instant::now() < end, "{endpoint} is still taken");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(port_conflict("/run/paseo.sock").is_none());
}

#[cfg(test)]
#[test]
fn windows_detached_background_flags_avoid_mutually_exclusive_detached_process() {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    assert_eq!(
        WINDOWS_DETACHED_BACKGROUND_FLAGS,
        CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
    );
    assert_eq!(WINDOWS_DETACHED_BACKGROUND_FLAGS & DETACHED_PROCESS, 0);
}
