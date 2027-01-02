use super::*;
/// The systemd user unit of the daemon. Reports on any system name it.
pub const UNIT: &str = "hexu.service";
/// The unit of upstream Paseo. hexu reports and controls it while there is no `hexu.service`.
#[cfg(target_os = "linux")]
pub const PASEO_UNIT: &str = "paseo.service";
#[cfg(any(target_os = "macos", test))]
pub const LABEL: &str = "ai.hexu.service";

/// Windows scheduled task of the daemon.
#[cfg(any(windows, test))]
pub const TASK: &str = "hexu";
#[cfg(target_os = "linux")]
pub fn unit_path() -> PathBuf {
    config_root().join("systemd/user").join(UNIT)
}
pub fn query(program: &str, args: &[&str]) -> Option<String> {
    files::run(Command::new(program).args(args), 2)
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}
#[cfg(target_os = "linux")]
pub fn unit_dirs() -> [PathBuf; 4] {
    [
        config_root().join("systemd/user"),
        "/etc/systemd/user".into(),
        "/usr/lib/systemd/user".into(),
        "/lib/systemd/user".into(),
    ]
}

#[cfg(target_os = "linux")]
pub fn unit_files(dirs: &[PathBuf], name: &str) -> Vec<PathBuf> {
    let Some(unit) = dirs
        .iter()
        .map(|dir| dir.join(name))
        .find(|path| path.symlink_metadata().is_ok())
    else {
        return vec![];
    };
    let mut dropins = std::collections::BTreeMap::new();
    for dir in dirs.iter().rev() {
        for path in files::list(dir.join(format!("{name}.d"))) {
            if path.extension().is_some_and(|ext| ext == "conf") {
                dropins.insert(path.file_name().unwrap().to_owned(), path);
            }
        }
    }
    std::iter::once(unit).chain(dropins.into_values()).collect()
}

#[cfg(target_os = "linux")]
pub fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let (key, value) = line.split_once('=')?;
    (key.trim() == name).then(|| value.trim())
}

#[cfg(target_os = "linux")]
fn managed_exec(exec: &str) -> bool {
    let exec = exec.trim_start_matches(['-', '@', '+', '!', ':']);
    let program = match exec.as_bytes().first() {
        Some(b'"' | b'\'') => exec[1..].split(exec.as_bytes()[0] as char).next(),
        _ => exec.split_whitespace().next(),
    };
    program.is_some_and(|path| matches!(path.rsplit('/').next(), Some("hexu-server" | "hexud")))
}

#[cfg(target_os = "linux")]
pub fn systemd_state(action: &str, name: &str) -> String {
    query("systemctl", &["--user", action, name])
        .filter(|value| match action {
            "is-active" => matches!(value.as_str(), "active" | "inactive" | "failed"),
            "is-enabled" => matches!(value.as_str(), "enabled" | "disabled" | "static"),
            _ => false,
        })
        .unwrap_or_else(|| "unknown".into())
}

#[cfg(target_os = "linux")]
fn systemd_status() -> Json {
    let dirs = unit_dirs();
    let Some((name, paths)) = [UNIT, PASEO_UNIT]
        .map(|name| (name, unit_files(&dirs, name)))
        .into_iter()
        .find(|(_, paths)| !paths.is_empty())
    else {
        return Json::Null;
    };
    let path = &paths[0];
    let mut commands = Vec::new();
    for body in paths.iter().filter_map(read) {
        for line in body.lines() {
            match field(line, "ExecStart") {
                Some("") => commands.clear(),
                Some(exec) => commands.push(exec.to_owned()),
                None => {}
            }
        }
    }
    json!({
        "manager": "systemd",
        "unit": name,
        "path": path,
        "exec": (!commands.is_empty()).then(|| commands.join("\n")),
        "managed": (!commands.is_empty()).then(|| commands.iter().all(|exec| managed_exec(exec))),
        "enabled": systemd_state("is-enabled", name),
        "active": systemd_state("is-active", name),
    })
}

