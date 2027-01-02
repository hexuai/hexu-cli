mod discover;
pub mod repo;
pub mod validate;
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
pub fn live_command(c: &Cli, p: &Paths) -> Result<i32> {
    let id = c.arg("id");
    discover::check_id(id)?;
    if c.get("home").is_some() && c.get("host").is_some() {
        return Err(usage("choose either --home or --host"));
    }
    let mut child = Command::new(p.required()?);
    child.env("PASEO_HOME", &p.home);
    child.args(["plugin", c.command.trim_start_matches("plugin "), id]);
    if let Some(host) = c.get("host") {
        child.arg("--host").arg(host);
    } else if c.get("home").is_some() {
        child.arg("--home").arg(&p.home);
    } else if let Some(host) = var("PASEO_HOST") {
        child.arg("--host").arg(host);
    }
    if c.json {
        child.arg("--json");
    }
    Ok(child.status()?.code().unwrap_or(1))
}

pub const MARK: &str = ".hexu-bundled";
const STATE: &str = ".hexu-seeded.json";
/// The bundled plugins of hexu-ui, below `plugins`.
pub const UI_ROOT: &str = ".hexu-ui";
const OLD_MARK: &str = ".turbopaseo-bundled";
const OLD_STATE: &str = ".turbopaseo-seeded.json";
const OLD_UI_ROOT: &str = ".tpui";
fn dir(p: &Path) -> bool {
    p.symlink_metadata().is_ok_and(|m| m.is_dir())
}
fn json_file(p: impl AsRef<Path>) -> Json {
    read(p)
        .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default()
}
pub fn managed(home: &Path) -> bool {
    let plugins = home.join("plugins");
    [home, &plugins].iter().any(|p| {
        p.join(STATE).exists()
    }) || files::list(&plugins).iter().any(|p| {
        dir(p)
            && !p.file_name().unwrap().to_string_lossy().starts_with('.')
            && p.join(MARK).exists()
    })
}
pub fn preserve(home: &Path) -> bool {
    home.exists()
        && !managed(home)
        && [
            "config.json",
            "paseo.db",
            "daemon.sqlite",
            "daemon.pid",
            "paseo.pid",
            "daemon.sock",
            "paseo.sock",
        ]
        .iter()
        .any(|f| home.join(f).symlink_metadata().is_ok())
}
/// Whether the plugins still have the records of TurboPaseo.
pub fn from_turbopaseo(home: &Path) -> bool {
    let root = home.join("plugins");
    root.join(OLD_STATE).is_file()
        || root.join(OLD_UI_ROOT).is_dir()
        || files::list(&root).iter().any(|p| p.join(OLD_MARK).is_file())
}
/// Renames the records of TurboPaseo, so that `sync` and hexu-ui know their plugins again.
pub fn adopt_turbopaseo(home: &Path) -> Result {
    let root = home.join("plugins");
    let config = home.join("config.json");
    let _lock = Lock::acquire(&home.join(".hexu-config.lock"), &config)?;
    let rename = |from: &Path, to: &Path| -> Result {
        if from.exists() && to.symlink_metadata().is_err() {
            fs::rename(from, to)?
        }
        Ok(())
    };
    for plugin in files::list(&root) {
        rename(&plugin.join(OLD_MARK), &plugin.join(MARK))?
    }
    let (old, new) = (root.join(OLD_UI_ROOT), root.join(UI_ROOT));
    if old.is_dir() && new.symlink_metadata().is_err() {
        let ids = files::list(&old)
            .iter()
            .filter(|p| dir(p))
            .filter_map(|p| Some(p.file_name()?.to_str()?.to_owned()))
            .collect::<Vec<_>>();
        for id in &ids {
            let marker = old.join(id).join(OLD_MARK);
            let mut data = json_file(&marker);
            if data["owner"] == "tpui" {
                data["owner"] = json!("hexu-ui");
                files::save(&old.join(id).join(MARK), &data)?;
                fs::remove_file(marker)?
            }
        }
        fs::rename(&old, &new)?;
        // hexu-ui reads the shared home under the name of upstream Paseo.
        let layout = Layout::new(&crate::home());
        let named = if home == layout.home && layout.shared() {
            layout.upstream.join("plugins").join(UI_ROOT)
        } else {
            new.clone()
        };
        let moves = ids
            .into_iter()
            .map(|id| (id.clone(), old.join(&id), named.join(&id)))
            .collect::<Vec<_>>();
        if config.exists()
            && let Err(e) = merge_plugin_config(&config, &[], &moves, &[], false, || {})
        {
            fs::rename(&new, &old)?;
            return Err(e);
        }
    }
    rename(&root.join(OLD_STATE), &root.join(STATE))
}
fn valid(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
pub fn bundled(release: &Path) -> Vec<(String, PathBuf)> {
    let root = release.join("plugins");
    let mut found = vec![];
    if !dir(&root) {
        return found;
    }
    let mut seen = BTreeSet::new();
    for src in files::list(root) {
        let manifest = src.join("paseo-plugin.json");
        if !dir(&src)
            || src.file_name().unwrap().to_string_lossy().starts_with('.')
            || !manifest.symlink_metadata().is_ok_and(|m| m.is_file())
        {
            continue;
        }
        let id = json_file(manifest).s("id").to_owned();
        if valid(&id) && seen.insert(id.clone()) {
            found.push((id, src))
        }
    }
    found
}
fn tree(src: &Path, dest: Option<&Path>, prefix: &str, hash: &mut Sha256) -> Result {
    let mut paths = fs::read_dir(src)?.collect::<io::Result<Vec<_>>>()?;
    paths.sort_by_key(|e| e.file_name());
    for e in paths {
        let n = e.file_name();
        let name = n.to_string_lossy();
        if name == ".git" || name == MARK {
            continue;
        }
        let p = e.path();
        let target = dest.map(|d| d.join(&n));
        let kind = e.file_type()?;
        let rel = format!("{prefix}{name}");
        if kind.is_dir() {
            hash.update(format!("D:{rel}\n"));
            if let Some(t) = &target {
                fs::create_dir(t)?
            }
            tree(&p, target.as_deref(), &format!("{rel}/"), hash)?;
        } else if kind.is_file() {
            hash.update(format!("F:{rel}\n"));
            hash.update(fs::read(&p)?);
            hash.update(b"\n");
            if let Some(t) = target {
                fs::copy(&p, t)?;
            }
        }
    }
    Ok(())
}
fn recover(root: &Path, id: &str) -> Result {
    let target = root.join(id);
    for p in files::list(root).into_iter().rev() {
        let name = p.file_name().unwrap().to_string_lossy();
        if !dir(&p) {
            continue;
        }
        let old = name.starts_with(&format!(".{id}.old."));
        if old && target.symlink_metadata().is_err() {
            fs::rename(p, &target)?;
            files::sync_dir(root)
        } else if old || name.starts_with(&format!(".{id}.stage.")) {
            fs::remove_dir_all(p)?
        }
    }
    Ok(())
}
fn bundle_version(dir: &Path) -> u64 {
    json_file(dir.join("paseo-plugin.json"))["bundleVersion"]
        .as_u64()
        .unwrap_or(0)
}

/// Computes the exact digest format written by hexu-ui's `manager/bundle.rs` so `hexu` can verify
/// whether `<home>/plugins/.hexu-ui/<id>` is an unmodified hexu-ui-bundled copy.
fn hexu_ui_bundle_digest(root: &Path) -> io::Result<String> {
    fn visit(dir: &Path, prefix: &str, hash: &mut Sha256) -> io::Result<()> {
        let mut entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| io::ErrorKind::InvalidData)?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                hash.update(format!("D:{prefix}{name}\0"));
                visit(&entry.path(), &format!("{prefix}{name}/"), hash)?;
            } else if !kind.is_file() {
                return Err(io::ErrorKind::InvalidData.into());
            } else if !prefix.is_empty() || name != MARK {
                hash.update(format!("F:{prefix}{name}\0"));
                let mut file = fs::File::open(entry.path())?;
                let mut contents = Sha256::new();
                let mut buffer = [0u8; 8192];
                loop {
                    let count = io::Read::read(&mut file, &mut buffer)?;
                    if count == 0 {
                        break;
                    }
                    contents.update(&buffer[..count]);
                }
                hash.update(contents.finalize());
            }
        }
        Ok(())
    }
    let mut hash = Sha256::new();
    visit(root, "", &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn intact_hexu_ui_bundle_version(path: &Path, id: &str) -> Option<u64> {
    if !dir(path) {
        return None;
    }
    let marker = json_file(path.join(MARK));
    if marker["owner"] != "hexu-ui" || marker["id"] != id || marker["version"] != 1 {
        return None;
    }
    let expected = marker["digest"].as_str()?;
    let actual = hexu_ui_bundle_digest(path).ok()?;
    if actual != expected {
        return None;
    }
    Some(
        marker["bundleVersion"]
            .as_u64()
            .unwrap_or_else(|| bundle_version(path)),
    )
}

fn swap(root: &Path, id: &str, src: &Path, marker: &Json) -> Result {
    let target = root.join(id);
    let old = root.join(format!(".{id}.old.{}", process::id()));
    let stage = tempfile::Builder::new()
        .prefix(&format!(".{id}.stage."))
        .tempdir_in(root)?;
    tree(src, Some(stage.path()), "", &mut Sha256::new())?;
    files::save(&stage.path().join(MARK), marker)?;
    files::sync_tree(stage.path())?;
    if target.exists() {
        fs::rename(&target, &old)?
    }
    if let Err(e) = fs::rename(stage.path(), &target) {
        if old.exists() && !target.exists() {
            fs::rename(&old, &target)?
        }
        return Err(e.into());
    }
    files::sync_dir(root);
    if old.exists() {
        fs::remove_dir_all(old)?
    }
    Ok(())
}
fn eligible(path: &Path) -> bool {
    let auth = json_file(path.join("auth.json"));
    let tokens = &auth["tokens"];
    let account = tokens.s("account_id");
    if auth["auth_mode"] != "chatgpt"
        || !auth.s("OPENAI_API_KEY").is_empty()
        || account.trim().is_empty()
    {
        return false;
    }
    let parts = tokens.s("access_token").split('.').collect::<Vec<_>>();
    if parts.len() != 3
        || parts.iter().any(|s| {
            s.is_empty()
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
    {
        return false;
    }
    let decode = |s: &str| {
        URL_SAFE_NO_PAD
            .decode(s)
            .ok()
            .and_then(|b| serde_json::from_slice::<Json>(&b).ok())
            .unwrap_or_default()
    };
    let claims = decode(parts[1]);
    let now = chrono::Utc::now().timestamp_millis() as f64 / 1000.;
    let info = &claims["https://api.openai.com/auth"];
    let methods = if info["amr"].is_null() {
        claims.arr("amr")
    } else {
        info.arr("amr")
    };
    decode(parts[0])["alg"] == "RS256"
        && claims["iss"] == "https://auth.openai.com"
        && claims["exp"].as_f64().is_some_and(|n| n > now)
        && claims
            .get("nbf")
            .is_none_or(|v| v.as_f64().is_some_and(|n| n <= now))
        && !claims.s("session_id").trim().is_empty()
        && info["chatgpt_account_id"] == account
        && methods.iter().all(Json::is_string)
        && methods.iter().any(|m| m == "hwk")
        && json_file(path.join("models_cache.json"))
            .arr("models")
            .iter()
            .any(|m| {
                let a = &m["available_access_programs"];
                !m.s("slug").is_empty()
                    && a["daybreak_availability"] == "available"
                    && a.arr("cyber")
                        .iter()
                        .any(|v| v == "daybreak_blue" || v == "daybreak_red")
            })
}
pub fn legacy_id(id: &str) -> Option<String> {
    (valid(id) && !id.starts_with("paseo-")).then(|| format!("paseo-{id}"))
}

// Missing paths count as empty. Existing links and other non-directories are left alone.
fn storage_entries(path: &Path) -> io::Result<Option<Vec<fs::DirEntry>>> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => fs::read_dir(path)?.collect::<io::Result<_>>().map(Some),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Some(Vec::new())),
        Err(e) => Err(e),
    }
}

