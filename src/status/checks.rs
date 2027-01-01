//! What `hexu doctor` checks besides the release and the running daemon: saved hosts, the service,
//! the daemon home, launchers, plugins with their helpers, and crash reports.
//!
//! Each check takes what it reads as arguments, so the tests cover every system on any of them.
//! Findings never hold a relay key or a pairing link, because people share the report.
use super::*;
use std::collections::BTreeMap;

pub(super) const ERROR: &str = "error";
pub(super) const WARNING: &str = "warning";
pub(super) const INFO: &str = "info";
/// How long a crash counts as recent, in seconds.
const RECENT: i64 = 7 * 86400;
const MIGRATE: &str = "hexu migrate --fix";
const REINSTALL_AGENT: &str =
    "hexu service stop; hexu service remove && hexu service install && hexu service start";

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Finding {
    pub id: &'static str,
    pub severity: &'static str,
    pub message: String,
    /// A shell command that fixes it.
    pub fix: Option<String>,
    /// What hexu-ui offers for it.
    pub action: Option<&'static str>,
}
impl Finding {
    fn new(severity: &'static str, id: &'static str, message: impl Into<String>) -> Self {
        Self {
            id,
            severity,
            message: message.into(),
            fix: None,
            action: None,
        }
    }
    fn fix(mut self, command: impl Into<String>) -> Self {
        self.fix = Some(command.into());
        self
    }
    fn action(mut self, action: &'static str) -> Self {
        self.action = Some(action);
        self
    }
    /// One of the `issues`, which have no severity of their own.
    pub fn of_issue(issue: &str) -> Self {
        if issue == "Paseo is not installed" {
            return Self::new(ERROR, "install.missing", "hexu-server is not installed.")
                .fix("hexu install");
        }
        if issue.starts_with("Outdated local skill:") {
            return Self::new(WARNING, "skills.outdated", issue).action("open_skills");
        }
        let broken = [
            "could not read the daemon status",
            "invalid daemon lock",
            "the daemon endpoint is unreachable",
        ]
        .iter()
        .any(|start| issue.starts_with(start));
        Self::new(if broken { ERROR } else { WARNING }, "daemon", issue)
    }
    pub fn json(&self, fix_command: Option<&str>) -> Json {
        json!({
            "id": self.id,
            "severity": self.severity,
            "message": self.message,
            "fix": self.fix,
            "fix_command": fix_command,
            "action": self.action,
        })
    }
    /// For `issues`, which older versions of hexu-ui show.
    pub fn issue(&self) -> String {
        match &self.fix {
            Some(fix) => format!("{} Fix: {fix}", self.message),
            None => self.message.clone(),
        }
    }
}

/// Text from a file, on one line and short. Texts that may hold a key are left out.
fn clean(text: &str) -> String {
    if ["key=", "#offer=", "#connect=", "password="].iter().any(|s| text.contains(s)) {
        return "(hidden)".into();
    }
    let line = text.split(|c: char| c.is_control() || c.is_whitespace());
    let line = line.filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
    line.chars().take(200).collect()
}

fn json_file(path: &Path) -> Json {
    read(path)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn connection_file(path: &Path, component: &str, out: &mut Vec<Finding>) -> Json {
    let problem = match fs::read(path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(value) => return value,
            Err(_) => "contains invalid JSON",
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Json::Null,
        Err(_) => "could not be read",
    };
    out.push(Finding::new(
        ERROR,
        "hosts.file",
        format!(
            "{component} connection file {} {problem}. Keep a copy of this file and restore it from a known-good backup to recover saved connections.",
            path.display()
        ),
    ));
    Json::Null
}

fn query_value<'a>(url: &'a str, name: &str) -> Option<&'a str> {
    let (_, query) = url.split('#').next()?.split_once('?')?;
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(key, value)| (key == name && !value.is_empty()).then_some(value))
}
/// Whether a relay address has the key of the daemon, without which the relay refuses it.
fn has_key(url: &str) -> bool {
    let fragment = url.split_once('#').map_or("", |(_, fragment)| fragment);
    query_value(url, "key").is_some()
        || ["offer=", "connect="]
            .iter()
            .any(|name| fragment.strip_prefix(name).is_some_and(|value| !value.is_empty()))
}
fn relay_route(url: &str) -> bool {
    (url.starts_with("wss://") || url.starts_with("ws://")) && query_value(url, "serverId").is_some()
}

