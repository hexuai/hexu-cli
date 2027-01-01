//! hexu-ui reads hexu-ui-*.json from its state directory, and records with the same fields from
//! ~/.hexu/crashes. Keep the record and grouping key compatible with hexu-ui's CrashLog without
//! storing command arguments or user data.
use super::*;
use std::{backtrace::Backtrace, panic, sync::OnceLock};

static COMMAND: OnceLock<String> = OnceLock::new();

/// Notes the command for crash records. `name` is from the command list, not from the user.
pub fn set_command(name: &str) {
    let _ = COMMAND.set(name.to_owned());
}

/// The release that this build belongs to. Empty for other builds.
fn tag() -> &'static str {
    option_env!("GITHUB_REF_NAME")
        .filter(|tag| tag.starts_with("hexu-v"))
        .unwrap_or("")
}

fn directory(home: &Path) -> Option<PathBuf> {
    let dir = paseo_home::hexu_home(home).join("ui/crashes");
    dir.is_absolute().then_some(dir)
}

// Panic payloads can contain arbitrary input, including unlabelled secrets. Only
// copy known descriptions, never interpolated values, into persistent reports.
fn message(payload: &str) -> &'static str {
    for text in [
        "index out of bounds",
        "attempt to add with overflow",
        "attempt to subtract with overflow",
        "attempt to multiply with overflow",
        "attempt to divide by zero",
        "assertion failed",
        "byte index",
        "range end index",
        "range start index",
        "capacity overflow",
    ] {
        if payload.starts_with(text) {
            return text;
        }
    }
    if payload.starts_with("called \u{60}Result::unwrap()") {
        return "unexpected error result";
    }
    if payload.starts_with("called \u{60}Option::unwrap()") {
        return "unexpected missing value";
    }
    "unexpected panic (message redacted)"
}

/// The path in the repository, or only the name of a file outside it.
fn source(file: &str) -> String {
    let name = file.replace('\\', "/");
    if name.starts_with("src/") {
        name
    } else {
        name.rsplit('/').next().unwrap_or_default().to_owned()
    }
}

fn frames(trace: &str) -> Vec<&str> {
    trace
        .lines()
        .filter_map(|line| {
            let (number, name) = line.trim().split_once(": ")?;
            let symbol = name.split(" at ").next()?;
            (number.parse::<usize>().is_ok()
                && (symbol.starts_with("hexu::") || symbol.starts_with("<hexu::"))
                && !symbol.contains("::crash::"))
            .then_some(symbol)
        })
        .take(48)
        .collect()
}

// hexu-ui uses FNV-1a over kind, file, normalized message and (without any
// hexu_ui:: frames) line. The allowlisted messages contain no numbers or quotes.
// Files were below src/hexu when the first records were written, and known crashes keep their key.
fn id(file: &str, message: &str, line: u32) -> String {
    let file = &if file.starts_with("src/") {
        format!("src/hexu/{file}")
    } else {
        file.to_owned()
    };
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in b"panic".iter().copied().chain(
        [file, message, &line.to_string()]
            .into_iter()
            .flat_map(|part| part.bytes().chain([0xff])),
    ) {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("hexu-ui-{hash:016x}")
}

struct Report<'a> {
    file: &'a str,
    line: u32,
    column: u32,
    payload: &'a str,
    trace: &'a str,
    main_thread: bool,
    uptime: u64,
    command: &'a str,
}
impl Report<'_> {
    fn save(&self, dir: &Path, now: i64) -> Result {
        let file = source(self.file);
        let message = format!("hexu CLI: {}", message(self.payload));
        let key = id(&file, &message, self.line);
        let path = dir.join(format!("{key}.json"));
        let _lock = Lock::acquire(&dir.join(format!("{key}.lock")), &path)?;
        let old = read(&path)
            .and_then(|t| serde_json::from_str::<Json>(&t).ok())
            .unwrap_or_default();
        let mut times: Vec<_> = old
            .arr("times")
            .iter()
            .rev()
            .filter_map(Json::as_i64)
            .take(199)
            .collect();
        times.reverse();
        times.push(now);
        let count = old["count"]
            .as_u64()
            .unwrap_or(0)
            .saturating_add(1)
            .min(u32::MAX as u64);
        let revision = option_env!("GITHUB_SHA")
            .filter(|s| s.len() == 40 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            .unwrap_or("");
        files::save(
            &path,
            &json!({
                "component": "hexu-cli",
                "process": "hexu",
                "command": self.command,
                "pid": process::id(),
                "kind": "panic",
                "message": message,
                "location": format!("{file}:{}:{}",self.line,self.column),
                "thread": if self.main_thread {"main"} else {"worker"},
                "frames": frames(self.trace),
                "version": VERSION, "tag": tag(), "revision": revision, "built": 0,
                "system": format!("{} {}",env::consts::OS, env::consts::ARCH),
                "gpu": "", "page": "hexu CLI", "uptime": self.uptime,
                "ended": cfg!(panic="abort") || self.main_thread, "times": times, "count": count,
            }),
        )
    }
}

