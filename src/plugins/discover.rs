use super::*;
use std::path::Component;

pub const CURRENT: &str = "hexu-plugin.json";
pub const LEGACY: &str = "paseo-plugin.json";

pub fn check_id(id: &str) -> Result {
    if !valid(id) || id.len() > 128 || id == "paseo" {
        return Err(usage(
            "expected a plugin ID matching [a-z][a-z0-9-]* (except paseo), at most 128 bytes",
        ));
    }
    Ok(())
}

fn relative(path: &str) -> Result<&Path> {
    let p = Path::new(path);
    if path.is_empty()
        || path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
        || !p
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(usage("expected a relative path inside the repository"));
    }
    Ok(p)
}

pub(super) fn inside(root: &Path, path: &str) -> Result<PathBuf> {
    let mut dir = root.to_owned();
    for part in relative(path)?.components() {
        dir.push(part);
        if dir.symlink_metadata()?.is_symlink() {
            return Err(usage("plugin path contains a symbolic link"));
        }
    }
    Ok(dir)
}

pub struct Repo {
    pub source: String,
    pub root: PathBuf,
    pub base: PathBuf,
    pub local: bool,
    revision: Option<String>,
    _checkout: Option<tempfile::TempDir>,
}

fn git(dir: &Path, args: &[&str]) -> Result {
    let output = files::background(
        Command::new("git")
            .current_dir(dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_TERMINAL_PROMPT", "0")
            // git translates the "fatal:" that the reason is read from.
            .env("LC_ALL", "C")
            .env("GIT_ALLOW_PROTOCOL", "https:ssh")
            .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "submodule.recurse=false",
            ])
            .args(args),
        90,
    )
    .map_err(files::git_not_run)?;
    if !output.status.success() {
        let message = files::git_failure("could not check out the plugin repository", &output.stderr);
        return Err(error("io", message).hint("check the repository URL, access and ref"));
    }
    Ok(())
}

fn remote_url(value: &str) -> Result<String> {
    let atom = |s: &str| {
        !s.is_empty()
            && !s.starts_with(['-', '.'])
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
    };
    if let Some((owner, repo)) = value.split_once('/')
        && atom(owner)
        && atom(repo)
    {
        return Ok(format!("https://github.com/{value}"));
    }
    let https = value
        .strip_prefix("https://")
        .and_then(|v| v.split_once('/'));
    let ssh = value.strip_prefix("git@").and_then(|v| v.split_once(':'));
    if let Some((host, path)) = https.or(ssh)
        && (atom(host)
            || https.is_some()
                && host
                    .split_once(':')
                    .is_some_and(|(h, p)| atom(h) && p.parse::<u16>().is_ok()))
        && path.split('/').all(atom)
    {
        return Ok(value.to_owned());
    }
    Err(usage(format!(
        "\"{value}\" is no local directory, owner/repo, https://host/repo or git@host:repo"
    )))
}