/// Relay hosts of hexu-ui without a key. `saved` are the hosts of the daemon.
fn relay_hosts(ui: &Json, saved: &Json) -> Vec<Finding> {
    let linked = |id: &str| {
        !id.is_empty()
            && saved
                .as_array()
                .into_iter()
                .flatten()
                .any(|host| host.s("serverId") == id && has_key(host.s("connection")))
    };
    ui.arr("hosts")
        .iter()
        .filter_map(|host| {
            let urls = [host.s("wsUrl"), host.s("relayUrl")];
            if !host.yes("isRelay") && !urls.iter().any(|url| relay_route(url))
                || urls.iter().any(|url| has_key(url))
            {
                return None;
            }
            let id = [host.s("serverId"), query_value(urls[0], "serverId").unwrap_or(""), host.s("id")]
                .into_iter()
                .find(|id| !id.is_empty())
                .unwrap_or("");
            let name = if host.s("label").is_empty() { id } else { host.s("label") };
            let problem = format!(
                "The relay host \"{}\" has no encryption key, so hexu-ui cannot connect to it.",
                clean(name)
            );
            Some(if linked(id) {
                Finding::new(
                    ERROR,
                    "relay.missing_key",
                    format!("{problem} The daemon has a pairing link for this host: choose Repair in hexu-ui under Settings, Doctor."),
                )
                .action("repair_relay")
            } else {
                Finding::new(
                    ERROR,
                    "relay.missing_key",
                    format!("{problem} No pairing link is saved: pair the host again, or paste its pairing link in hexu-ui under Settings, Connection."),
                )
                .action("open_connection")
            })
        })
        .collect()
}

/// Hosts that the daemon last saw offline or that refused it.
fn remote_hosts(saved: &Json) -> Vec<Finding> {
    saved
        .as_array()
        .into_iter()
        .flatten()
        .filter(|host| host["enabled"] != false)
        .filter_map(|host| {
            let severity = match host.s("status") {
                "error" | "auth-failed" | "auth_failed" | "unauthorized" => ERROR,
                "offline" | "disconnected" => WARNING,
                _ => return None,
            };
            let name = ["label", "serverId", "registrationId"]
                .into_iter()
                .map(|key| host.s(key))
                .find(|name| !name.is_empty())
                .unwrap_or("unknown");
            let error = &host["error"];
            let reason = error.as_str().unwrap_or_else(|| error.s("message"));
            let reason = if reason.is_empty() {
                String::new()
            } else {
                format!(" ({})", clean(reason))
            };
            Some(
                Finding::new(
                    severity,
                    "host.unavailable",
                    format!(
                        "The remote host \"{}\" was last reported as {}{reason}.",
                        clean(name),
                        clean(host.s("status")),
                    ),
                )
                .action("open_connection"),
            )
        })
        .collect()
}

/// What a service file says.
#[derive(Debug, Default, PartialEq)]
struct Definition {
    /// The program and its arguments.
    words: Vec<String>,
    /// Of a LaunchAgent: settings that are missing or off.
    lacks: Vec<&'static str>,
    /// Of a LaunchAgent: whether its PATH exists but misses a folder with providers.
    short_path: bool,
}

/// The words of `ExecStart` without its prefixes. `%h` is the folder of the user.
fn exec_words(line: &str, user: &Path) -> Vec<String> {
    let mut words = vec![];
    let mut word = String::new();
    let (mut quote, mut open) = (None, false);
    for c in line.trim_start_matches(['-', '@', '+', '!', ':']).chars() {
        match quote {
            Some(q) if c == q => quote = None,
            None if c == '"' || c == '\'' => (quote, open) = (Some(c), true),
            None if c.is_whitespace() => {
                if open || !word.is_empty() {
                    words.push(std::mem::take(&mut word))
                }
                open = false
            }
            _ => word.push(c),
        }
    }
    if open || !word.is_empty() {
        words.push(word)
    }
    let user = user.to_string_lossy();
    words.iter().map(|w| w.replace("%h", &user)).collect()
}

