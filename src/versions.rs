//! Earlier versions of hexu and hexu-ui, and releases that did not start on this computer.
//! `native/hexu-ui/src/known_good.rs` reads and writes the same files:
//!
//! - `<opt>/versions/<tool>/<version>/`: the program, and `kept` with the time it was put there
//! - `<opt>/versions/<tool>/skipped.json`: the release that automatic updates leave out
//! - `<opt>/versions/hexu-ui/pending.json`: a hexu-ui that has not shown a window yet
//!
//! The daemon keeps its versions as release folders in `<opt>` instead.
use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

/// How many versions before the current one stay on disk.
pub const KEEP: usize = 3;
pub const HEXU: &str = "hexu";
pub const DAEMON: &str = "hexud";
pub const UI: &str = "hexu-ui";
const STAMP: &str = "kept";
const PENDING: &str = "pending.json";

pub struct Kept {
    pub version: String,
    pub path: PathBuf,
    at: u128,
}

fn root(p: &Paths, tool: &str) -> PathBuf {
    p.opt.join("versions").join(tool)
}
/// Release tags stay as they are. Local builds can have any name.
fn folder(version: &str) -> String {
    let name: String = version
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '-' | '_' => c,
            _ => '-',
        })
        .collect();
    let name = name.trim_start_matches('.');
    if name.is_empty() { "unknown" } else { name }.into()
}
fn copy(src: &Path, dest: &Path) -> Result {
    if !src.is_dir() {
        fs::copy(src, dest)?;
        return Ok(());
    }
    // An app of macOS holds links and signatures that a plain copy loses.
    if files::run(Command::new("ditto").arg(src).arg(dest), 120)?
        .status
        .success()
    {
        Ok(())
    } else {
        Err(error(
            "io",
            format!("ditto could not copy {}", src.display()),
        ))
    }
}
/// Keeps `src` as `version` of `tool`, now the latest one before the current.
pub fn keep(p: &Paths, tool: &str, version: &str, src: &Path) -> Result {
    let dir = root(p, tool);
    files::mkdir(&dir)?;
    let stage = tempfile::tempdir_in(&dir)?;
    let item = stage.path().join("item");
    fs::create_dir(&item)?;
    let name = src
        .file_name()
        .ok_or_else(|| error("io", format!("{} has no file name", src.display())))?;
    copy(src, &item.join(name))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    private(&item.join(STAMP), format!("{}\n", now.as_millis()))?;
    files::sync_tree(&item)?;
    let dest = dir.join(folder(version));
    if dest.exists() {
        fs::rename(&dest, stage.path().join("old"))?
    }
    fs::rename(item, dest)?;
    files::sync_dir(&dir);
    Ok(())
}
/// The kept versions of `tool`, latest first.
pub fn kept(p: &Paths, tool: &str) -> Vec<Kept> {
    let mut found: Vec<_> = files::list(root(p, tool))
        .into_iter()
        .filter_map(|dir| {
            let version = dir.file_name()?.to_str()?.to_owned();
            let at = files::tag(dir.join(STAMP))?.parse().ok()?;
            let path = files::list(&dir)
                .into_iter()
                .find(|f| f.file_name().is_some_and(|n| n != STAMP))?;
            (!version.starts_with('.')).then_some(Kept { version, path, at })
        })
        .collect();
    found.sort_by(|a, b| (b.at, &b.version).cmp(&(a.at, &a.version)));
    found
}
/// The version to go back to: `wanted`, or the latest kept one other than `current`.
pub fn earlier(p: &Paths, tool: &str, current: &str, wanted: Option<&str>) -> Option<Kept> {
    kept(p, tool).into_iter().find(|k| match wanted {
        Some(v) => k.version == folder(v),
        None => k.version != folder(current),
    })
}
/// Deletes the versions of `tool` before the last [`KEEP`]. A copy of the current one is not counted.
pub fn prune(p: &Paths, tool: &str, current: &str) {
    let mut left = KEEP;
    for k in kept(p, tool) {
        if k.version == folder(current) {
            continue;
        }
        if left > 0 {
            left -= 1;
            continue;
        }
        if let Some(dir) = k.path.parent()
            && let Err(e) = fs::remove_dir_all(dir)
        {
            warn(format!("could not delete {}: {e}", dir.display()))
        }
    }
}

