use super::discover::{CURRENT, LEGACY, Repo, check_id, scan};
use super::*;

fn link(from: &Path, to: &Path) -> Result {
    #[cfg(unix)]
    std::os::unix::fs::symlink(from, to)?;
    #[cfg(windows)]
    if from.is_dir() {
        std::os::windows::fs::symlink_dir(from, to)?
    } else {
        std::os::windows::fs::symlink_file(from, to)?
    }
    Ok(())
}

fn validate_link_tree(src: &Path, depth: usize) -> Result {
    if depth > 64 {
        return Err(usage("plugin tree is too deep"));
    }
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() && entry.file_name() != ".git" {
            validate_link_tree(&entry.path(), depth + 1)?;
        } else if !kind.is_file() && !kind.is_dir() {
            return Err(usage("plugin contains a symbolic link or special file"));
        }
    }
    Ok(())
}

// A link to a Hexu-only plugin also needs a Paseo entry without editing the checkout.
fn materialize(src: &Path, dest: &Path, linked: bool, depth: usize) -> Result {
    if depth > 64 {
        return Err(usage("plugin tree is too deep"));
    }
    fs::create_dir(dest)?;
    for file in fs::read_dir(src)? {
        let file = file?;
        let name = file.file_name();
        if name == ".git" {
            continue;
        }
        if name == MARK || name == OLD_MARK {
            return Err(usage("cannot install a bundled plugin marker"));
        }
        let path = file.path();
        let out = dest.join(name);
        let kind = file.file_type()?;
        if !kind.is_dir() && !kind.is_file() {
            return Err(usage(format!(
                "unsupported link or special file: {}",
                path.display()
            )));
        }
        if linked {
            link(&path, &out)?;
        } else if kind.is_dir() {
            materialize(&path, &out, false, depth + 1)?;
        } else {
            fs::copy(path, out)?;
        }
    }
    if depth == 0 {
        for ext in ["ts", "tsx"] {
            let old = src.join(format!("index.tpui.{ext}"));
            let new = dest.join(format!("index.hexu.{ext}"));
            if old.is_file() && !new.exists() {
                if linked {
                    link(&old, &new)?;
                } else {
                    fs::copy(&old, &new)?;
                }
            }
        }
    }
    if depth == 0 && !dest.join(LEGACY).exists() {
        if linked {
            link(&src.join(CURRENT), &dest.join(LEGACY))?
        } else {
            fs::copy(dest.join(CURRENT), dest.join(LEGACY))?;
        }
    }
    Ok(())
}

fn select(repo: &Repo, cfg: &Json, id: Option<&str>) -> Result<Json> {
    let mut matches = scan(repo, &cfg["plugins"])?
        .into_iter()
        .filter(|m| id.is_none_or(|id| m["id"] == id));
    let item = matches
        .next()
        .ok_or_else(|| {
            error("not_found", "no matching plugin found")
                .hint("list the plugins of a source with: hexu plugin discover <source>")
        })?;
    if matches.next().is_some() {
        return Err(usage(
            "multiple plugins match, select one with --plugin ID or --path DIR",
        ));
    }
    Ok(item)
}

fn exists(p: &Path) -> bool {
    p.symlink_metadata().is_ok()
}

fn store(root: &Path) -> Result {
    let records = root.join(".hexu-sources");
    for dir in [root, &records] {
        if !exists(dir) {
            files::mkdir(dir)?;
        }
        if !super::dir(dir) {
            return Err(error("conflict", "expected a real plugin store directory"));
        }
    }
    Ok(())
}

fn matches_retained_bundle(target: &Path, source: &Path, id: &str) -> bool {
    let marker_path = target.join(MARK);
    if !dir(target) || !marker_path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return false;
    }
    let marker = json_file(marker_path);
    if marker["version"] != 1 || marker["id"] != id || marker.s("tag").is_empty() {
        return false;
    }
    let expected = marker.s("digest");
    [target, source].into_iter().all(|path| {
        let mut hash = Sha256::new();
        validate_link_tree(path, 0).is_ok()
            && tree(path, None, "", &mut hash).is_ok()
            && format!("{:x}", hash.finalize()) == expected
    })
}

