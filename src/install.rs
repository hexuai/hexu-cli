use super::*;
use files::{list, tag};

#[cfg(any(windows, target_os = "linux"))]
#[path = "install_shared/url_handlers.rs"]
mod url_handlers;
/// Why a release is skipped after `hexu rollback`.
pub const BY_HAND: &str = "left with hexu rollback";
/// The command that runs the daemon.
pub const SERVER: &str = "hexu-server";
/// Its former name. An existing link stays for services and scripts that use it.
pub const OLD_SERVER: &str = "hexud";
pub const UI_MARK: &str = "X-hexu-Managed=true";
pub fn release_bin(dir: &Path) -> Option<PathBuf> {
    ["hexu-server", "hexud", "paseo"]
        .map(|n| dir.join(format!("{n}{EXE}")))
        .into_iter()
        .find(|p| p.is_file())
}
pub fn ui_bin(dir: &Path) -> Option<PathBuf> {
    if cfg!(windows) {
        let p = dir.join("hexu-ui.exe");
        return p.is_file().then_some(p);
    }
    ["hexu-ui.AppImage", "hexu-ui"]
        .map(|n| dir.join(n))
        .into_iter()
        .find(|p| p.is_file())
}
pub fn template(dir: &Path) -> Option<PathBuf> {
    let path = dir.join("hexu.desktop");
    path.is_file().then_some(path)
}
pub fn desktop_exec(link: &Path) -> String {
    let mut escaped = String::new();
    for ch in link.to_string_lossy().chars() {
        match ch {
            '"' | '\\' | '$' | '\u{60}' => escaped.push('\\'),
            '%' => escaped.push('%'),
            _ => {}
        }
        escaped.push(ch)
    }
    format!("Exec=\"{}\"", escaped.replace('\\', "\\\\"))
}
pub fn launcher(target: &Path, path: &Path) -> Result {
    #[cfg(unix)]
    {
        files::symlink(target, path)
    }
    #[cfg(windows)]
    {
        private(
            path,
            format!(
                "@echo off\r\nREM hexu\r\n\"{}\" %*\r\n",
                target.display()
            ),
        )
    }
}
impl Paths {
    pub fn current(&self) -> Option<String> {
        let p = self.opt.join("current");
        #[cfg(windows)]
        let s = tag(&p)?;
        #[cfg(unix)]
        let s = fs::read_link(p).ok()?.into_os_string().into_string().ok()?;
        (Path::new(&s).file_name() == Some(s.as_ref()) && !s.is_empty()).then_some(s)
    }
    pub fn release(&self) -> Option<PathBuf> {
        self.current().map(|s| self.opt.join(s))
    }
    pub fn active(&self) -> PathBuf {
        if cfg!(windows) {
            self.release().unwrap_or_else(|| self.opt.clone())
        } else {
            self.opt.join("current")
        }
    }
    pub fn binary(&self) -> Option<PathBuf> {
        release_bin(&self.active())
    }
    pub fn tag(&self) -> Option<String> {
        tag(self.release()?.join(".hexu-tag")).or_else(|| tag(self.opt.join("release")))
    }
    pub fn managed_ui(&self) -> Option<PathBuf> {
        self.current()
            .and_then(|_| ui_bin(&self.active()))
            .or_else(|| ui_bin(&self.opt.join("hexu-ui")))
    }
    pub fn desktop(&self) -> PathBuf {
        self.prefix.join("share/applications/hexu.desktop")
    }
    // Missing launchers can be created. An empty target belongs to someone else.
    pub fn target(&self, name: &str) -> Option<PathBuf> {
        let link = self.link(name);
        link.symlink_metadata().ok()?;
        #[cfg(unix)]
        let target = fs::read_link(link).ok().filter(|t| {
            if name == "hexu-ui" {
                t.starts_with(&self.opt)
            } else {
                ["paseo", "hexud", "hexu-server"]
                    .iter()
                    .any(|n| *t == self.opt.join("current").join(n))
            }
        });
        #[cfg(windows)]
        let target = read(&link)
            .and_then(|s| {
                s.strip_prefix("@echo off\r\nREM hexu\r\n\"")?
                    .strip_suffix("\" %*\r\n")
                    .map(PathBuf::from)
            })
            .filter(|t| {
                t.parent().and_then(Path::parent) == Some(&self.opt)
                    && t.file_name().is_some_and(|n| {
                        if name == "hexu-ui" {
                            n == "hexu-ui.exe"
                        } else {
                            n == "hexu-server.exe" || n == "hexud.exe" || n == "paseo.exe"
                        }
                    })
            });
        Some(target.unwrap_or_default())
    }
    /// The link of the daemon. Installations that only updated `hexu` have the former one.
    pub fn server(&self) -> &'static str {
        let old = self.target(SERVER).is_none()
            && self.target(OLD_SERVER).is_some_and(|t| !t.as_os_str().is_empty());
        if old { OLD_SERVER } else { SERVER }
    }
    pub fn check_link(&self) -> Result {
        if self.target(SERVER) == Some(PathBuf::new()) {
            return Err(error(
                "conflict",
                format!(
                    "{} exists and is not a hexu link",
                    self.link(SERVER).display()
                ),
            )
            .hint("move it away first"));
        }
        Ok(())
    }
    pub fn link_paseo(&self) -> Result<bool> {
        let binary = self.required()?;
        let mut changed = false;
        for name in [SERVER, OLD_SERVER, "paseo"] {
            let link = self.link(name);
            match self.target(name) {
                Some(t) if t == binary => continue,
                None if name == OLD_SERVER => continue,
                Some(t) if name == OLD_SERVER && t.as_os_str().is_empty() => continue,
                Some(t) if t.as_os_str().is_empty() => {
                    warn(format!(
                        "left {}, not a hexu link; the installed hexu-server is {}",
                        link.display(),
                        self.link(SERVER).display()
                    ));
                    continue;
                }
                None if name == "paseo" && plugins::preserve(&self.home) => continue,
                _ => {}
            }
            launcher(&binary, &link)?;
            changed = true
        }
        Ok(changed)
    }
    fn remove_ui(&self) -> Result<bool> {
        let mut changed = false;
        if self
            .target("hexu-ui")
            .is_some_and(|t| !t.as_os_str().is_empty())
        {
            fs::remove_file(self.link("hexu-ui"))?;
            changed = true
        }
        let entry = self.desktop();
        if !cfg!(windows) && read(&entry).is_some_and(|s| s.contains(UI_MARK)) {
            fs::remove_file(entry)?;
            changed = true
        }
        Ok(changed)
    }
    pub fn link_ui(&self) -> Result<bool> {
        self.link_ui_replacing_desktop(false)
    }
    pub fn link_ui_replacing_desktop(&self, replace_desktop: bool) -> Result<bool> {
        let Some(target) = self.managed_ui() else {
            return self.remove_ui();
        };
        let link = self.link("hexu-ui");
        let current = self.target("hexu-ui");
        if current == Some(PathBuf::new()) {
            warn(format!(
                "left {}, not a hexu link; the installed one is {}",
                link.display(),
                target.display()
            ));
            return Ok(false);
        }
        let mut changed = current.as_ref() != Some(&target);
        if changed {
            launcher(&target, &link)?
        }
        let dir = target.parent().unwrap();
        if !cfg!(windows)
            && let Some(src) = template(dir)
        {
            let raw = fs::read_to_string(src)?;

            let exec = format!("{} %u", desktop_exec(&link));
            let icon = format!("Icon={}", dir.join("hexu.png").display());
            let mut body = raw
                .lines()
                .map(|line| {
                    if line.starts_with("Exec=") {
                        exec.as_str()
                    } else if line.starts_with("Icon=") {
                        icon.as_str()
                    } else {
                        line
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            body = format!("{}\n{UI_MARK}\n", body.trim_end_matches('\n'));
            let dest = self.desktop();
            let old = read(&dest);
            if replace_desktop || old
                .as_ref()
                .is_none_or(|v| v.contains(UI_MARK) && v != &body)
            {
                files::atomic(&dest, 0o644, |f| f.write_all(body.as_bytes()))?;
                changed = true
            }
            #[cfg(target_os = "linux")]
            if (old.is_none() || old.as_ref().is_some_and(|v| v.contains(UI_MARK)))
                && raw.contains("x-scheme-handler/hexu;")
            {
                url_handlers::register(dest.parent().unwrap());
            }
        }
        #[cfg(windows)]
        {
            if let Err(err) = url_handlers::register(&target) {
                warn(err);
            }
            if let Err(err) = retarget_shortcuts(&self.opt, &target) {
                warn(err.message);
            }
        }
        Ok(changed)
    }
    pub fn activate(&self, release: &str) -> Result {
        self.check_link()?;
        if let Some(prev) = self.current() {
            let path = self.opt.join(&prev).join(".hexu-tag");
            if !path.exists()
                && let Some(t) = self.tag()
            {
                private(&path, format!("{t}\n"))?
            }
            if prev != release {
                private(&self.opt.join("previous"), format!("{prev}\n"))?
            }
        }
        let cur = self.opt.join("current");
        #[cfg(windows)]
        private(&cur, format!("{release}\n"))?;
        #[cfg(unix)]
        files::symlink(Path::new(release), &cur)?;
        let record = self.opt.join("release");
        if let Some(t) = tag(self.opt.join(release).join(".hexu-tag")) {
            private(&record, format!("{t}\n"))?
        } else if record.exists() {
            fs::remove_file(record)?
        }
        self.link_paseo()?;
        self.link_ui()?;
        Ok(())
    }
    pub fn releases(&self) -> Vec<Json> {
        let current = self.current();
        let previous = tag(self.opt.join("previous"));
        let mut items = vec![];
        for path in list(&self.opt) {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.')
                || name == "current"
                || path.is_symlink()
                || !path.is_dir()
                || release_bin(&path).is_none()
            {
                continue;
            }
            let active = Some(name) == current.as_deref();
            let t = if active {
                self.tag()
            } else {
                tag(path.join(".hexu-tag"))
            };
            if !active && t.is_none() && !(name.starts_with("paseo-") && name.contains("-porffor-"))
            {
                continue;
            }
            items.push((
                path.metadata().and_then(|m| m.modified()).ok(),
                json!({"directory":name,"tag":t,"active":active,"rollback":false}),
            ))
        }
        items.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.s("directory").cmp(a.1.s("directory")))
        });
        let mut rows = items.into_iter().map(|x| x.1).collect::<Vec<_>>();
        if let Some(i) = rows
            .iter()
            .position(|j| !j.yes("active") && Some(j.s("directory")) == previous.as_deref())
            .or_else(|| {
                rows.iter().position(|j| {
                    !j.yes("active") && !versions::is_skipped(self, versions::DAEMON, j.s("tag"))
                })
            })
            .or_else(|| rows.iter().position(|j| !j.yes("active")))
        {
            rows[i]["rollback"] = json!(true)
        }
        rows
    }
    /// Whether the daemon has answered from the active release.
    pub fn is_verified(&self) -> bool {
        self.active().join(".hexu-verified").is_file()
    }
    pub fn mark_verified(&self) -> Result {
        if self.is_verified() {
            return Ok(());
        }
        private(
            &self.active().join(".hexu-verified"),
            format!("{}\n", ws::now()),
        )
    }
    /// The release to go back to if the active one does not start: the one that `running` belongs to,
    /// or the one before it. A release that has worked here is not to blame for a failed start.
    pub fn fallback(&self, running: Option<&Path>) -> Option<String> {
        if self.is_verified() {
            return None;
        }
        let current = self.current();
        let usable = |dir: &String| {
            Some(dir) != current.as_ref() && release_bin(&self.opt.join(dir)).is_some()
        };
        running
            .and_then(|exe| daemon::release_of(self, exe))
            .filter(usable)
            .or_else(|| {
                let rows = self.releases();
                let row = rows.iter().find(|j| j.yes("rollback"))?;
                Some(row.s("directory").to_owned()).filter(usable)
            })
    }
    /// Makes `release` active again after the present one, which did not start. The desktop client is
    /// updated apart from the daemon and stays.
    pub fn go_back(&self, release: &str) -> Result {
        if let Some(from) = self.release() {
            carry_ui(&from, &self.opt.join(release))?
        }
        self.activate(release)?;
        // The release that failed is not the one to go back to next.
        match fs::remove_file(self.opt.join("previous")) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}