fn copy_storage_tree(entries: Vec<fs::DirEntry>, target: &Path) -> Result {
    for entry in entries {
        let kind = entry.file_type()?;
        let dest = target.join(entry.file_name());
        if kind.is_dir() {
            fs::create_dir(&dest)?;
            copy_storage_tree(fs::read_dir(entry.path())?.collect::<io::Result<_>>()?, &dest)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &dest)?;
        } else {
            return Err(error("conflict", format!("unsupported storage entry {}", entry.path().display())));
        }
    }
    Ok(())
}

fn restore_legacy_storage(home: &Path, id: &str, old_id: &str) -> Result {
    for area in ["plugin-settings", "plugin-data"] {
        let root = home.join(area);
        let target = root.join(id);
        if !storage_entries(&target)?.is_some_and(|entries| entries.is_empty()) {
            continue;
        }
        let mut entries = storage_entries(&root.join(old_id))?.unwrap_or_default();
        if entries.is_empty() {
            let mut backups = storage_entries(&home.join("cleanup-backups"))?.unwrap_or_default();
            backups.sort_by_key(|entry| entry.file_name());
            for backup in backups.into_iter().rev() {
                if !backup.file_type()?.is_dir() {
                    continue;
                }
                let backup = backup.path();
                entries = storage_entries(&backup.join(area).join(old_id))?.unwrap_or_default();
                // Older cleanup runs stored settings directly under the backup directory.
                if entries.is_empty() && area == "plugin-settings" {
                    entries = storage_entries(&backup.join(old_id))?.unwrap_or_default();
                }
                if !entries.is_empty() {
                    break;
                }
            }
        }
        if entries.is_empty() {
            continue;
        }
        files::mkdir(&root)?;
        let stage = tempfile::Builder::new().prefix(".migrate-stage.").tempdir_in(&root)?;
        copy_storage_tree(entries, stage.path())?;
        files::sync_tree(stage.path())?;
        match fs::remove_dir(&target) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                if !storage_entries(&target)?.is_some_and(|entries| entries.is_empty()) {
                    continue;
                }
                return Err(e.into());
            }
        }
        if let Err(e) = fs::rename(stage.path(), &target) {
            if !storage_entries(&target)?.is_some_and(|entries| entries.is_empty()) {
                continue;
            }
            return Err(e.into());
        }
        files::sync_dir(&root);
    }
    Ok(())
}