/// What follows `<key>name</key>` in a property list.
fn plist_value<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    Some(text.split_once(&format!("<key>{name}</key>"))?.1.trim_start())
}
fn plist_strings(text: &str) -> Vec<String> {
    text.split("<string>")
        .skip(1)
        .filter_map(|part| part.split_once("</string>"))
        .map(|(value, _)| {
            [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&amp;", "&")]
                .iter()
                .fold(value.to_owned(), |text, (from, to)| text.replace(from, to))
        })
        .collect()
}

fn launch_agent(text: &str, bin: &Path) -> Definition {
    let block = |name: &str, close: &str| {
        plist_value(text, name).and_then(|rest| rest.split_once(close)).map(|(block, _)| block)
    };
    let mut words = block("ProgramArguments", "</array>").map(plist_strings).unwrap_or_default();
    if let Some(program) = plist_value(text, "Program").filter(|rest| rest.starts_with("<string>"))
        && let Some(program) = plist_strings(program).into_iter().next()
    {
        // launchd runs Program, and the first argument is only a name.
        drop(words.splice(..words.len().min(1), [program]));
    }
    let on = |name: &str| plist_value(text, name).is_some_and(|v| !v.starts_with("<false"));
    let mut lacks: Vec<_> = ["RunAtLoad", "KeepAlive"].into_iter().filter(|key| !on(key)).collect();
    let path = block("EnvironmentVariables", "</dict>")
        .and_then(|env| plist_value(env, "PATH"))
        .and_then(|value| plist_strings(value).into_iter().next());
    let short_path = match path {
        None => {
            lacks.push("EnvironmentVariables.PATH");
            false
        }
        Some(path) => {
            let has = |found: &dyn Fn(&str) -> bool| path.split(':').any(found);
            // Homebrew is in /usr/local on Intel Macs.
            !has(&|dir| dir == "/opt/homebrew/bin" || dir == "/usr/local/bin")
                || !has(&|dir| Path::new(dir) == bin || dir.ends_with("/.local/bin"))
        }
    };
    Definition { words, lacks, short_path }
}

/// Whether the folder in `path` is not the one of the real program. Servers up to 1.0.3 look for
/// their other programs beside the link and do not start on macOS.
fn is_linked_elsewhere(path: &Path) -> bool {
    path.is_symlink()
        && path.canonicalize().ok().and_then(|real| real.parent().map(Path::to_owned))
            != path.parent().and_then(|dir| dir.canonicalize().ok())
}

/// The problems in a service file. `upstream` is `~/.paseo`, and `shared` whether that is the folder
/// of hexu too.
fn service_file(unit: &str, def: &Definition, launchd: bool, upstream: &Path, shared: bool) -> Vec<Finding> {
    let mut out = vec![];
    if let Some(program) = def.words.first().map(Path::new) {
        let name = program.file_stem().unwrap_or_default();
        if name == install::OLD_SERVER {
            out.push(
                Finding::new(
                    WARNING,
                    "service.legacy_program",
                    format!("{unit} runs the former program name {}, not hexu-server.", program.display()),
                )
                .fix(MIGRATE)
                .action("migrate"),
            )
        }
        if program.is_absolute() && !program.exists() {
            out.push(
                Finding::new(
                    ERROR,
                    "service.missing_program",
                    format!("{unit} runs {}, which does not exist.", program.display()),
                )
                .fix(format!("hexu install && {MIGRATE}"))
                .action("migrate"),
            )
        } else if launchd && is_linked_elsewhere(program) {
            out.push(
                Finding::new(
                    WARNING,
                    "service.linked_program",
                    format!(
                        "{unit} runs the link {}. hexu-server 1.0.3 and older cannot start from a link on macOS.",
                        program.display()
                    ),
                )
                .fix(MIGRATE)
                .action("migrate"),
            )
        }
    }
    let dir = def.words.iter().enumerate().find_map(|(i, word)| match word.strip_prefix("--home") {
        Some("") => def.words.get(i + 1).map(String::as_str),
        Some(rest) => rest.strip_prefix('='),
        None => None,
    });
    if dir.is_some_and(|dir| Path::new(dir) == upstream) {
        out.push(
            Finding::new(
                if shared { INFO } else { WARNING },
                "service.legacy_home",
                format!(
                    "{unit} uses the daemon home {}, not ~/.hexu/server/paseo{}.",
                    upstream.display(),
                    if shared { ", which is the same folder" } else { "" },
                ),
            )
            .fix(MIGRATE)
            .action("migrate"),
        )
    }
    if !def.lacks.is_empty() {
        out.push(
            Finding::new(
                WARNING,
                "service.incomplete_agent",
                format!(
                    "{unit} does not set {}, so the daemon may not start at login, restart after a crash or find providers.",
                    def.lacks.join(", ")
                ),
            )
            .fix(REINSTALL_AGENT),
        )
    }
    if def.short_path {
        out.push(
            Finding::new(
                WARNING,
                "service.short_path",
                format!("The PATH in {unit} lacks the Homebrew folder or ~/.local/bin, so the daemon may not find providers."),
            )
            .fix(REINSTALL_AGENT),
        )
    }
    out
}

/// The exit code of an agent that `launchctl print` shows as stopped after a failure.
fn launchd_failure(text: &str) -> Option<&str> {
    let value = |name: &str| text.lines().find_map(|line| line.trim().strip_prefix(name));
    if value("state = ") == Some("running") {
        return None;
    }
    let code = value("last exit code = ")?.split(':').next()?.trim();
    code.parse::<i64>().is_ok_and(|code| code != 0).then_some(code)
}

/// Whether the daemon starts on its own. `failure` is the reason that the service manager gives.
fn service_state(service: &Json, failure: Option<&str>, running: bool, can_install: bool) -> Vec<Finding> {
    let unit = service.s("unit");
    let (enabled, active) = (service.s("enabled"), service.s("active"));
    let own = unit.to_lowercase().starts_with("hexu") || unit.starts_with("ai.hexu.");
    // A disabled service of upstream Paseo only waits for switching back.
    if service.is_null() || !own && enabled == "disabled" && active != "active" {
        if !running {
            return vec![];
        }
        let problem = "hexu-server runs without a background service, so it does not come back after a crash or a restart of this computer.";
        return vec![if can_install {
            Finding::new(WARNING, "service.missing", problem)
                .fix("hexu service install")
                .action("install_service")
        } else {
            Finding::new(INFO, "service.missing", format!("{problem} hexu found no service manager here."))
        }];
    }
    let mut out = vec![];
    if active == "failed" || failure.is_some() {
        let reason = failure.map(|s| format!(" ({})", clean(s))).unwrap_or_default();
        out.push(
            Finding::new(ERROR, "service.failed", format!("The service {unit} fails{reason}. See: hexu logs"))
                .fix("hexu service restart"),
        )
    } else if active == "inactive" && running {
        out.push(
            Finding::new(
                WARNING,
                "service.inactive",
                format!("The service {unit} is stopped, and hexu-server was started without it."),
            )
            .fix("hexu stop && hexu service start"),
        )
    } else if active == "inactive" {
        out.push(
            Finding::new(WARNING, "service.inactive", format!("The service {unit} is stopped."))
                .fix("hexu service start"),
        )
    }
    if enabled == "disabled" {
        out.push(
            Finding::new(
                WARNING,
                "service.disabled",
                format!("The service {unit} is disabled, so hexu-server does not start with this computer."),
            )
            .fix("hexu service enable"),
        )
    }
    out
}

fn service(p: &Paths, running: bool, layout: &Layout) -> Vec<Finding> {
    let service = service::status(|| Some(running));
    let user = home();
    let unit = service.s("unit");
    let manager = service.s("manager");
    let failure = match manager {
        "launchd" => service::query(
            "launchctl",
            &["print", &format!("gui/{}/{}", user_id(), unit.trim_end_matches(".plist"))],
        )
        .and_then(|text| launchd_failure(&text).map(|code| format!("last exit code {code}"))),
        // Between two starts of a program that fails, a unit is neither active nor failed.
        "systemd" => service::query("systemctl", &["--user", "show", unit, "-p", "SubState"])
            .filter(|state| state == "SubState=auto-restart")
            .map(|_| "it ends and starts again".into()),
        _ => None,
    };
    let can_install = !cfg!(target_os = "linux") || Path::new("/run/systemd/system").exists();
    let mut out = service_state(&service, failure.as_deref(), running, can_install);
    let def = match manager {
        "launchd" => read(service.s("path")).map(|text| launch_agent(&text, &p.bin)),
        "systemd" => service["exec"].as_str().and_then(|exec| exec.lines().last()).map(|line| Definition {
            words: exec_words(line, &user),
            ..Default::default()
        }),
        _ => None,
    };
    // Upstream Paseo has its own program and home.
    if let Some(def) = def.filter(|def| {
        let program = def.words.first().map(Path::new).and_then(Path::file_stem);
        unit == service::UNIT
            || unit.starts_with("ai.hexu.")
            || program.is_some_and(|n| n == install::SERVER || n == install::OLD_SERVER)
    }) {
        out.extend(service_file(unit, &def, manager == "launchd", &layout.upstream, layout.shared()))
    }
    out
}
fn user_id() -> u32 {
    #[cfg(unix)]
    return unsafe { libc::getuid() };
    #[cfg(windows)]
    return 0;
}

/// The names of the daemon home. `old` is `~/.hexu/paseo` of hexu 1.1.10 and older.
fn daemon_home(layout: &Layout, old: &Path) -> Vec<Finding> {
    let exists = |path: &Path| path.symlink_metadata().is_ok();
    let broken = |path: &Path| exists(path) && !path.exists();
    let mut out = vec![];
    for path in [&layout.home, &layout.upstream] {
        if broken(path) {
            out.push(
                Finding::new(
                    ERROR,
                    "home.broken_link",
                    format!("{} is a link to a folder that does not exist. Connect its drive, or delete the link.", path.display()),
                ),
            )
        }
    }
    if !out.is_empty() {
        return out;
    }
    if layout.split() {
        out.push(
            Finding::new(
                WARNING,
                "home.split",
                format!(
                    "{} and {} are separate folders, so hexu and upstream Paseo show different sessions. hexu does not join them, because both hold data.",
                    layout.home.display(),
                    layout.upstream.display()
                ),
            ),
        )
    } else if !exists(&layout.home) && (exists(old) || exists(&layout.upstream)) {
        out.push(
            Finding::new(
                WARNING,
                "home.unmigrated",
                format!("{} does not exist yet, and hexu still uses an earlier daemon home.", layout.home.display()),
            )
            .fix(MIGRATE)
            .action("migrate"),
        )
    }
    let same = |a: &Path, b: &Path| matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b);
    if exists(&layout.home) && old.is_dir() && !same(old, &layout.home) {
        out.push(Finding::new(
            WARNING,
            "home.leftover",
            format!(
                "{} is left from an earlier hexu and is not the daemon home. Check it for data that you need, then delete it.",
                old.display()
            ),
        ))
    }
    out
}