/// The release that automatic updates of `tool` leave out.
pub fn skipped(p: &Paths, tool: &str) -> Option<Json> {
    let j: Json = serde_json::from_str(&read(root(p, tool).join("skipped.json"))?).ok()?;
    (!j.s("tag").is_empty()).then_some(j)
}
pub fn is_skipped(p: &Paths, tool: &str, tag: &str) -> bool {
    skipped(p, tool).is_some_and(|j| j["tag"] == tag)
}
pub fn skip(p: &Paths, tool: &str, tag: &str, restored: Option<&str>, reason: &str) -> Result {
    let line = reason.lines().next().unwrap_or_default();
    files::save(
        &root(p, tool).join("skipped.json"),
        &json!({
            "tag": tag,
            "restored": restored,
            "reason": line.chars().take(300).collect::<String>(),
            "at": ws::now(),
        }),
    )
}
pub fn unskip(p: &Paths, tool: &str) -> Result {
    remove(&root(p, tool).join("skipped.json"))
}
fn remove(file: &Path) -> Result {
    match fs::remove_file(file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
/// Tells hexu-ui that `tag` takes the place of `previous` and has not shown a window yet.
pub fn expect_ui(p: &Paths, tag: &str, previous: &str) -> Result {
    files::save(
        &root(p, UI).join(PENDING),
        &json!({"tag": tag, "previous": folder(previous)}),
    )
}
pub fn forget_ui(p: &Paths) -> Result {
    remove(&root(p, UI).join(PENDING))
}

/// Whether the program at `exe` is a hexu that works, and is `tag` if that is known.
pub fn probe(exe: &Path, tag: Option<&str>) -> std::result::Result<(), String> {
    let ask = |args: &[&str]| {
        let out = files::run(Command::new(exe).args(args), 10).map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!("{} ended with {}", args.join(" "), out.status));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    let version = ask(&["--version"])?;
    let Some(tag) = tag else { return Ok(()) };
    if version != tag {
        return Err(format!("it calls itself {version:?}"));
    }
    // Reads the command table that all other commands start with.
    let schema: Json = serde_json::from_str(&ask(&["schema", "update"])?)
        .map_err(|e| format!("its schema is not JSON: {e}"))?;
    if schema["version"] != tag {
        return Err("its schema has another version".into());
    }
    Ok(())
}
/// Whether a process ended by a signal, or on Windows by an exception.
pub fn crashed(status: process::ExitStatus) -> bool {
    status
        .code()
        .is_none_or(|code| cfg!(windows) && (code as u32) >= 0xC000_0000)
}
/// Puts a copy of `src` in place of the running program `exe`.
pub fn restore(src: &Path, exe: &Path) -> Result {
    let dir = exe
        .parent()
        .ok_or_else(|| error("io", format!("{} is in no folder", exe.display())))?;
    let stage = tempfile::tempdir_in(dir)?;
    let staged = stage.path().join("restored");
    fs::copy(src, &staged)?;
    files::replace(&staged, exe, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn paths(dir: &Path) -> Paths {
        Paths {
            opt: dir.join("opt/hexu"),
            bin: dir.join("bin"),
            prefix: dir.into(),
            home: dir.join("home"),
        }
    }
    fn versions(p: &Paths, tool: &str) -> Vec<String> {
        kept(p, tool).into_iter().map(|k| k.version).collect()
    }
    #[test]
    fn three_versions_stay_and_the_current_one_is_never_counted() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let exe = tmp.path().join("hexu");
        for n in 1..=5 {
            fs::write(&exe, format!("build {n}")).unwrap();
            keep(&p, HEXU, &format!("hexu-v1.0.{n}"), &exe).unwrap();
            thread::sleep(Duration::from_millis(3));
            prune(&p, HEXU, &format!("hexu-v1.0.{}", n + 1));
        }
        assert_eq!(versions(&p, HEXU), ["hexu-v1.0.5", "hexu-v1.0.4", "hexu-v1.0.3"]);
        assert_eq!(read(&kept(&p, HEXU)[2].path).unwrap(), "build 3");
        // Going back to one of them does not cost another.
        assert_eq!(
            earlier(&p, HEXU, "hexu-v1.0.6", None).unwrap().version,
            "hexu-v1.0.5"
        );
        prune(&p, HEXU, "hexu-v1.0.5");
        assert_eq!(versions(&p, HEXU), ["hexu-v1.0.5", "hexu-v1.0.4", "hexu-v1.0.3"]);
        // The other tools have versions of their own.
        assert!(kept(&p, UI).is_empty());
    }
    #[test]
    fn keeping_a_version_again_makes_it_the_latest() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        let exe = tmp.path().join("hexu-ui");
        for (version, body) in [("a", "1"), ("b", "2"), ("a", "3")] {
            fs::write(&exe, body).unwrap();
            keep(&p, UI, version, &exe).unwrap();
            thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(versions(&p, UI), ["a", "b"]);
        assert_eq!(read(&kept(&p, UI)[0].path).unwrap(), "3");
        assert_eq!(earlier(&p, UI, "a", None).unwrap().version, "b");
        assert!(earlier(&p, UI, "a", Some("c")).is_none());
        // Drafts are gone, and only complete versions count.
        assert_eq!(files::list(root(&p, UI)).len(), 2);
        fs::create_dir(root(&p, UI).join("half")).unwrap();
        assert_eq!(versions(&p, UI), ["a", "b"]);
    }
    #[test]
    fn a_skipped_release_is_remembered_per_tool() {
        let tmp = tempfile::tempdir().unwrap();
        let p = paths(tmp.path());
        assert!(skipped(&p, DAEMON).is_none());
        skip(&p, DAEMON, "v2", Some("v1"), "no answer\ndetails").unwrap();
        assert!(is_skipped(&p, DAEMON, "v2") && !is_skipped(&p, DAEMON, "v1"));
        assert!(!is_skipped(&p, HEXU, "v2"));
        assert_eq!(skipped(&p, DAEMON).unwrap()["reason"], "no answer");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = root(&p, DAEMON).join("skipped.json");
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        unskip(&p, DAEMON).unwrap();
        unskip(&p, DAEMON).unwrap();
        assert!(skipped(&p, DAEMON).is_none());
    }
    #[test]
    fn local_builds_get_a_plain_folder_name() {
        assert_eq!(folder("hexu-ui-v1.0.0-2"), "hexu-ui-v1.0.0-2");
        assert_eq!(folder("local:a/b c"), "local-a-b-c");
        assert_eq!(folder("../x"), "-x");
        assert_eq!(folder(".."), "unknown");
    }
}
