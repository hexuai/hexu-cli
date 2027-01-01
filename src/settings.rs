use super::*;
static SETTINGS: LazyLock<Vec<Json>> =
    LazyLock::new(|| {
        let mut defs: Vec<Json> = serde_json::from_str(include_str!("settings.json")).unwrap();
        defs.push(json!({
            "name": channel::KEY,
            "default": "stable",
            "description": "stable or nightly (includes prereleases)"
        }));
        defs
    });
pub fn definition(key: &str) -> Option<&'static Json> {
    SETTINGS.iter().find(|j| j["name"] == key)
}
pub fn path() -> PathBuf {
    paseo_home::hexu_home(&home()).join("config.json")
}
pub struct DaemonConfig {
    pub data: Json,
    pub endpoint: String,
    pub log: PathBuf,
    pub issue: Option<String>,
}
pub fn daemon_config_error(message: impl ToString) -> Error {
    error("parse", message).hint("correct the daemon config file, then run hexu doctor for that home")
}
pub fn daemon(dir: &Path) -> DaemonConfig {
    let p = dir.join("config.json");
    let mut issue = None;
    let data = match fs::read_to_string(&p) {
        Ok(raw) => match serde_json::from_str::<Json>(raw.trim_start_matches('\u{feff}')) {
            Ok(j) if j.is_object() => j,
            other => {
                issue = Some(format!(
                    "{}: {}",
                    p.display(),
                    if other.is_err() {
                        "not valid JSON"
                    } else {
                        "expected a JSON object"
                    }
                ));
                json!({})
            }
        },
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                issue = Some(format!("cannot read daemon settings from {}", p.display()))
            }
            json!({})
        }
    };
    let address = data["daemon"]
        .s("listen")
        .split(',')
        .next()
        .unwrap_or("")
        .trim();
    if data["daemon"].get("listen").is_some() && address.is_empty() {
        issue = Some(format!(
            "{}: daemon.listen needs a nonempty address",
            p.display()
        ))
    }
    let endpoint = if address.is_empty() {
        "127.0.0.1:6767"
    } else {
        address
    }
    .to_owned();
    let log = data["log"]["file"].s("path");
    let log = resolve(dir.join(if log.is_empty() { "daemon.log" } else { log }));
    DaemonConfig {
        data,
        endpoint,
        log,
        issue,
    }
}
fn memory() -> u64 {
    #[cfg(target_os = "linux")]
    unsafe {
        (libc::sysconf(libc::_SC_PHYS_PAGES) as u64)
            .saturating_mul(libc::sysconf(libc::_SC_PAGE_SIZE) as u64)
    }
    #[cfg(target_os = "macos")]
    unsafe {
        let mut n = 0u64;
        let mut len = 8;
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&mut n as *mut u64).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        );
        n
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::SystemInformation::*;
        let mut info: MEMORYSTATUSEX = std::mem::zeroed();
        info.dwLength = std::mem::size_of_val(&info) as u32;
        GlobalMemoryStatusEx(&mut info);
        info.ullTotalPhys
    }
}
pub fn bytes(s: &str) -> u64 {
    if let Some(v) = s.strip_suffix('%') {
        return memory().saturating_mul(v.parse().unwrap_or(0)) / 100;
    }
    if let Some((v, u)) = s.split_at_checked(s.len().saturating_sub(1))
        && let Some(i) = "KMGT".find(u)
    {
        return (v.parse::<f64>().unwrap_or(0.) * 1024f64.powi(i as i32 + 1)) as u64;
    }
    0
}
#[cfg(target_os = "linux")]
pub fn cores(s: &str) -> f64 {
    let count = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) }.max(1) as f64;
    s.strip_suffix('%').map_or_else(
        || s.parse().unwrap_or(0.),
        |v| count * v.parse::<f64>().unwrap_or(0.) / 100.,
    )
}
fn valid(k: &str, v: &str) -> bool {
    let number = || v.parse::<u64>().unwrap_or_default();
    let percent = || {
        v.strip_suffix('%')
            .is_some_and(|s| !s.starts_with(['0', '+']) && s.parse::<u8>().is_ok_and(|n| n <= 100))
    };
    let decimal = |s: &str| {
        let (whole, frac) = s.split_once('.').map_or((s, None), |(a, b)| (a, Some(b)));
        !whole.is_empty()
            && whole.bytes().all(|b| b.is_ascii_digit())
            && frac.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
    };
    let size = || {
        percent()
            || v.strip_suffix(['K', 'M', 'G', 'T']).is_some_and(decimal)
                && bytes(v) <= 9007199254740991
    };
    match k {
        shadows::KEY => {
            serde_json::from_str::<Json>(v).is_ok_and(|data| shadows::parse(&data).is_ok())
        }
        "sandbox" => matches!(v, "none" | "auto" | "cgroup" | "ulimit" | "systemd"),
        "workspace-sandbox" => matches!(
            v,
            "none" | "auto" | "cgroup" | "job" | "systemd" | "process-group"
        ),
        channel::KEY => channel::Channel::parse(v).is_some(),
        "ugit" => matches!(v, "true" | "false" | "auto"),
        "worktrees-root" => !v.is_empty() && !v.contains('\0'),
        _ if v == "none" => true,
        "tasks" | "workspace-tasks" => {
            v.bytes().all(|b| b.is_ascii_digit())
                && if k == "tasks" {
                    (100..=9007199254740991).contains(&number())
                } else {
                    (16..=4294967295).contains(&number())
                }
        }
        "swap" | "workspace-swap" => v == "0" || size(),
        "memory" | "workspace-memory" => {
            size() && bytes(v) >= (if k == "memory" { 256 } else { 16 }) * 1024 * 1024
        }
        "cpu" | "workspace-cpu" => {
            percent()
                || decimal(v)
                    && v.parse::<f64>()
                        .is_ok_and(|n| n >= 0.1 && (n * 100000.).round() <= 9007199254740991.)
        }
        _ => k.ends_with("-mount") && (v == "tmpfs" || v.starts_with('/') && !v.contains('\0')),
    }
}
fn normalize(k: &str, v: &str) -> Result<String> {
    let mut val = if k.ends_with("-mount") { v } else { v.trim() }.to_string();
    if matches!(k, "memory" | "swap" | "workspace-memory" | "workspace-swap")
        && val.ends_with(['k', 'm', 'g', 't'])
    {
        val.make_ascii_uppercase()
    }
    if !valid(k, &val) {
        return Err(
            usage(format!("bad value \"{v}\" for {k}")).hint(format!(
                "{k}: {}",
                definition(k).unwrap().s("description")
            )),
        );
    }
    if k == "workspace-tasks" && val != "none" {
        val = val.trim_start_matches('0').into()
    }
    Ok(val)
}
pub fn saved() -> Result<Json> {
    let p = path();
    let raw = match fs::read(&p) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(json!({})),
        Err(e) => {
            return Err(error("io", format!("cannot read {}: {e}", p.display()))
                .hint("check who can read the file, then run hexu config list"));
        }
    };
    parse_saved(&p, &raw)
}