pub fn install() {
    if cfg!(test) {
        return;
    }
    install_hook(directory(&home()));
}

fn install_hook(dir: Option<PathBuf>) {
    let started = Instant::now();
    panic::set_hook(Box::new(move |info| {
        let payload = info.payload_as_str().unwrap_or_default();
        if payload.starts_with("failed printing to stdout: Broken pipe") {
            process::exit(0);
        }
        let (file, line, column) = info
            .location()
            .map(|p| (p.file(), p.line(), p.column()))
            .unwrap_or(("unknown", 0, 0));
        let _ = writeln!(
            io::stderr(),
            "hexu: {} at {}:{line}:{column}",
            message(payload),
            source(file)
        );
        if let Some(dir) = &dir {
            let report = Report {
                file,
                line,
                column,
                payload,
                trace: &Backtrace::force_capture().to_string(),
                main_thread: thread::current().name() == Some("main"),
                uptime: started.elapsed().as_secs(),
                command: COMMAND.get().map_or("", String::as_str),
            };
            let _ = report.save(dir, chrono::Utc::now().timestamp());
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_hook_groups_real_panics_and_redacts_payloads() {
        const TEST_DIR: &str = "HEXU_TEST_CRASH_HOOK_DIR";
        if let Some(dir) = env::var_os(TEST_DIR) {
            install_hook(Some(dir.into()));
            set_command("plugin add");
            panic!("example-secret");
        }
        let dir = tempfile::tempdir().unwrap();
        for _ in 0..2 {
            let child = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "crash::tests::panic_hook_groups_real_panics_and_redacts_payloads",
                ])
                .env(TEST_DIR, dir.path())
                .output()
                .unwrap();
            assert!(!child.status.success(), "{child:?}");
            assert!(String::from_utf8_lossy(&child.stderr).contains("message redacted"));
        }
        let reports: Vec<_> = files::list(dir.path())
            .into_iter()
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect();
        assert_eq!(reports.len(), 1);
        let report = &reports[0];
        assert!(fs::read(report.with_extension("lock")).unwrap().is_empty());
        let body = read(report).unwrap();
        assert!(!body.contains("example-secret"));
        let log: Json = serde_json::from_str(&body).unwrap();
        assert_eq!(log["page"], "hexu CLI");
        assert_eq!(log["component"], "hexu-cli");
        assert_eq!(log["command"], "plugin add");
        assert_eq!(log["version"], VERSION);
        assert!(
            log["tag"]
                .as_str()
                .is_some_and(|tag| tag.is_empty() || tag.starts_with("hexu-v"))
        );
        assert_eq!(log["kind"], "panic");
        assert_eq!(log["count"], 2);
        assert_eq!(log["times"].as_array().unwrap().len(), 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                report.metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn records_need_a_known_home() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(directory(d.path()), Some(d.path().join(".hexu/ui/crashes")));
        assert_eq!(directory(Path::new("")), None);
    }

    #[test]
    fn redacted_panic_has_a_private_stable_hexu_ui_record() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("crashes");
        let mut report = Report {
            file: r"src\term.rs",
            line: 42,
            column: 5,
            payload: "assertion failed: password=hunter2",
            trace: "0: hexu::crash::install\n1: hexu::term::run\n   at /home/alice/file.rs\n2: std::panic",
            main_thread: true,
            uptime: 3,
            command: "status",
        };
        report.save(&dir, 10).unwrap();
        report.payload = "assertion failed: https://me:password@example.org ghp_SECRET";
        report.save(&dir, 13).unwrap();
        let paths: Vec<_> = files::list(&dir)
            .into_iter()
            .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
            .collect();
        assert_eq!(paths.len(), 1);
        let path = &paths[0];
        assert!(fs::read(path.with_extension("lock")).unwrap().is_empty());
        assert_eq!(path.file_name().unwrap(), "hexu-ui-1e29e9a465b0cd0a.json");
        let raw = read(path).unwrap();
        for secret in ["hunter2", "password", "ghp_", "alice", "example.org"] {
            assert!(!raw.contains(secret));
        }
        let log: Json = serde_json::from_str(&raw).unwrap();
        assert_eq!(log["kind"], "panic");
        assert_eq!(log["message"], "hexu CLI: assertion failed");
        assert_eq!(log["location"], "src/term.rs:42:5");
        assert_eq!(log["component"], "hexu-cli");
        assert_eq!(log["process"], "hexu");
        assert_eq!(log["command"], "status");
        assert_eq!(log["frames"], json!(["hexu::term::run"]));
        assert_eq!(log["count"], 2);
        assert_eq!(log["times"], json!([10, 13]));
        assert_eq!(log["version"], VERSION);
        assert_eq!(log["ended"], true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