/// Launchers from before hexu-server had its name, and a release link that leads nowhere.
fn links(p: &Paths) -> Vec<Finding> {
    let mut out = vec![];
    let current = p.opt.join("current");
    let gone = match p.release() {
        Some(release) => !release.is_dir(),
        None => current.symlink_metadata().is_ok(),
    };
    if gone {
        out.push(
            Finding::new(
                ERROR,
                "install.broken_current",
                format!("{} does not lead to an installed release.", current.display()),
            )
            .fix("hexu install"),
        )
    }
    // Another program may have the former name too.
    let Some(target) = p.target(install::OLD_SERVER).filter(|t| !t.as_os_str().is_empty()) else {
        return out;
    };
    let old = p.link(install::OLD_SERVER);
    let new = p.link(install::SERVER);
    if !old.exists() || !target.exists() {
        out.push(
            Finding::new(
                WARNING,
                "links.stale_hexud",
                format!("{} has the former name of hexu-server and leads nowhere.", old.display()),
            )
            .fix("hexu install"),
        )
    } else if new.symlink_metadata().is_err() {
        out.push(
            Finding::new(
                WARNING,
                "links.legacy_hexud",
                format!("{} is missing. Only {}, its former name, exists.", new.display(), old.display()),
            )
            .fix("hexu install"),
        )
    } else {
        out.push(Finding::new(
            INFO,
            "links.legacy_hexud",
            format!(
                "{} is the former name of hexu-server. Delete it when no script or service uses it.",
                old.display()
            ),
        ))
    }
    out
}

