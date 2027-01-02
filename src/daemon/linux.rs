use super::*;
use settings::{bytes, cores, value};
const CG: &str = "/sys/fs/cgroup";
fn number(p: PathBuf) -> Option<u64> {
    files::tag(p)?.parse().ok()
}
pub fn limits(pid: u32) -> Json {
    let rel = read(format!("/proc/{pid}/cgroup")).and_then(|s| {
        s.lines()
            .find_map(|l| l.strip_prefix("0::").map(String::from))
    });
    let mut dir = rel
        .as_deref()
        .map(|r| Path::new(CG).join(r.trim_start_matches('/')));
    let mut workspaces = None;
    let mut total = None;
    if let Some(d) = &mut dir
        && d.ends_with("daemon")
        && d.with_file_name("workspaces").is_dir()
    {
        d.pop();
        let paths = files::list(d.join("workspaces"));
        let ws = paths
            .iter()
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("ws_"))
            .collect::<Vec<_>>();
        workspaces = Some(ws.len());
        if !ws.is_empty() {
            total = Some(
                ws.iter()
                    .filter_map(|p| number(p.join("memory.current")))
                    .sum::<u64>(),
            )
        }
    }
    let n = |file: &str| number(dir.as_ref()?.join(file));
    let cpu = dir
        .as_ref()
        .and_then(|d| files::tag(d.join("cpu.max")))
        .and_then(|s| {
            let (q, t) = s.split_once(' ')?;
            Some(q.parse::<f64>().ok()? / t.parse::<f64>().ok()?)
        });
    let process = read(format!("/proc/{pid}/limits")).and_then(|v| {
        v.lines().find_map(|l| {
            l.strip_prefix("Max data size")?
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        })
    });
    let group = dir.as_ref().and_then(|d| {
        if d == Path::new(CG) {
            Some("/")
        } else {
            d.file_name()?.to_str()
        }
    });
    json!({
        "group": group,
        "memory_bytes": n("memory.max"),
        "memory_used_bytes": n("memory.current"),
        "swap_bytes": n("memory.swap.max"),
        "cpu_cores": cpu,
        "tasks": n("pids.max"),
        "process_memory_bytes": process,
        "workspaces_active": workspaces,
        "workspaces_memory_bytes": total,
    })
}
pub fn cleanup() {
    for g in files::list(CG) {
        if !g
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("hexu-")
        {
            continue;
        }
        let ws = g.join("workspaces");
        for d in files::list(&ws) {
            if d.file_name().unwrap().to_string_lossy().starts_with("ws_") {
                let _ = fs::remove_dir(d);
            }
        }
        for d in [ws, g.join("daemon"), g] {
            let _ = fs::remove_dir(d);
        }
    }
}
fn mounts(cfg: &Json, p: &Paths) -> Result<Vec<String>> {
    let mut cmd = vec![
        "bwrap".to_owned(),
        "--dev-bind".into(),
        "/".into(),
        "/".into(),
    ];
    let mut dirs = vec![];
    let mut names = vec![];
    let mut wanted = vec![];
    let runtime = PathBuf::from(var("XDG_RUNTIME_DIR").unwrap_or_default());
    for (name, folder) in shadows::FIXED_MOUNTS {
        let src = value(cfg, name);
        if src == "none" {
            continue;
        }
        let f = expand(folder);
        let target = f.canonicalize().unwrap_or_else(|_| f.clone());
        let hidden = |d: &Path| d.starts_with(&target) || d.starts_with(&f);
        if hidden(&p.home) || p.home.canonicalize().is_ok_and(|d| hidden(&d)) {
            return Err(error(
                "unsupported",
                format!("{name} needs a daemon home outside {}", f.display()),
            ));
        }
        if !runtime.is_absolute()
            || runtime
                .join("paseo/owner-0000000000000000.sock")
                .as_os_str()
                .len()
                > 103
            || hidden(&runtime)
            || !runtime.canonicalize().is_ok_and(|d| !hidden(&d))
        {
            return Err(error(
                "unsupported",
                format!(
                    "{name} needs a short XDG_RUNTIME_DIR outside {} for daemon IPC",
                    f.display()
                ),
            ));
        }
        if src == "tmpfs" {
            cmd.extend(
                [
                    "--perms",
                    if folder.starts_with('/') {
                        "01777"
                    } else {
                        "0700"
                    },
                    "--tmpfs",
                ]
                .map(String::from),
            )
        } else {
            cmd.extend(["--bind".into(), src.into()])
        }
        cmd.push(target.display().to_string());
        dirs.push(target);
        names.push(format!("hexu config unset {name}"));
        wanted.push(format!("{src} at {}", f.display()));
        let vars: &[&str] = match name {
            "tmp-mount" => &["TMPDIR", "TMP", "TEMP"],
            "cache-mount" => &["XDG_CACHE_HOME"],
            "npm-mount" => &["npm_config_cache"],
            _ => &[],
        };
        for &v in vars {
            cmd.extend(["--setenv".into(), v.into(), f.display().to_string()])
        }
    }
    let mut scoped = vec![];
    let mut readonly = vec![];
    let legacy_count = dirs.len();
    for rule in shadows::resolve_rules(cfg, &p.home, false)? {
        let target = Path::new(&rule.target);
        if rule.workspace_id.is_some() {
            scoped.push(rule);
            continue;
        }
        if let Some(src) = rule.source {
            cmd.extend([
                if rule.read_only {
                    "--ro-bind"
                } else {
                    "--bind"
                }
                .into(),
                src,
                rule.target.clone(),
            ]);
        } else {
            cmd.extend(["--perms", "0700", "--tmpfs", &rule.target].map(String::from));
            if rule.read_only {
                cmd.extend(["--remount-ro", &rule.target].map(String::from));
            }
        }
        if rule.read_only {
            readonly.push(target.to_owned());
        } else {
            dirs.push(target.to_owned());
        }
        wanted.push(rule.target);
    }
    if !scoped.is_empty() {
        cmd.extend([
            "--setenv".into(),
            "PASEO_WORKSPACE_SHADOWS".into(),
            json!(scoped).to_string(),
        ]);
        wanted.push("workspace directory shadows".into());
    }
    if !readonly.is_empty() || dirs.len() > legacy_count || !scoped.is_empty() {
        names.push("hexu config unset directory-shadows".into());
    }
    if wanted.is_empty() {
        return Ok(vec![]);
    }
    cmd.push("--".into());
    if legacy_count != 0 {
        dirs.push(runtime);
    }
    let script = r#"
        writable=true
        for folder do
            if [ "$folder" = -- ]; then writable=false; continue; fi
            test -d "$folder" && test -x "$folder" || exit 1
            if "$writable"; then test -w "$folder" || exit 1
            else test -r "$folder" && ! test -w "$folder" || exit 1
            fi
        done"#;
    let probe = Command::new(&cmd[0])
        .args(&cmd[1..])
        .args(["sh", "-c", script, "sh"])
        .args(dirs)
        .arg("--")
        .args(readonly)
        .output();
    if !probe.as_ref().is_ok_and(|o| o.status.success()) {
        let detail = probe.map_or_else(
            |e| e.to_string(),
            |o| String::from_utf8_lossy(&o.stderr).trim().to_string(),
        );
        return Err(error(
            "unsupported",
            format!("cannot mount {}: {detail}", wanted.join(", ")),
        )
        .hint(format!(
            "check Bubblewrap, user namespaces and directory permissions; or run: {}",
            names.join(" or ")
        )));
    }
    Ok(cmd)
}
struct Limits {
    mem: Option<u64>,
    swap: Option<u64>,
    cpu: Option<f64>,
    tasks: Option<String>,
}
fn warn_cpu() {
    warn("this system does not let you limit cpu, so the daemon starts without that limit")
}
fn scope(l: &Limits, require: bool) -> Option<Vec<String>> {
    if !Path::new("/run/systemd/system").exists() {
        return None;
    }
    let v = Command::new("systemd-run").arg("--version").output().ok()?;
    let version = String::from_utf8_lossy(&v.stdout)
        .split_whitespace()
        .nth(1)?
        .parse::<u32>()
        .ok()?;
    let mut base = vec!["systemd-run".into()];
    if unsafe { libc::getuid() } != 0 {
        base.push("--user".into())
    }
    base.extend(
        [
            "--scope",
            "--quiet",
            "--collect",
            // hexu-ui up to 1.1.17 looks for this exact text.
            "--description=Paseo daemon started by hexu",
        ]
        .map(String::from),
    );
    for prop in [
        l.mem.map(|n| format!("MemoryMax={n}")),
        l.swap.map(|n| format!("MemorySwapMax={n}")),
        l.cpu.map(|n| format!("CPUQuota={}%", (n * 100.).round())),
        l.tasks.as_ref().map(|n| format!("TasksMax={n}")),
        (version >= 253).then(|| "OOMPolicy=continue".into()),
        Some("KillMode=process".into()),
    ]
    .into_iter()
    .flatten()
    {
        base.extend(["-p".into(), prop])
    }
    for delegated in [true, false] {
        if require && !delegated {
            break;
        }
        let mut cmd = base.clone();
        let probe = if delegated {
            cmd.extend(
                [
                    "-p",
                    "Delegate=yes",
                    "--",
                    "/bin/sh",
                    "-c",
                    include_str!("delegate.sh"),
                    "hexu-cgroup-init",
                ]
                .map(String::from),
            );
            r#"cd "$PASEO_DAEMON_CGROUP_ROOT" && test -w "$PASEO_WORKSPACE_CGROUP_ROOT" && { rmdir "$PASEO_WORKSPACE_CGROUP_ROOT" 2>/dev/null || true; } && cat memory.max && { cat cpu.max 2>/dev/null || echo max; }"#
        } else {
            cmd.push("--".into());
            r#"cd "/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup)" && cat memory.max && { cat cpu.max 2>/dev/null || echo max; }"#
        };
        let o = Command::new(&cmd[0])
            .args(&cmd[1..])
            .args(["sh", "-c", probe])
            .output()
            .ok()?;
        let out = String::from_utf8_lossy(&o.stdout);
        let mut fields = out.split_whitespace();
        if o.status.success()
            && fields
                .next()
                .is_some_and(|v| v == "max" || v.parse::<u64>().is_ok())
        {
            if l.cpu.is_some() && fields.next() == Some("max") {
                warn_cpu()
            }
            return Some(cmd);
        }
    }
    None
}
fn cgroup(l: &Limits) -> io::Result<Vec<String>> {
    let root = Path::new(CG);
    cleanup();
    for val in ["+memory +cpu +pids", "+io"] {
        let _ = fs::write(root.join("cgroup.subtree_control"), val);
    }
    let g = root.join(format!("hexu-{}", process::id()));
    fs::create_dir(&g)?;
    fs::write(
        g.join("memory.max"),
        l.mem.map_or("max".into(), |n| n.to_string()),
    )?;
    if let Some(n) = l.swap {
        fs::write(g.join("memory.swap.max"), n.to_string())?
    }
    if let Some(n) = &l.tasks {
        fs::write(g.join("pids.max"), n)?
    }
    if let Some(n) = l.cpu
        && fs::write(
            g.join("cpu.max"),
            format!("{} 100000", (n * 100000.).round()),
        )
        .is_err()
    {
        warn_cpu()
    }
    for d in ["daemon", "workspaces"] {
        fs::create_dir(g.join(d))?
    }
    for name in ["memory", "cpu", "io", "pids"] {
        for path in [
            "cgroup.subtree_control",
            "workspaces/cgroup.subtree_control",
        ] {
            let _ = fs::write(g.join(path), format!("+{name}"));
        }
    }
    let _ = fs::write(g.join("daemon/cpu.weight"), "200");
    let script = r#"printf "0\n" > "$1/daemon/cgroup.procs" && export PASEO_DAEMON_CGROUP_ROOT="$1" PASEO_WORKSPACE_CGROUP_ROOT="$1/workspaces" && shift && exec "$@""#;
    Ok(vec![
        "/bin/sh".into(),
        "-c".into(),
        script.into(),
        "hexu-cgroup-init".into(),
        g.display().to_string(),
    ])
}
pub fn sandbox(p: &Paths, cfg: &Json, require: bool) -> Result<Vec<String>> {
    let mounts = mounts(cfg, p)?;
    let wanted = value(cfg, "sandbox");
    if wanted == "none" {
        return Ok(mounts);
    }
    let val = |k: &str| Some(value(cfg, k)).filter(|&v| v != "none");
    let limits = Limits {
        mem: val("memory").map(bytes),
        swap: val("swap").map(bytes),
        cpu: val("cpu").map(cores),
        tasks: val("tasks").map(String::from),
    };
    let mut cmd = None;
    if matches!(wanted, "auto" | "systemd") {
        cmd = scope(&limits, require)
    }
    if cmd.is_none() && matches!(wanted, "auto" | "cgroup") {
        cmd = cgroup(&limits).ok();
        if cmd.is_none() {
            cleanup()
        }
    }
    if cmd.is_none() && matches!(wanted, "auto" | "ulimit") {
        if require {
            return Err(error(
                "unsupported",
                "workspace-sandbox=cgroup requires cgroup v2 delegation, which is unavailable here",
            )
            .hint("use hexu config set workspace-sandbox auto for automatic fallback"));
        }
        let unavailable = [
            ("swap", limits.swap.is_some()),
            ("cpu", limits.cpu.is_some()),
            ("tasks", limits.tasks.is_some()),
        ]
        .into_iter()
        .filter_map(|(name, configured)| configured.then_some(name))
        .collect::<Vec<_>>();
        if !unavailable.is_empty() {
            warn(format!(
                "ulimit cannot apply the configured limits for {}",
                unavailable.join(", ")
            ));
        }
        cmd = Some(limits.mem.map_or_else(Vec::new, |limit| {
            warn("ulimit applies the memory cap to each process");
            vec![
                "sh".into(),
                "-c".into(),
                r#"ulimit -d "$0" && exec "$@""#.into(),
                (limit / 1024).to_string(),
            ]
        }));
    }
    let mut cmd = cmd.ok_or_else(|| {
        error(
            "unsupported",
            format!("sandbox {wanted} does not work here"),
        )
        .hint("run: hexu config unset sandbox")
    })?;
    cmd.extend(mounts);
    Ok(cmd)
}