fn verify_target(target: &Path, record: &Json, force: bool) -> Result {
    if !exists(target) {
        return Ok(());
    }
    let clean = if record.yes("linked") {
        fs::read_link(target).is_ok_and(|path| path == Path::new(record.s("folder")))
    } else {
        dir(target)
            && !exists(&target.join(MARK))
            && hexu_ui_bundle_digest(target).is_ok_and(|d| record["digest"] == d)
    };
    if !clean && !force {
        return Err(error("conflict", "plugin has local edits or is unmanaged")
            .hint("back up your changes before using --force"));
    }
    Ok(())
}

// Keep both originals until config.json accepts the same snapshot we checked.
fn publish(
    tmp: &Path,
    target: &Path,
    record: &Path,
    remove: bool,
    commit: impl FnOnce() -> Result,
) -> Result {
    let pairs = [(target, "plugin"), (record, "record")];
    let mut moved = vec![];
    let mut replace = |from: &Path, to: &Path| -> Result {
        fs::rename(from, to)?;
        moved.push((from.to_owned(), to.to_owned()));
        Ok(())
    };
    let result = (|| {
        for (path, name) in pairs {
            if exists(path) {
                replace(path, &tmp.join(format!("old-{name}")))?
            }
            if !remove {
                replace(&tmp.join(name), path)?
            }
        }
        commit()
    })();
    if result.is_err() {
        for (from, to) in moved.into_iter().rev() {
            fs::rename(to, from)?;
        }
    }
    result
}

/// A configured path as shown and compared. A relative one depends on the daemon, so it stays.
fn place(path: &str) -> PathBuf {
    if Path::new(path).is_absolute() { located(path) } else { path.into() }
}

fn read_config(path: &Path) -> Result<(Option<Vec<u8>>, Json)> {
    let bytes = config_snapshot(path)?;
    let cfg = parse_config(bytes.as_deref());
    if !cfg.is_object() || !cfg["plugins"].is_null() && !cfg["plugins"].is_object() {
        return Err(error("conflict", "invalid plugin configuration"));
    }
    Ok((bytes, cfg))
}