/// The launchers that a shell finds. `dirs` is its PATH.
fn search_path(p: &Paths, dirs: &[PathBuf]) -> Vec<Finding> {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let bin = real(&p.bin);
    if !dirs.iter().any(|dir| real(dir) == bin) {
        return vec![
            Finding::new(
                WARNING,
                "path.missing",
                format!("{} is not on PATH, so shells do not find hexu and hexu-server.", p.bin.display()),
            )
            .fix(if cfg!(windows) {
                format!("setx PATH \"{};%PATH%\"", p.bin.display())
            } else {
                format!("export PATH=\"{}:$PATH\"", p.bin.display())
            }),
        ];
    }
    let mut out = vec![];
    for name in ["hexu", install::SERVER, "paseo"] {
        let own = if name == "hexu" {
            p.bin.join(format!("hexu{EXE}"))
        } else if p.target(name).is_some_and(|t| !t.as_os_str().is_empty()) {
            p.link(name)
        } else {
            continue;
        };
        if !own.exists() {
            continue;
        }
        let first = dirs.iter().find_map(|dir| {
            [format!("{name}{EXE}"), format!("{name}.cmd")]
                .iter()
                .take(if cfg!(windows) { 2 } else { 1 })
                .map(|file| dir.join(file))
                .find(|file| file.is_file())
        });
        if let Some(first) = first
            && first.parent().is_none_or(|dir| real(dir) != bin)
            && real(&first) != real(&own)
        {
            out.push(
                Finding::new(
                    WARNING,
                    "path.shadowed",
                    format!("PATH finds {} before {}.", first.display(), own.display()),
                )
                .fix(MIGRATE)
                .action("migrate"),
            )
        }
    }
    out
}