pub fn parse_saved(p: &Path, raw: &[u8]) -> Result<Json> {
    let bad = |s: &str| {
        error("parse", format!("{}: {s}", p.display()))
            .hint("correct the file or restore a backup, then run hexu config list")
    };
    let data: Json = serde_json::from_slice(raw).map_err(|_| bad("not valid JSON"))?;
    for (k, v) in data.as_object().ok_or_else(|| bad("not an object"))? {
        let d = definition(k)
            .filter(|j| j["path"].is_null())
            .ok_or_else(|| bad(&format!("unknown setting {k}")))?;
        if k == shadows::KEY {
            shadows::parse(v).map_err(|e| bad(&e.message))?;
            continue;
        }
        if !v.as_str().is_some_and(|v| valid(k, v)) {
            return Err(bad(&format!("bad value for {k}: {}", d.s("description"))));
        }
    }
    Ok(data)
}
pub fn value<'a>(saved: &'a Json, k: &str) -> &'a str {
    saved[k]
        .as_str()
        .unwrap_or_else(|| definition(k).unwrap().s("default"))
}
fn row(def: &Json, saved: &Json, daemon: &DaemonConfig) -> Result<Json> {
    let k = def.s("name");
    let default = def.s("default");
    let description = def.s("description");
    if k == shadows::KEY {
        let value = saved
            .get(k)
            .map_or_else(|| default.to_owned(), Json::to_string);
        return Ok(json!({"name":k,"value":value,"default":default,"description":description}));
    }
    if let Some(path) = def["path"].as_str() {
        if let Some(e) = &daemon.issue {
            return Err(daemon_config_error(e));
        }
        let raw = path.split('.').fold(&daemon.data, |j, part| &j[part]);
        let val = match k {
            "ugit" if raw.is_boolean() => raw.to_string(),
            "workspace-tasks" if raw.is_number() => raw.to_string(),
            "ugit" | "workspace-tasks" => String::new(),
            _ => raw.as_str().unwrap_or("").trim().to_string(),
        };
        Ok(json!({
            "name": k,
            "default": default,
            "description": description,
            "value": if val.is_empty(){default}else{&val},
        }))
    } else {
        Ok(json!({"name":k,"value":value(saved,k),"default":default,"description":description}))
    }
}
fn set_remote(c: &Cli, p: &Paths, def: &Json, v: &str) -> Result {
    let mut cmd = Command::new(p.binary().unwrap_or_else(|| install::SERVER.into()));
    cmd.args(["daemon", "config"]);
    let k = def.s("name");
    let path = def.s("path");
    if v == def.s("default") {
        cmd.args(["unset", path]);
    } else {
        cmd.args(["set", path, v]);
        if !matches!(k, "ugit" | "workspace-tasks") {
            cmd.arg("--string");
        }
    }
    let fail = |s: &str| error("daemon", format!("could not update {k}: {s}"));
    let out = cmd
        .arg("--home")
        .arg(&p.home)
        .arg("--json")
        .output()
        .map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                error("not_found", "hexu-server is not installed").hint("run: hexu install")
            } else {
                fail(&e.to_string())
            }
        })?;
    if !out.status.success() {
        let detail = String::from_utf8_lossy(if out.stderr.is_empty() {
            &out.stdout
        } else {
            &out.stderr
        });
        let j: Json = serde_json::from_str(&detail).unwrap_or_default();
        return Err(fail(
            j["error"]["message"].as_str().unwrap_or(detail.trim()),
        ));
    }
    let j: Json = serde_json::from_slice(&out.stdout).map_err(|_| {
        error("daemon", "hexu-server daemon config did not answer with JSON")
            .hint(format!("verify the saved value with hexu config get {k}"))
    })?;
    if j["applied"] == false && j["message"].is_string() {
        c.note(j.s("message"))
    }
    if k == "worktrees-root" {
        c.note("restart the daemon to use the new worktree directory")
    }
    Ok(())
}
pub fn config(c: &Cli, p: &Paths) -> Result {
    let cfg = daemon(&p.home);
    if c.command == "config list" {
        let saved = saved()?;
        let items = SETTINGS
            .iter()
            .map(|d| row(d, &saved, &cfg))
            .collect::<Result<Vec<_>>>()?;
        let text = items
            .iter()
            .map(|j| {
                format!(
                    "{:18} {:15} {}",
                    j.s("name"),
                    format!(
                        "{}{}",
                        j.s("value"),
                        if j["value"] == j["default"] {
                            " (default)"
                        } else {
                            ""
                        }
                    ),
                    j.s("description")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        c.emit(json!({"items":items,"path":path()}), text)?;
        c.note("\nchange a setting with hexu config set");
        return Ok(());
    }
    let k = c.arg("name");
    let def = definition(k).ok_or_else(|| {
        let keys = SETTINGS.iter().map(|j| j.s("name")).collect::<Vec<_>>();
        usage(format!("unknown setting \"{k}\"")).hint(cli::closest(k, &keys).map_or_else(
            || format!("settings: {}", keys.join(", ")),
            |s| format!("did you mean: {s}"),
        ))
    })?;
    let remote = def["path"].is_string();
    let _lock = (!remote && c.command != "config get")
        .then(|| Lock::acquire(&path().with_extension("json.lock"), &path()))
        .transpose()?;
    let mut data = if remote { Json::Null } else { saved()? };
    let mut r = row(def, &data, &cfg)?;
    if c.command == "config get" {
        return c.emit(r.clone(), r.s("value"));
    }
    let val = c.get("value").map(|s| normalize(k, s)).transpose()?;
    let v = val.as_deref().unwrap_or(def.s("default"));
    let changed = if remote {
        let diff = v != r.s("value");
        if diff {
            set_remote(c, p, def, v)?
        }
        diff
    } else {
        let next = if k == shadows::KEY {
            serde_json::from_str(v).map_err(|e| usage(format!("invalid {k}: {e}")))?
        } else {
            json!(v)
        };
        let diff = if val.is_some() {
            data[k] != next
        } else {
            data.get(k).is_some()
        };
        if diff {
            if val.is_some() {
                data[k] = next;
                #[cfg(target_os = "linux")]
                if k == shadows::KEY || k.ends_with("-mount") {
                    shadows::resolve_rules(&data, &p.home, k == shadows::KEY)?;
                }
                #[cfg(not(target_os = "linux"))]
                if k == shadows::KEY {
                    return Err(error(
                        "unsupported",
                        "directory shadows require Linux and Bubblewrap",
                    ));
                }
            } else {
                data.as_object_mut().unwrap().shift_remove(k);
            }
            files::save(&path(), &data)?;
            if k != channel::KEY {
                c.note(if k == shadows::KEY || k.ends_with("-mount") {
                    "to apply mounts to all workers, run hexu stop, which closes agents and terminals, then hexu start"
                } else {
                    "a running daemon keeps its limits until: hexu restart"
                })
            }
        }
        diff
    };
    r["value"] = json!(v);
    r["changed"] = json!(changed);
    c.emit(r, format!("{k}: {v}"))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validation() {
        assert_eq!(SETTINGS.len(), 19);
        for def in SETTINGS.iter() {
            assert!(valid(def.s("name"), def.s("default")))
        }
        for (k, v) in [
            ("memory", "255M"),
            ("swap", "101%"),
            ("cpu", "0.099"),
            ("tasks", "99"),
            ("workspace-tasks", "4294967296"),
            ("workspace-sandbox", "bad"),
            ("workspace-memory", "15M"),
            ("cache-mount", "relative"),
        ] {
            assert!(!valid(k, v))
        }
        assert_eq!(normalize("workspace-tasks", "016").unwrap(), "16");
        assert_eq!(normalize("memory", " 2g ").unwrap(), "2G");
    }
}
