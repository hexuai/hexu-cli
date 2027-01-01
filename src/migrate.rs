use super::*;
use files::list;
mod audit;
mod services;
mod turbopaseo;

enum Fix {
    Link(Option<PathBuf>),
    Ui,
    Backup,
    Remove,
    Purge,
    #[cfg(unix)]
    Permissions,
    Plugins,
    AdoptPlugins,
    CopySettings(Vec<u8>),
    MoveHome(Layout),
    #[cfg(unix)]
    Write(String),
    #[cfg(target_os = "linux")]
    Install,
    #[cfg(target_os = "linux")]
    TakeOver(services::Takeover),
    #[cfg(target_os = "macos")]
    Relabel(PathBuf, String),
    #[cfg(target_os = "linux")]
    Systemd(String, String),
    Switch(u32),
}
struct Action {
    spec: Json,
    path: PathBuf,
    backup: Option<PathBuf>,
    original: Option<fs::Metadata>,
    fix: Fix,
}
fn backup_path(path: &Path) -> PathBuf {
    let base = format!("{}.pre-hexu-migrate.bak", path.display());
    (1..)
        .map(|n| {
            if n == 1 {
                PathBuf::from(&base)
            } else {
                PathBuf::from(format!("{base}.{n}"))
            }
        })
        .find(|p| p.symlink_metadata().is_err())
        .unwrap()
}
fn key(name: &str) -> String {
    name.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
}
fn same_file(a: Option<&fs::Metadata>, b: Option<&fs::Metadata>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if x.ino() != y.ino() || x.dev() != y.dev() {
                    return false;
                }
            }
            x.modified().ok() == y.modified().ok()
                && x.len() == y.len()
                && x.file_type() == y.file_type()
        }
        _ => false,
    }
}
fn copy_backup(path: &Path, backup: &Path, metadata: &fs::Metadata) -> Result {
    #[cfg(unix)]
    if metadata.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(path)?, backup)?;
        return Ok(());
    }
    #[cfg(windows)]
    if metadata.is_symlink() {
        use std::os::windows::fs::FileTypeExt;
        let target = fs::read_link(path)?;
        if metadata.file_type().is_symlink_dir() {
            std::os::windows::fs::symlink_dir(target, backup)?;
        } else {
            std::os::windows::fs::symlink_file(target, backup)?;
        }
        return Ok(());
    }
    match fs::hard_link(path, backup) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e.into()),
        Err(_) => {}
    }
    let mut source = fs::File::open(path)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut copy = options.open(backup)?;
    let result = io::copy(&mut source, &mut copy)
        .and_then(|_| copy.set_permissions(metadata.permissions()))
        .and_then(|_| copy.sync_all());
    drop(copy);
    if let Err(e) = result {
        let _ = fs::remove_file(backup);
        return Err(e.into());
    }
    Ok(())
}

/// Whether a daemon runs in the selected home.
fn in_use(p: &Paths) -> bool {
    ws::lock(&p.home).is_some() || daemon::observe(p).is_ok_and(|j| daemon::pid(&j).is_some())
}

impl Action {
    fn with_backup(&self, replace: impl FnOnce() -> Result) -> Result {
        let path = &self.path;
        if let Some(backup) = &self.backup {
            let original = self
                .original
                .as_ref()
                .ok_or_else(|| error("conflict", "backup source is missing"))?;
            if backup.symlink_metadata().is_ok() || original.is_dir() {
                return Err(error("conflict", "cannot back up this path"));
            }
            match self.fix {
                Fix::Backup | Fix::Link(None) => fs::rename(path, backup)?,
                _ => copy_backup(path, backup, original)?,
            }
            files::sync_dir(path.parent().unwrap());
        }
        if let Err(error) = replace() {
            if let Some(backup) = &self.backup {
                if let Err(restore) = fs::rename(backup, path) {
                    return Err(super::error(
                        error.kind,
                        format!(
                            "{}; could not restore {} from {}: {restore}",
                            error.message,
                            path.display(),
                            backup.display()
                        ),
                    ));
                }
                files::sync_dir(path.parent().unwrap());
            }
            return Err(error);
        }
        Ok(())
    }