impl Repo {
    pub fn open(input: &str, subdir: Option<&str>) -> Result<Self> {
        // Literal local paths can contain '#' and the Windows verbatim prefix uses '?'.
        let (location, query, reference) = if expand(input).is_dir() {
            (input, None, None)
        } else {
            let (url, reference) = input
                .split_once('#')
                .map_or((input, None), |(u, r)| (u, Some(r)));
            let (location, query) = url
                .split_once('?')
                .map_or((url, None), |(u, q)| (u, Some(q)));
            (location, query, reference)
        };
        let decoded;
        let path = if let Some(q) = query {
            if subdir.is_some() || q.contains('&') || !q.starts_with("path=") {
                return Err(usage("specify one subdirectory with ?path= or --path"));
            }
            decoded = ws::decode(&q[5..]).map_err(|_| usage("invalid path encoding"))?;
            &decoded
        } else {
            subdir.unwrap_or(".")
        };
        relative(path)?;
        if location.is_empty() || location.chars().any(char::is_control) {
            return Err(usage("invalid source"));
        }
        let folder = expand(location);
        let (source, root, checkout) = if folder.is_dir() {
            if reference.is_some() {
                return Err(usage("#ref requires a remote repository"));
            }
            let dir = folder.canonicalize()?;
            (
                dir.to_str()
                    .ok_or_else(|| usage("expected UTF-8 path"))?
                    .to_owned(),
                dir,
                None,
            )
        } else {
            let url = remote_url(location)?;
            let rev = reference.unwrap_or("HEAD");
            if rev.is_empty()
                || rev.starts_with('-')
                || rev.contains("..")
                || !rev
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-./".contains(&b))
            {
                return Err(usage("invalid Git ref"));
            }
            let tmp = tempfile::tempdir()?;
            git(tmp.path(), &["init", "-q"])?;
            git(
                tmp.path(),
                &["fetch", "--depth=1", "--no-tags", "--", &url, rev],
            )?;
            git(tmp.path(), &["checkout", "-q", "--detach", "FETCH_HEAD"])?;
            (
                format!("{url}#{rev}"),
                tmp.path().canonicalize()?,
                Some(tmp),
            )
        };
        let revision = checkout
            .as_ref()
            .map(|_| fs::read_to_string(root.join(".git/HEAD")))
            .transpose()?;
        let base = inside(&root, path)?;
        if !base.is_dir() {
            return Err(usage("expected a plugin directory"));
        }
        Ok(Self {
            source,
            root,
            base,
            local: checkout.is_none(),
            revision,
            _checkout: checkout,
        })
    }
}

pub(super) fn read_json(path: &Path) -> Result<Option<Json>> {
    let info = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !info.is_file() || info.len() > 256 * 1024 {
        return Err(usage(format!(
            "expected a regular JSON file up to 256 KiB at {}",
            path.display()
        )));
    }
    serde_json::from_slice(&fs::read(path)?)
        .map(Some)
        .map_err(|e| usage(format!("{}: {e}", path.display())))
}

fn present(dir: &Path, name: &str) -> Result<bool> {
    let path = dir.join(name);
    if path.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
        return Err(usage("symbolic link in plugin entry"));
    }
    Ok(path.is_file())
}

fn adapter(dir: &Path) -> Result<&'static str> {
    for (prefix, kind, extensions) in [
        ("index.hexu", "hexu-ui", &["tsx", "ts"][..]),
        ("index.tpui", "tpui", &["tsx", "ts"][..]),
        ("index.client", "paseo", &["tsx", "ts", "jsx", "js"][..]),
    ] {
        for ext in extensions {
            if present(dir, &format!("{prefix}.{ext}"))? {
                return Ok(kind);
            }
        }
    }
    if let Some(package) = read_json(&dir.join("package.json"))?
        && package["dsh"]["client"].is_object()
    {
        let client = &package["exports"]["./client"];
        if let Some(path) = client.as_str().or_else(|| client["default"].as_str())
            && inside(dir, path)?.is_file()
        {
            return Ok("dsh");
        }
    }
    Ok("server-only")
}