fn enabled_plugins(config: &Json) -> BTreeMap<&str, &Json> {
    if config["pluginsEnabled"] == false {
        return Default::default();
    }
    config["plugins"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, entry)| entry["enabled"] != false)
        .map(|(id, entry)| (id.as_str(), entry))
        .collect()
}

/// Local copies that run in place of a bundled plugin, or beside it. `bundled` are its IDs.
fn duplicate_plugins(config: &Json, bundled: &[String], dir: &Path) -> Vec<Finding> {
    let on = enabled_plugins(config);
    let mut out = vec![];
    for id in bundled {
        let old = plugins::legacy_id(id).filter(|old| on.contains_key(old.as_str()));
        if let Some(old) = old
            && on.contains_key(id.as_str())
        {
            out.push(
                Finding::new(
                    WARNING,
                    "plugin.duplicate",
                    format!("The plugins {id} and {old} are the same plugin under two names, and both are on. Turn off {old}."),
                )
                .action("open_plugins"),
            )
        }
        let path = on.get(id.as_str()).and_then(|entry| entry["path"].as_str()).unwrap_or("");
        if path.is_empty() {
            continue;
        }
        let path = plugins::located(path);
        if path.is_dir() && !path.starts_with(dir.join(plugins::UI_ROOT)) && !path.join(plugins::MARK).exists() {
            out.push(
                Finding::new(
                    WARNING,
                    "plugin.shadows_bundled",
                    format!(
                        "The plugin {id} runs from {}, a local copy in place of the bundled one. It gets no updates with hexu-server.",
                        path.display()
                    ),
                )
                .action("open_plugins"),
            )
        }
    }
    out
}