pub fn command(c: &Cli, p: &Paths) -> Result {
    let config = p.home.join("config.json");
    let root = p.home.join("plugins");
    let records = root.join(".hexu-sources");
    let (_, cfg) = read_config(&config)?;
    if c.command == "plugin discover" {
        let repo = Repo::open(c.arg("source"), c.get("path"))?;
        let plugins = scan(&repo, &cfg["plugins"])?;
        let lines = plugins
            .iter()
            .map(|m| {
                let installed = if m.yes("installed") {
                    "installed"
                } else {
                    ""
                };
                [
                    m.s("id"),
                    m.s("name"),
                    m.s("relativePath"),
                    m.s("adapter"),
                    installed,
                ]
                .map(String::from)
                .to_vec()
            })
            .collect::<Vec<_>>();
        return c.emit(
            json!({"local":repo.local,"plugins":plugins}),
            if lines.is_empty() {
                "no plugins found".into()
            } else {
                term::columns(lines)
            },
        );
    }
    if c.command == "plugin list" {
        let plugins_enabled = cfg["pluginsEnabled"] == true;
        let mut items = vec![];
        let mut lines = vec![];
        for (id, entry) in cfg["plugins"].as_object().into_iter().flatten() {
            check_id(id)?;
            let info = json_file(records.join(id).join("source.json"));
            let enabled = entry["enabled"] != false;
            let path = entry["path"].as_str().map(place);
            lines.push(vec![
                id.clone(),
                if enabled { "enabled" } else { "disabled" }.into(),
                path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            ]);
            items.push(json!({"id":id,"enabled":enabled,"path":path,"source":info["source"],"relativePath":info["relativePath"],"linked":info.yes("linked")}));
        }
        return c.emit(
            json!({"plugins":items,"pluginsEnabled":plugins_enabled}),
            if lines.is_empty() {
                "no configured plugins".into()
            } else if plugins_enabled {
                term::columns(lines)
            } else {
                format!("The plugin system is disabled in this daemon home.\n\n{}", term::columns(lines))
            },
        );
    }
    let remove = c.command == "plugin remove";
    let update = c.command == "plugin update";
    let stage = c.has("stage-only");
    if stage && (c.has("enable") || c.has("force")) {
        return Err(usage(
            "--stage-only cannot be combined with --enable or --force",
        ));
    }
    let requested = c.get("id").or(c.get("plugin"));
    if let Some(id) = requested {
        check_id(id)?;
    }
    let saved = |id: &str| json_file(records.join(id).join("source.json"));
    let prior = if update || remove {
        let prior = saved(c.arg("id"));
        if prior["id"] != c.arg("id") {
            return Err(error(
                "not_found",
                format!("no external plugin has the ID {}", c.arg("id")),
            )
            .hint("see: hexu plugin list"));
        }
        prior
    } else {
        Json::Null
    };
    let mut repo = None;
    let item = if remove {
        prior.clone()
    } else {
        let checkout = if update {
            Repo::open(prior.s("source"), Some(prior.s("relativePath")))?
        } else {
            let source = c.arg("source");
            if c.has("link") && !expand(source.split(['?', '#']).next().unwrap()).is_dir()
                && !expand(source).is_dir()
            {
                return Err(usage("--link requires a local directory"));
            }
            Repo::open(source, c.get("path"))?
        };
        let item = select(&checkout, &cfg, requested)?;
        if c.get("expect")
            .is_some_and(|expected| item["fingerprint"] != expected)
        {
            return Err(error(
                "conflict",
                "plugin changed since discovery, preview it again",
            ));
        }
        repo = Some(checkout);
        item
    };
    let id = item.s("id");
    let linked = c.has("link") || prior.yes("linked");
    let target = root.join(id);
    let record = records.join(id);
    let _lock = Lock::acquire(&p.home.join(".hexu-config.lock"), &config)?;
    store(&root)?;
    let (snapshot, mut cfg) = read_config(&config)?;
    let enable_plugins = stage && cfg["pluginsEnabled"] != true;
    let old = saved(id);
    if (update || remove) && old != prior {
        return Err(error("conflict", "installation changed during operation"));
    }
    let configured = &cfg["plugins"][id];
    let could_be_running = cfg["pluginsEnabled"] == true
        && !configured.is_null()
        && configured["enabled"] != false;
    let moved = old["path"].as_str().map(place) != configured["path"].as_str().map(place);
    if !configured.is_null() && (old["id"] != id || moved || stage) {
        return Err(error("conflict", "plugin ID is already configured"));
    }
    let save_config = |cfg: &Json| -> Result<()> {
        if !files::atomic_if(
            &config,
            0o600,
            |f| writeln!(f, "{cfg:#}"),
            || Ok(config_snapshot(&config)? == snapshot),
        )? {
            return Err(error("conflict", "daemon configuration changed, try again"));
        }
        Ok(())
    };
    if old["id"] != id && exists(&target) {
        if !linked
            && !exists(&record)
            && let Some(repo) = &repo
        {
            let source = discover::inside(&repo.root, item.s("relativePath"))?;
            if matches_retained_bundle(&target, &source, id) {
                if !stage {
                    let enabled = c.has("enable");
                    cfg["plugins"][id] =
                        json!({"source":"directory","path":target,"enabled":enabled});
                    if enabled {
                        cfg["pluginsEnabled"] = json!(true);
                    }
                    save_config(&cfg)?;
                    plugin_activation_note(c, &cfg, id, false);
                }
                let verb = if stage { "prepared" } else { "reinstalled" };
                return c.emit(
                    json!({"id":id,"path":target,"linked":false,"enablePlugins":enable_plugins}),
                    format!("{verb} {id}"),
                );
            }
        }
        return Err(error(
            "conflict",
            "plugin folder is not owned by this installer",
        ));
    }
    verify_target(&target, &old, c.has("force"))?;
    let tmp = tempfile::tempdir_in(&root)?;
    let mut path = target.clone();
    if let Some(repo) = repo {
        let src = discover::inside(&repo.root, item.s("relativePath"))?;
        let actual_root = root.canonicalize()?;
        if actual_root.starts_with(&src) || src.starts_with(&actual_root) {
            return Err(usage("plugin source and store overlap"));
        }
        let staged = tmp.path().join("plugin");
        let info = tmp.path().join("record");
        fs::create_dir(&info)?;
        let digest = if linked {
            validate_link_tree(&src, 0)?;
            link(&src, &staged)?;
            if !src.join(LEGACY).exists() || item["adapter"] == "tpui" {
                materialize(&src, &info.join("runtime"), true, 0)?;
                path = record.join("runtime");
            }
            None
        } else {
            materialize(&src, &staged, false, 0)?;
            files::sync_tree(&staged)?;
            Some(hexu_ui_bundle_digest(&staged)?)
        };
        files::save(
            &info.join("source.json"),
            &json!({"id":id,"source":repo.source,"relativePath":item["relativePath"],
          "folder":src,"digest":digest,"linked":linked,"path":path}),
        )?;
        if configured.is_null() {
            cfg["plugins"][id] = json!({"source":"directory","enabled":false});
        }
        cfg["plugins"][id]["path"] = json!(path);
        if c.has("enable") {
            cfg["pluginsEnabled"] = json!(true);
            cfg["plugins"][id]["enabled"] = json!(true);
        }
    } else if let Some(map) = cfg["plugins"].as_object_mut() {
        map.shift_remove(id);
    }
    publish(tmp.path(), &target, &record, remove, || {
        if !stage {
            save_config(&cfg)?;
        }
        Ok(())
    })?;
    files::sync_dir(&root);
    let verb = if remove {
        "removed"
    } else if stage {
        "prepared"
    } else if update {
        "updated"
    } else if linked {
        "linked"
    } else {
        "installed"
    };
    if remove {
        if could_be_running {
            c.note("if the plugin is still loaded, restart the daemon for this home to unload it");
        }
    } else if !stage {
        let can_reload = update && old["path"].as_str().map(place).as_deref() == Some(path.as_path());
        plugin_activation_note(c, &cfg, id, can_reload);
    }
    let mut summary = format!("{verb} {id}");
    if remove {
        summary.push_str("\nSaved settings stay in place. Reinstall with the same plugin ID in this daemon home to use them again.");
    }
    c.emit(
        json!({"id":id,"path":path,"linked":linked,"enablePlugins":enable_plugins}),
        summary,
    )
}