fn enabled(id: &str, base: &Path) -> bool {
    match id {
        "daybreak" | "paseo-daybreak" => {
            let codex = var("CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home().join(".codex"));
            var("CODEX_API_KEY").is_none()
                && var("OPENAI_API_KEY").is_none()
                && codex.is_absolute()
                && eligible(&codex)
                || ["subscriptions/data/homes", "paseo-subscriptions/data/homes"]
                    .iter()
                    .any(|rel| files::list(base.join(rel)).iter().any(|p| dir(p) && eligible(p)))
        }
        "parquet" | "paseo-parquet" => false,
        "shared-board" => false,
        "sortie" => env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .chain([
                home().join(".local/bin"),
                "/usr/local/bin".into(),
                "/opt/homebrew/bin".into(),
            ])
            .filter(|d| d.is_absolute())
            .any(|d| {
                #[cfg(windows)]
                {
                    ["exe", "cmd", "bat"]
                        .iter()
                        .any(|s| d.join(format!("sortie.{s}")).is_file())
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    d.join("sortie")
                        .metadata()
                        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                }
            }),
        _ => true,
    }
}
pub fn sync(p: &Paths, tag: &str) -> Result<Json> {
    let release = p.current().unwrap_or_default();
    let mut data = json!({
        "home": p.home,
        "release": release,
        "tag": p.tag(),
        "seeded": [],
        "updated": [],
        "unchanged": [],
        "skipped_user": [],
        "skipped_removed": [],
        "changed": false,
    });
    let sources = bundled(&p.opt.join(&release));
    let config = p.home.join("config.json");
    if sources.is_empty() && config_snapshot(&config)?.is_none() {
        return Ok(data);
    }
    let root = p.home.join("plugins");
    let _lock = Lock::acquire(&p.home.join(".hexu-config.lock"), &config)?;
    let state = root.join(STATE);
    let managed = json_file(root.join("sources.json"));
    let mut ids = json_file(&state)
        .arr("seeded")
        .iter()
        .filter_map(Json::as_str)
        .filter(|id| valid(id))
        .map(String::from)
        .collect::<BTreeSet<_>>();
    let initial = ids.clone();
    let snapshot = config_snapshot(&config)?;
    let exists = snapshot.is_some();
    let cfg = parse_config(snapshot.as_deref());
    let bad = !cfg.is_object();
    if bad {
        warn(format!(
            "left {} unchanged (invalid JSON)",
            config.display()
        ))
    }
    // Finish migration before staging any plugin or editing the configuration.
    let storage_ids = sources
        .iter()
        .map(|(id, _)| id.as_str())
        .chain(cfg["plugins"].as_object().into_iter().flatten().map(|(id, _)| id.as_str()))
        .collect::<BTreeSet<_>>();
    for id in storage_ids {
        if let Some(old_id) = legacy_id(id) {
            restore_legacy_storage(&p.home, id, &old_id)?;
        }
    }
    if sources.is_empty() {
        return Ok(data);
    }
    files::mkdir(&root)?;
    let mut entries = Vec::new();
    let mut path_migrations: Vec<(String, PathBuf, PathBuf)> = Vec::new();
    let mut key_migrations: Vec<(String, PathBuf, String, PathBuf, bool)> = Vec::new();
    let mut obsolete_dirs: Vec<PathBuf> = Vec::new();
    let hexu_ui_root = root.join(UI_ROOT);
    for (id, src) in sources {
        recover(&root, &id)?;
        let target = root.join(&id);
        let marker = target.join(MARK);
        let present = target.symlink_metadata().is_ok();
        let entry = &cfg["plugins"][&id];
        let points = entry["path"]
            .as_str()
            .is_some_and(|s| !s.is_empty() && located(s) == target);
        let hexu_ui_target = hexu_ui_root.join(&id);
        let points_hexu_ui = entry["source"] == "directory"
            && entry["path"]
                .as_str()
                .is_some_and(|s| !s.is_empty() && located(s) == hexu_ui_target);
        let hexu_ui_bundle = if points_hexu_ui && managed.get(&id).is_none() && (!present || (dir(&target) && marker.is_file())) {
            intact_hexu_ui_bundle_version(&hexu_ui_target, &id)
        } else {
            None
        };
        let src_bundle_ver = bundle_version(&src);

        // Check whether a legacy `paseo-<id>` installation exists when `<id>` is not yet present.
        let legacy_state = if !present
            && !entry.is_object()
            && managed.get(&id).is_none()
            && !ids.contains(&id)
        {
            legacy_id(&id).and_then(|old_id| {
                let old_target = root.join(&old_id);
                let old_marker = old_target.join(MARK);
                let old_present = old_target.symlink_metadata().is_ok();
                let old_entry = &cfg["plugins"][&old_id];
                let old_in_config = old_entry.is_object();
                let old_seeded = ids.contains(&old_id);
                let old_managed = managed.get(&old_id).is_some();
                if !old_present && !old_in_config && !old_seeded && !old_managed {
                    return None;
                }
                let old_points = old_entry["path"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty() && located(s) == old_target);
                let old_hexu_ui_target = hexu_ui_root.join(&old_id);
                let old_points_hexu_ui = old_entry["source"] == "directory"
                    && old_entry["path"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty() && located(s) == old_hexu_ui_target);
                let old_hexu_ui_bundle = if old_points_hexu_ui
                    && !old_managed
                    && (!old_present || (dir(&old_target) && old_marker.is_file()))
                {
                    intact_hexu_ui_bundle_version(&old_hexu_ui_target, &old_id)
                } else {
                    None
                };
                Some((
                    old_id,
                    old_target,
                    old_marker,
                    old_present,
                    old_in_config,
                    old_points,
                    old_seeded,
                    old_managed,
                    old_hexu_ui_target,
                    old_hexu_ui_bundle,
                ))
            })
        } else {
            None
        };

        let category = if let Some((
            old_id,
            old_target,
            old_marker,
            old_present,
            old_in_config,
            old_points,
            old_seeded,
            old_managed,
            old_hexu_ui_target,
            old_hexu_ui_bundle,
        )) = legacy_state
        {
            if old_managed
                || (old_present && (!dir(&old_target) || !old_marker.is_file()))
                || (old_in_config && !old_points && old_hexu_ui_bundle.is_none())
            {
                "skipped_user"
            } else if old_seeded && (!old_present || (exists && !bad && !old_in_config)) {
                "skipped_removed"
            } else if let Some(hexu_ui_ver) = old_hexu_ui_bundle
                && src_bundle_ver <= hexu_ui_ver
            {
                // Keep a newer or equal hexu-ui-bundled legacy copy untouched so hexu never downgrades it.
                "unchanged"
            } else if !bad {
                let mut hash = Sha256::new();
                tree(&src, None, "", &mut hash)?;
                let digest = format!("{:x}", hash.finalize());
                swap(
                    &root,
                    &id,
                    &src,
                    &json!({"version":1,"id":id,"bundleVersion":src_bundle_ver,"tag":tag,"digest":digest}),
                )?;
                let expected_old_path = if old_hexu_ui_bundle.is_some() {
                    old_hexu_ui_target
                } else {
                    old_target.clone()
                };
                key_migrations.push((
                    old_id.to_owned(),
                    expected_old_path,
                    id.clone(),
                    target.clone(),
                    enabled(&id, &p.home),
                ));
                if old_present && dir(&old_target) && old_marker.is_file() {
                    obsolete_dirs.push(old_target);
                }
                ids.remove(&old_id);
                ids.insert(id.clone());
                "updated"
            } else {
                "unchanged"
            }
        } else if let Some(hexu_ui_ver) = hexu_ui_bundle {
            if src_bundle_ver > hexu_ui_ver && !bad {
                let mut hash = Sha256::new();
                tree(&src, None, "", &mut hash)?;
                let digest = format!("{:x}", hash.finalize());
                swap(
                    &root,
                    &id,
                    &src,
                    &json!({"version":1,"id":id,"bundleVersion":src_bundle_ver,"tag":tag,"digest":digest}),
                )?;
                path_migrations.push((id.clone(), hexu_ui_target.clone(), target.clone()));
                ids.insert(id.clone());
                "updated"
            } else {
                // Keep a newer or equal hexu-ui-bundled copy untouched so hexu never downgrades it.
                "unchanged"
            }
        } else if managed.get(&id).is_some()
            || present && (!dir(&target) || !marker.is_file())
            || entry.is_object() && !points
        {
            "skipped_user"
        } else if ids.contains(&id) && (!present || exists && !bad && !entry.is_object()) {
            "skipped_removed"
        } else {
            let mut hash = Sha256::new();
            tree(&src, None, "", &mut hash)?;
            let digest = format!("{:x}", hash.finalize());
            let old = json_file(&marker);
            let same = present && old["tag"] == tag && old["digest"] == digest;
            if !same {
                swap(
                    &root,
                    &id,
                    &src,
                    &json!({"version":1,"id":id,"bundleVersion":src_bundle_ver,"tag":tag,"digest":digest}),
                )?
            }
            if !points && !bad {
                entries.push((
                    id.clone(),
                    json!({"source":"directory","path":target,"enabled":enabled(&id,&p.home)}),
                ));
            }
            ids.insert(id.clone());
            if !present {
                "seeded"
            } else if same && (bad || points) {
                "unchanged"
            } else {
                "updated"
            }
        };
        data[category].as_array_mut().unwrap().push(json!(id));
    }
    let installed =
        !entries.is_empty() || !path_migrations.is_empty() || !key_migrations.is_empty();
    if !bad && p.home == Layout::new(&home()).home {
        for rename in renamed(&cfg, &root) {
            if !path_migrations.iter().any(|(id, ..)| *id == rename.0) {
                path_migrations.push(rename)
            }
        }
    }
    if installed || !path_migrations.is_empty() {
        merge_plugin_config(
            &config,
            &entries,
            &path_migrations,
            &key_migrations,
            installed && cfg.get("pluginsEnabled").is_none(),
            || {},
        )?;
    }
    for dir_path in obsolete_dirs {
        let _ = fs::remove_dir_all(dir_path);
    }
    if ids != initial || !state.exists() && !bad && !data.arr("skipped_user").is_empty() {
        files::save(&state, &json!({"version":1,"seeded":ids}))?
    }
    data["changed"] = json!(!data.arr("seeded").is_empty() || !data.arr("updated").is_empty());
    Ok(data)
}
/// The absolute path of a plugin, by the name that hexu uses for its home.
pub fn located(path: &str) -> PathBuf {
    Layout::new(&home()).rebase(&resolve(path))
}
/// Plugins whose path names the shared home as upstream Paseo does. Those of hexu-ui stay, because it
/// updates only the exact path it wrote.
fn renamed(cfg: &Json, root: &Path) -> Vec<(String, PathBuf, PathBuf)> {
    cfg["plugins"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, entry)| entry["source"] == "directory")
        .filter_map(|(id, entry)| {
            let old = resolve(entry["path"].as_str().filter(|s| !s.is_empty())?);
            let new = located(entry.s("path"));
            (new != old && new.starts_with(root) && !new.starts_with(root.join(UI_ROOT)))
                .then(|| (id.clone(), new.clone(), new))
        })
        .collect()
}
fn config_snapshot(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn parse_config(bytes: Option<&[u8]>) -> Json {
    match bytes {
        Some(bytes) => serde_json::from_slice(bytes).unwrap_or_default(),
        None => json!({
            "version": 1,
            "daemon": {"listen":"127.0.0.1:6767","cors":{"allowedOrigins":["https://app.paseo.sh"]},"relay":{"enabled":false}},
            "app": {"baseUrl":"https://app.paseo.sh"},
        }),
    }
}

fn merge_plugin_config(
    path: &Path,
    entries: &[(String, Json)],
    path_migrations: &[(String, PathBuf, PathBuf)],
    key_migrations: &[(String, PathBuf, String, PathBuf, bool)],
    seed_plugins_enabled: bool,
    mut before_compare: impl FnMut(),
) -> Result {
    for _ in 0..5 {
        let snapshot = config_snapshot(path)?;
        let mut cfg = parse_config(snapshot.as_deref());
        if !cfg.is_object()
            || cfg
                .get("plugins")
                .is_some_and(|value| !value.is_object() && !value.is_null())
        {
            return Err(error(
                "conflict",
                format!(
                    "{} no longer contains a valid plugin configuration",
                    path.display()
                ),
            ));
        }
        for (id, entry) in entries {
            if cfg["plugins"].get(id).is_none() {
                cfg["plugins"][id] = entry.clone();
            }
        }
        for (id, old_path, new_path) in path_migrations {
            if let Some(existing) = cfg["plugins"].get_mut(id).and_then(Json::as_object_mut)
                && existing
                    .get("path")
                    .and_then(Json::as_str)
                    .is_some_and(|s| located(s) == *old_path)
            {
                existing.insert("path".into(), json!(new_path));
            }
        }
        for (old_id, old_path, new_id, new_path, default_enabled) in key_migrations {
            if cfg["plugins"].get(new_id).is_none() {
                let mut preserved_enabled = json!(default_enabled);
                let mut remove_old = false;
                if let Some(existing) = cfg["plugins"].get(old_id).and_then(Json::as_object)
                    && existing
                        .get("path")
                        .and_then(Json::as_str)
                        .is_some_and(|s| located(s) == *old_path)
                {
                    if let Some(enabled_val) = existing.get("enabled") {
                        preserved_enabled = enabled_val.clone();
                    }
                    remove_old = true;
                }
                if remove_old
                    && let Some(plugins_map) = cfg["plugins"].as_object_mut()
                {
                    plugins_map.remove(old_id);
                }
                cfg["plugins"][new_id] = json!({
                    "source": "directory",
                    "path": new_path,
                    "enabled": preserved_enabled,
                });
            }
        }
        if seed_plugins_enabled && cfg.get("pluginsEnabled").is_none() {
            cfg["pluginsEnabled"] = json!(true);
        }
        let body = format!("{cfg:#}\n");
        // The daemon does not take this lock, so check again after staging and syncing the file.
        if files::atomic_if(
            path,
            0o600,
            |file| file.write_all(body.as_bytes()),
            || {
                before_compare();
                Ok(config_snapshot(path)? == snapshot)
            },
        )? {
            return Ok(());
        }
    }
    Err(error(
        "conflict",
        format!("{} changed repeatedly during plugin sync", path.display()),
    ))
}

pub fn auto(c: &Cli, p: &Paths, tag: &str) -> Result<bool> {
    if preserve(&p.home) {
        c.note(format!(
            "existing Paseo installation detected in {}; left config.json and plugins untouched",
            p.home.display()
        ));
        c.note("run \"hexu migrate\" when ready to migrate to the hexu daemon, or \"hexu plugins sync\" to seed bundled plugins explicitly");
        return Ok(false);
    }
    let j = sync(p, tag)?;
    let mut notes = vec![];
    for k in ["seeded", "updated"] {
        let n = j.arr(k).len();
        if n > 0 {
            notes.push(format!(
                "{k} {n} bundled plugin{}",
                if n == 1 { "" } else { "s" }
            ))
        }
    }
    if !notes.is_empty() {
        c.note(format!(
            "{} in {}",
            notes.join(", "),
            p.home.join("plugins").display()
        ))
    }
    Ok(j.yes("changed"))
}
pub fn command(c: &Cli, p: &Paths) -> Result {
    let _lock = p.lock()?;
    p.required()?;
    let data = sync(p, &p.tag().or_else(|| p.current()).unwrap_or_default())?;
    let mut lines = vec![];
    for (k, label) in [
        ("seeded", "seeded"),
        ("updated", "updated"),
        ("unchanged", "up to date"),
        ("skipped_user", "preserved user-installed"),
        ("skipped_removed", "skipped removed"),
    ] {
        if !data.arr(k).is_empty() {
            lines.push(format!(
                "{label}: {}",
                data.arr(k)
                    .iter()
                    .filter_map(Json::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        }
    }
    if lines.is_empty() {
        lines.push("no bundled plugins in the active release".into())
    }
    if data.yes("changed") {
        c.note("switch a running daemon to the synced plugins with hexu restart")
    }
    c.emit(data, lines.join("\n"))
}

#[cfg(test)]
mod merge_tests {
    use super::*;

    #[test]
    fn daemon_config_change_during_plugin_sync_is_preserved() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.json");
        files::save(&path, &json!({"daemon":{"password":"original"}})).unwrap();
        let mut hook_ran = false;
        merge_plugin_config(
            &path,
            &[("sortie".into(), json!({"enabled":true}))],
            &[],
            &[],
            true,
            || {
                if !hook_ran {
                    files::save(
                        &path,
                        &json!({
                            "daemon":{"password":"changed"},
                            "pluginsEnabled":false,
                            "plugins":{"other":{"enabled":true}}
                        }),
                    )
                    .unwrap();
                    hook_ran = true;
                }
            },
        )
        .unwrap();
        let saved = json_file(path);
        assert_eq!(saved["daemon"]["password"], "changed");
        assert_eq!(saved["pluginsEnabled"], false);
        assert_eq!(saved["plugins"]["other"]["enabled"], true);
        assert_eq!(saved["plugins"]["sortie"]["enabled"], true);
    }

    #[test]
    fn hexu_sync_upgrades_intact_hexu_ui_bundle_and_never_downgrades_newer_or_user_edits() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let opt = temp.path().join("opt");
        let release_dir = opt.join("v0.23.2-hexu-9");
        let src = release_dir.join("plugins").join("manager");
        fs::create_dir_all(&src).unwrap();
        fs::write(
            src.join("paseo-plugin.json"),
            r#"{"id":"manager","bundleVersion":2}"#,
        )
        .unwrap();
        fs::write(src.join("index.server.ts"), "export const v = 2;").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("v0.23.2-hexu-9", opt.join("current")).unwrap();
        #[cfg(windows)]
        fs::write(opt.join("current"), "v0.23.2-hexu-9\n").unwrap();

        let hexu_ui_dir = home.join("plugins").join(".hexu-ui").join("manager");
        fs::create_dir_all(&hexu_ui_dir).unwrap();
        fs::write(
            hexu_ui_dir.join("paseo-plugin.json"),
            r#"{"id":"manager"}"#,
        )
        .unwrap();
        fs::write(hexu_ui_dir.join("index.server.ts"), "export const v = 0;").unwrap();
        let digest = hexu_ui_bundle_digest(&hexu_ui_dir).unwrap();
        files::save(
            &hexu_ui_dir.join(MARK),
            &json!({"owner":"hexu-ui","id":"manager","version":1,"tag":"hexu-ui-v1.1.11","digest":digest}),
        )
        .unwrap();
        files::save(
            &home.join("config.json"),
            &json!({
                "pluginsEnabled": true,
                "plugins": {
                    "manager": {
                        "source": "directory",
                        "path": hexu_ui_dir,
                        "enabled": false
                    }
                }
            }),
        )
        .unwrap();

        let paths = Paths {
            home: home.clone(),
            opt: opt.clone(),
            prefix: temp.path().to_path_buf(),
            bin: temp.path().join("bin"),
        };

        // Newer hexu bundleVersion (2 > 0) migrates path to plugins/manager and preserves enabled: false.
        let out = sync(&paths, "v0.23.2-hexu-9").unwrap();
        assert_eq!(out["updated"], json!(["manager"]));
        assert_eq!(out["skipped_user"], json!([]));
        let saved = json_file(home.join("config.json"));
        let migrated = home.join("plugins").join("manager");
        assert_eq!(
            Path::new(saved["plugins"]["manager"]["path"].as_str().unwrap()),
            migrated.as_path()
        );
        assert_eq!(saved["plugins"]["manager"]["enabled"], false);
        assert_eq!(
            fs::read_to_string(migrated.join("index.server.ts")).unwrap(),
            "export const v = 2;"
        );

        // Now test that an older hexu bundle (bundleVersion 1) does NOT downgrade a newer intact .hexu-ui bundle (bundleVersion 3).
        let home2 = temp.path().join("home2");
        let hexu_ui_dir2 = home2.join("plugins").join(".hexu-ui").join("manager");
        fs::create_dir_all(&hexu_ui_dir2).unwrap();
        fs::write(
            hexu_ui_dir2.join("paseo-plugin.json"),
            r#"{"id":"manager","bundleVersion":3}"#,
        )
        .unwrap();
        fs::write(hexu_ui_dir2.join("index.server.ts"), "export const v = 3;").unwrap();
        let digest2 = hexu_ui_bundle_digest(&hexu_ui_dir2).unwrap();
        files::save(
            &hexu_ui_dir2.join(MARK),
            &json!({"owner":"hexu-ui","id":"manager","version":1,"bundleVersion":3,"tag":"hexu-ui-v1.2.0","digest":digest2}),
        )
        .unwrap();
        files::save(
            &home2.join("config.json"),
            &json!({
                "pluginsEnabled": true,
                "plugins": {
                    "manager": {
                        "source": "directory",
                        "path": hexu_ui_dir2,
                        "enabled": true
                    }
                }
            }),
        )
        .unwrap();
        let paths2 = Paths {
            home: home2.clone(),
            opt: opt.clone(),
            prefix: temp.path().to_path_buf(),
            bin: temp.path().join("bin"),
        };
        let out2 = sync(&paths2, "v0.23.2-hexu-9").unwrap();
        assert_eq!(out2["unchanged"], json!(["manager"]));
        assert_eq!(out2["updated"], json!([]));
        assert_eq!(
            Path::new(
                json_file(home2.join("config.json"))["plugins"]["manager"]["path"]
                    .as_str()
                    .unwrap()
            ),
            hexu_ui_dir2.as_path()
        );

        // User-modified .hexu-ui copy (digest mismatch) is preserved as skipped_user.
        fs::write(hexu_ui_dir2.join("index.server.ts"), "export const custom = true;").unwrap();
        let out3 = sync(&paths2, "v0.23.2-hexu-9").unwrap();
        assert_eq!(out3["skipped_user"], json!(["manager"]));
    }

    #[test]
    fn hexu_sync_migrates_legacy_paseo_prefixed_plugins_preserving_enabled_and_data() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let opt = temp.path().join("opt");
        let release_dir = opt.join("v0.23.2-hexu-10");

        for (id, body) in [
            ("alias", "export const a = 2;"),
            ("cleanup", "export const c = 2;"),
            ("manager", "export const m = 2;"),
            ("parquet", "export const p = 2;"),
            ("shared-board", "export const board = 2;"),
            ("yolo", "export const y = 2;"),
        ] {
            let src = release_dir.join("plugins").join(id);
            fs::create_dir_all(&src).unwrap();
            fs::write(
                src.join("paseo-plugin.json"),
                format!(r#"{{"id":"{id}","bundleVersion":6}}"#),
            )
            .unwrap();
            fs::write(src.join("index.server.ts"), body).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("v0.23.2-hexu-10", opt.join("current")).unwrap();
        #[cfg(windows)]
        fs::write(opt.join("current"), "v0.23.2-hexu-10\n").unwrap();

        // 1. Bundled paseo-alias (disabled by user) with saved aliases.json.
        let old_alias = home.join("plugins").join("paseo-alias");
        fs::create_dir_all(&old_alias).unwrap();
        fs::write(old_alias.join("paseo-plugin.json"), r#"{"id":"paseo-alias"}"#).unwrap();
        files::save(&old_alias.join(MARK), &json!({"version":1,"id":"paseo-alias","tag":"v1","digest":"old"})).unwrap();
        fs::create_dir_all(home.join("plugin-settings/paseo-alias")).unwrap();
        fs::write(home.join("plugin-settings/paseo-alias/aliases.json"), r#"{"values":{"aliases":{"hi":"hello"}}}"#).unwrap();

        // 2. Bundled paseo-manager with saved memories.json.
        let old_manager = home.join("plugins").join("paseo-manager");
        fs::create_dir_all(&old_manager).unwrap();
        fs::write(old_manager.join("paseo-plugin.json"), r#"{"id":"paseo-manager","bundleVersion":5}"#).unwrap();
        files::save(&old_manager.join(MARK), &json!({"version":1,"id":"paseo-manager","tag":"v1","digest":"old"})).unwrap();
        fs::create_dir_all(home.join("plugin-data/paseo-manager")).unwrap();
        fs::write(home.join("plugin-data/paseo-manager/memories.json"), r#"{"entries":[{"key":"k","value":"v"}]}"#).unwrap();

        let community_settings = home.join("plugin-settings/community-notes");
        let backup_settings = home.join("cleanup-backups/20270101/paseo-community-notes");
        let backup_data = home.join("cleanup-backups/20270101/plugin-data/paseo-community-notes");
        for dir in [&community_settings, &backup_settings, &backup_data] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(backup_settings.join("preferences.json"), "saved preferences").unwrap();
        fs::write(backup_data.join("notes.json"), "saved notes").unwrap();

        // 3. User-modified paseo-cleanup (no bundled marker) -> must stay skipped_user.
        let user_cleanup = home.join("plugins").join("paseo-cleanup");
        fs::create_dir_all(&user_cleanup).unwrap();
        fs::write(user_cleanup.join("index.server.ts"), "custom").unwrap();

        // 4. User-removed paseo-yolo (in seeded list, deleted from disk) -> must stay skipped_removed.
        files::save(
            &home.join("plugins").join(STATE),
            &json!({"version":1,"seeded":["paseo-alias","paseo-manager","paseo-yolo"]}),
        )
        .unwrap();
        files::save(
            &home.join("config.json"),
            &json!({
                "pluginsEnabled": true,
                "plugins": {
                    "paseo-alias": {"source":"directory","path":old_alias,"enabled":false},
                    "paseo-manager": {"source":"directory","path":old_manager,"enabled":true},
                    "paseo-cleanup": {"source":"directory","path":user_cleanup,"enabled":true},
                    "community-notes": {"source":"directory","path":"community-notes","enabled":true}
                }
            }),
        )
        .unwrap();

        let paths = Paths {
            home: home.clone(),
            opt: opt.clone(),
            prefix: temp.path().to_path_buf(),
            bin: temp.path().join("bin"),
        };

        #[cfg(unix)]
        {
            let config_path = home.join("config.json");
            let original_config = fs::read(&config_path).unwrap();
            let unsupported_entry = home.join("plugin-settings/paseo-alias/link");
            std::os::unix::fs::symlink("aliases.json", &unsupported_entry).unwrap();
            assert!(sync(&paths, "v0.23.2-hexu-10").is_err());
            assert_eq!(fs::read(&config_path).unwrap(), original_config);
            assert!(old_alias.is_dir());
            assert!(!home.join("plugins/alias").exists());
            fs::remove_file(unsupported_entry).unwrap();
        }

        let out = sync(&paths, "v0.23.2-hexu-10").unwrap();
        assert_eq!(out["updated"], json!(["alias", "manager"]));
        assert_eq!(out["seeded"], json!(["parquet", "shared-board"]));
        assert_eq!(out["skipped_user"], json!(["cleanup"]));
        assert_eq!(out["skipped_removed"], json!(["yolo"]));

        let saved = json_file(home.join("config.json"));
        assert!(saved["plugins"].get("paseo-alias").is_none());
        assert!(saved["plugins"].get("paseo-manager").is_none());
        assert_eq!(saved["plugins"]["alias"]["enabled"], false);
        assert_eq!(saved["plugins"]["manager"]["enabled"], true);
        assert_eq!(saved["plugins"]["parquet"]["enabled"], false);
        assert_eq!(saved["plugins"]["shared-board"]["enabled"], false);
        assert!(saved["plugins"].get("paseo-cleanup").is_some());
        assert!(!old_alias.exists());
        assert!(!old_manager.exists());
        assert!(home.join("plugins/alias").is_dir());
        assert!(home.join("plugins/manager").is_dir());

        // Settings and plugin-data copied non-destructively (originals still intact).
        assert_eq!(
            fs::read_to_string(home.join("plugin-settings/alias/aliases.json")).unwrap(),
            r#"{"values":{"aliases":{"hi":"hello"}}}"#
        );
        assert!(home.join("plugin-settings/paseo-alias/aliases.json").is_file());
        assert_eq!(
            fs::read_to_string(home.join("plugin-data/manager/memories.json")).unwrap(),
            r#"{"entries":[{"key":"k","value":"v"}]}"#
        );
        assert!(home.join("plugin-data/paseo-manager/memories.json").is_file());

        assert_eq!(
            fs::read_to_string(community_settings.join("preferences.json")).unwrap(),
            "saved preferences"
        );
        let current_notes = home.join("plugin-data/community-notes/notes.json");
        assert_eq!(fs::read_to_string(&current_notes).unwrap(), "saved notes");
        assert!(backup_settings.join("preferences.json").is_file());
        assert!(backup_data.join("notes.json").is_file());
        fs::write(&current_notes, "current notes").unwrap();

        // Running sync again is completely idempotent.
        let out2 = sync(&paths, "v0.23.2-hexu-10").unwrap();
        assert_eq!(out2["changed"], false);
        assert_eq!(out2["unchanged"], json!(["alias", "manager", "parquet", "shared-board"]));
        assert_eq!(out2["skipped_user"], json!(["cleanup"]));
        assert_eq!(out2["skipped_removed"], json!(["yolo"]));
        assert_eq!(
            fs::read_to_string(home.join("plugin-settings/alias/aliases.json")).unwrap(),
            r#"{"values":{"aliases":{"hi":"hello"}}}"#
        );
        assert_eq!(fs::read_to_string(current_notes).unwrap(), "current notes");
    }
}