/// Plugins that are on but whose own program is missing. `dirs` are the folders to look in.
fn plugin_helpers(config: &Json, dirs: &[PathBuf]) -> Vec<Finding> {
    let on = enabled_plugins(config);
    let mut out = vec![];
    for (id, old, program) in [
        ("agent-freeze", "agent-freeze", "hexu-agent-freeze"),
        ("parquet", "paseo-parquet", "hexu-parquet"),
    ] {
        let Some(entry) = on.get(id).or_else(|| on.get(old)) else {
            continue;
        };
        if dirs.iter().any(|dir| dir.join(format!("{program}{EXE}")).is_file()) {
            continue;
        }
        let source = ["server", "writer"]
            .map(|dir| plugins::located(entry.s("path")).join(dir))
            .into_iter()
            .find(|dir| !entry.s("path").is_empty() && dir.join("Cargo.toml").is_file());
        out.push(
            Finding::new(
                ERROR,
                "plugin.missing_helper",
                format!("The plugin {id} is on, but its program {program} is not installed, so it does not work."),
            )
            .fix(match source {
                // The Parquet plugin looks for its program only there.
                Some(dir) if id == "parquet" => {
                    format!("cargo install --locked --root ~/.local --path \"{}\"", dir.display())
                }
                Some(dir) => format!("cargo install --locked --path \"{}\"", dir.display()),
                None => "hexu update".into(),
            })
            .action("open_plugins"),
        )
    }
    out
}
fn helper_dirs(p: &Paths) -> Vec<PathBuf> {
    let user = home();
    let mut dirs: Vec<PathBuf> = ["HEXU_FREEZE_HELPER", "HEXU_PARQUET_WRITER"]
        .iter()
        .filter_map(|name| Path::new(&var(name)?).parent().map(Path::to_owned))
        .collect();
    dirs.push(p.active());
    dirs.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
    dirs.extend([
        p.bin.clone(),
        user.join(".local/bin"),
        var("CARGO_HOME").map_or_else(|| user.join(".cargo"), PathBuf::from).join("bin"),
    ]);
    dirs
}

/// Plugins that the daemon could not start, from its list of plugins.
fn failed_plugins(list: &[Json]) -> Vec<Finding> {
    list.iter()
        .filter(|plugin| plugin["enabled"] != false && plugin["status"] == "failed")
        .map(|plugin| {
            let reason = match plugin.s("error") {
                "" => String::new(),
                error => format!(": {}", clean(error)),
            };
            let mut message = format!("The plugin {} did not start{reason}", clean(plugin.s("id")));
            let path = Path::new(plugin.s("path"));
            if plugin["id"] == "alias"
                && plugin.s("error").starts_with("Plugin entry points are missing:")
                && path.is_absolute()
                && json_file(&path.join(plugins::MARK))["id"] == "alias"
            {
                message.push_str(". If you switched to upstream Paseo, restore its Alias plugin entry in config.json and keep the saved settings in place. See https://github.com/hexuai/hexu/blob/main/docs/migration.md#restore-the-original-alias-plugin");
            }
            Finding::new(ERROR, "plugin.failed", message).action("open_plugins")
        })
        .collect()
}
/// What the daemon says about its plugins, or nothing if it does not answer.
fn running_plugins(c: &Cli, p: &Paths) -> Vec<Json> {
    let ask = || -> Result<Vec<Json>> {
        let mut session = ws::Session::connect(c, p, true)?;
        let id = session.id("hexu");
        session.send(json!({"type": "plugin.list.request", "requestId": id}))?;
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            match session.next(until.saturating_duration_since(Instant::now()))? {
                ws::Frame::Json(reply) if reply["payload"]["requestId"] == id => {
                    return Ok(reply["payload"].arr("plugins").to_vec());
                }
                ws::Frame::Tick | ws::Frame::Closed => return Ok(vec![]),
                _ => {}
            }
        }
    };
    ask().unwrap_or_default()
}