/// Points the shortcuts to hexu-ui in an earlier release at `target`. Releases are folders of their own,
/// and the one that the installer made its shortcut for is deleted some updates later.
#[cfg(windows)]
fn retarget_shortcuts(opt: &Path, target: &Path) -> Result {
    let powershell = PathBuf::from(var("SystemRoot").unwrap_or("C:\\Windows".into()))
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let mut command = Command::new(powershell);
    command
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(include_str!("retarget-shortcuts.ps1"))
        .env("HEXU_OPT", opt)
        .env("HEXU_UI_APP", target);
    let out = files::run(&mut command, 30)?;
    if !out.status.success() {
        return Err(error(
            "io",
            format!(
                "could not update the shortcuts of hexu-ui: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(())
}
/// Copies the desktop client of the release `from` to `to`.
pub fn carry_ui(from: &Path, to: &Path) -> Result {
    let Some(exe) = ui_bin(from) else {
        return Ok(());
    };
    let name = exe.file_name().unwrap();
    let stage = tempfile::tempdir_in(to)?;
    let staged = stage.path().join(name);
    fs::copy(&exe, &staged)?;
    files::replace(&staged, &to.join(name))?;
    if let Some(tag) = files::tag(from.join(".hexu-ui-tag")).or_else(|| files::tag(from.join(".hexu-tag"))) {
        private(&to.join(".hexu-ui-tag"), format!("{tag}\n"))?;
    }
    for file in ["hexu.desktop", "hexu.png", "hexu-ui-licenses.txt"] {
        if let Ok(data) = fs::read(from.join(file)) {
            private(&to.join(file), data)?
        }
    }
    let other = to.join(if name == "hexu-ui" {
        "hexu-ui.AppImage"
    } else {
        "hexu-ui"
    });
    if !cfg!(windows) && other.is_file() {
        fs::remove_file(other)?
    }
    Ok(())
}
/// Deletes the releases before the last `keep`, unless something runs from them. The one that a
/// rollback goes to counts first.
pub fn retain(p: &Paths, keep: usize, dry: bool) -> Result<Vec<Json>> {
    for left in files::list(&p.opt) {
        if !dry
            && left
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(".removed-"))
        {
            let _ = fs::remove_dir_all(left);
        }
    }
    let mut items = p.releases();
    items.retain(|j| !j.yes("active"));
    items.sort_by_key(|j| !j.yes("rollback"));
    let mut items = items.split_off(keep.max(1).min(items.len()));
    if items.is_empty() {
        return Ok(items);
    }
    let used = used_paths()?;
    let root = p.opt.canonicalize()?;
    items.retain(|j| {
        let dir = root.join(j.s("directory"));
        !used.iter().any(|path| path.starts_with(&dir))
            && !files::list(&dir).iter().any(|f| files::busy(f))
    });
    if !dry {
        for j in &items {
            // Half a release is never seen as one.
            let gone = p.opt.join(format!(".removed-{}", j.s("directory")));
            fs::rename(p.opt.join(j.s("directory")), &gone)?;
            fs::remove_dir_all(gone)?
        }
    }
    Ok(items)
}
#[cfg(not(target_os = "linux"))]
pub fn used_paths() -> Result<Vec<PathBuf>> {
    // Windows refuses to write to a program that runs, which `files::busy` notices.
    if cfg!(windows) {
        return Ok(vec![]);
    }
    let out = files::run(Command::new("ps").args(["-axo", "comm="]), 10)?;
    if !out.status.success() {
        return Err(error("unsupported", "ps could not list the processes"));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| PathBuf::from(l.trim()))
        .filter(|f| f.is_absolute())
        .map(|f| f.canonicalize().unwrap_or(f))
        .collect())
}
#[cfg(target_os = "linux")]
pub fn used_paths() -> Result<Vec<PathBuf>> {
    let mut paths = vec![];
    // A process can hide its program, but not that the program is in use.
    let reported = files::busy(&env::current_exe()?);
    for e in fs::read_dir("/proc")? {
        let e = e?;
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if let Some(exe) = status::executable(pid) {
            paths.push(exe);
            continue;
        }
        if !reported {
            use std::os::unix::fs::MetadataExt;
            let stat = e.path().join("stat");
            let uid = unsafe { libc::getuid() };
            if let Some(s) = read(&stat)
                && let Some((_, tail)) = s.rsplit_once(") ")
                && !tail.starts_with(['Z', 'X', 'I'])
                && stat.metadata().is_ok_and(|m| m.uid() == uid)
            {
                let exe_err = fs::read_link(e.path().join("exe")).err();
                if exe_err
                    .as_ref()
                    .is_some_and(|err| err.kind() == io::ErrorKind::NotFound)
                {
                    continue;
                }
                // Processes with elevated capabilities or PR_SET_DUMPABLE=0
                // (such as `systemd --user` or `ssh-agent`) deny readlink on
                // /proc/<pid>/exe even for the same UID, while leaving cmdline
                // readable. Skip them when /proc/self/exe works and cmdline
                // clearly belongs to another program.
                if exe_err
                    .as_ref()
                    .is_some_and(|err| err.kind() == io::ErrorKind::PermissionDenied)
                    && fs::read_link("/proc/self/exe").is_ok()
                {
                    let cmd = fs::read(e.path().join("cmdline")).unwrap_or_default();
                    let text = String::from_utf8_lossy(&cmd);
                    if !cmd.is_empty() && !text.contains("hexu") && !text.contains("paseo") {
                        continue;
                    }
                }
                return Err(error(
                    "unsupported",
                    format!("cannot inspect process {pid}; release usage is unknown"),
                ));
            }
        }
    }
    Ok(paths)
}
pub fn manage(c: &Cli, p: &Paths) -> Result {
    let dry = c.has("dry-run");
    if c.get("keep").is_some_and(|n| n.parse() == Ok(0)) {
        return Err(usage("--keep must be at least 1"));
    }
    let _lock = if dry || c.command == "releases" {
        None
    } else {
        Some(p.lock()?)
    };
    if c.command == "remove" {
        let installed = p.opt.exists();
        if installed {
            let releases = p.opt.canonicalize()?;
            let home_in_releases = match p.home.canonicalize() {
                Ok(home) => home.starts_with(&releases),
                Err(err) if err.kind() == io::ErrorKind::NotFound => false,
                Err(err) => return Err(err.into()),
            };
            if home_in_releases || p.home.starts_with(&p.opt) {
                return Err(error(
                    "conflict",
                    format!(
                        "daemon home {} is inside the release directory {}. Removing the releases would delete saved data",
                        p.home.display(),
                        p.opt.display(),
                    ),
                ));
            }
        }
        let mut changed = installed;
        for name in [SERVER, OLD_SERVER, "paseo"] {
            if let Some(t) = p.target(name) {
                if t.as_os_str().is_empty() {
                    warn(format!(
                        "left {}, not a hexu link",
                        p.link(name).display()
                    ))
                } else {
                    fs::remove_file(p.link(name))?;
                    changed = true
                }
            }
        }
        changed |= p.remove_ui()?;
        if installed {
            fs::remove_dir_all(&p.opt)?
        }
        return c.emit(
            json!({"path":p.opt,"changed":changed}),
            if changed {
                format!("removed {}. The hexu command and daemon data stay in place.", p.opt.display())
            } else {
                format!("nothing to remove in {}", p.opt.display())
            },
        );
    }
    let items = p.releases();
    if c.command == "releases" {
        let text = items
            .iter()
            .map(|j| {
                [
                    j.s("directory"),
                    j.s("tag"),
                    if j.yes("active") {
                        "(active)"
                    } else if j.yes("rollback") {
                        "(rollback)"
                    } else {
                        ""
                    },
                ]
                .map(String::from)
                .to_vec()
            })
            .collect();
        let text = term::columns(text);
        return c.emit(
            json!({"items":items}),
            if text.is_empty() {
                "no retained releases"
            } else {
                &text
            },
        );
    }
    if c.command == "rollback" {
        match c.get("only") {
            Some("hexu") => return updates::rollback_hexu(c, p),
            Some("hexu-ui" | "ui") => return updates::rollback_ui(c, p),
            _ => {}
        }
        let mut j = match c.get("tag") {
            None => items.iter().find(|j| j.yes("rollback")),
            Some(t) => items
                .iter()
                .find(|j| j["directory"] == t)
                .or_else(|| items.iter().find(|j| j.yes("active") && j["tag"] == t))
                .or_else(|| items.iter().find(|j| j["tag"] == t)),
        }
        .cloned()
        .ok_or_else(|| {
            error(
                "not_found",
                c.get("tag").map_or("no previous release".into(), |v| {
                    format!("no retained release matches {v}")
                }),
            )
            .hint("see: hexu releases")
        })?;
        let changed = !j.yes("active");
        let label = j["tag"].as_str().unwrap_or(j.s("directory")).to_owned();
        if changed {
            let left = p.tag();
            p.activate(j.s("directory"))?;
            if versions::is_skipped(p, versions::DAEMON, &label) {
                versions::unskip(p, versions::DAEMON)?
            } else if let Some(left) = left.filter(|t| *t != label) {
                versions::skip(p, versions::DAEMON, &left, Some(&label), BY_HAND)?
            }
            plugins::auto(c, p, &label)?;
            c.note("switch a running daemon with hexu restart")
        }
        j["active"] = json!(true);
        j["rollback"] = json!(false);
        j["changed"] = json!(changed);
        return c.emit(j, format!("active release: {label}"));
    }
    let keep = c
        .get("keep")
        .and_then(|n| n.parse().ok())
        .unwrap_or(versions::KEEP);
    let items = retain(p, keep, dry)?;
    let mut text = items
        .iter()
        .map(|j| {
            format!(
                "{} {}",
                if dry { "would remove" } else { "removed" },
                j.s("directory")
            )
        })
        .collect::<Vec<_>>();
    if text.is_empty() {
        text.push("no releases eligible for cleanup".into())
    }
    c.emit(
        json!({"dry_run":dry,"items":items,"changed":!dry&&!items.is_empty()}),
        text.join("\n"),
    )
}