fn inspect(
    dir: &Path,
    rel: &str,
    installed: &Json,
    revision: Option<&str>,
) -> Result<Option<Json>> {
    let current = read_json(&dir.join(CURRENT))?;
    let legacy = read_json(&dir.join(LEGACY))?;
    if current.is_some() && legacy.is_some() && current != legacy {
        return Err(usage("conflicting plugin manifests"));
    }
    let file = if current.is_some() { CURRENT } else { LEGACY };
    let Some(m) = current.or(legacy) else {
        return Ok(None);
    };
    let id = m.s("id");
    check_id(id)?;
    for key in ["name", "description", "version"] {
        if m.get(key).is_some_and(|v| {
            v.as_str().is_none_or(|s| {
                s.trim().is_empty() || key == "name" && s.chars().any(char::is_control)
            })
        }) {
            return Err(usage(format!("invalid {key} in {rel}/{file}")));
        }
    }
    if let Some(commands) = m.get("build")
        && commands.as_array().is_none_or(|commands| {
            commands.is_empty()
                || commands.iter().any(|cmd| {
                    cmd.as_array().is_none_or(|args| {
                        args.is_empty()
                            || args
                                .iter()
                                .any(|v| v.as_str().is_none_or(|arg| arg.trim().is_empty()))
                    })
                })
        })
    {
        return Err(usage("invalid plugin build commands"));
    }
    if let Some(requirements) = m.get("requirements")
        && (!requirements.is_object()
            || ["paseo", "app"]
                .iter()
                .any(|key| requirements.get(key).is_some_and(|s| !s.is_string())))
    {
        return Err(usage("invalid plugin requirements"));
    }
    if let Some(icon) = m.get("icon") {
        let icon = icon
            .as_str()
            .filter(|s| s.to_ascii_lowercase().ends_with(".png"))
            .ok_or_else(|| usage("invalid plugin icon"))?;
        relative(icon)?;
    }
    if let Some(media) = m.get("media") {
        for item in media
            .as_array()
            .ok_or_else(|| usage("invalid plugin media"))?
        {
            let path = item
                .as_str()
                .ok_or_else(|| usage("invalid plugin media path"))?;
            if !path.starts_with("https://") {
                relative(path)?;
            }
        }
    }
    let adapter = adapter(dir)?;
    let server = present(dir, "index.server.ts")? || present(dir, "index.server.tsx")?;
    Ok(Some(json!({
        "id":id,"name":m["name"].as_str().unwrap_or(id),"version":m["version"],"description":m["description"],
        "relativePath":rel,"manifestFile":file,"adapter":adapter,"hasServer":server,"hasClient":adapter!="server-only",
        "permissions":m["permissions"],"capabilities":m["capabilities"],"managerActions":m["managerActions"],"actions":m["actions"],
        "fingerprint":format!("{:x}",Sha256::digest(serde_json::to_vec(&json!([rel,file,m,adapter,server,revision])).unwrap())),
        "installed":installed.get(id).is_some()
    })))
}

pub fn scan(repo: &Repo, installed: &Json) -> Result<Vec<Json>> {
    let mut queue = vec![(repo.base.clone(), 0)];
    let mut found = vec![];
    let mut i = 0;
    while i < queue.len() {
        let (dir, depth) = queue[i].clone();
        i += 1;
        let rel = dir
            .strip_prefix(&repo.root)
            .unwrap()
            .to_str()
            .ok_or_else(|| usage("expected UTF-8 path"))?
            .replace('\\', "/");
        let rel = if rel.is_empty() { "." } else { &rel };
        relative(rel)?;
        if let Some(item) = inspect(&dir, rel, installed, repo.revision.as_deref())? {
            found.push(item);
            if found.len() > 128 {
                return Err(usage("too many plugins, narrow the search with --path"));
            }
        }
        if depth == 3 {
            continue;
        }
        for e in fs::read_dir(dir)? {
            let entry = e?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if (name.starts_with('.') && name != ".hexu")
                || matches!(&*name, "node_modules" | "target" | "dist" | "build")
            {
                continue;
            }
            if entry.file_type()?.is_dir() {
                if name.contains(['\\', ':']) || name.chars().any(char::is_control) {
                    continue;
                }
                if queue.len() >= 4096 {
                    return Err(usage("too many folders, narrow the search with --path"));
                }
                queue.push((entry.path(), depth + 1));
            }
        }
    }
    found.sort_by_key(|m| {
        let p = m.s("relativePath");
        let rank = match p {
            "." => 0,
            "hexu-plugin" => 1,
            "paseo-plugin" => 2,
            _ if p.starts_with(".hexu/plugins/") => 3,
            _ if p.starts_with("plugins/") => 4,
            _ => 5,
        };
        (rank, p.to_owned())
    });
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn supported_git_sources_exclude_credentials_and_other_transports() {
        assert_eq!(
            remote_url("team/gust").unwrap(),
            "https://github.com/team/gust"
        );
        for s in [
            "git@github.com:team/gust.git",
            "https://forge:8000/a/b/c.git",
        ] {
            assert_eq!(remote_url(s).unwrap(), s);
        }
        for s in [
            "file:///tmp/a",
            "https://user:password@forge/a",
            "ssh://host/repo",
            "--upload-pack=x",
            "git@-host:repo",
            "../a",
        ] {
            assert!(remote_url(s).is_err());
        }
        assert!(Repo::open("team/gust#--bad-option", None).is_err());
    }
}