    fn apply(&self, c: &Cli, p: &Paths) -> Result<String> {
        let path = &self.path;
        let verify = match self.fix {
            #[cfg(target_os = "linux")]
            Fix::Systemd(..) => false,
            Fix::Plugins | Fix::AdoptPlugins | Fix::Switch(_) => false,
            // Earlier fixes and a running daemon write in the folder this changes the mode of.
            #[cfg(unix)]
            Fix::Permissions => false,
            _ => true,
        };
        if verify
            && !same_file(
                self.original.as_ref(),
                path.symlink_metadata().ok().as_ref(),
            )
        {
            return Err(error("conflict", "path changed during inspection"));
        }
        if self.spec.s("id").starts_with("daemon.remove_stale_") {
            if in_use(p) {
                return Err(error("conflict", "daemon started during migration"));
            }
            #[cfg(unix)]
            if self.spec.s("kind") == "remove_stale_socket"
                && std::os::unix::net::UnixStream::connect(path).is_ok()
            {
                return Err(error("conflict", "socket is now in use"));
            }
        }
        let mut detail = None;
        self.with_backup(|| -> Result {
            match &self.fix {
                Fix::Link(Some(target)) => install::launcher(target, path),
                Fix::Link(None) | Fix::Backup => Ok(()),
                Fix::Ui => {
                    if path == &p.link("hexu-ui") && self.backup.is_some() {
                        let target = p
                            .managed_ui()
                            .ok_or_else(|| error("conflict", "managed hexu-ui is missing"))?;
                        install::launcher(&target, path)?;
                    }
                    p.link_ui_replacing_desktop(self.backup.is_some() && path == &p.desktop())
                        .map(drop)
                }
                Fix::Remove => Ok(fs::remove_file(path)?),
                Fix::Purge => {
                    if !path.starts_with(&p.opt)
                        && install::used_paths()?.iter().any(|x| x.starts_with(path))
                    {
                        return Err(error("conflict", "directory in use"));
                    }
                    if path.is_dir() && !path.is_symlink() {
                        fs::remove_dir_all(path)?
                    } else {
                        fs::remove_file(path)?
                    }
                    Ok(())
                }
                #[cfg(unix)]
                Fix::Permissions => Ok(files::mode(path, 0o700)?),
                Fix::AdoptPlugins => plugins::adopt_turbopaseo(&p.home),
                Fix::MoveHome(layout) => {
                    if in_use(p) {
                        return Err(error("conflict", "the daemon started during migration"));
                    }
                    Ok(layout.relocate()?)
                }
                Fix::CopySettings(bytes) => private(path, bytes),
                Fix::Plugins => {
                    let result =
                        plugins::sync(p, &p.tag().or_else(|| p.current()).unwrap_or_default())?;
                    let mut parts = vec![];
                    for (k, label) in [
                        ("seeded", "seeded"),
                        ("updated", "updated"),
                        ("skipped_user", "preserved user-installed"),
                    ] {
                        let ids = result
                            .arr(k)
                            .iter()
                            .filter_map(Json::as_str)
                            .collect::<Vec<_>>();
                        if !ids.is_empty() {
                            parts.push(format!("{label} {}", ids.join(", ")))
                        }
                    }
                    detail = Some(if parts.is_empty() {
                        "bundled plugins up to date".into()
                    } else {
                        parts.join("; ")
                    });
                    Ok(())
                }
                #[cfg(unix)]
                Fix::Write(body) => {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = self
                        .original
                        .as_ref()
                        .map_or(0o600, |m| m.permissions().mode());
                    files::atomic(path, mode, |f| f.write_all(body.as_bytes()))?;
                    #[cfg(target_os = "linux")]
                    if self.spec.s("id").contains("systemd") {
                        let _ = service::systemctl("daemon-reload", "");
                    }
                    Ok(())
                }
                #[cfg(target_os = "linux")]
                Fix::Install => service::install_unit(p, path),
                #[cfg(target_os = "linux")]
                Fix::TakeOver(takeover) => takeover.apply(path),
                #[cfg(target_os = "macos")]
                Fix::Relabel(new, body) => {
                    private(new, body)?;
                    Ok(fs::remove_file(path)?)
                }
                #[cfg(target_os = "linux")]
                Fix::Systemd(action, name) => {
                    let inside = || {
                        ws::lock(&p.home)
                            .and_then(|j| daemon::pid(&j))
                            .is_some_and(daemon::ancestor)
                    };
                    if action == "restart" && !services::running_unit(p, name)
                        || action == "start" && inside()
                    {
                        return Err(error("conflict", "daemon changed or cannot be interrupted"));
                    }
                    service::systemctl(action, name)
                }
                Fix::Switch(pid) => {
                    let now = daemon::observe(p)?;
                    if daemon::pid(&now) != Some(*pid)
                        || daemon::ancestor(*pid)
                        || now.yes("desktopManaged")
                    {
                        return Err(error("conflict", "daemon changed or cannot be interrupted"));
                    }
                    daemon::change(c, p, &now, "restart").map(drop)
                }
            }
        })?;
        if let Some(s) = detail {
            return Ok(s);
        }
        Ok(match &self.fix {
            #[cfg(unix)]
            Fix::Permissions => "changed directory mode to 0700".into(),
            Fix::Purge if self.spec["kind"] == "clean_stage" => {
                "removed leftover .stage directory".into()
            }
            Fix::Ui => match self.backup.as_ref() {
                Some(b) if self.spec["kind"] == "backup_and_link" => {
                    format!("backed up to {} and linked hexu-ui", b.display())
                }
                Some(b) => format!(
                    "backed up {} to {} and updated hexu-ui link and desktop entry",
                    path.display(),
                    b.display()
                ),
                None => "updated hexu-ui link and desktop entry".into(),
            },
            #[cfg(target_os = "linux")]
            Fix::Write(_) if self.spec["kind"] == "disable_xdg_autostart" => format!(
                "backed up to {} and set Hidden=true",
                self.backup.as_ref().unwrap().display()
            ),
            Fix::Link(Some(target)) => format!(
                "{}linked to {}",
                self.backup
                    .as_ref()
                    .map(|b| format!("backed up to {} and ", b.display()))
                    .unwrap_or_default(),
                target.display()
            ),
            _ => self
                .backup
                .as_ref()
                .map(|b| format!("backed up to {}", b.display()))
                .unwrap_or_else(|| self.spec.s("summary").to_owned()),
        })
    }
}
#[derive(Default)]
struct Plan {
    entries: Vec<Json>,
    findings: Vec<Json>,
    actions: Vec<Action>,
    manual: Vec<String>,
}
impl Plan {
    fn manual(&mut self, cmd: &str) {
        if !cmd.is_empty() && !self.manual.iter().any(|s| s == cmd) {
            self.manual.push(cmd.to_owned())
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn finding(
        &mut self,
        id: &str,
        severity: &str,
        path: &Path,
        source: &str,
        summary: impl AsRef<str>,
        detail: impl AsRef<str>,
        manual: &str,
    ) {
        if self.findings.iter().any(|j| {
            j.s("id") == id && j.s("path") == path.to_string_lossy() && j.s("source") == source
        }) {
            return;
        }
        self.manual(manual);
        let category = if id == "install.missing" {
            "links"
        } else {
            id.split('.').next().unwrap()
        };
        self.findings.push(json!({
            "id": id,
            "category": category,
            "severity": severity,
            "summary": summary.as_ref(),
            "detail": detail.as_ref(),
            "path": (!path.as_os_str().is_empty()).then_some(path),
            "source": (!source.is_empty()).then_some(source),
            "fixable": false,
            "action_id": null,
            "manual_command": (!manual.is_empty()).then_some(manual),
        }));
    }
    fn fix(
        &mut self,
        id: &str,
        kind: &str,
        path: &Path,
        summary: impl AsRef<str>,
        backup: bool,
        fix: Fix,
    ) {
        let f = self.findings.last_mut().unwrap();
        f["fixable"] = json!(true);
        f["action_id"] = json!(id);
        let backup = backup.then(|| backup_path(path));
        let interrupt = match &fix {
            #[cfg(target_os = "linux")]
            Fix::Systemd(action, _) => action != "daemon-reload",
            Fix::Switch(_) => true,
            _ => false,
        };
        let spec = json!({
            "id": id,
            "finding_id": f["id"],
            "kind": kind,
            "summary": summary.as_ref(),
            "path": (!path.as_os_str().is_empty()).then_some(path),
            "backup_path": backup,
            "interrupts_daemon": interrupt,
            "reversible": !interrupt && !matches!(fix,Fix::Remove|Fix::Purge),
        });
        self.actions.push(Action {
            spec,
            path: path.to_owned(),
            backup,
            fix,
            original: path.symlink_metadata().ok(),
        });
    }
    /// Where the data of the default home is, and whether upstream Paseo sees the same.
    fn home(&mut self, c: &Cli, p: &Paths) -> Result {
        let layout = Layout::new(&home());
        let default = p.home == layout.current();
        let moving = c.has("move-home");
        if moving && !default {
            return Err(usage("--move-home moves only the default daemon home"));
        }
        if default && layout.split() {
            self.finding(
                "home.split",
                "warning",
                &layout.upstream,
                "paseo-home",
                "hexu and upstream Paseo have separate homes",
                format!(
                    "hexu uses {}, and Paseo uses {}. Each shows only its own sessions.",
                    layout.home.display(),
                    layout.upstream.display()
                ),
                "",
            );
            return Ok(());
        }
        // Before the first fix there is no link yet.
        let unlinked = default && p.home == layout.upstream && !p.home.is_symlink();
        if !(default && layout.movable() || unlinked && p.home.is_dir()) {
            return Ok(());
        }
        let running = moving && in_use(p);
        self.finding(
            "home.paseo_location",
            "info",
            &layout.upstream,
            "paseo-home",
            format!(
                "{} {} {}",
                layout.home.display(),
                if unlinked { "will link to" } else { "links to" },
                layout.upstream.display()
            ),
            if running {
                "The folder moves only while no daemon uses it."
            } else {
                "hexu and upstream Paseo share this folder, which can stay where it is. To move it, stop the daemon and run: hexu migrate --move-home --fix"
            },
            if running { "hexu stop" } else { "" },
        );
        if moving && !running {
            self.fix(
                "home.move",
                "move_home",
                &layout.upstream,
                format!(
                    "Move {} to {} and leave a link",
                    layout.upstream.display(),
                    layout.home.display()
                ),
                false,
                Fix::MoveHome(Layout::new(&home())),
            )
        }
        Ok(())
    }
    fn desktop(&mut self, p: &Paths) {
        if cfg!(windows) {
            return;
        }
        let Some(target) = install::ui_bin(&p.active()) else {
            return;
        };
        let link = p.link("hexu-ui");
        let current = p.target("hexu-ui");
        let display = link.display();
        if current == Some(PathBuf::new()) {
            let backup = backup_path(&link);
            let can_fix = !link.is_dir() || link.is_symlink();
            let manual = format!("mv \"{display}\" \"{}\" && hexu install", backup.display());
            self.finding(
                "links.foreign_hexu_ui",
                "warning",
                &link,
                audit::classify(p, &link).0,
                format!("{display} belongs to another installation"),
                format!(
                    "hexu left {display} alone; the release's hexu-ui is at {}.",
                    target.display()
                ),
                if can_fix { "" } else { &manual },
            );
            if can_fix {
                self.fix(
                    "links.backup_and_link_hexu_ui",
                    "backup_and_link",
                    &link,
                    format!(
                        "Back up {display} to {} and link it to {}",
                        backup.display(),
                        target.display()
                    ),
                    true,
                    Fix::Ui,
                );
            }
            return;
        }
        let entry = p.desktop();
        let template = install::template(&p.active()).is_some();
        let old = read(&entry);
        let stale = template
            && old.as_ref().is_some_and(|body| {
                let exec = body
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once('=')?;
                        (key.trim() == "Exec").then(|| value.trim())
                    })
                    .unwrap_or_default();
                let quoted = install::desktop_exec(&link);
                let matches = exec
                    .strip_prefix(&quoted["Exec=".len()..])
                    .is_some_and(|suffix| {
                        suffix.is_empty() || suffix.starts_with(char::is_whitespace)
                    });
                !matches && exec.split_whitespace().next().map(Path::new) != Some(&link)
            });
        let bad_link = current.as_ref() != Some(&target);
        let (path, summary) = if bad_link {
            (&link, format!("{display} is missing or stale"))
        } else if template && !entry.exists() {
            (
                &entry,
                format!("Desktop menu entry missing: {}", entry.display()),
            )
        } else if stale {
            (
                &entry,
                format!(
                    "Desktop menu entry {} points outside {display}",
                    entry.display()
                ),
            )
        } else {
            return;
        };
        self.finding("links.stale_hexu_ui","warning",path,"hexu",summary,
            "Relinking hexu-ui updates bin/hexu-ui and share/applications/hexu.desktop to the active release.","");
        let backup = stale && old.is_some_and(|s| !s.contains(install::UI_MARK));
        self.fix(
            "links.relink_hexu_ui",
            "relink",
            if bad_link && !backup { &link } else { &entry },
            format!("Update {display} and desktop menu entry"),
            backup,
            Fix::Ui,
        );
        if bad_link && backup {
            self.actions.last_mut().unwrap().spec["path"] = json!(link);
        }
    }
    fn links(&mut self, p: &Paths) {
        if p.binary().is_none() {
            self.finding(
                "install.missing",
                "blocker",
                &p.opt,
                "hexu",
                format!("hexu native release is not installed in {}",p.opt.display()),
                format!("No active hexu-server release was found under {}. Install it before switching launchers or services.",p.opt.display()),
                "hexu install",
            )
        }
        for name in [install::SERVER, install::OLD_SERVER, "paseo"] {
            let primary = name == install::SERVER;
            let path = p.link(name);
            let display = path.display();
            let current = p.target(name);
            // Services may still use an earlier link of hexu. Nothing needs a new one.
            if name == install::OLD_SERVER
                && current.as_ref().is_none_or(|t| t.as_os_str().is_empty())
            {
                continue;
            }
            let target = p.binary();
            if current == target {
                continue;
            }
            let foreign = current == Some(PathBuf::new());
            let suffix = key(name);
            let reason = if current.is_none() {
                "missing"
            } else if path.is_symlink() && !path.exists() {
                "a broken symlink"
            } else {
                "pointing outside the active release"
            };
            let source = if foreign {
                audit::classify(p, &path).0
            } else {
                "hexu"
            };
            let action = if foreign { "backup_and_link" } else { "relink" };
            let fixable = (primary || target.is_some()) && (!path.is_dir() || path.is_symlink());
            let destination = target
                .as_deref()
                .map_or("the installed release".into(), |s| s.display().to_string());
            let summary = if foreign && primary {
                format!("{display} is owned by another installation ({source})")
            } else if foreign {
                format!("{display} belongs to another installation ({source})")
            } else {
                format!("{display} is {reason}")
            };
            let detail = if foreign && primary {
                format!("hexu refuses to install or update while a non-hexu file occupies {display}.")
            } else if foreign {
                format!(
                    "hexu leaves a foreign {display} in place so existing setups keep working, which means typing \"{name}\" still runs the previous installation instead of hexu-server."
                )
            } else if !primary {
                format!(
                    "Linking {display} to {destination} lets \"{name}\" run hexu-server."
                )
            } else {
                format!("Expected {display} to point to {destination}.")
            };
            let manual = if fixable {
                String::new()
            } else if foreign {
                format!(
                    "mv \"{display}\" \"{}\" && hexu install",
                    backup_path(&path).display()
                )
            } else {
                "hexu install".into()
            };
            self.finding(
                &format!(
                    "links.{}_{suffix}",
                    if foreign { "foreign" } else { "stale" }
                ),
                if primary { "blocker" } else { "warning" },
                &path,
                source,
                summary,
                detail,
                &manual,
            );
            if fixable {
                let summary = if foreign {
                    format!(
                        "Back up {display} to {} and link it to {destination}",
                        backup_path(&path).display()
                    )
                } else {
                    format!("Link {display} to {destination}")
                };
                self.fix(
                    &format!("links.{action}_{suffix}"),
                    if target.is_none() {
                        "backup_file"
                    } else {
                        action
                    },
                    &path,
                    summary,
                    foreign,
                    Fix::Link(target),
                );
            }
        }
        for n in if cfg!(windows) {
            &[
                "paseo-bun.exe",
                "paseo-bun.cmd",
                "paseo.ps1",
                "hexud.ps1",
            ][..]
        } else {
            &["paseo-bun"]
        } {
            let path = p.bin.join(n);
            if path.symlink_metadata().is_err() {
                continue;
            }
            let broken = path.is_symlink() && !path.exists();
            self.finding(
                if broken {
                    "links.broken_symlink"
                } else {
                    "links.foreign_shim"
                },
                "warning",
                &path,
                audit::classify(p, &path).0,
                format!("Conflicting launcher: {n}"),
                "May launch an older installation.",
                "",
            );
            self.fix(
                &format!("links.cleanup_{}", key(n)),
                if broken {
                    "remove_broken_symlink"
                } else {
                    "backup_file"
                },
                &path,
                format!("Clean up {}", path.display()),
                !broken,
                if broken { Fix::Remove } else { Fix::Backup },
            )
        }
    }
    fn text(&self, applied: &[Json], skipped: &[Json], counts: &Json, p: &Paths) -> String {
        let plural = |name: &str| if counts[name] == 1 { "" } else { "s" };
        let mut lines = vec![format!(
            "prefix: {}\nhome: {}\nsummary: {} blocker{}, {} warning{}, {} info, {} fixable",
            p.prefix.display(),
            p.home.display(),
            counts["blockers"],
            plural("blockers"),
            counts["warnings"],
            plural("warnings"),
            counts["info"],
            counts["fixable"]
        )];
        if !self.entries.is_empty() {
            lines.push("\nPATH commands (in lookup order):".into());
        }
        for e in &self.entries {
            let target = if !e.s("target").is_empty() && e["target"] != e["path"] {
                format!(" -> {}", e.s("target"))
            } else {
                String::new()
            };
            lines.push(format!(
                "  [{}] {}: {}{target} ({}){}",
                e["dir_index"].as_u64().unwrap() + 1,
                e.s("name"),
                e.s("path"),
                e.s("kind"),
                if e.yes("shadows_hexu") {
                    " [SHADOWS hexu]"
                } else {
                    ""
                }
            ))
        }
        lines.push(
            if self.findings.is_empty() {
                "\nNo migration issues found."
            } else {
                "\nFindings:"
            }
            .into(),
        );
        for f in &self.findings {
            lines.push(format!(
                "  {:7} [{}] {}{}\n          {}",
                f.s("severity").to_uppercase(),
                f.s("category"),
                f.s("summary"),
                if f.yes("fixable") { " [fixable]" } else { "" },
                f.s("detail")
            ));
            if f["id"] == "daemon.foreign_running" && f["source"] == "Node.js Paseo" {
                lines.push(format!(
                    "Warning: {}",
                    env!("HEXU_STANDARD_NOTICE").replace("\\n", "\n")
                ))
            }
            for (k, label) in [("path", "path"), ("manual_command", "manual")] {
                if let Some(s) = f[k].as_str() {
                    lines.push(format!("          {label}: {s}"))
                }
            }
        }
        if !applied.is_empty() {
            lines.push("\nApplied fixes:".into());
            for a in applied {
                lines.push(format!("  FIXED   {} ({})", a.s("summary"), a.s("detail")))
            }
        }
        if !skipped.is_empty() {
            lines.push("\nPlanned / skipped fixes:".into());
            for a in skipped {
                lines.push(format!(
                    "  SKIPPED {} ({})",
                    a.s("summary"),
                    a.s("detail")
                ))
            }
        }
        if !self.manual.is_empty() {
            lines.push("\nManual steps:".into());
            for m in &self.manual {
                lines.push(format!("  - {m}"))
            }
        }
        lines.join("\n")
    }
}
fn confirm(question: &str) -> Result<bool> {
    eprint!("{question} [y/N] ");
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    Ok(matches!(input.trim().to_lowercase().as_str(), "yes" | "y"))
}
pub fn run(c: &Cli, p: &Paths) -> Result {
    if c.has("yes") && !(c.has("fix") || c.has("apply") || c.has("dry-run")) {
        return Err(usage("--yes requires --fix").hint("apply fixes with: hexu migrate --fix --yes"));
    }
    let mut plan = Plan::default();
    plan.environment(p);
    plan.home(c, p)?;
    plan.adopt_turbopaseo(p);
    plan.links(p);
    plan.desktop(p);
    plan.daemon(c, p);
    plan.services(c, p);
    plan.data(p);
    plan.cleanup(p);
    plan.remove_turbopaseo(p);
    plan.findings.sort_by_key(|f| match f.s("severity") {
        "blocker" => 0,
        "warning" => 1,
        _ => 2,
    });
    let count = |severity: &str| {
        plan.findings
            .iter()
            .filter(|f| f["severity"] == severity)
            .count()
    };
    let counts = json!({
        "blockers": count("blocker"),
        "warnings": count("warning"),
        "info": count("info"),
        "fixable": plan.findings.iter().filter(|f|f.yes("fixable")).count(),
    });
    let fix = c.has("fix") || c.has("apply");
    let dry = c.has("dry-run");
    let include = c.has("include-daemon");
    let mut safe = fix && !dry;
    let mut daemon = safe && include && c.has("yes");
    if !dry
        && !plan.actions.is_empty()
        && !c.json
        && io::stdin().is_terminal()
        && !(fix && c.has("yes"))
    {
        if !fix {
            println!("{}", plan.text(&[], &[], &counts, p))
        }
        for interrupt in [false, true] {
            let list = plan
                .actions
                .iter()
                .filter(|a| a.spec.yes("interrupts_daemon") == interrupt)
                .collect::<Vec<_>>();
            if list.is_empty() || interrupt && !include {
                continue;
            }
            for a in &list {
                c.note(format!("  - {}", a.spec.s("summary")))
            }
            if interrupt {
                daemon =
                    confirm("Warning: this interrupts running agents and active turns. Proceed?")?
            } else {
                safe = confirm(&match list.len() {
                    1 => "Apply 1 safe fix?".to_owned(),
                    n => format!("Apply {n} safe fixes?"),
                })?
            }
        }
    }
    let allowed = |a: &Action| {
        if a.spec.yes("interrupts_daemon") {
            daemon
        } else {
            safe
        }
    };
    // Without --fix, the confirmed fixes may name a home that does not exist yet.
    if !fix && plan.actions.iter().any(allowed) {
        share_home(c)?;
        let layout = Layout::new(&home());
        if p.home == layout.upstream && c.get("home").is_none() && !layout.shared() {
            return Err(error(
                "io",
                format!("cannot link {} to {}", layout.home.display(), p.home.display()),
            ));
        }
    }
    let _lock = plan
        .actions
        .iter()
        .any(allowed)
        .then(|| p.lock())
        .transpose()?;
    let mut applied = vec![];
    let mut skipped = vec![];
    let mut failed = false;
    for action in &plan.actions {
        let a = &action.spec;
        let mut item = json!({
            "id": a["id"],
            "summary": a["summary"],
            "path": a["path"],
            "backup_path": a["backup_path"],
        });
        if allowed(action) && a.yes("interrupts_daemon") && (failed || !safe) {
            item["detail"] = json!("prerequisite fixes were not applied");
        } else if allowed(action) {
            match action.apply(c, p) {
                Ok(detail) => {
                    item["detail"] = json!(detail);
                    applied.push(item);
                    continue;
                }
                Err(e) => {
                    failed = true;
                    warn(format!("fix \"{}\" failed: {}", a.s("id"), e.message));
                    item["detail"] = json!(format!("failed: {}", e.message))
                }
            }
        } else {
            item["detail"] = json!(if dry {
                "dry-run"
            } else if a.yes("interrupts_daemon") {
                if fix && !c.has("yes") {
                    "requires --yes in non-interactive mode (interrupts active agents)"
                } else {
                    "declined or --include-daemon not confirmed"
                }
            } else if fix {
                "declined by user"
            } else {
                "inspect only (re-run with --fix to apply)"
            })
        }
        skipped.push(item)
    }
    let text = plan.text(&applied, &skipped, &counts, p);
    c.emit(
        json!({
            "prefix": p.prefix,
            "home": p.home,
            "dry_run": dry,
            "fix_requested": fix,
            "include_daemon": include,
            "install_service": c.has("install-service"),
            "changed": !applied.is_empty(),
            "counts": counts,
            "path_entries": plan.entries,
            "findings": plan.findings,
            "actions": plan.actions.iter().map(|a|&a.spec).collect::<Vec<_>>(),
            "applied": applied,
            "skipped": skipped,
            "manual_steps": plan.manual,
        }),
        text,
    )
}

#[cfg(all(test, unix))]
mod transaction_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn failed_replacement_keeps_original_content_and_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unit");
        files::atomic(&path, 0o640, |file| file.write_all(b"original")).unwrap();
        let backup = backup_path(&path);
        let action = Action {
            spec: json!({}),
            path: path.clone(),
            backup: Some(backup.clone()),
            original: Some(path.symlink_metadata().unwrap()),
            fix: Fix::Write("replacement".into()),
        };
        let failure = action
            .with_backup(|| {
                assert_eq!(fs::read(&path).unwrap(), b"original");
                assert_eq!(fs::read(&backup).unwrap(), b"original");
                files::private(&path, b"replacement")?;
                Err(error("injected", "failed after publication"))
            })
            .unwrap_err();
        assert_eq!(failure.kind, "injected");
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o640);
    }
}