fn plugin_activation_note(c: &Cli, cfg: &Json, id: &str, can_reload: bool) {
    if cfg["pluginsEnabled"] != true {
        c.note("the plugin system is disabled in this daemon home; open Settings → Plugins to enable it");
    } else if cfg["plugins"][id]["enabled"] == false {
        c.note(format!("the plugin is disabled; to start it on a running daemon, run hexu plugin enable {id} for this home"));
    } else if can_reload {
        c.note(format!("to apply the update on a running daemon, use hexu plugin reload {id} with the same daemon home"));
    } else {
        c.note("if the daemon is running, restart it for this home to apply the change");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_config_write_restores_the_previous_source_and_files() {
        let home = tempfile::tempdir().unwrap();
        let tmp = tempfile::tempdir_in(home.path()).unwrap();
        let target = home.path().join("gust");
        let record = home.path().join("source");
        for (old, new) in [(&target, "plugin"), (&record, "record")] {
            fs::create_dir(old).unwrap();
            fs::write(old.join("kept"), "original").unwrap();
            fs::create_dir(tmp.path().join(new)).unwrap();
        }
        let result = publish(tmp.path(), &target, &record, false, || {
            Err(error("conflict", "changed"))
        });
        assert_eq!(result.unwrap_err().kind, "conflict");
        for path in [target, record] {
            assert_eq!(fs::read(path.join("kept")).unwrap(), b"original");
        }
    }
}
