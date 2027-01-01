use super::*;
use std::collections::HashSet;
fn sample(path: &Path) -> String {
    let mut bytes = vec![];
    if path.is_file()
        && let Ok(f) = fs::File::open(path)
    {
        let _ = f.take(8192).read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
fn unpack() -> PathBuf {
    if let Some(v) = var("HEXUD_DIR") {
        return resolve(v);
    }
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join("AppData/Local"))
    } else {
        var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join(".local/share"))
    };
    base.join("hexud")
}
pub(super) fn classify(p: &Paths, path: &Path) -> (&'static str, Option<PathBuf>) {
    let link = fs::read_link(path).ok();
    let real = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    if let Some(t) = &link
        && !path.exists()
    {
        return (
            if t.starts_with(&p.opt) {
                "hexu-broken-symlink"
            } else {
                "broken-symlink"
            },
            link,
        );
    }
    if path.parent() == Some(&p.bin) {
        if path == p.bin.join(format!("hexu{EXE}")) {
            return ("hexu-managed", link);
        }
        for n in ["paseo", "hexud", "hexu-server", "hexu-ui"] {
            if path == p.link(n)
                && let Some(t) = p.target(n).filter(|t| !t.as_os_str().is_empty())
            {
                return ("hexu-managed", Some(t));
            }
        }
    }
    if real.starts_with(&p.opt) {
        return ("hexu-stale", link);
    }
    let data = sample(path);
    let text = format!("{} {} {data}", path.display(), real.display())
        .replace('\\', "/")
        .to_lowercase();
    let kind = if real.starts_with(unpack()) {
        "standalone-unpack"
    } else {
        [
            ("nix", &["/nix/", "nix-profile"][..]),
            ("homebrew", &["/homebrew/", "/cellar/", "/linuxbrew/"]),
            ("bun-global", &[".bun/"]),
            ("pnpm-global", &["pnpm"]),
            ("yarn-global", &["yarn"]),
            ("scoop", &["/scoop/"]),
            ("chocolatey", &["/chocolatey/"]),
            ("winget", &["/winget/"]),
            (
                "version-manager",
                &[
                    ".nvm/", ".fnm/", ".volta/", ".asdf/", "/mise/", ".nodenv/", ".proto/",
                ],
            ),
            (
                "npm-global",
                &["node_modules", "@getpaseo/cli", ".npm-global", "/npm/"],
            ),
            ("system-package", &["/usr/lib/hexu", "/usr/bin/paseo"]),
            ("system-path", &["/usr/bin/", "/usr/local/bin/"]),
        ]
        .into_iter()
        .find_map(|(k, patterns)| patterns.iter().any(|x| text.contains(x)).then_some(k))
        .unwrap_or(
            if data.starts_with("#!") && (text.contains("node") || text.contains("bun")) {
                "js-shim"
            } else {
                "foreign"
            },
        )
    };
    (kind, link.or(Some(real)))
}
fn path_dirs() -> Vec<PathBuf> {
    env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect()
}
fn present(name: &str) -> bool {
    path_dirs()
        .iter()
        .any(|d| d.join(format!("{name}{EXE}")).is_file())
}
pub(super) fn writable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        path.metadata()
            .is_ok_and(|m| m.uid() == unsafe { libc::getuid() } && m.mode() & 0o200 != 0)
    }
    #[cfg(windows)]
    {
        path.metadata().is_ok_and(|m| !m.permissions().readonly())
    }
}
impl Plan {
    pub(super) fn environment(&mut self, p: &Paths) {
        let mut seen = HashSet::new();
        let mut found = false;
        let none = Path::new("");
        for (i, dir) in path_dirs().iter().enumerate() {
            if !seen.insert(dir.canonicalize().unwrap_or_else(|_| resolve(dir))) {
                continue;
            }
            found |= dir == &p.bin;
            for n in ["paseo", "hexu-server", "hexud", "paseo-bun", "hexu", "hexu-ui"] {
                for ext in if cfg!(windows) {
                    &[".exe", ".cmd", ".bat", ".ps1"][..]
                } else {
                    &[""]
                } {
                    let path = dir.join(format!("{n}{ext}"));
                    if path.symlink_metadata().is_err() || path.is_dir() {
                        continue;
                    }
                    let (kind, target) = classify(p, &path);
                    let shadow = !found && kind != "hexu-managed";
                    self.entries.push(json!({
                        "name": n,
                        "path": path,
                        "dir_index": i,
                        "kind": kind,
                        "target": target,
                        "shadows_hexu": shadow,
                    }));
                    let finding = match (n, shadow) {
                        _ if dir == &p.bin => None,
                        ("hexu", true) => Some(("path.shadowed_hexu", "blocker")),
                        ("hexu", false) => Some(("path.duplicate_hexu", "warning")),
                        ("paseo", true) => Some(("path.shadowed_paseo", "blocker")),
                        ("hexu-server", true) => Some(("path.shadowed_hexu_server", "blocker")),
                        ("hexud", true) => Some(("path.shadowed_hexud", "blocker")),
                        ("hexu-ui", true) => Some(("path.shadowed_hexu_ui", "warning")),
                        ("paseo-bun", _) => Some(("path.paseo_bun_present", "warning")),
                        ("paseo", _) if dir != &p.bin && kind != "hexu-managed" => {
                            Some(("path.extra_paseo", "warning"))
                        }
                        _ => None,
                    };
                    if let Some((id, severity)) = finding {
                        self.finding(
                            id,
                            severity,
                            &path,
                            kind,
                            format!("Found {n} on PATH: {}", path.display()),
                            if shadow {
                                "This command takes precedence over the hexu launcher."
                            } else {
                                "Check which installation your shell uses."
                            },
                            &format!("which -a {n}"),
                        )
                    }
                    let package = match kind {
                        "version-manager" => Some("version_manager_shim".into()),
                        "scoop" | "chocolatey" | "npm-global" | "bun-global" | "pnpm-global"
                        | "yarn-global" => Some(key(kind)),
                        _ => None,
                    };
                    if let Some(pkg) = package {
                        self.finding(
                            &format!("packages.{pkg}"),
                            "warning",
                            &path,
                            kind,
                            format!("{kind} installation of {n}"),
                            "Remove unused installations with their package manager.",
                            "",
                        )
                    }
                }
            }
        }
        if !found {
            self.finding(
                "path.missing_prefix_bin",
                "blocker",
                &p.bin,
                "path",
                format!("{} is not on PATH", p.bin.display()),
                format!("Commands installed by hexu (hexu, hexu-ui, paseo) will not be found in shells until {} is added to PATH.",p.bin.display()),
                &if cfg!(windows) {
                    format!("setx PATH \"{};%PATH%\"",p.bin.display())
                }else if var("SHELL").is_some_and(|s|s.ends_with("/fish")){
                   format!("fish_add_path \"{}\"",p.bin.display())
                } else {
                    format!("export PATH=\"{}:$PATH\"", p.bin.display())
                },
            )
        }
        for (program, args, kind) in [
            ("pacman", &["-Q"][..], "pacman_paseo"),
            ("dpkg-query", &["-W", "-f=${Package}\\n"], "dpkg_paseo"),
            ("rpm", &["-qa"], "rpm_paseo"),
            ("brew", &["list", "--versions"], "homebrew"),
            ("nix", &["profile", "list"], "nix_profile"),
            ("flatpak", &["list", "--app"], "flatpak_paseo"),
        ] {
            if present(program)
                && let Some(s) = service::query(program, args)
            {
                for line in s.lines().filter(|l| {
                    l.to_lowercase().contains("paseo") || program == "pacman" && l.starts_with("hexu")
                }) {
                    let k = if line.starts_with("hexu") {
                        "pacman_hexu"
                    } else {
                        kind
                    };
                    self.finding(
                        &format!("packages.{k}"),
                        "warning",
                        none,
                        program,
                        format!("{program} package: {line}"),
                        "Review system packages before changing launchers.",
                        "",
                    )
                }
            }
        }
        for path in [
            PathBuf::from("/Applications/Paseo.app"),
            home().join("Applications/Paseo.app"),
        ] {
            if path.exists() {
                self.finding(
                    "packages.desktop_app",
                    "warning",
                    &path,
                    "Paseo",
                    "Paseo desktop app installed",
                    "Check whether the desktop app manages your daemon.",
                    "",
                )
            }
        }
        for rc in [
            ".bashrc",
            ".bash_profile",
            ".zshrc",
            ".zprofile",
            ".profile",
            ".config/fish/config.fish",
            ".config/nushell/config.nu",
            ".claude.json",
            ".codex/config.toml",
            ".cursor/mcp.json",
            ".config/opencode/opencode.json",
        ] {
            let path = home().join(rc);
            for (i, l) in sample(&path).lines().enumerate() {
                let l = l.trim();
                if l.starts_with('#') {
                    continue;
                }
                let id = if l.contains("paseo-bun")
                    || l.contains("@getpaseo/cli")
                    || l.contains("npx paseo")
                {
                    if rc.contains("config.toml") || rc.ends_with(".json") {
                        "environment.agent_config_old_paseo"
                    } else {
                        "shell.legacy_reference"
                    }
                } else if [
                    "alias paseo",
                    "alias hexu=",
                    "function paseo",
                    "function hexu ",
                    "paseo()",
                    "hexu()",
                ]
                .iter()
                .any(|s| l.starts_with(s))
                {
                    "shell.alias_or_function"
                } else if ["HEXU_PREFIX=", "PASEO_HOME=", "HEXUD_DIR="]
                    .iter()
                    .any(|s| l.contains(s))
                {
                    "shell.env_override"
                } else {
                    continue;
                };
                self.finding(
                    id,
                    "warning",
                    &path,
                    &format!("line {}", i + 1),
                    format!("Check {}:{}", path.display(), i + 1),
                    "This reference can override the selected installation.",
                    "",
                )
            }
        }
        if !present("git") {
            self.finding(
                "environment.missing_git",
                "blocker",
                none,
                "PATH",
                "git is missing",
                "The daemon requires Git.",
                "Install git",
            )
        }
        if cfg!(target_os = "linux") {
            if !Path::new("/sys/fs/cgroup/cgroup.controllers").exists()
                || !Path::new("/run/systemd/system").exists()
                    && !writable(Path::new("/sys/fs/cgroup"))
            {
                self.finding(
                    "environment.cgroup_v2_unavailable",
                    "info",
                    Path::new("/sys/fs/cgroup"),
                    "cgroup",
                    "Linux cgroup v2 daemon limits are unavailable",
                    "Without systemd user scopes or a writable cgroup v2 hierarchy, hexu start degrades to per-process ulimit instead of aggregate memory/CPU limits.",
                    "",
                )
            }
            let tools = ["bwrap", "socat"]
                .into_iter()
                .filter(|k| !present(k))
                .collect::<Vec<_>>();
            if !tools.is_empty() {
                self.finding(
                    "environment.missing_sandbox_tools",
                    "info",
                    none,
                    "env",
                    format!("Optional Linux sandbox tool(s) not on PATH: {}",tools.join(", ")),
                    "Claude Code sandboxing, Bug Reports sandboxing, and hexu mount options require bubblewrap (bwrap) and socat.",
                    "",
                )
            }
            if let Some(v) = service::query("getconf", &["GNU_LIBC_VERSION"])
                .and_then(|s| s.strip_prefix("glibc 2.")?.parse::<u16>().ok())
                .filter(|v| *v < 28)
            {
                self.finding(
                    "environment.glibc_too_old",
                    "blocker",
                    none,
                    "glibc",
                    format!("glibc 2.{v} is too old"),
                    "Use glibc 2.28 or newer.",
                    "",
                )
            }
        }
    }
    pub(super) fn daemon(&mut self, c: &Cli, p: &Paths) {
        let path = p.home.join("paseo.pid");
        let lock: Json = read(&path)
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let mut state = daemon::observe(p).unwrap_or_default();
        if daemon::pid(&state).is_none()
            && let Some(id) = daemon::pid(&lock)
            && lock["startedAt"].is_string()
        {
            if ws::valid_lock(&lock) {
                state = lock
            } else {
                self.finding("daemon.stale_pid_lock","warning",&path,"paseo-home",format!("Stale daemon PID lock at {} (PID {id} is not running)",path.display()),"An abandoned paseo.pid file from a crashed process or earlier boot can confuse status checks.","");
                self.fix(
                    "daemon.remove_stale_pid",
                    "remove_stale_pid",
                    &path,
                    "Remove stale PID lock",
                    false,
                    Fix::Remove,
                )
            }
        }
        let pid = daemon::pid(&state);
        if let Some(id) = pid {
            let exe = status::executable(id);
            let rel = exe.as_ref().and_then(|x| daemon::release_of(p, x));
            if state.yes("desktopManaged") {
                self.finding(
                    "daemon.desktop_managed",
                    "blocker",
                    &p.home,"desktop-app",format!("Running daemon (PID {id}) is managed by the Paseo desktop app"),
                    "Stopping it without quitting the Paseo desktop app causes the app to respawn its own daemon. Quit the desktop app before switching.",
                    &format!("quit the Paseo desktop app, then run: hexu start --home \"{}\"",p.home.display())
                )
            } else if rel.is_none() {
                let path = exe.as_deref().unwrap_or(&p.home);
                let cmd = sample(&PathBuf::from(format!("/proc/{id}/cmdline")));
                let source = if path.starts_with(unpack()) {
                    "standalone hexu-server".into()
                } else if path.starts_with("/usr/lib/hexu") {
                    "system-packaged hexu".into()
                } else if path.file_stem().is_some_and(|n| n == "bun") || cmd.contains("paseo-bun")
                {
                    "Paseo Bun".into()
                } else if path.file_stem().is_some_and(|n| n == "node")
                    || cmd.contains("node_modules")
                {
                    "Node.js Paseo".into()
                } else if exe.is_some() {
                    format!("another installation ({})", path.display())
                } else {
                    "another installation".into()
                };
                let ancestor = daemon::ancestor(id);
                let unit = read(format!("/proc/{id}/cgroup")).and_then(|s| {
                    s.split('/')
                        .map(str::trim)
                        .find(|v| *v == service::UNIT || v.contains("paseo") && v.ends_with(".service"))
                        .map(String::from)
                });
                let can_switch =
                    c.has("include-daemon") && !ancestor && unit.is_none() && p.binary().is_some();
                let manual = if can_switch {
                    String::new()
                } else if let Some(unit) = &unit {
                    let action = if unit == service::UNIT { "restart" } else { "start" };
                    format!("systemctl --user {action} {}", service::UNIT)
                } else {
                    format!("hexu restart --force --home \"{}\"", p.home.display())
                };
                let detail = if ancestor {
                    "Switching the daemon interrupts running agents, and this command is running inside that daemon's process tree. Run the switch from an external terminal.".into()
                } else if let Some(unit) = unit {
                    format!(
                        "This daemon is managed by systemd service {unit}. Switching interrupts running agents and active turns."
                    )
                } else {
                    "Switching from the running daemon to hexu interrupts running agents and in-flight turns (use --include-daemon to switch with hexu migrate).".into()
                };
                self.finding(
                    "daemon.foreign_running",
                    "blocker",
                    path,
                    &source,
                    format!(
                        "Daemon PID {id} for {} is running {source}",
                        p.home.display()
                    ),
                    detail,
                    &manual,
                );
                if can_switch {
                    self.fix(
                        "daemon.switch_to_hexu",
                        "switch_daemon",
                        path,
                        "Switch the running daemon to hexu",
                        false,
                        Fix::Switch(id),
                    )
                }
            } else if rel != p.current() {
                self.finding(
                    "daemon.old_release_running",
                    "warning",
                    &path,
                    "hexu",
                    "An older daemon is running",
                    "Restart when work is idle.",
                    "hexu restart",
                )
            }
            if state.s("listen").is_empty() {
                self.finding(
                    "daemon.not_ready",
                    "warning",
                    &path,
                    "daemon",
                    "Daemon is not ready",
                    "No listen address was reported.",
                    "hexu status",
                )
            }
        } else {
            #[cfg(unix)]
            for dir in [
                Some(p.home.clone()),
                var("XDG_RUNTIME_DIR").map(PathBuf::from),
            ]
            .into_iter()
            .flatten()
            {
                for s in list(&dir) {
                    let name = s.file_name().unwrap().to_string_lossy();
                    if (dir == p.home && name == "daemon.sock"
                        || name.starts_with("paseo") && name.ends_with(".sock"))
                        && !s.is_dir()
                        && !s.is_symlink()
                        && std::os::unix::net::UnixStream::connect(&s).is_err()
                    {
                        self.finding(
                            "daemon.stale_socket",
                            "warning",
                            &s,
                            "paseo-home",
                            "Stale Paseo socket",
                            "No daemon is running.",
                            "",
                        );
                        self.fix(
                            &format!("daemon.remove_stale_socket_{}", key(&name)),
                            "remove_stale_socket",
                            &s,
                            format!("Remove {}", s.display()),
                            false,
                            Fix::Remove,
                        )
                    }
                }
            }
        }
        let cfg = settings::daemon(&p.home);
        let endpoint = state["listen"].as_str().unwrap_or(&cfg.endpoint);
        match status::listener(endpoint, pid, None) {
            "occupied" => self.finding(
                "daemon.port_occupied",
                "blocker",
                Path::new(""),
                endpoint,
                "The configured port is occupied",
                "Check the process listening on this port.",
                "hexu doctor",
            ),
            "unverified" => self.finding(
                "daemon.listener_unverified",
                "warning",
                Path::new(""),
                endpoint,
                "Could not verify the daemon listener",
                "Confirm the PID and port.",
                "hexu doctor",
            ),
            _ => {}
        }
        #[cfg(target_os = "linux")]
        if pid.is_none() {
            for path in list("/proc") {
                if let Some(id) = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|s| s.parse::<u32>().ok())
                    && status::executable(id).is_some_and(|p| {
                        p.file_name()
                            .is_some_and(|n| n == "paseo" || n == "hexud" || n == "hexu-server")
                    })
                    && sample(&path.join("cmdline")).contains("\0daemon\0")
                {
                    self.finding(
                        "daemon.orphaned_processes",
                        "warning",
                        &path,
                        "proc",
                        format!("Possible orphan daemon PID {id}"),
                        "Check its home before stopping it.",
                        "",
                    )
                }
            }
        }
    }
    pub(super) fn data(&mut self, p: &Paths) {
        let dir = &p.home;
        let cfg = settings::daemon(dir);
        let config = dir.join("config.json");
        if let Some(e) = cfg.issue {
            self.finding(
                "home.config_error",
                "blocker",
                &config,
                "config.json",
                "Cannot read daemon configuration",
                e,
                "",
            )
        }
        if dir.join("daemon.json").exists() {
            self.finding(
                "home.legacy_daemon_json",
                "warning",
                &dir.join("daemon.json"),
                "paseo-home",
                "Legacy daemon.json",
                "Review settings in config.json.",
                "",
            )
        }
        if cfg.data["daemon"].get("serviceProxy").is_some() {
            self.finding(
                "home.deprecated_service_proxy",
                "info",
                &config,
                "config.json",
                "Deprecated daemon.serviceProxy",
                "Review the proxy setting.",
                "",
            )
        }
        #[cfg(unix)]
        if let Ok(m) = dir.metadata() {
            use std::os::unix::fs::MetadataExt;
            if m.is_dir() && m.mode() & 0o077 != 0 {
                self.finding(
                    "home.loose_permissions",
                    "warning",
                    dir,
                    "paseo-home",
                    format!("{} is readable/writable by group or others (mode 0{:o})",dir.display(),m.mode()&0o777),
                    "The daemon stores credentials, tokens, and session history under PASEO_HOME and expects mode 0700.",
                    "",
                );
                if writable(dir) {
                    self.fix(
                        "home.fix_permissions",
                        "chmod_home",
                        dir,
                        format!("Set {} permissions to 0700", dir.display()),
                        false,
                        Fix::Permissions,
                    )
                }
            }
        }
        if [
            dir.clone(),
            config.clone(),
            dir.join("paseo.db"),
            dir.join("daemon.sqlite"),
            dir.join("plugins"),
        ]
        .iter()
        .any(|d| d.exists() && !writable(d))
        {
            self.finding(
                "home.ownership_or_permissions",
                "blocker",
                dir,
                "paseo-home",
                "PASEO_HOME is not writable",
                "Check ownership and permissions.",
                "",
            )
        }
        if [
            "paseo.db",
            "daemon.sqlite",
            "agents",
            "projects",
            "workspaces",
        ]
        .iter()
        .any(|f| dir.join(f).exists())
        {
            self.finding(
                "home.shared_data",
                "info",
                dir,
                "paseo-home",
                "Existing Paseo data",
                "The daemon uses the same agents, projects and workspaces.",
                "",
            )
        }
        let wt = cfg.data["worktrees"].s("root").trim();
        if !wt.is_empty() {
            let root = resolve(dir.join(wt));
            if !root.exists() || !writable(&root) {
                self.finding(
                    if root.exists() {
                        "home.worktrees_root_unwritable"
                    } else {
                        "home.worktrees_root_missing"
                    },
                    "warning",
                    &root,
                    "config.json",
                    "Check worktrees.root",
                    "The configured worktree directory must be writable.",
                    "",
                )
            }
        }
        let old = home().join(".paseo-bun");
        if &old != dir && old.exists() {
            self.finding(
                "home.legacy_paseo_bun_home",
                "info",
                &old,
                "paseo-bun",
                "Previous Paseo home found",
                "Review data in the old home.",
                "",
            )
        }
        if let Some(r) = p.release() {
            if plugins::preserve(dir) && !plugins::bundled(&r).is_empty() {
                let path = dir.join("plugins");
                self.finding(
                    "plugins.bundled_unseeded",
                    "info",
                    &path,
                    "plugins",
                    format!("hexu bundled plugins have not been seeded into {} yet",path.display()),
                    "hexu install leaves existing Paseo homes untouched until migration. Syncing copies bundled plugins into <home>/plugins and registers new ones in config.json without overwriting user-installed plugins.",
                    "",
                );
                self.fix(
                    "plugins.sync_bundled",
                    "sync_bundled_plugins",
                    &path,
                    format!("Seed hexu bundled plugins into {}", path.display()),
                    false,
                    Fix::Plugins,
                )
            }
            if r.join("transcribe.json").exists() && !r.join("transcribe").exists() {
                self.finding(
                    "environment.transcribe_missing",
                    "warning",
                    &r,
                    "transcribe",
                    "Speech worker is missing",
                    "Install the speech worker library.",
                    "hexu update",
                )
            }
        }
        if cfg.data["pluginsEnabled"] != false {
            let mut dirs = list(dir.join("plugins"));
            if let Some(map) = cfg.data["plugins"].as_object() {
                dirs.extend(
                    map.values()
                        .filter_map(|v| v["path"].as_str().map(|s| dir.join(s))),
                )
            }
            for root in dirs {
                if [
                    "index.server.ts",
                    "index.server.tsx",
                    "index.server.js",
                    "index.server.mjs",
                ]
                .iter()
                .any(|n| root.join(n).exists())
                {
                    let clang = present("clang");
                    self.finding(
                        if clang {
                            "plugins.server_compile_note"
                        } else {
                            "plugins.missing_clang"
                        },
                        if clang { "info" } else { "warning" },
                        &root,
                        "plugins",
                        "Server plugin requires clang",
                        "External server plugins compile at startup.",
                        "",
                    )
                }
            }
        }
        if cfg.data.to_string().contains(".local\"")
            || var("PASEO_HOST").is_some_and(|v| v.ends_with(".local"))
        {
            self.finding(
                "environment.mdns_local_hostname",
                "warning",
                &config,
                "mDNS",
                "Local mDNS hostname",
                "Verify name resolution on the daemon host.",
                "",
            )
        }
        if var("PASEO_DESKTOP_MANAGED").as_deref() == Some("1") {
            self.finding(
                "environment.desktop_managed_env",
                "warning",
                dir,
                "PASEO_DESKTOP_MANAGED",
                "Desktop management is enabled",
                "Check the launch environment.",
                "",
            )
        }
    }
    pub(super) fn cleanup(&mut self, p: &Paths) {
        let root = unpack();
        let used = install::used_paths();
        for d in list(&root)
            .into_iter()
            .filter(|p| p.is_dir() && !p.is_symlink())
        {
            let busy = used
                .as_ref()
                .is_ok_and(|v| v.iter().any(|x| x.starts_with(&d)));
            self.finding(
                if busy {
                    "cleanup.standalone_unpack_in_use"
                } else {
                    "cleanup.stale_standalone_unpack"
                },
                "warning",
                &d,
                "standalone-unpack",
                "Standalone hexu-server unpack directory",
                "Check for applications using the standalone binary.",
                "",
            );
            if !busy
                && used.is_ok()
                && ["paseo", "hexud", "hexu-server", "node", "bun"]
                    .iter()
                    .any(|n| d.join(format!("{n}{EXE}")).is_file())
            {
                self.fix(
                    &format!(
                        "cleanup.unpack_{}",
                        key(&d.file_name().unwrap().to_string_lossy())
                    ),
                    "remove_directory",
                    &d,
                    format!("Remove {}", d.display()),
                    false,
                    Fix::Purge,
                )
            }
        }
        let stage = p.opt.join(".stage");
        if stage.exists() && !Lock::is_held(&p.prefix.join("opt/.hexu.lock")) {
            self.finding(
                "cleanup.opt_stage",
                "warning",
                &stage,
                "hexu",
                format!(
                    "Leftover partial install staging directory: {}",
                    stage.display()
                ),
                "An interrupted hexu install/update left a .stage directory behind.",
                "",
            );
            self.fix(
                "cleanup.opt_stage",
                "clean_stage",
                &stage,
                format!("Remove leftover staging directory {}", stage.display()),
                false,
                Fix::Purge,
            )
        }
        let mut releases = 0;
        for release in list(&p.opt)
            .iter()
            .filter(|d| !d.is_symlink() && install::release_bin(d).is_some())
        {
            releases += 1;
            let path = release.join("transcribe.partial");
            if path.exists() {
                self.finding(
                    "cleanup.transcribe_partial",
                    "warning",
                    &path,
                    "hexu",
                    "Partial transcribe download",
                    "The previous download was interrupted.",
                    "",
                );
                self.fix(
                    &format!(
                        "cleanup.partial_transcribe_{}",
                        key(&release.file_name().unwrap().to_string_lossy())
                    ),
                    "remove_file",
                    &path,
                    "Remove transcribe.partial",
                    false,
                    Fix::Purge,
                )
            }
        }
        if releases > 2 {
            self.finding(
                "cleanup.unpruned_releases",
                "info",
                &p.opt,
                "hexu",
                "Old releases are installed",
                "Remove unused versions to recover disk space.",
                "hexu prune",
            )
        }
    }
}
