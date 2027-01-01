//! Moves what TurboPaseo, the former name of hexu, left on this computer to the hexu names.
use super::*;

const MANAGED: &str = "X-Turbopaseo-Managed=true";

fn opt(p: &Paths) -> PathBuf {
    p.prefix.join("opt/turbopaseo")
}
/// Whether `path` is a launcher into a TurboPaseo release.
fn launches(p: &Paths, path: &Path) -> bool {
    let opt = opt(p);
    fs::read_link(path).is_ok_and(|target| target.starts_with(&opt))
        || cfg!(windows) && read(path).is_some_and(|s| s.contains(&*opt.to_string_lossy()))
}
fn compatible_settings(path: &Path) -> Option<Vec<u8>> {
    let bytes = fs::read(path).ok()?;
    settings::parse_saved(path, &bytes).ok()?;
    Some(bytes)
}

#[cfg(test)]
#[test]
fn invalid_legacy_settings_cannot_be_copied_into_the_active_config() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    for invalid in [r#"{"hosts":[]}"#, "{"] {
        fs::write(&path, invalid).unwrap();
        assert_eq!(compatible_settings(&path), None);
        assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
    }
    fs::write(&path, "{}").unwrap();
    assert_eq!(compatible_settings(&path).as_deref(), Some(b"{}".as_slice()));
}

impl Plan {
    /// Settings and plugin records, which the later steps read.
    pub(super) fn adopt_turbopaseo(&mut self, p: &Paths) {
        let old = config_root().join("turbopaseo/config.json");
        let new = settings::path();
        if old.is_file() && !new.exists() {
            if let Some(bytes) = compatible_settings(&old) {
                self.finding(
                    "home.turbopaseo_settings",
                    "warning",
                    &old,
                    "turbopaseo",
                    "TurboPaseo settings are not in use",
                    format!("hexu reads its settings from {}.", new.display()),
                    "",
                );
                self.fix(
                    "home.copy_turbopaseo_settings",
                    "copy_settings",
                    &new,
                    format!("Copy {} to {}", old.display(), new.display()),
                    false,
                    Fix::CopySettings(bytes),
                )
            } else {
                self.finding(
                    "home.incompatible_settings",
                    "warning",
                    &old,
                    "hexu",
                    "Legacy settings could not be imported",
                    "Keep the original file for reference. Copy the settings you still need using hexu config.",
                    "hexu config list",
                );
            }
        }
        if plugins::from_turbopaseo(&p.home) {
            let root = p.home.join("plugins");
            self.finding(
                "plugins.turbopaseo_records",
                "warning",
                &root,
                "plugins",
                "TurboPaseo installed the bundled plugins",
                "hexu leaves plugins alone that it does not know as its own, so these would get no updates.",
                "",
            );
            self.fix(
                "plugins.adopt_turbopaseo",
                "adopt_plugins",
                &root,
                "Update the bundled plugins with hexu from now on",
                false,
                Fix::AdoptPlugins,
            )
        }
    }
    /// The programs, once nothing runs from them.
    pub(super) fn remove_turbopaseo(&mut self, p: &Paths) {
        let opt = opt(p);
        let bin = |name: &str, script: &str| {
            p.bin.join(if cfg!(windows) { format!("{name}{script}") } else { name.into() })
        };
        let mut items: Vec<(PathBuf, Fix)> = ["paseo-tp", "tpui"]
            .map(|name| bin(name, ".cmd"))
            .into_iter()
            .filter(|path| launches(p, path))
            .map(|path| (path, Fix::Remove))
            .collect();
        for name in ["turbopaseo.desktop", "tpui.desktop"] {
            let path = p.desktop().with_file_name(name);
            if read(&path).is_some_and(|s| s.contains(MANAGED)) {
                items.push((path, Fix::Remove))
            }
        }
        if opt.is_dir() {
            let cli = bin("tp", ".exe");
            if cli.is_file() {
                items.push((cli, Fix::Backup))
            }
            items.push((opt.clone(), Fix::Purge))
        }
        if cfg!(target_os = "macos") && crate::updates::installed_ui(p).is_some() {
            for folder in [PathBuf::from("/Applications"), home().join("Applications")] {
                items.extend(
                    ["TurboPaseo.app", "TPUI.app"]
                        .map(|name| folder.join(name))
                        .into_iter()
                        .filter(|app| app.is_dir() && !app.is_symlink())
                        .map(|app| (app, Fix::Purge)),
                )
            }
        }
        if items.is_empty() {
            return;
        }
        let used = match install::used_paths() {
            Ok(paths) => paths.iter().any(|path| {
                items.iter().any(|(item, fix)| matches!(fix, Fix::Purge) && path.starts_with(item))
            }),
            Err(_) => true,
        };
        let ready = !used && p.binary().is_some();
        self.finding(
            "cleanup.turbopaseo",
            "info",
            &items.last().unwrap().0,
            "turbopaseo",
            "TurboPaseo is still installed",
            if used {
                "Programs still run from it. Start the daemon from hexu and close the old app, then run hexu migrate again."
            } else {
                "hexu replaces it."
            },
            if used { "hexu restart --force" } else { "" },
        );
        if !ready {
            return;
        }
        for (path, fix) in items {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let backup = matches!(fix, Fix::Backup);
            self.fix(
                &format!("cleanup.turbopaseo_{}", key(&name)),
                if backup { "backup_file" } else { "remove_turbopaseo" },
                &path,
                format!("{} {}", if backup { "Move away" } else { "Remove" }, path.display()),
                backup,
                fix,
            )
        }
    }
}
