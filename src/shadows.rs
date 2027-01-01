use super::*;
use serde::{Deserialize, Serialize};

pub const KEY: &str = "directory-shadows";

fn enabled() -> bool {
    true
}

#[derive(Deserialize, Serialize, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Shadow {
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

pub fn parse(data: &Json) -> Result<Vec<Shadow>> {
    let rules: Vec<Shadow> =
        serde_json::from_value(data.clone()).map_err(|e| usage(format!("invalid {KEY}: {e}")))?;
    if rules.len() > 64 {
        return Err(usage("at most 64 directory shadows"));
    }
    Ok(rules)
}

#[cfg(target_os = "linux")]
fn directory(raw: &str, active: bool) -> Result<String> {
    let path = expand(raw);
    let tail = raw.strip_prefix("~/").or_else(|| raw.strip_prefix('/'));
    if !path.is_absolute()
        || raw.chars().any(char::is_control)
        || tail.is_none_or(|s| s.split('/').any(|part| matches!(part, "" | "." | "..")))
        || [
            "/proc", "/sys", "/dev", "/etc", "/usr", "/bin", "/sbin", "/lib", "/lib64", "/boot",
        ]
        .iter()
        .any(|root| path.starts_with(root))
        || matches!(
            path.to_str(),
            Some("/" | "/home" | "/var" | "/run" | "/tmp" | "/opt" | "/root")
        )
        || home().starts_with(&path)
    {
        return Err(usage(format!(
            "unsafe shadow directory {raw:?}. Use an absolute directory or ~/path outside system roots"
        )));
    }
    if active && (!path.is_dir() || path.canonicalize().as_ref().ok() != Some(&path)) {
        return Err(usage(format!(
            "shadow directory {raw:?} must exist and contain no symlinks"
        )));
    }
    path.into_os_string()
        .into_string()
        .map_err(|_| usage("shadow directories require UTF-8"))
}

#[cfg(target_os = "linux")]
pub const FIXED_MOUNTS: [(&str, &str); 5] = [
    ("tmp-mount", "/tmp"),
    ("var-tmp-mount", "/var/tmp"),
    ("cache-mount", "~/.cache"),
    ("scratch-mount", "~/.scratch"),
    ("npm-mount", "~/.npm"),
];

#[cfg(target_os = "linux")]
pub fn resolve_rules(
    cfg: &Json,
    daemon_home: &Path,
    check_workspaces: bool,
) -> Result<Vec<Shadow>> {
    let Some(data) = cfg.get(KEY) else {
        return Ok(vec![]);
    };
    let fixed: Vec<_> = FIXED_MOUNTS
        .into_iter()
        .filter(|(name, _)| settings::value(cfg, name) != "none")
        .map(|(_, folder)| {
            let dir = expand(folder);
            dir.canonicalize().unwrap_or(dir)
        })
        .collect();
    let runtime = PathBuf::from(var("XDG_RUNTIME_DIR").unwrap_or_default());
    let protected = [
        daemon_home.to_owned(),
        settings::path(),
        runtime.join("paseo"),
        runtime,
    ];
    let mut result: Vec<Shadow> = vec![];
    for mut rule in parse(data)? {
        // An offline workspace must not prevent the rest of the daemon starting.
        // The server rechecks scoped paths before each wrapped launch.
        let check = rule.enabled && (rule.workspace_id.is_none() || check_workspaces);
        rule.target = directory(&rule.target, check)?;
        rule.source = rule.source.map(|s| directory(&s, check)).transpose()?;
        if rule.workspace_id.as_ref().is_some_and(|id| {
            id.is_empty()
                || id.len() > 256
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        }) {
            return Err(usage("invalid workspaceId for directory shadow"));
        }
        if !rule.enabled {
            continue;
        }
        let target = Path::new(&rule.target);
        if fixed.iter().any(|d| {
            target.starts_with(d)
                || d.starts_with(target)
                || (rule.workspace_id.is_some()
                    && rule
                        .source
                        .as_ref()
                        .is_some_and(|s| Path::new(s).starts_with(d)))
        }) {
            return Err(usage(format!(
                "shadow for {} conflicts with an existing mount",
                rule.target
            )));
        }
        if protected
            .iter()
            .any(|d| d.starts_with(target) || d.canonicalize().is_ok_and(|p| p.starts_with(target)))
        {
            return Err(usage(format!(
                "{} would hide launcher settings, daemon home or runtime IPC",
                rule.target
            )));
        }
        for other in &result {
            let different_scopes = other.workspace_id != rule.workspace_id;
            if different_scopes
                && (other.target == rule.target
                    || (other.workspace_id.is_some() && rule.workspace_id.is_some()))
            {
                continue;
            }
            if target.starts_with(&other.target) || Path::new(&other.target).starts_with(target) {
                return Err(usage(format!(
                    "overlapping directory shadows: {} and {}",
                    rule.target, other.target
                )));
            }
        }
        result.push(rule);
    }
    for rule in &result {
        if let Some(source) = &rule.source
            && result.iter().any(|other| {
                (other.workspace_id.is_none() || other.workspace_id == rule.workspace_id)
                    && (Path::new(source).starts_with(&other.target)
                        || Path::new(&other.target).starts_with(source))
            })
        {
            return Err(usage(format!(
                "shadow source {source} overlaps a shadow target"
            )));
        }
    }
    Ok(result)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn protected_directories_and_aliases() {
        for bad in [
            "/",
            "/etc",
            "/proc/self",
            "/sys",
            "/dev/fd",
            "/usr/bin",
            "/var",
            "relative",
            "~/../etc",
            "~//etc",
            "/tmp/./file",
            "/tmp/a\0b",
        ] {
            assert!(directory(bad, false).is_err(), "{bad}");
        }
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink("/etc", &alias).unwrap();
        assert!(directory(alias.to_str().unwrap(), true).is_err());
        assert_eq!(
            PathBuf::from(directory("~/.agents/skills", false).unwrap()),
            home().join(".agents/skills")
        );
    }
}