#[cfg(any(windows, test))]
fn scheduled_task_enabled(xml: &str) -> Option<bool> {
    let settings = xml.split_once("<Settings>")?.1.split_once("</Settings>")?.0;
    // Task Scheduler omits Enabled when it has its default value of true.
    let Some((_, value)) = settings.split_once("<Enabled>") else {
        return Some(true);
    };
    match value.split_once("</Enabled>")?.0.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

#[cfg(any(windows, test))]
fn scheduled_task_status(enabled: Option<bool>, daemon_running: Option<bool>) -> Json {
    json!({
        "manager": "schtasks",
        "unit": TASK,
        "enabled": match enabled {
            Some(true) => "enabled",
            Some(false) => "disabled",
            None => "unknown",
        },
        "active": match daemon_running {
            Some(true) => "active",
            Some(false) => "inactive",
            None => "unknown",
        },
    })
}

pub fn status(_daemon_running: impl FnOnce() -> Option<bool>) -> Json {
    #[cfg(target_os = "linux")]
    {
        systemd_status()
    }
    #[cfg(target_os = "macos")]
    {
        let agents = files::list(home().join("Library/LaunchAgents"));
        let find = |matches: &dyn Fn(&str) -> bool| {
            agents.iter().find_map(|p| {
                let n = p.file_name()?.to_str()?;
                matches(n).then(|| {
                    let label = n.trim_end_matches(".plist");
                    let domain = launchd_domain();
                    json!({
                        "manager": "launchd",
                        "unit": n,
                        "path": p,
                        "enabled": agent_enabled(
                            query("launchctl", &["print-disabled", &domain]).as_deref(),
                            label,
                        ),
                        "active": agent_active(&format!("{domain}/{label}")),
                    })
                })
            })
        };
        find(&|n| n == format!("{LABEL}.plist"))
            .or_else(|| find(&|n| n.to_lowercase().contains("paseo") && n.ends_with(".plist")))
            .unwrap_or_default()
    }
    #[cfg(windows)]
    {
        if let Some(s) = query("sc.exe", &["query", "paseo"]).filter(|s| s.contains("SERVICE_NAME"))
        {
            return json!({
                "manager": "windows",
                "unit": "paseo",
                "enabled": "unknown",
                "active": if s.contains("RUNNING"){"active"}else{"inactive"},
            });
        }
        let enabled = query("schtasks.exe", &["/Query", "/TN", TASK, "/XML"])
            .as_deref()
            .and_then(scheduled_task_enabled);
        if enabled.is_some() || query("schtasks.exe", &["/Query", "/TN", TASK]).is_some() {
            // The logon task launches the daemon and exits, so use the daemon's own status.
            scheduled_task_status(enabled, _daemon_running())
        } else {
            Json::Null
        }
    }
}
#[cfg(target_os = "linux")]
pub fn target(p: &Paths) -> String {
    if p.prefix == home().join(".local") {
        "%h/.local/bin/hexu-server".into()
    } else {
        p.link(install::SERVER).display().to_string()
    }
}
#[cfg(any(target_os = "linux", test))]
pub fn quote(s: &str) -> String {
    let val = if s.starts_with("%h/") {
        s.into()
    } else {
        s.replace('%', "%%").replace('$', "$$")
    };
    let val = val
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    if s.contains(|c: char| c.is_whitespace() || "\"'\\".contains(c)) {
        format!("\"{val}\"")
    } else {
        val
    }
}
/// The daemon home as units name it. `%h` keeps the default right for another user folder.
#[cfg(any(target_os = "linux", test))]
pub fn unit_home(dir: &Path) -> String {
    for name in [".hexu/server/paseo", ".paseo"] {
        if dir == home().join(name) {
            return format!("%h/{name}");
        }
    }
    quote(&dir.display().to_string())
}
#[cfg(target_os = "linux")]
pub const UNIT_MARK: &str = "# Created by hexu";
#[cfg(target_os = "linux")]
pub fn unit(p: &Paths) -> String {
    let manager = query("systemctl", &["--user", "show-environment"]).unwrap_or_default();
    let mut dirs = vec![p.bin.display().to_string()];
    for dir in manager
        .lines()
        .find_map(|s| s.strip_prefix("PATH="))
        .unwrap_or("")
        .split(':')
        .chain(["/usr/local/bin", "/usr/bin", "/bin"])
    {
        if dir.starts_with('/')
            && !dir.contains(['\r', '\n', '"', '\'', '\\'])
            && !dirs.iter().any(|x| x == dir)
        {
            dirs.push(dir.into())
        }
    }
    dirs.retain(|d| !d.contains([':', '\r', '\n', '"', '\'', '\\']));
    let path = dirs.join(":").replace('%', "%%");
    let exe = quote(&target(p));
    let dir = unit_home(&p.home);
    // Both daemons use one home and one port, so starting either unit ends the other first.
    format!(
        "{UNIT_MARK}\n[Unit]\nDescription=hexu daemon\nConflicts={PASEO_UNIT}\nAfter={PASEO_UNIT} network-online.target\nWants=network-online.target\n\n[Service]\nType=notify\nNotifyAccess=all\nKillMode=process\nEnvironment=\"PATH={path}\"\nExecStart={exe} daemon run --home {dir}\nExecReload={exe} daemon handover --home {dir}\nRestart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=default.target\n"
    )
}
fn execute(name: &str, args: &[&str]) -> Result {
    let out = files::run(Command::new(name).args(args), 120)?;
    if !out.status.success() {
        return Err(error(
            "daemon",
            format!(
                "{name} {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(())
}
#[cfg(target_os = "linux")]
pub fn systemctl(action: &str, unit: &str) -> Result {
    if action == "daemon-reload" {
        execute("systemctl", &["--user", action])
    } else {
        execute("systemctl", &["--user", action, unit])
    }
}
#[cfg(target_os = "linux")]
pub fn install_unit(p: &Paths, path: &Path) -> Result {
    write_unit(p, path, false)
}

#[cfg(target_os = "linux")]
fn write_unit(p: &Paths, path: &Path, force: bool) -> Result {
    let body = unit(p);
    let backup = match path.symlink_metadata() {
        Ok(_) if !force => {
            return Err(error("conflict", format!("{UNIT} already exists")));
        }
        Ok(_) => {
            let folder = tempfile::Builder::new()
                .prefix(&format!("{UNIT}.backup-"))
                .tempdir_in(path.parent().unwrap())?;
            files::mode(folder.path(), 0o700)?;
            fs::hard_link(path, folder.path().join(UNIT))?;
            Some(folder)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    private(path, &body)?;
    if let Err(failure) =
        systemctl("daemon-reload", "").and_then(|_| systemctl("enable", UNIT))
    {
        if read(path).as_deref() == Some(body.as_str()) {
            if let Some(folder) = backup {
                if let Err(e) = fs::rename(folder.path().join(UNIT), path) {
                    return Err(error(
                        "io",
                        format!(
                            "could not restore the unit from {}: {e}",
                            folder.keep().display()
                        ),
                    ));
                }
            } else {
                fs::remove_file(path)?;
            }
            let _ = systemctl("daemon-reload", "");
        } else if let Some(folder) = backup {
            let _ = folder.keep();
        }
        return Err(failure);
    }
    if let Some(folder) = backup {
        let _ = folder.keep();
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn manage(p: &Paths, action: &str, force: bool) -> Result {
    let path = unit_path();
    let existing = status(|| None);
    match action {
        "install" => {
            // A disabled Paseo unit does not start, so it can stay for switching back.
            if existing["unit"] == UNIT
                || existing["unit"] == PASEO_UNIT
                    && (existing["enabled"] != "disabled" || existing["active"] == "active")
            {
                let local = existing["path"] == json!(path);
                let dropins = unit_files(&unit_dirs(), UNIT).len() > 1;
                if !force || !local || dropins {
                    let mut message = format!(
                        "{} already exists at {}",
                        existing.s("unit"),
                        existing.s("path")
                    );
                    if let Some(exec) = existing["exec"].as_str() {
                        message += &format!(" (ExecStart={exec})");
                    }
                    return Err(error("conflict", message).hint(if local && !dropins {
                        "replace the unit with hexu service install --force, or migrate it in place with hexu migrate --apply"
                    } else {
                        "migrate the installed unit with hexu migrate --apply"
                    }));
                }
            }
            p.required()?;
            // The unit names the link, which an update of only `hexu` does not create.
            p.check_link()?;
            p.link_paseo()?;
            write_unit(p, &path, force)
        }
        "remove" | "uninstall" => {
            if !read(&path).is_some_and(|s| s.starts_with(UNIT_MARK)) {
                return Err(error("conflict", "service belongs to another installation"));
            }
            systemctl("disable", UNIT)?;
            fs::remove_file(path)?;
            systemctl("daemon-reload", "")
        }
        _ => systemctl(action, existing["unit"].as_str().unwrap_or(UNIT)),
    }
}
#[cfg(any(target_os = "macos", test))]
pub fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
/// As `Restart=on-failure` of the systemd unit: a daemon that was stopped stays stopped.
#[cfg(any(target_os = "macos", test))]
const KEEP_ALIVE: &str = "<dict><key>SuccessfulExit</key><false/></dict>";
/// Keys of the LaunchAgent besides its name, program and environment.
#[cfg(any(target_os = "macos", test))]
const AGENT_SETTINGS: [(&str, &str); 4] = [
    ("RunAtLoad", "<true/>"),
    ("KeepAlive", KEEP_ALIVE),
    ("ThrottleInterval", "<integer>5</integer>"),
    ("ProcessType", "<string>Interactive</string>"),
];
/// launchd starts agents with only the system folders on PATH, where no provider is found.
#[cfg(any(target_os = "macos", test))]
fn agent_environment(user: &Path, bin: &Path) -> String {
    let mut dirs: Vec<String> = vec![];
    for dir in [bin.display().to_string(), format!("{}/.local/bin", user.display())]
        .into_iter()
        .chain(
            ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"]
                .map(String::from),
        )
    {
        if !dir.contains(':') && !dirs.contains(&dir) {
            dirs.push(dir)
        }
    }
    format!(
        "<dict><key>HOME</key><string>{}</string><key>PATH</key><string>{}</string></dict>",
        xml(&user.display().to_string()),
        xml(&dirs.join(":"))
    )
}
#[cfg(any(target_os = "macos", test))]
fn agent(program: &Path, dir: &Path, user: &Path, bin: &Path) -> String {
    let words: String = [
        &*program.to_string_lossy(),
        "daemon",
        "run",
        "--home",
        &*dir.to_string_lossy(),
    ]
    .map(|word| format!("<string>{}</string>", xml(word)))
    .concat();
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key><array>{words}</array>
</dict></plist>
"#
    );
    complete_agent(&body, user, bin)
}
/// Adds the keys that `body`, a LaunchAgent of hexu, lacks. Those that are there stay, except the
/// `KeepAlive` of hexu 1.1.12 and older, which also started a stopped daemon again.
#[cfg(any(target_os = "macos", test))]
pub fn complete_agent(body: &str, user: &Path, bin: &Path) -> String {
    let key = "<key>KeepAlive</key>";
    let body = body.replace(&format!("{key}<true/>"), &format!("{key}{KEEP_ALIVE}"));
    let Some((head, tail)) = body.rsplit_once("</dict>") else {
        return body;
    };
    let environment = agent_environment(user, bin);
    let mut added = String::new();
    for (key, value) in AGENT_SETTINGS
        .into_iter()
        .chain([("EnvironmentVariables", environment.as_str())])
    {
        if !body.contains(&format!("<key>{key}</key>")) {
            added += &format!("<key>{key}</key>{value}\n")
        }
    }
    format!("{head}{added}</dict>{tail}")
}
/// The state that `launchctl print` tells of an agent. `code` is its exit status.
#[cfg(any(target_os = "macos", test))]
fn agent_state(code: Option<i32>, text: &str) -> &'static str {
    match code {
        Some(0) => match text.lines().find_map(|l| l.trim().strip_prefix("state = ")) {
            Some("running") => "active",
            Some(_) => "inactive",
            None => "unknown",
        },
        // The agent is not loaded.
        Some(113) => "inactive",
        _ => "unknown",
    }
}
/// Whether an agent starts at login, from `launchctl print-disabled`. It lists only agents that were
/// enabled or disabled by hand, as `true` and `false` for disabled before macOS 13.
#[cfg(any(target_os = "macos", test))]
fn agent_enabled(text: Option<&str>, label: &str) -> &'static str {
    let Some(text) = text else {
        return "unknown";
    };
    let name = format!("\"{label}\" => ");
    match text.lines().find_map(|l| l.trim().strip_prefix(&name)) {
        Some("disabled" | "true") => "disabled",
        _ => "enabled",
    }
}
#[cfg(target_os = "macos")]
fn launchd_domain() -> String {
    format!("gui/{}", unsafe { libc::getuid() })
}
#[cfg(target_os = "macos")]
fn agent_active(name: &str) -> &'static str {
    files::run(Command::new("launchctl").args(["print", name]), 2).map_or("unknown", |out| {
        agent_state(out.status.code(), &String::from_utf8_lossy(&out.stdout))
    })
}
/// The program that the LaunchAgent names. `current` follows updates.
#[cfg(target_os = "macos")]
pub fn program(p: &Paths) -> PathBuf {
    p.binary().unwrap_or_else(|| p.active().join(install::SERVER))
}
#[cfg(target_os = "macos")]
fn manage(p: &Paths, action: &str) -> Result {
    let domain = launchd_domain();
    let name = format!("{domain}/{LABEL}");
    let path = home().join(format!("Library/LaunchAgents/{LABEL}.plist"));
    let file = path.to_string_lossy();
    let loaded = || {
        files::run(Command::new("launchctl").args(["print", &name]), 2)
            .is_ok_and(|out| out.status.success())
    };
    match action {
        "install" => {
            p.required()?;
            if path.exists() {
                return Err(error("conflict", "hexu-server LaunchAgent already exists")
                    .hint("update it in place with hexu migrate --fix"));
            }
            private(&path, agent(&program(p), &p.home, &home(), &p.bin))?;
            // An earlier `hexu service disable` outlives the file.
            if let Err(e) = execute("launchctl", &["enable", &name]) {
                warn(e.message)
            }
            Ok(())
        }
        "remove" | "uninstall" => {
            fs::remove_file(path)?;
            Ok(())
        }
        "start" | "restart" if !loaded() => execute("launchctl", &["bootstrap", &domain, &file]),
        "start" => execute("launchctl", &["kickstart", &name]),
        "restart" => execute("launchctl", &["kickstart", "-k", &name]),
        "stop" => execute("launchctl", &["bootout", &name]),
        _ => execute("launchctl", &[action, &name]),
    }
}
#[cfg(windows)]
fn manage(p: &Paths, action: &str) -> Result {
    if status(|| None)["manager"] == "windows" {
        return match action {
            "restart" => {
                execute("sc.exe", &["stop", "paseo"])?;
                execute("sc.exe", &["start", "paseo"])
            }
            "enable" | "disable" => execute(
                "sc.exe",
                &[
                    "config",
                    "paseo",
                    "start=",
                    if action == "enable" {
                        "auto"
                    } else {
                        "disabled"
                    },
                ],
            ),
            "start" | "stop" => execute("sc.exe", &[action, "paseo"]),
            _ => Err(error("conflict", "service belongs to another installation")),
        };
    }
    let task = |op: &str| execute("schtasks.exe", &[op, "/TN", TASK]);
    match action {
        "install" => {
            p.required()?;
            if !status(|| None).is_null() {
                return Err(error("conflict", "hexu-server task already exists"));
            }
            execute(
                "schtasks.exe",
                &[
                    "/Create",
                    "/SC",
                    "ONLOGON",
                    "/TN",
                    TASK,
                    "/TR",
                    &format!(
                        "\"{}\" start --home \"{}\"",
                        env::current_exe()?.display(),
                        p.home.display()
                    ),
                ],
            )
        }
        "remove" | "uninstall" => execute("schtasks.exe", &["/Delete", "/TN", TASK, "/F"]),
        "enable" | "disable" => execute(
            "schtasks.exe",
            &[
                "/Change",
                "/TN",
                TASK,
                if action == "enable" {
                    "/ENABLE"
                } else {
                    "/DISABLE"
                },
            ],
        ),
        "start" => task("/Run"),
        _ => execute(
            &env::current_exe()?.display().to_string(),
            &[action, "--home", &p.home.display().to_string()],
        ),
    }
}
const ACTIONS: &[&str] = &[
    "status",
    "install",
    "enable",
    "disable",
    "start",
    "stop",
    "restart",
    "remove",
    "uninstall",
];
pub fn command(c: &Cli, p: &Paths) -> Result {
    let action = c.get("action").unwrap_or("status");
    if !ACTIONS.contains(&action) {
        return Err(
            usage(format!("unknown service action \"{action}\"")).hint(
                cli::closest(action, ACTIONS).map_or_else(
                    || format!("actions: {}", ACTIONS.join(", ")),
                    |s| format!("did you mean: hexu service {s}"),
                ),
            ),
        );
    }
    let force = c.has("force");
    if force && (action != "install" || !cfg!(target_os = "linux")) {
        return Err(usage(
            "--force is available only for hexu service install on Linux",
        ));
    }
    #[cfg(windows)]
    let running = || {
        daemon::observe(p)
            .ok()
            .map(|reply| daemon::pid(&reply).is_some())
    };
    #[cfg(not(windows))]
    let running = || None;
    let before = (action != "status").then(|| status(running));
    if action != "status" {
        let _lock = matches!(action, "install" | "remove" | "uninstall")
            .then(|| p.lock())
            .transpose()?;
        #[cfg(target_os = "linux")]
        manage(p, action, force)?;
        #[cfg(not(target_os = "linux"))]
        manage(p, action)?;
    }
    let j = status(running);
    let changed = matches!(action, "install" | "restart") || before.is_some_and(|b| b != j);
    c.emit(
        json!({"service":j,"changed":changed}),
        status_text(&j),
    )
}

fn status_text(j: &Json) -> String {
    if j.is_null() {
        "no configured hexu-server service".into()
    } else {
        let mut text = format!(
            "service: {} ({})\nrunning: {}\nboot: {}",
            j.s("unit"),
            j.s("manager"),
            j["active"].as_str().unwrap_or("unknown"),
            j["enabled"].as_str().unwrap_or("unknown"),
        );
        for key in ["path", "exec"] {
            if let Some(value) = j[key].as_str() {
                text += &format!("\n{key}: {value}");
            }
        }
        if j["managed"] == false {
            text += "\nmanagement: not hexu-managed";
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schema_lists_the_actions() {
        let spec: Json = serde_json::from_str(include_str!("commands.json")).unwrap();
        let service = spec.arr("commands").iter().find(|c| c["name"] == "service");
        assert_eq!(service.unwrap()["args"][0]["enum"], json!(ACTIONS));
    }

    #[test]
    fn scheduled_task_reports_boot_and_daemon_state_independently() {
        let enabled =
            scheduled_task_enabled("<Task><Settings><Enabled>false</Enabled></Settings></Task>");
        let service = scheduled_task_status(enabled, Some(true));
        assert_eq!(service["enabled"], "disabled");
        assert_eq!(service["active"], "active");
        let enabled = scheduled_task_enabled(
            "<Task><Triggers><LogonTrigger><Enabled>false</Enabled></LogonTrigger></Triggers><Settings></Settings></Task>",
        );
        let service = scheduled_task_status(enabled, Some(false));
        assert_eq!(service["enabled"], "enabled");
        assert_eq!(service["active"], "inactive");
        let service = scheduled_task_status(None, None);
        assert_eq!(service["enabled"], "unknown");
        assert_eq!(service["active"], "unknown");
    }

    #[test]
    fn status_text_displays_running_and_boot_states() {
        for (active, enabled) in [
            ("active", "enabled"),
            ("inactive", "static"),
            ("failed", "disabled"),
            ("unknown", "unknown"),
        ] {
            let text = status_text(&json!({
                "unit": "paseo.service",
                "manager": "systemd",
                "active": active,
                "enabled": enabled,
                "path": "/home/test/.config/systemd/user/paseo.service",
                "exec": "/usr/bin/paseo-bun daemon run",
                "managed": false,
            }));
            assert!(text.contains(&format!("running: {active}\nboot: {enabled}")));
            assert!(text.contains("path: /home/test/.config/systemd/user/paseo.service"));
            assert!(text.contains("exec: /usr/bin/paseo-bun daemon run"));
            assert!(text.contains("not hexu-managed"));
        }
    }

    #[test]
    fn the_launch_agent_has_what_launchd_does_not_set() {
        let user = Path::new("/Users/me & co");
        let bin = Path::new("/Users/me & co/.local/bin");
        let body = agent(
            Path::new("/Users/me & co/.local/opt/hexu/current/hexu-server"),
            Path::new("/Users/me & co/.hexu/server/paseo"),
            user,
            bin,
        );
        for part in [
            "<key>Label</key><string>ai.hexu.service</string>",
            "<array><string>/Users/me &amp; co/.local/opt/hexu/current/hexu-server</string><string>daemon</string><string>run</string><string>--home</string><string>/Users/me &amp; co/.hexu/server/paseo</string></array>",
            "<key>EnvironmentVariables</key><dict><key>HOME</key><string>/Users/me &amp; co</string><key>PATH</key><string>/Users/me &amp; co/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string></dict>",
            "<key>RunAtLoad</key><true/>",
            "<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>",
            "<key>ThrottleInterval</key><integer>5</integer>",
            "<key>ProcessType</key><string>Interactive</string>",
        ] {
            assert_eq!(body.matches(part).count(), 1, "{part}\n{body}");
        }
        assert!(body.ends_with("</dict></plist>\n"), "{body}");
        assert_eq!(complete_agent(&body, user, bin), body);
        let custom = agent_environment(user, Path::new("/opt/tools/bin"));
        assert!(custom.contains("<string>/opt/tools/bin:/Users/me &amp; co/.local/bin:/opt/homebrew/bin:"));
    }

    #[test]
    fn an_earlier_launch_agent_gets_only_missing_keys() {
        let old = "<plist version=\"1.0\"><dict><key>Label</key><string>ai.hexu.service</string><key>EnvironmentVariables</key><dict><key>A</key><string>b</string></dict><key>RunAtLoad</key><true/><key>KeepAlive</key><false/></dict></plist>\n";
        let new = complete_agent(old, Path::new("/Users/me"), Path::new("/Users/me/.local/bin"));
        assert_eq!(
            new,
            old.replace(
                "</dict></plist>",
                "<key>ThrottleInterval</key><integer>5</integer>\n<key>ProcessType</key><string>Interactive</string>\n</dict></plist>"
            )
        );
        let restarts = old.replace("<key>KeepAlive</key><false/>", "<key>KeepAlive</key><true/>");
        let fixed = complete_agent(&restarts, Path::new("/Users/me"), Path::new("/Users/me/.local/bin"));
        let want = "<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>";
        assert_eq!(fixed, new.replace("<key>KeepAlive</key><false/>", want));
    }

    #[test]
    fn launchctl_tells_the_state_of_the_agent() {
        let print = |state: &str| {
            format!("gui/501/ai.hexu.service = {{\n\tactive count = 1\n\tpath = /Users/me/Library/LaunchAgents/ai.hexu.service.plist\n\ttype = LaunchAgent\n\tstate = {state}\n\n\tprogram = /bin/hexu-server\n\tendpoints = {{\n\t\tstate = running\n\t}}\n}}")
        };
        assert_eq!(agent_state(Some(0), &print("running")), "active");
        assert_eq!(agent_state(Some(0), &print("not running")), "inactive");
        assert_eq!(agent_state(Some(0), &print("spawn scheduled")), "inactive");
        assert_eq!(agent_state(Some(0), ""), "unknown");
        assert_eq!(agent_state(Some(113), ""), "inactive");
        assert_eq!(agent_state(Some(1), ""), "unknown");
        assert_eq!(agent_state(None, ""), "unknown");

        let list = |value: &str| {
            format!("disabled services = {{\n\t\t\"ai.hexu.service.other\" => disabled\n\t\t\"ai.hexu.service\" => {value}\n\t}}")
        };
        for (value, want) in [
            ("disabled", "disabled"),
            ("true", "disabled"),
            ("enabled", "enabled"),
            ("false", "enabled"),
        ] {
            assert_eq!(agent_enabled(Some(&list(value)), LABEL), want);
        }
        assert_eq!(agent_enabled(Some("disabled services = {\n\t}"), LABEL), "enabled");
        assert_eq!(agent_enabled(None, LABEL), "unknown");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ownership_checks_the_executable() {
        assert!(managed_exec(
            r#"-"/opt/custom prefix/bin/hexu-server" daemon run"#
        ));
        assert!(managed_exec("%h/.local/bin/hexud daemon run"));
        assert!(!managed_exec("/bin/paseo-bun daemon run"));
        assert!(!managed_exec("/bin/paseo daemon run --home /tmp/hexud"));
    }
}