/// Crashes of the last days in the folders `dirs`, by component. `now` is in Unix seconds.
fn crashes(dirs: &[PathBuf], now: i64) -> Vec<Finding> {
    let mut counts = BTreeMap::<&str, usize>::new();
    for file in dirs.iter().flat_map(files::list) {
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if file.extension().is_none_or(|ext| ext != "json")
            || !file.metadata().is_ok_and(|m| m.is_file() && m.len() < 4 << 20)
        {
            continue;
        }
        let log = json_file(&file);
        if !log.is_object() {
            continue;
        }
        let times = log.arr("times");
        let recent = if times.is_empty() {
            let changed = file.metadata().and_then(|m| m.modified()).ok();
            usize::from(changed.is_some_and(|t| now - DateTime::<Utc>::from(t).timestamp() < RECENT))
        } else {
            times.iter().filter(|t| t.as_i64().is_some_and(|t| now - t < RECENT)).count()
        };
        let component = match log.s("component") {
            "" if log["kind"] == "cli" || log.s("message").starts_with("hexu CLI:") => "hexu CLI",
            "" if log["kind"] == "daemon" || name.starts_with("paseo-") || name.starts_with("hexu-server-") => "hexu-server",
            "" => "hexu-ui",
            "hexu" | "hexu-cli" | "hexu_cli" => "hexu CLI",
            "hexu-ui" | "hexu_ui" => "hexu-ui",
            "hexud" | "hexu-server" | "hexu_server" | "paseo" | "hexu-paseo" => "hexu-server",
            _ => "another component",
        };
        if recent > 0 {
            *counts.entry(component).or_default() += recent
        }
    }
    counts
        .into_iter()
        .map(|(component, count)| {
            Finding::new(
                WARNING,
                "crash.recent",
                format!(
                    "{component} crashed {} in the last 7 days. See Settings, Bug reports in hexu-ui.",
                    if count == 1 { "once".into() } else { format!("{count} times") }
                ),
            )
            .action("open_bug_reports")
        })
        .collect()
}

/// All findings. `daemon` is its status, or null if it is unknown.
pub(super) fn all(c: &Cli, p: &Paths, config: &Json, daemon: &Json) -> Vec<Finding> {
    let user = home();
    let hexu = paseo_home::hexu_home(&user);
    let layout = Layout::new(&user);
    let installed = p.binary().is_some();
    let running = pid(daemon).is_some();
    let mut out = Vec::new();
    let saved = connection_file(&p.home.join("hosts.json"), "hexu-server", &mut out);
    let ui = connection_file(&hexu.join("ui/config.json"), "hexu-ui", &mut out);
    out.extend(relay_hosts(&ui, &saved));
    out.extend(remote_hosts(&saved));
    // A home that --home names is for tests, and the service is not about it.
    if c.get("home").is_none() {
        if installed && !daemon.yes("desktopManaged") {
            out.extend(service(p, running, &layout))
        }
        if p.home == layout.current() {
            out.extend(daemon_home(&layout, &hexu.join("paseo")))
        }
    }
    out.extend(links(p));
    if installed {
        let dirs: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
        out.extend(search_path(p, &dirs))
    }
    if let Some(release) = p.release() {
        let bundled: Vec<_> = plugins::bundled(&release).into_iter().map(|(id, _)| id).collect();
        out.extend(duplicate_plugins(config, &bundled, &p.home.join("plugins")))
    }
    out.extend(plugin_helpers(config, &helper_dirs(p)));
    // PASEO_HOST would lead to another daemon.
    if running && daemon["connectedDaemon"] == "reachable" && var("PASEO_HOST").is_none() {
        out.extend(failed_plugins(&running_plugins(c, p)))
    }
    let reports = [hexu.join("crashes"), hexu.join("ui/crashes"), hexu.join("ui/crashes/hexu")];
    out.extend(crashes(&reports, Utc::now().timestamp()));
    out
}

#[cfg(test)]
mod tests;
