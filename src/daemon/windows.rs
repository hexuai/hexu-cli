use super::*;
pub fn agent_env(cmd: &mut Command) {
    let path = var("PATH").unwrap_or_default();
    let sep = if path.contains(';') || path.as_bytes().get(1) == Some(&b':') {
        ';'
    } else {
        ':'
    };
    let drive = |s: &str| {
        let v = s.trim_matches('"').replace('/', "\\");
        let b = v.as_bytes();
        if b.first() == Some(&b'\\')
            && b.get(1).is_some_and(u8::is_ascii_alphabetic)
            && b.get(2).is_none_or(|c| *c == b'\\')
        {
            format!("{}:\\{}", v[1..2].to_uppercase(), v.get(3..).unwrap_or(""))
        } else {
            v
        }
    };
    let root = path.split(sep).map(drive).find_map(|p| {
        p.trim_end_matches('\\')
            .strip_suffix("\\usr\\bin")
            .map(String::from)
    });
    let convert = |v: &str| {
        if let Some(r) = &root
            && v.starts_with('/')
            && matches!(
                v.split('/').nth(1),
                Some("home" | "usr" | "opt" | "mingw64" | "ucrt64" | "clang64")
            )
        {
            format!("{r}{}", v.replace('/', "\\"))
        } else {
            drive(v)
        }
    };
    let mut dirs = path
        .split(sep)
        .filter(|s| !s.is_empty())
        .map(convert)
        .collect::<Vec<_>>();
    let mut add = |p: PathBuf| {
        let s = p.display().to_string();
        if p.is_absolute()
            && p.exists()
            && !s.contains(';')
            && !dirs.iter().any(|d| d.eq_ignore_ascii_case(&s))
        {
            dirs.push(s)
        }
    };
    let h = PathBuf::from(convert(&var("HOME").unwrap_or_default()));
    let profile = home();
    if h.is_absolute() {
        cmd.env("HOME", &h);
    }
    for dir in [&h, &profile] {
        for sub in [
            r".local\bin",
            "bin",
            ".npm-global",
            r".bun\bin",
            r".cargo\bin",
            r"scoop\shims",
        ] {
            add(dir.join(sub))
        }
    }
    if let Some(v) = var("APPDATA") {
        add(PathBuf::from(v).join("npm"))
    }
    if let Some(v) = var("NPM_CONFIG_PREFIX") {
        add(convert(&v).into())
    }
    cmd.env("PATH", dirs.join(";"));
    for (key, sub) in [
        ("CODEX_HOME", ".codex"),
        ("CLAUDE_CONFIG_DIR", ".claude"),
        ("MICROAGENT_CONFIG", ""),
        ("MICROAGENT_SESSION_DIR", ""),
    ] {
        if let Some(v) = var(key) {
            cmd.env(key, convert(&v));
        } else if !sub.is_empty()
            && h.is_absolute()
            && h != profile
            && h.join(sub).exists()
            && (var("MSYSTEM").is_some() || !profile.join(sub).exists())
        {
            cmd.env(key, h.join(sub));
        }
    }
}
