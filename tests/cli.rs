use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_hexu");
struct Fixture(TempDir);
impl Fixture {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn path(&self, part: &str) -> PathBuf {
        self.0.path().join(part)
    }
    fn cmd(&self, argv: &[&str]) -> Command {
        let mut c = Command::new(BIN);
        c.current_dir(self.0.path())
            .args(argv)
            .env("HEXU_PREFIX", self.path("prefix"))
            .env("HOME", self.0.path())
            .env("USERPROFILE", self.0.path())
            .env("PASEO_HOME", self.path("test home"))
            .env("XDG_STATE_HOME", self.path("state"))
            .env("XDG_CONFIG_HOME", self.path("cfg"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("XDG_RUNTIME_DIR", self.path("run"))
            .env("HEXUD_DIR", self.path("unpacked"))
            .env("HEXU_GITHUB", "http://127.0.0.1:9")
            .env_remove("HEXU_HOME")
            .env_remove("CODEX_HOME")
            .env_remove("PASEO_HOST")
            .env_remove("PASEO_PASSWORD")
            .env_remove("HEXU_SSH_CONFIG")
            .env_remove("HEXU_DEBUG")
            .env_remove("HEXU_APPIMAGE_PATH")
            .env_remove("HEXU_UPDATED");
        #[cfg(unix)]
        c.env(
            "PATH",
            format!("{}:/usr/bin:/bin", self.path("prefix/bin").display()),
        );
        c
    }
    fn run(&self, argv: &[&str]) -> Output {
        self.cmd(argv).output().unwrap()
    }
    fn data(&self, argv: &[&str]) -> Value {
        data(self.run(argv))
    }
    fn fails(&self, argv: &[&str], code: i32, kind: &str) {
        let o = self.run(argv);
        assert_eq!(o.status.code(), Some(code), "{argv:?} {o:?}");
        assert!(o.stdout.is_empty());
        let j: Value =
            serde_json::from_str(String::from_utf8_lossy(&o.stderr).lines().last().unwrap())
                .unwrap();
        assert_eq!(j["error"]["kind"], kind);
    }
    fn put(&self, name: &str, body: &str) -> PathBuf {
        let f = self.path(name);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(&f, body).unwrap();
        f
    }
}
fn data(o: Output) -> Value {
    assert!(o.status.success(), "{o:?}");
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{o:?}: {e}"))
}
fn command_error(o: Output, code: i32) -> Value {
    assert_eq!(o.status.code(), Some(code), "{o:?}");
    assert!(o.stdout.is_empty(), "{o:?}");
    serde_json::from_slice::<Value>(&o.stderr).unwrap()["error"].clone()
}
fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap()
}
#[test]
fn schema_help_and_aliases() {
    let f = Fixture::new();
    let spec = f.data(&["schema"]);
    let mut expected: Value = serde_json::from_str(include_str!("../src/commands.json")).unwrap();
    let version = String::from_utf8(f.run(&["--version"]).stdout).unwrap();
    let base = include_str!("../VERSION").trim();
    assert!(version.trim() == base || version.trim().starts_with(&format!("hexu-v{base}")));
    assert_eq!(f.run(&["version"]).stdout, version.as_bytes());
    expected["version"] = json!(version.trim());
    let commands = expected["commands"].as_array_mut().unwrap();
    assert_eq!(commands.len(), 54);
    assert_eq!(
        f.data(&["schema", "events"])["commands"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        f.data(&["schema", "skills"])["commands"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    for item in commands {
        item.as_object_mut().unwrap().shift_remove("examples");
        let name = item["name"].as_str().unwrap();
        let mut args = vec!["help"];
        args.extend(name.split(' '));
        let output = f.run(&args);
        assert!(output.status.success());
        assert!(
            String::from_utf8(output.stdout)
                .unwrap()
                .contains(&format!("USAGE\n  hexu {name}"))
        );
        args[0] = "schema";
        assert_eq!(f.data(&args)["commands"], json!([item]));
    }
    assert_eq!(spec, expected);
    assert_eq!(
        f.data(&["schema", "upgrade"]),
        f.data(&["schema", "update"])
    );
    assert_eq!(
        f.data(&["schema", "term"])["commands"]
            .as_array()
            .unwrap()
            .len(),
        7
    );
    assert_eq!(f.run(&["--help"]).stdout, f.run(&["help"]).stdout);
    assert_eq!(f.data(&["settings"]), f.data(&["config", "list"]));
}
/// The fields of `value` that `fields` of the schema does not list.
fn undocumented(value: &Value, fields: &Value, at: &str, out: &mut Vec<String>) {
    for (key, value) in value.as_object().into_iter().flatten() {
        let at = format!("{at}.{key}");
        let Some(field) = fields
            .as_array()
            .and_then(|f| f.iter().find(|f| f["name"] == key.as_str()))
        else {
            out.push(at);
            continue;
        };
        if field["fields"].is_array() {
            undocumented(value, &field["fields"], &at, out)
        }
        if field["items"]["fields"].is_array() {
            for item in value.as_array().into_iter().flatten() {
                undocumented(item, &field["items"]["fields"], &at, out)
            }
        }
    }
}
#[test]
fn the_schema_lists_every_output_field() {
    let f = Fixture::new();
    f.put(
        "test home/config.json",
        r#"{"plugins":{"notes":{"path":"/notes"}}}"#,
    );
    f.put("repo/paseo-plugin.json", r#"{"id":"gust","name":"Gust"}"#);
    f.put("repo/index.server.ts", "");
    let repo = f.path("repo").display().to_string();
    for args in [
        &["status"][..],
        &["doctor"],
        &["computer-use"],
        &["service"],
        &["releases"],
        &["prune"],
        &["migrate"],
        &["config"],
        &["config", "get", "memory"],
        &["config", "unset", "memory"],
        &["skills", "list"],
        &["skills", "update"],
        &["ssh", "--list"],
        &["plugins", "list"],
        &["plugin", "discover", &repo],
        &["uninstall"],
    ] {
        let data = f.data(args);
        let words = args.iter().copied().take_while(|a| !a.starts_with('-'));
        let mut query = vec!["schema"];
        query.extend(words.take(2));
        let spec = f.data(&query);
        let mut missing = vec![];
        undocumented(
            &data,
            &spec["commands"][0]["output_fields"],
            "",
            &mut missing,
        );
        assert!(missing.is_empty(), "{args:?}: {missing:?}");
    }
}
#[test]
fn group_aliases_and_defaults_appear_in_help() {
    let f = Fixture::new();
    assert_eq!(
        f.data(&["plugins", "list"]),
        f.data(&["plugin", "list"])
    );
    for group in ["plugin", "plugins"] {
        assert_eq!(
            f.data(&["schema", group])["commands"].as_array().unwrap().len(),
            10
        );
        let help = String::from_utf8(f.run(&["help", group]).stdout).unwrap();
        for name in ["plugin add", "plugins sync", "plugins validate", "plugin reload", "plugin enable", "plugin disable"] {
            assert!(help.contains(&format!("hexu {name}")), "{help}");
        }
    }
    let help = String::from_utf8(f.run(&["help", "logs"]).stdout).unwrap();
    assert!(help.contains("number of recent lines (default: 100)"), "{help}");
    let e = command_error(f.run(&["service", "bogus"]), 2);
    assert_eq!(e["message"], "unknown service action \"bogus\"");
    assert_eq!(e["hint"], "actions: status, install, enable, disable, start, stop, restart, remove, uninstall");
    let e = command_error(f.run(&["service", "statu"]), 2);
    assert_eq!(e["hint"], "did you mean: hexu service status");
}
#[cfg(unix)]
#[test]
fn plugin_reload_runs_the_installed_backend_with_the_selected_home() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new();
    let server = f.path("prefix/opt/hexu/current/hexu-server");
    fs::create_dir_all(server.parent().unwrap()).unwrap();
    fs::write(
        &server,
        "#!/bin/sh\nprintf '%s\\n' \"$PASEO_HOME\" \"$@\"\nexit 7\n",
    )
    .unwrap();
    fs::set_permissions(&server, fs::Permissions::from_mode(0o755)).unwrap();

    let selected_home = f.path("plugin home");
    let output = f.run(&[
        "plugin",
        "reload",
        "alias",
        "--home",
        selected_home.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            selected_home.to_str().unwrap(),
            "plugin",
            "reload",
            "alias",
            "--home",
            selected_home.to_str().unwrap(),
            "--json",
        ]
    );
}

#[test]
fn commands_that_cannot_succeed_change_nothing() {
    let f = Fixture::new();
    for args in [
        &["install", "/no/such/file"][..],
        &["start"],
        &["restart"],
        &["service", "install"],
    ] {
        let o = f.cmd(args).env_remove("PASEO_HOME").output().unwrap();
        assert_eq!(command_error(o, 3)["kind"], "not_found", "{args:?}");
        assert_eq!(fs::read_dir(f.0.path()).unwrap().count(), 0, "{args:?}");
    }
}
#[test]
fn contradictory_or_ignored_arguments_are_refused() {
    let f = Fixture::new();
    for (args, message) in [
        (
            &["update", "--check", "--apply"][..],
            "choose either --check or --apply",
        ),
        (
            &["update", "--only", "hexud", "--appimage"],
            "--appimage is for hexu-ui, which --only leaves out",
        ),
        (&["prune", "--keep", "0"], "--keep must be at least 1"),
        (&["migrate", "--yes"], "--yes requires --fix"),
        (
            &["ssh", "box", "--list"],
            "cannot combine <host> with --list",
        ),
        (
            &["plugin", "add", "studio/tools", "--link"],
            "--link requires a local directory",
        ),
        (
            &["config", "set", "ugit", "maybe"],
            "bad value \"maybe\" for ugit",
        ),
    ] {
        let e = command_error(f.run(args), 2);
        assert_eq!(e["message"], message);
        assert!(e["hint"].is_string(), "{e}");
    }
    f.data(&["migrate", "--yes", "--dry-run"]);
    let e = command_error(f.run(&["config", "set", "ugit", "true"]), 3);
    assert_eq!(e["hint"], "run: hexu install");
}
#[test]
fn errors_choose_format_before_validation() {
    let f = Fixture::new();
    for args in [
        &["pair", "--host", "a", "--home", "b"][..],
        &["ssh", "--host", "foo"],
        &["status", "--follow"],
        &["update", "--only-ui", "--only", "hexu"],
        &["logs", "--lines", "-1"],
        &["term", "send", "id"],
        &["term", "kill", "--orphans", "x"],
        &["pair", "--home", "--json"],
    ] {
        f.fails(args, 2, "usage")
    }
    for (args, n, k) in [
        (&["rollback"][..], 3, "not_found"),
        (&["start"], 3, "not_found"),
    ] {
        f.fails(args, n, k)
    }
    let text = f.run(&["stats", "-otext"]);
    assert_eq!(text.status.code(), Some(2));
    assert!(
        String::from_utf8(text.stderr)
            .unwrap()
            .contains("did you mean: hexu status")
    );
    f.put(
        "prefix/opt/.hexu.lock",
        &format!("{}\n", std::process::id()),
    );
    f.fails(&["prune"], 12, "locked");
}

#[test]
fn missing_option_values_keep_later_format_flags_and_get_help() {
    let f = Fixture::new();
    let e = command_error(f.run(&["logs", "-otext", "--lines", "--json"]), 2);
    assert_eq!(e["message"], "--lines needs a value");
    assert_eq!(e["hint"], "see: hexu logs --help");
    let e = command_error(f.run(&["term", "capture"]), 2);
    assert_eq!(e["message"], "missing <target>");
    assert!(
        e["hint"]
            .as_str()
            .unwrap()
            .contains("hexu term capture --help")
    );
    let e = command_error(f.run(&["term"]), 2);
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("missing subcommand")
    );
    assert!(e["hint"].as_str().unwrap().contains("hexu term --help"));
}

#[test]
fn dry_run_cannot_send_a_single_terminal_kill() {
    let f = Fixture::new();
    let args = ["term", "kill", "x", "--dry-run", "--host", "127.0.0.1:0"];
    let e = command_error(f.run(&args), 2);
    assert_eq!(e["message"], "--dry-run requires --orphans");
    assert!(
        e["hint"]
            .as_str()
            .unwrap()
            .contains("hexu term kill --orphans --dry-run")
    );
}
#[test]
fn output_auto_restores_default_after_explicit_override() {
    let f = Fixture::new();
    assert_eq!(
        f.data(&["-otext", "releases", "--output=auto"]),
        f.data(&["releases"])
    );
    let e = command_error(f.run(&["-otext", "--bogus", "-oauto"]), 2);
    assert_eq!(e["kind"], "usage");
    let runs = ["config", "--quiet"];
    assert!(f.run(&runs).stderr.is_empty());
    assert!(!f.run(&["config"]).stderr.is_empty());
    let e = command_error(f.run(&["term", "--quiet"]), 2);
    assert!(e["hint"].is_string());
}
#[test]
fn help_and_schema_resolve_exact_commands_and_aliases() {
    let f = Fixture::new();
    for name in ["version", "computer-use"] {
        let help = f.run(&[name, "--help"]);
        assert!(help.status.success());
        assert!(
            String::from_utf8(help.stdout)
                .unwrap()
                .contains(&format!("hexu {name} [options]"))
        );
        assert_eq!(f.data(&["schema", name])["commands"][0]["name"], name);
    }
    for command in ["help", "schema"] {
        let e = command_error(f.run(&[command, "status", "mistyped"]), 2);
        assert!(e["message"].as_str().unwrap().contains("status mistyped"));
    }
    assert_eq!(
        f.run(&["help", "upgrade"]).stdout,
        f.run(&["update", "--help"]).stdout
    );
    assert_eq!(
        f.run(&["settings", "--help"]).stdout,
        f.run(&["config", "--help"]).stdout
    );
    f.fails(&["computer-use", "--home", "ignored"], 2, "usage");
}

#[cfg(unix)]
#[test]
fn invalid_unicode_arguments_fail_without_a_panic() {
    use std::os::unix::ffi::OsStrExt;
    let f = Fixture::new();
    let e = command_error(
        f.cmd(&["logs", "-otext", "--home"])
            .arg(std::ffi::OsStr::from_bytes(b"bad\xff"))
            .arg("--json")
            .output()
            .unwrap(),
        2,
    );
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("argument 4 contains invalid Unicode")
    );
    assert_eq!(e["hint"], "see: hexu logs --help");
    assert!(!f.path(".hexu/ui/crashes").exists());
}

#[test]
fn corrupt_config_and_lock_report_recovery_without_overwriting() {
    let f = Fixture::new();
    let log = f.put("test home/daemon.log", "old log");
    let config = f.put("test home/config.json", "{");
    for args in [&["logs"][..], &["config", "list"], &["term", "list"]] {
        let e = command_error(f.run(args), 8);
        assert!(e["message"].as_str().unwrap().contains("config.json"));
        assert!(e["hint"].as_str().unwrap().contains("hexu doctor"));
    }
    assert_eq!(read(config), "{");
    assert_eq!(read(log), "old log");
    let launcher = f.put(".hexu/config.json", "");
    fs::write(&launcher, [0xff]).unwrap();
    let e = command_error(f.run(&["config", "list"]), 8);
    assert!(e["message"].as_str().unwrap().contains(".hexu"));
    assert!(e["hint"].as_str().unwrap().contains("hexu config list"));
    assert_eq!(fs::read(launcher).unwrap(), [0xff]);
    let lock = f.put("prefix/opt/.hexu.lock", "");
    fs::write(&lock, [0xff]).unwrap();
    let e = command_error(f.run(&["prune"]), 9);
    assert!(e["message"].as_str().unwrap().contains(".hexu.lock"));
    assert!(e["hint"].as_str().unwrap().contains("hexu doctor"));
    assert_eq!(fs::read(lock).unwrap(), [0xff]);
}

#[cfg(target_os = "linux")]
#[test]
fn missing_desktop_binary_and_log_have_recovery_commands() {
    let f = Fixture::new();
    let e = command_error(f.run(&["rollback", "--only", "hexu-ui"]), 3);
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("hexu-ui is not installed")
    );
    assert!(
        e["hint"]
            .as_str()
            .unwrap()
            .contains("hexu update --only hexu-ui")
    );
    let e = command_error(f.run(&["logs"]), 3);
    assert!(e["message"].as_str().unwrap().contains("no daemon log"));
    assert!(e["hint"].as_str().unwrap().contains("hexu doctor"));
}

#[cfg(unix)]
#[test]
fn invalid_daemon_subprocess_output_points_to_doctor() {
    for (child, message) in [
        ("echo not-json", "did not answer with JSON"),
        ("echo null", "did not return a JSON object"),
        ("echo child-error >&2; exit 1", "child-error"),
    ] {
        let f = Fixture::new();
        f.release(child);
        let e = command_error(f.run(&["status"]), 11);
        assert!(e["message"].as_str().unwrap().contains(message));
        assert!(e["hint"].as_str().unwrap().contains("hexu doctor"));
    }
}
#[cfg(unix)]
#[test]
fn doctor_says_why_the_daemon_and_its_lock_cannot_be_read() {
    let f = Fixture::new();
    f.release("echo child-error >&2; exit 1");
    let lock = f.put("test home/paseo.pid", "{");
    let issues = f.data(&["doctor"])["issues"].to_string();
    for expected in [
        "could not read the daemon status: hexu-server daemon status failed",
        "child-error",
        "invalid daemon lock",
        "delete that file, then run hexu start",
    ] {
        assert!(issues.contains(expected), "{expected}: {issues}");
    }
    assert_eq!(read(lock), "{");
}
#[test]
fn doctor_reports_relay_hosts_helpers_and_crashes() {
    let f = Fixture::new();
    f.put(
        ".hexu/ui/config.json",
        r#"{"hosts":[{"id":"srv_a","label":"Studio","wsUrl":"wss://relay.example/ws?serverId=srv_a&role=client","isRelay":true}]}"#,
    );
    f.put(
        "test home/hosts.json",
        r#"[{"serverId":"srv_a","label":"Studio","enabled":true,"status":"offline","connection":"relay://relay.example/srv_a?key=topsecret"}]"#,
    );
    f.put("test home/config.json", r#"{"plugins":{"parquet":{"enabled":true}}}"#);
    f.put(".hexu/crashes/one.json", r#"{"component":"hexu-server"}"#);
    let doctor = f.data(&["doctor"]);
    let findings = doctor["findings"].as_array().unwrap();
    let find = |id: &str| findings.iter().find(|x| x["id"] == id).unwrap_or_else(|| panic!("{id}: {doctor}"));
    assert_eq!(find("relay.missing_key")["action"], "repair_relay");
    assert_eq!(find("relay.missing_key")["severity"], "error");
    assert_eq!(find("host.unavailable")["severity"], "warning");
    assert_eq!(find("plugin.missing_helper")["fix"], "hexu update");
    assert_eq!(find("crash.recent")["action"], "open_bug_reports");
    assert_eq!(findings[0]["severity"], "error");
    // Older versions of hexu-ui read these.
    let issues = doctor["issues"].to_string();
    assert!(issues.contains("Paseo is not installed") && issues.contains("no encryption key"), "{issues}");
    assert!(!doctor.to_string().contains("topsecret"));
    let text = f.cmd(&["doctor", "-otext"]).output().unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("\nerror: The relay host \"Studio\""), "{text}");
    let fix = find("install.missing")["fix_command"].as_str().unwrap();
    assert!(text.contains(&format!("\n  fix: {fix}")), "{text}");
}
#[cfg(unix)]
#[test]
fn a_doctor_repair_targets_the_inspected_cli_prefix_and_home() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new();
    let executable = f.path("inspected CLI");
    fs::copy(BIN, &executable).unwrap();
    let prefix = f.path("another prefix's bin $");
    let selected = f.path("another daemon's home $");
    let output = Command::new(&executable)
        .args(["doctor", "--home", selected.to_str().unwrap(), "--json"])
        .env("HOME", f.0.path())
        .env("HEXU_PREFIX", &prefix)
        .env("PASEO_HOME", f.path("unselected"))
        .output().unwrap();
    let report = data(output);
    let missing = report["findings"].as_array().unwrap().iter()
        .find(|finding| finding["id"] == "install.missing").unwrap();
    assert_eq!(missing["fix"], "hexu install");
    let command = missing["fix_command"].as_str().unwrap();

    // Replace the inspected CLI in the temporary fixture with a recorder before running the repair.
    fs::write(&executable, "#!/bin/sh\nprintf '%s\n' \"$HEXU_PREFIX\" \"$PASEO_HOME\" \"$*\"\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    let ran = Command::new("sh")
        .args(["-c", command])
        .env("HEXU_PREFIX", f.path("different prefix"))
        .env("PASEO_HOME", f.path("different home"))
        .output().unwrap();
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(String::from_utf8(ran.stdout).unwrap(),
        format!("{}\n{}\ninstall\n", prefix.display(), selected.display()));
}

#[test]
fn config_round_trip_preserves_other_values() {
    let f = Fixture::new();
    let first = f.data(&["config"]);
    assert_eq!(first["items"].as_array().unwrap().len(), 19);
    assert_eq!(first["path"], json!(f.path(".hexu").join("config.json")));
    for (k, v) in [
        ("memory", "2G"),
        ("cpu", "0.5"),
        ("tasks", "200"),
        ("swap", "0"),
        ("sandbox", "none"),
        ("update-channel", "nightly"),
    ] {
        assert_eq!(f.data(&["config", "set", k, v])["changed"], true);
        assert_eq!(f.data(&["config", "set", k, v])["changed"], false);
        assert_eq!(f.data(&["config", "get", k])["value"], v)
    }
    f.fails(&["config", "set", "workspace-cpu", "0"], 2, "usage");
    f.fails(&["config", "set", "cache-mount", "bad"], 2, "usage");
    f.fails(&["config", "set", "update-channel", "beta"], 2, "usage");
    let file = f.path(".hexu/config.json");
    #[cfg(unix)]
    private(&file);
    assert_eq!(f.data(&["config", "unset", "memory"])["value"], "80%");
    assert_eq!(f.data(&["config", "unset", "update-channel"])["value"], "stable");
    assert_eq!(f.data(&["settings", "get", "tasks"])["value"], "200");
    fs::write(&file, "{").unwrap();
    f.fails(&["config", "list"], 8, "parse");
    assert_eq!(read(file), "{")
}
#[test]
fn home_overrides_and_logs() {
    let f = Fixture::new();
    f.put("custom/daemon.log", "line1\nline2\nline3\n");
    f.put(
        "custom/config.json",
        r#"{"daemon":{"listen":"127.0.0.1:23827"}}"#,
    );
    let expected_home = |rel: &str| {
        let p = f.path(rel);
        #[cfg(target_os = "macos")]
        {
            p.canonicalize().unwrap_or(p)
        }
        #[cfg(not(target_os = "macos"))]
        {
            p
        }
    };
    let j = f.data(&["status", "--home", "custom"]);
    assert_eq!(j["home"], json!(expected_home("custom")));
    assert_eq!(j["configured_endpoint"], "127.0.0.1:23827");
    let j = f.data(&["logs", "--home", "custom", "--lines", "2"]);
    assert_eq!(j["text"], "line2\nline3\n");
    let j = f.data(&["status"]);
    assert_eq!(j["home"], json!(expected_home("test home")));
    assert!(j["daemon"].is_null());
    let j = data(
        f.cmd(&["status"])
            .env_remove("HEXU_PREFIX")
            .env_remove("PASEO_HOME")
            .output()
            .unwrap(),
    );
    assert_eq!(
        Path::new(j["home"].as_str().unwrap()),
        f.path(".hexu/server/paseo"),
    );
}
#[cfg(unix)]
fn private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    )
}
#[cfg(unix)]
impl Fixture {
    fn exe(&self, name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let file = self.put(name, &format!("#!/bin/sh\nset -eu\n{script}\n"));
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        file
    }
    fn release(&self, script: &str) -> PathBuf {
        let path = self.exe("prefix/opt/hexu/paseo-test/hexu-server", script);
        self.put("prefix/opt/hexu/paseo-test/.hexu-tag", "v1-hexu-1\n");
        std::os::unix::fs::symlink("paseo-test", self.path("prefix/opt/hexu/current"))
            .unwrap();
        path.parent().unwrap().into()
    }
    fn bundled(&self) {
        self.put(
            "prefix/opt/hexu/paseo-test/plugins/demo/paseo-plugin.json",
            r#"{"id":"demo"}"#,
        );
        self.put(
            "prefix/opt/hexu/paseo-test/plugins/demo/main.js",
            "v1",
        );
    }
}
#[test]
fn commands_follow_the_installed_cli_and_honor_an_explicit_prefix() {
    let root = tempfile::tempdir().unwrap();
    let prefix = root.path().join("custom install");
    let bin = prefix.join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(prefix.join("opt/hexu")).unwrap();
    let name = format!("hexu{}", std::env::consts::EXE_SUFFIX);
    let program = bin.join(&name);
    fs::copy(BIN, &program).unwrap();
    let run = |path: &Path, override_prefix: &Path, args: &[&str]| {
        Command::new(path)
            .env("HOME", root.path())
            .env("USERPROFILE", root.path())
            .env("XDG_DATA_HOME", root.path().join("data"))
            .env("HEXU_PREFIX", override_prefix)
            .env("HEXU_HOME", root.path().join("state"))
            .args(args)
            .output()
            .unwrap()
    };
    let reported_prefix = |path: &Path, override_prefix: &Path| {
        let output = run(path, override_prefix, &["--help"]);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .find_map(|line| line.split_once("installation prefix: ").map(|(_, value)| value))
            .map(PathBuf::from)
            .expect("help should report the install prefix")
    };
    let empty = Path::new("");
    assert_eq!(reported_prefix(&program, empty), prefix);
    let override_prefix = root.path().join("override");
    assert_eq!(reported_prefix(&program, &override_prefix), override_prefix);
    let removed = data(run(&program, empty, &["remove", "--json"]));
    assert_eq!(
        Path::new(removed["path"].as_str().unwrap()),
        prefix.join("opt").join("hexu")
    );
    assert_eq!(removed["changed"], true);
    assert_eq!(reported_prefix(&program, empty), prefix);
    let portable_bin = root.path().join("portable/bin");
    fs::create_dir_all(&portable_bin).unwrap();
    let portable = portable_bin.join(name);
    fs::copy(&program, &portable).unwrap();
    assert_eq!(reported_prefix(&portable, empty), root.path().join(".local"));
}

#[test]
fn plugin_output_distinguishes_configuration_from_activation() {
    let f = Fixture::new();
    f.put("notes/paseo-plugin.json", r#"{"id":"notes","name":"Notes"}"#);
    f.put("notes/index.server.ts", "export default function () {};");
    let add = f.run(&["plugin", "add", "./notes"]);
    assert!(add.status.success(), "{add:?}");
    let guidance = String::from_utf8(add.stderr).unwrap();
    assert!(guidance.contains("plugin system is disabled"), "{guidance}");
    assert!(!guidance.contains("restart"), "{guidance}");
    let list = f.data(&["plugin", "list"]);
    assert_eq!(list["pluginsEnabled"], false);
    assert_eq!(list["plugins"][0]["enabled"], false);

    let config_path = f.path("test home/config.json");
    let mut config = serde_json::from_str::<Value>(&read(&config_path)).unwrap();
    config["pluginsEnabled"] = json!(true);
    fs::write(&config_path, config.to_string()).unwrap();
    let update = f.run(&["plugin", "update", "notes"]);
    assert!(update.status.success(), "{update:?}");
    let guidance = String::from_utf8(update.stderr).unwrap();
    assert!(guidance.contains("hexu plugin enable notes"), "{guidance}");
    assert!(!guidance.contains("restart"), "{guidance}");

    f.data(&["plugin", "add", "./notes", "--enable"]);
    let update = f.run(&["plugin", "update", "notes"]);
    assert!(update.status.success(), "{update:?}");
    let guidance = String::from_utf8(update.stderr).unwrap();
    assert!(guidance.contains("hexu plugin reload notes"), "{guidance}");
    assert!(!guidance.contains("restart"), "{guidance}");

    let settings = f.put("test home/plugin-settings/notes/display.json", r#"{"enabled":true}"#);
    #[cfg(unix)]
    let original = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&settings).unwrap().ino()
    };
    let removed = f.run(&["--output", "text", "plugin", "remove", "notes"]);
    assert!(removed.status.success(), "{removed:?}");
    let summary = String::from_utf8(removed.stdout).unwrap();
    assert_eq!(summary.lines().next(), Some("removed notes"));
    assert!(summary.contains("Saved settings stay in place."), "{summary}");
    assert!(summary.contains("same plugin ID in this daemon home"), "{summary}");
    assert_eq!(read(&settings), r#"{"enabled":true}"#);
    f.data(&["plugin", "add", "./notes", "--enable"]);
    assert_eq!(read(&settings), r#"{"enabled":true}"#);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(fs::metadata(&settings).unwrap().ino(), original);
    }
}

#[cfg(unix)]
#[test]
fn reinstall_reuses_an_intact_retained_bundle_and_its_settings() {
    use std::os::unix::fs::MetadataExt;

    let f = Fixture::new();
    let release = f.release("echo '{\"pid\":null}'");
    f.bundled();
    f.data(&["plugins", "sync"]);
    let target = f.path("test home/plugins/demo");
    let config_path = f.path("test home/config.json");
    let mut cfg: Value = serde_json::from_str(&read(&config_path)).unwrap();
    cfg["plugins"].as_object_mut().unwrap().remove("demo");
    fs::write(&config_path, cfg.to_string()).unwrap();

    assert_eq!(
        f.data(&["plugins", "sync"])["skipped_removed"],
        json!(["demo"])
    );
    let settings = f.put(
        "test home/plugin-settings/demo/display.json",
        r#"{"theme":"dark"}"#,
    );
    let plugin_file = target.join("main.js");
    let settings_inode = fs::metadata(&settings).unwrap().ino();
    let plugin_inode = fs::metadata(&plugin_file).unwrap().ino();
    let source = release.join("plugins/demo");
    let source = source.to_str().unwrap();

    fs::write(&plugin_file, "edited").unwrap();
    f.fails(&["plugin", "add", source, "--enable"], 4, "conflict");
    assert_eq!(read(&plugin_file), "edited");
    assert_eq!(read(&config_path), cfg.to_string());
    fs::write(&plugin_file, "v1").unwrap();

    let preview = f.data(&["plugin", "discover", source]);
    let fingerprint = preview["plugins"][0]["fingerprint"].as_str().unwrap();
    let prepared = f.data(&[
        "plugin",
        "add",
        "--stage-only",
        "--plugin",
        "demo",
        "--expect",
        fingerprint,
        "--",
        source,
    ]);
    assert_eq!(prepared["path"], json!(target));
    assert_eq!(read(&config_path), cfg.to_string());

    let mut result = f.data(&["plugin", "add", source, "--enable"]);
    assert_eq!(result["id"], "demo");
    assert_eq!(result["path"], json!(target));
    let registered: Value = serde_json::from_str(&read(&config_path)).unwrap();
    assert_eq!(registered["plugins"]["demo"]["enabled"], true);
    assert_eq!(registered["plugins"]["demo"]["path"], json!(target));
    assert!(!f.path("test home/plugins/.hexu-sources/demo").exists());
    assert_eq!(fs::metadata(&plugin_file).unwrap().ino(), plugin_inode);
    assert_eq!(fs::metadata(&settings).unwrap().ino(), settings_inode);

    fs::write(&config_path, cfg.to_string()).unwrap();
    result = f.data(&["plugin", "add", target.to_str().unwrap(), "--enable"]);
    assert_eq!(result["path"], json!(target));
    assert_eq!(read(&settings), r#"{"theme":"dark"}"#);
    assert_eq!(fs::metadata(&settings).unwrap().ino(), settings_inode);
    assert_eq!(fs::metadata(&plugin_file).unwrap().ino(), plugin_inode);
}

#[cfg(unix)]
#[test]
fn pair_forwards_exact_arguments_and_exit_status() {
    let f = Fixture::new();
    f.release("printf '%s\\n' \"$@\";exit 37");
    for (args, expected) in [
        (
            &["pair", "--host", "wss://a", "--relay"][..],
            "pair\n--host\nwss://a\n--relay\n--json\n",
        ),
        (
            &["pair", "--home", "./a b", "-otext"],
            "pair\n--home\n./a b\n",
        ),
        (&["pair", "-otext"], "pair\n"),
    ] {
        let o = f.run(args);
        assert_eq!(o.status.code(), Some(37));
        assert_eq!(o.stdout, expected.as_bytes())
    }
}
#[cfg(unix)]
#[test]
fn daemon_config_preserves_types_and_home() {
    let f = Fixture::new();
    f.release("printf '%s\\n' \"$@\" > \"$HOME/args\"; echo '{\"applied\":true}'");
    for (name, v, typed) in [
        ("ugit", "true", true),
        ("worktrees-root", "/my work", false),
        ("workspace-tasks", "17", true),
        ("workspace-sandbox", "auto", false),
        ("workspace-memory", "2G", false),
    ] {
        assert_eq!(f.data(&["config", "set", name, v])["changed"], true);
        let args = read(f.path("args"));
        assert!(args.starts_with("daemon\nconfig\nset\n"));
        assert_eq!(args.contains("--string\n"), !typed);
        assert!(args.ends_with(&format!(
            "--home\n{}\n--json\n",
            f.path("test home").display()
        )));
    }
}
#[cfg(unix)]
#[test]
fn plugins_sync_preserves_user_edits_and_deletions() {
    let f = Fixture::new();
    let r = f.release("echo '{}'");
    f.bundled();
    let sync = || f.data(&["plugins", "sync"]);
    assert_eq!(sync()["seeded"], json!(["demo"]));
    for name in [
        "config.json",
        "plugins/.hexu-seeded.json",
        "plugins/demo/.hexu-bundled",
    ] {
        private(&f.path("test home").join(name))
    }
    assert_eq!(sync()["unchanged"], json!(["demo"]));

    fs::write(r.join(".hexu-tag"), "v2-hexu-1").unwrap();
    fs::write(r.join("plugins/demo/main.js"), "v2").unwrap();
    assert_eq!(sync()["updated"], json!(["demo"]));
    assert_eq!(read(f.path("test home/plugins/demo/main.js")), "v2");
    fs::remove_file(f.path("test home/plugins/demo/.hexu-bundled")).unwrap();
    f.put("test home/plugins/demo/main.js", "mine");
    assert_eq!(sync()["skipped_user"], json!(["demo"]));
    assert_eq!(read(f.path("test home/plugins/demo/main.js")), "mine");
    fs::remove_dir_all(f.path("test home/plugins/demo")).unwrap();
    assert_eq!(sync()["skipped_removed"], json!(["demo"]));
}
#[cfg(unix)]
#[test]
fn migration_preserves_home_and_custom_desktop() {
    let f = Fixture::new();
    let r = f.release("echo '{\"pid\":null}'");
    f.bundled();
    let db = f.put("test home/paseo.db", "existing db");
    let config = f.put(
        "test home/config.json",
        r#"{"name":"user","daemon":{"listen":"127.0.0.1:29343"}}"#,
    );
    let original = read(&config);
    f.put("prefix/bin/paseo", "user");
    f.put("prefix/bin/paseo.pre-hexu-migrate.bak", "earlier");
    fs::write(r.join("hexu-ui"), "ui").unwrap();
    fs::write(
        r.join("hexu.desktop"),
        "[Desktop Entry]\nExec=old\nIcon=old\n",
    )
    .unwrap();
    let dry = f.data(&["migrate", "--apply", "--dry-run"]);
    assert_eq!(dry["changed"], false);
    assert!(!dry["skipped"].as_array().unwrap().is_empty());
    assert_eq!(read(&config), original);
    let j = f.data(&["migrate", "--fix", "--yes"]);
    assert_eq!(j["changed"], true);
    assert_eq!(
        read(f.path("prefix/bin/paseo.pre-hexu-migrate.bak.2")),
        "user"
    );
    assert_eq!(
        read(f.path("prefix/bin/paseo.pre-hexu-migrate.bak")),
        "earlier"
    );
    let entry = f.path("prefix/share/applications/hexu.desktop");
    assert!(read(&entry).contains("X-hexu-Managed=true"));
    assert_eq!(read(db), "existing db");
    assert_eq!(
        serde_json::from_str::<Value>(&read(config)).unwrap()["name"],
        "user"
    );
    assert!(f.path("test home/plugins/demo/main.js").exists());
    let stale = "[Desktop Entry]\nExec=/old/hexu-ui\n";
    fs::write(&entry, stale).unwrap();
    let fixed = f.data(&["migrate", "--fix"]);
    let ui = fixed["applied"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "links.relink_hexu_ui")
        .unwrap();
    assert_eq!(read(ui["backup_path"].as_str().unwrap()), stale);
    assert!(read(&entry).contains("X-hexu-Managed=true"));
    let custom = format!(
        "Exec=\"{}\" %u\nName=Other\n",
        f.path("prefix/bin/hexu-ui").display()
    );
    fs::write(&entry, &custom).unwrap();
    assert_eq!(f.data(&["migrate", "--fix"])["changed"], false);
    assert_eq!(read(entry), custom)
}
#[cfg(target_os = "linux")]
#[test]
fn migration_disables_only_old_paseo_autostarts() {
    let f = Fixture::new();
    f.release("echo '{\"pid\":null}'");
    let original = "[Desktop Entry]\nExec=paseo\nHidden=false\n";
    let excluded = [
        "hexu.desktop",
        "hexu-ui-paseo.desktop",
        "other.desktop",
        "paseo.conf",
    ]
    .map(|n| f.put(&format!("cfg/autostart/{n}"), original));
    let old = f.put("cfg/autostart/Paseo.desktop", original);
    let j = f.data(&["migrate", "--fix"]);
    assert_eq!(read(&old), original.replace("false", "true"));
    let action = j["applied"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "service.disable_autostart_Paseo_desktop")
        .unwrap();
    assert_eq!(read(action["backup_path"].as_str().unwrap()), original);
    for path in excluded {
        assert_eq!(read(path), original);
    }
}
#[cfg(unix)]
#[test]
fn ssh_config_bootstrap_forward_and_register() {
    let f = Fixture::new();
    f.put(".ssh/config", "Host *\n User first\nInclude ~/.ssh/hosts\n");
    f.put(
        ".ssh/hosts",
        "Host build\n HostName example.test\n Port 2222\n User last\nInclude ~/.ssh/config\n",
    );
    let row = &f.data(&["ssh", "--list"])["hosts"][0];
    assert_eq!(row["alias"], "build");
    assert_eq!(row["user"], "first");
    assert_eq!(row["port"], 2222);
    f.exe("prefix/bin/ssh",r#"printf "%s\n" "$*" >> "$HOME/ssh-args"
case "$*" in
 *PASEO_BIN=*) if [ -f "$HOME/ready" ]; then echo RUNNING=1; echo PORT=19931; echo 'HEALTH={"serverId":"srv"}'; else echo RUNNING=0;fi;;
 *"hexu start"*) touch "$HOME/ready";;
 *"-L "*) echo "$*" > "$HOME/forward";;
 *) touch "$HOME/bootstrap";;
 esac"#);
    let failed = f.run(&["ssh", "build"]);
    assert_eq!(failed.status.code(), Some(3));
    let j = f.data(&[
        "ssh",
        "build",
        "--bootstrap",
        "--port",
        "19932",
        "--no-open",
    ]);
    assert_eq!(j["bootstrapped"], true);
    assert_eq!(j["server_id"], "srv");
    assert!(f.path("bootstrap").exists());
    assert!(read(f.path("forward")).contains("127.0.0.1:19932:127.0.0.1:19931"));
    let hosts = f.path("test home/hosts.json");
    private(&hosts);
    let old = read(&hosts);
    f.data(&["ssh", "build", "--port", "19932"]);
    assert_eq!(read(&hosts), old);
    let custom = f.put("ssh config", "Host build\n HostName override.test\n");
    let out = f
        .cmd(&["ssh", "build", "--port", "19932"])
        .env("HEXU_SSH_CONFIG", "~/ssh config")
        .output()
        .unwrap();
    assert_eq!(data(out)["resolved_hostname"], "override.test");
    assert!(read(f.path("ssh-args")).contains(&format!("-F {}", custom.display())));

    for raw in ["{", "[null]"] {
        fs::write(&hosts, raw).unwrap();
        let e = command_error(f.run(&["ssh", "build", "--port", "19932", "--quiet"]), 8);
        assert!(e["message"].as_str().unwrap().contains("hosts.json"));
        assert!(e["hint"].as_str().unwrap().contains("retry hexu ssh"));
        assert_eq!(read(&hosts), raw);
    }
}
#[cfg(target_os = "linux")]
#[test]
fn foreign_systemd_status_and_migration() {
    let f = Fixture::new();
    f.release("echo '{}'");
    let original = "[Service]\nExecStart=/usr/bin/paseo-bun daemon run\n";
    let unit = f.put("cfg/systemd/user/paseo.service", original);
    f.exe(
        "prefix/bin/systemctl",
        r#"case "$2" in
            is-active) echo inactive; exit 3;;
            is-enabled) echo static;;
            daemon-reload) echo reload >> "$HOME/calls";;
        esac"#,
    );

    let j = f.data(&["service"]);
    assert_eq!(j["service"]["path"], json!(unit));
    assert_eq!(j["service"]["exec"], "/usr/bin/paseo-bun daemon run");
    assert_eq!(j["service"]["active"], "inactive");
    assert_eq!(j["service"]["enabled"], "static");
    assert_eq!(j["service"]["managed"], false);
    let text = f.run(&["service", "status", "-o", "text"]);
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    for expected in [
        "running: inactive",
        "boot: static",
        "exec: /usr/bin/paseo-bun daemon run",
        "not hexu-managed",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    assert!(text.contains(unit.to_str().unwrap()));

    let dry = f.data(&["migrate", "--dry-run"]);
    let finding = dry["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "service.paseo_unit")
        .unwrap();
    assert_eq!(finding["path"], json!(unit));
    let detail = finding["detail"].as_str().unwrap();
    assert!(detail.contains("inactive, static"));
    assert!(detail.contains("ExecStart=/usr/bin/paseo-bun daemon run"));
    assert_eq!(read(&unit), original);
    assert!(!f.path("calls").exists());

    let applied = f.data(&["migrate", "--apply"]);
    let action = applied["applied"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "service.take_over_paseo_service")
        .unwrap();
    assert!(action["backup_path"].is_null());
    assert_eq!(read(&unit), original, "upstream Paseo keeps its unit");
    let own = read(f.path("cfg/systemd/user/hexu.service"));
    assert!(own.contains("/bin/hexu-server daemon run"), "{own}");
    assert!(own.contains("Conflicts=paseo.service\nAfter=paseo.service\n"));
    assert_eq!(read(f.path("calls")), "reload\n");
    let service = &f.data(&["service"])["service"];
    assert_eq!(service["unit"], "hexu.service");
    assert_eq!(service["managed"], true);
    let again = f.data(&["migrate", "--apply"]);
    assert!(
        again["findings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] != "service.paseo_unit")
    );
    f.data(&["service", "remove"]);
    assert_eq!(f.data(&["service"])["service"]["unit"], "paseo.service");
}

#[cfg(target_os = "linux")]
#[test]
fn force_service_install_preserves_foreign_unit_and_rolls_back_on_failure() {
    let f = Fixture::new();
    f.release("echo '{}'");
    let original = "[Service]\nExecStart=/usr/bin/paseo daemon run\n";
    let upstream = f.put("cfg/systemd/user/paseo.service", original);
    f.exe(
        "prefix/bin/systemctl",
        r#"echo "$*" >> "$HOME/calls"
        case "$2" in
            is-active) echo active;;
            is-enabled) echo enabled;;
            enable) test ! -f "$HOME/fail";;
        esac"#,
    );
    let output = f.run(&["service", "install", "-o", "text"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    for expected in [
        "paseo.service already exists",
        "ExecStart=/usr/bin/paseo daemon run",
        "hexu migrate --apply",
    ] {
        assert!(stderr.contains(expected), "{stderr}");
    }
    f.fails(&["service", "install", "--force"], 4, "conflict");
    assert_eq!(read(&upstream), original);
    fs::remove_file(&upstream).unwrap();

    let unit = f.put("cfg/systemd/user/hexu.service", original);
    let output = f.run(&["service", "install", "-o", "text"]);
    assert!(String::from_utf8_lossy(&output.stderr).contains("hexu service install --force"));
    fs::write(f.path("fail"), "").unwrap();
    f.fails(&["service", "install", "--force"], 11, "daemon");
    assert_eq!(read(&unit), original);
    fs::remove_file(f.path("fail")).unwrap();
    let status = f.data(&["service", "install", "--force"]);
    assert_eq!(status["service"]["active"], "active");
    assert_eq!(status["service"]["enabled"], "enabled");
    assert_eq!(status["service"]["managed"], true);
    assert!(
        fs::read_dir(unit.parent().unwrap())
            .unwrap()
            .flatten()
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("hexu.service.backup-")
                    && read(entry.path().join("hexu.service")) == original
            })
    );
    f.put(
        "cfg/systemd/user/hexu.service.d/override.conf",
        "[Service]\nExecStart=\nExecStart=/usr/bin/paseo-bun daemon run\n",
    );
    let status = f.data(&["service", "status"]);
    assert_eq!(status["service"]["exec"], "/usr/bin/paseo-bun daemon run");
    assert_eq!(status["service"]["managed"], false);
    f.fails(&["service", "install", "--force"], 4, "conflict");
    let calls = read(f.path("calls"));
    assert!(!calls.contains("--user stop"));
    assert!(!calls.contains("--user restart"));
}

#[cfg(target_os = "linux")]
#[test]
fn service_lifecycle_in_fake_user_manager() {
    let f = Fixture::new();
    f.release("echo '{}'");
    f.exe(
        "prefix/bin/systemctl",
        "echo \"$*\" >> \"$HOME/commands\"; echo active",
    );
    f.data(&["service", "install"]);
    let unit = f.path("cfg/systemd/user/hexu.service");
    let s = read(&unit);
    assert!(s.contains("Type=notify"));
    assert!(s.contains("NotifyAccess=all"));
    assert!(s.contains("KillMode=process"));
    assert!(s.contains("ExecReload="));
    assert!(s.contains("daemon handover"));
    assert_eq!(
        f.data(&["service", "status"])["service"]["manager"],
        "systemd"
    );
    // The fake manager always reports the same state.
    assert_eq!(f.data(&["service", "start"])["changed"], false);
    assert_eq!(f.data(&["service", "restart"])["changed"], true);
    assert_eq!(f.data(&["service", "uninstall"])["changed"], true);
    assert!(!unit.exists());
    let calls = read(f.path("commands"));
    assert!(calls.contains("--user enable hexu.service"));
    assert!(calls.contains("--user disable hexu.service"));
}
#[cfg(target_os = "linux")]
#[test]
fn doctor_reports_foreign_executable_and_computer_use() {
    let f = Fixture::new();
    f.release(&format!(
        "echo '{{\"pid\":{},\"listen\":\"127.0.0.1:9\"}}'",
        std::process::id()
    ));
    let driver = f.exe("prefix/bin/cua-driver", "echo 'cua-driver 1.2.3'");
    // Put a deterministic container runtime ahead of host podman/docker so a
    // cold host podman startup cannot flip the runtime between the two calls.
    f.exe(
        "fakebin/podman",
        "case \"$1\" in info) exit 0;; *) exit 1;; esac",
    );
    let path_env = format!(
        "{}:{}",
        f.path("fakebin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let doctor = data(
        f.cmd(&["doctor"])
            .env("CUA_DRIVER_PATH", &driver)
            .env("PATH", &path_env)
            .output()
            .unwrap(),
    );
    assert!(
        doctor["issues"]
            .to_string()
            .contains("another installation"),
        "{doctor}"
    );
    assert!(doctor["issues"].to_string().contains("prefix"));
    let checks = data(
        f.cmd(&["computer-use"])
            .env("CUA_DRIVER_PATH", driver)
            .env("PATH", &path_env)
            .output()
            .unwrap(),
    );
    assert_eq!(doctor["computer_use"], checks["computer_use"]);
    assert!(checks.to_string().contains("1.2.3"));
    f.fails(&["restart"], 4, "conflict");
}
#[cfg(target_os = "linux")]
#[test]
fn restart_validates_before_stop_and_keeps_terminals() {
    let f = Fixture::new();
    f.release(
        r#"echo "$*" >> "$HOME/commands"
 case "$2" in
 status) echo '{"pid":999999980,"listen":"127.0.0.1:20888"}';;
 stop) case "$*" in *--keep-agents*) echo AGENTS_KEEP_UNSUPPORTED >&2;exit 1;;esac;echo '{}';;
 start) echo '{"pid":999999981,"listen":"127.0.0.1:20888"}';;
 restart) echo '{"workerPid":48,"previousWorkerPid":47}';;
 esac"#,
    );
    f.data(&["config", "set", "sandbox", "none"]);
    let path = f.put("test home/config.json", "{");
    assert_eq!(f.run(&["restart"]).status.code(), Some(8));
    assert!(!read(f.path("commands")).contains("daemon stop"));
    fs::write(path, "{}").unwrap();
    let reload = f.data(&["reload"]);
    assert_eq!(reload["previous_worker_pid"], 47);
    assert_eq!(reload["worker_pid"], 48);
    let restarted = f.data(&["restart"]);
    assert_eq!(restarted["pid"], 999999981);
    let calls = read(f.path("commands"));
    assert!(calls.contains("stop --keep-terminals --keep-agents --timeout 120"));
    assert!(calls.contains("stop --keep-terminals --timeout 120"));
    assert_eq!(f.data(&["start"])["changed"], false);
    assert_eq!(f.data(&["stop"])["changed"], true);
}

#[cfg(target_os = "linux")]
#[test]
fn versioned_local_installs_rollback_and_prune() {
    use sha2::{Digest, Sha256};
    let f = Fixture::new();
    let bundle = f.exe(
        "bundle",
        r#"dir="$1"
dir=$(echo "$dir" | cut -d= -f2-)
mkdir "$dir"
echo '{"version":"0.23.2"}' > "$dir/package.json"
printf '#!/bin/sh\necho "{}"\n' > "$dir/hexud"
chmod +x "$dir/hexud""#,
    );
    f.put("bundle.sha256", &"0".repeat(64));
    assert_eq!(f.run(&["install", "bundle"]).status.code(), Some(7));
    let sum = format!("{:x}", Sha256::digest(fs::read(&bundle).unwrap()));
    f.put("bundle.sha256", &sum);
    for _ in 0..3 {
        let j = f.data(&["install", "bundle"]);
        assert!(j["changed"] == true && j["tag"] == "local:bundle");
    }
    let list = f.data(&["releases"]);
    let rows = list["items"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    let was_previous = rows.iter().find(|r| r["rollback"] == true).unwrap();
    let back = f.data(&["rollback"]);
    assert_eq!(back["directory"], was_previous["directory"]);
    assert_eq!(f.data(&["prune"])["changed"], false, "three may stay");
    assert_eq!(
        f.data(&["prune", "--dry-run", "--keep", "1"])["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(f.data(&["prune", "--keep", "1"])["changed"], true);
    assert_eq!(f.data(&["releases"])["items"].as_array().unwrap().len(), 2);
    let saved = f.put("test home/plugin-settings/demo/display.json", r#"{"keep":true}"#);
    assert_eq!(f.data(&["remove"])["changed"], true);
    assert_eq!(f.data(&["remove"])["changed"], false);
    assert_eq!(read(&saved), r#"{"keep":true}"#);
    assert_eq!(f.data(&["install", "bundle"])["changed"], true);
    assert_eq!(read(&saved), r#"{"keep":true}"#);
}

#[cfg(unix)]
#[test]
fn uninstall_conflicts_with_a_daemon_home_inside_the_release_directory() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let release = f.release("exit 0");
    let home = f.path("prefix/opt/hexu/custom home");
    let settings = f.put(
        "prefix/opt/hexu/custom home/plugin-settings/demo/settings.json",
        "original",
    );
    let alias = f.path("linked home");
    symlink(&home, &alias).unwrap();
    fs::create_dir(f.path("prefix/bin")).unwrap();
    let launcher = f.path("prefix/bin/hexu-server");
    symlink(release.join("hexu-server"), &launcher).unwrap();

    for selected in [home, alias] {
        let output = f.cmd(&["uninstall", "--json"])
            .env("PASEO_HOME", selected)
            .output()
            .unwrap();
        let err = command_error(output, 4);
        assert_eq!(err["kind"], "conflict");
        assert!(err["message"].as_str().unwrap().contains("would delete saved data"));
        assert_eq!(read(&settings), "original");
        assert!(launcher.is_file());
    }
}
#[cfg(target_os = "linux")]
#[test]
fn daemon_migration_needs_separate_consent() {
    let f = Fixture::new();
    f.release(
        r#"echo "$*" >> "$HOME/calls"
echo '{"pid":999999978,"listen":"127.0.0.1:9"}'"#,
    );
    for flags in [
        &["migrate", "--fix", "--yes"][..],
        &["migrate", "--apply", "--include-daemon"],
        &["migrate", "--fix", "--yes", "--include-daemon", "--dry-run"],
    ] {
        let j = f.data(flags);
        assert!(
            j["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["id"] == "daemon.foreign_running")
        );
        assert!(!read(f.path("calls")).contains("daemon stop"));
    }
    let calls = read(f.path("calls"));
    assert!(calls.contains("daemon status"));
}
#[cfg(target_os = "linux")]
#[test]
fn failed_service_enable_rolls_back_the_unit() {
    let f = Fixture::new();
    f.release("echo '{}'");
    f.exe(
        "prefix/bin/systemctl",
        "case \"$*\" in *enable*) exit 1;; esac",
    );
    let o = f.run(&["service", "install"]);
    assert_eq!(o.status.code(), Some(11));
    assert!(!f.path("cfg/systemd/user/hexu.service").exists());
}
#[cfg(unix)]
#[test]
fn invalid_home_protects_daemon_settings() {
    let f = Fixture::new();
    let file = f.put("test home/config.json", "[]");
    f.fails(&["config", "set", "workspace-sandbox", "auto"], 8, "parse");
    assert_eq!(read(file), "[]");
}

#[cfg(unix)]
#[test]
fn doctor_checks_bundled_skills_without_modifying_them() {
    use sha2::{Digest, Sha256};
    let f = Fixture::new();
    let r = f.release("echo '{}'");
    f.put(
        "prefix/opt/hexu/paseo-test/skills/paseo/SKILL.md",
        "new",
    );
    f.put(
        "prefix/opt/hexu/paseo-test/skills/hexu-advisor/SKILL.md",
        "new",
    );
    let old = f.put(".agents/skills/paseo/SKILL.md", "old");
    f.put(".agents/skills/hexu-advisor/SKILL.md", "old");
    std::os::unix::fs::symlink(f.path(".agents"), f.path(".claude")).unwrap();
    f.put(".cursor/skills/hexu-ui-plugin/SKILL.md", "new");
    f.put(".cursor/skills/paseo-tidy/SKILL.md", "old");
    let sum = format!("{:x}", Sha256::digest("new"));
    fs::write(
        r.join("hexu-ui-skills.sha256"),
        format!(
            "{sum}  hexu-ui-plugin/SKILL.md\n\
             {sum}  hexu-ui-plugin/scripts/preview.ts\n\
             {sum}  hexu-tidy/SKILL.md\n"
        ),
    )
    .unwrap();
    let count = || {
        f.data(&["doctor"])["issues"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s.as_str().unwrap().starts_with("Outdated local skill:"))
            .count()
    };
    assert_eq!(count(), 4);
    fs::write(r.join(".hexu-ui-tag"), "hexu-ui-v2").unwrap();
    assert_eq!(count(), 2);
    assert_eq!(read(old), "old");
}

#[cfg(target_os = "linux")]
#[test]
fn ordinary_errors_do_not_write_crash_reports() {
    let f = Fixture::new();
    assert!(f.run(&["--version"]).status.success());
    f.fails(&["unknown"], 2, "usage");
    for args in [["--version"], ["--help"], ["schema"]] {
        let out = f
            .cmd(&args)
            .stdout(
                fs::OpenOptions::new()
                    .write(true)
                    .open("/dev/full")
                    .unwrap(),
            )
            .output()
            .unwrap();
        let e = command_error(out, 9);
        assert_eq!(e["kind"], "io");
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let out = f.cmd(&args).stdout(writer).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    assert!(!f.path(".hexu/ui/crashes").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn no_cli_memory_cap_keeps_the_inherited_process_limit() {
    use std::os::unix::process::CommandExt;

    let f = Fixture::new();
    f.release(
        r#"if [ "$2" = start ]; then ulimit -d > "$HOME/inherited-limit"; fi
echo '{"pid":null}'"#,
    );
    let config = json!({"daemon": {"listen": f.path("test-daemon.sock")}}).to_string();
    f.put("test home/config.json", &config);
    f.data(&["config", "set", "sandbox", "ulimit"]);
    f.data(&["config", "set", "memory", "none"]);
    f.data(&["config", "set", "cpu", "none"]);

    let mut cli = f.cmd(&["start"]);
    let limit = libc::rlimit {
        rlim_cur: 1024 * 1024 * 1024,
        rlim_max: 1024 * 1024 * 1024,
    };
    // Only lower the limit in the child so other tests keep their environment.
    unsafe {
        cli.pre_exec(move || {
            if libc::setrlimit(libc::RLIMIT_DATA, &limit) == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }

    data(cli.output().unwrap());
    assert_eq!(read(f.path("inherited-limit")).trim(), "1048576");
}

#[cfg(unix)]
#[test]
fn hexu_and_paseo_share_one_home() {
    let f = Fixture::new();
    f.release(r#"echo "$*" >> "$HOME/calls"; echo '{"pid":null}'"#);
    f.exe("prefix/bin/systemctl", "echo disabled");
    let plain = |argv: &[&str]| f.cmd(argv).env_remove("PASEO_HOME").output().unwrap();
    let home = |j: Value| PathBuf::from(j["home"].as_str().unwrap());
    let own = f.path(".hexu/server/paseo");
    let root = f.0.path().canonicalize().unwrap();

    // Reading creates nothing, and another home needs no link.
    assert_eq!(home(data(plain(&["status"]))), own);
    let local_socket = json!({"daemon": {"listen": f.path("test-daemon.sock")}}).to_string();
    f.put("test home/config.json", &local_socket);
    f.data(&["start"]);
    f.put("other/config.json", &local_socket);
    data(plain(&["start", "--home", "other"]));
    assert!(!f.path(".hexu/server").exists() && !f.path(".paseo").exists());

    // Sessions of upstream Paseo are there after the link, and its home stays one folder.
    let db = f.put(".paseo/paseo.db", "sessions");
    f.put(".paseo/config.json", &local_socket);
    assert_eq!(home(data(plain(&["status"]))), f.path(".paseo"), "not linked yet");
    data(plain(&["start"]));
    assert_eq!(fs::read_link(&own).unwrap(), f.path(".paseo"));
    assert_eq!(read(own.join("paseo.db")), "sessions");
    assert!(read(f.path("calls")).ends_with(&format!(
        "daemon start --home {} --json\n",
        own.display()
    )));
    fs::write(own.join("next"), "from hexu").unwrap();
    fs::rename(own.join("next"), own.join("paseo.db")).unwrap();
    assert_eq!(read(db), "from hexu");
    assert_eq!(home(data(plain(&["status"]))), own);

    // Other names of the shared home are shown as its own, as for an agent of upstream Paseo.
    assert_eq!(home(data(plain(&["status", "--home", "~/.paseo"]))), own);
    let inherited = f.cmd(&["status"]).env("PASEO_HOME", f.path(".paseo")).output().unwrap();
    assert_eq!(home(data(inherited)), own);

    // `HEXU_HOME` goes before PASEO_HOME, and shares the home that PASEO_HOME names.
    let both = |argv: &[&str]| {
        f.cmd(argv).env("HEXU_HOME", f.path("state of hexu")).output().unwrap()
    };
    data(both(&["start"]));
    assert_eq!(home(data(both(&["status"]))), f.path("state of hexu/server/paseo"));
    assert_eq!(
        fs::read_link(f.path("state of hexu/server/paseo")).unwrap(),
        f.path("test home")
    );
    assert!(f.data(&["status"])["home"].as_str().unwrap().ends_with("test home"));

    // The link decides, below `--home` and PASEO_HOME.
    fs::create_dir(f.path("elsewhere")).unwrap();
    fs::remove_file(&own).unwrap();
    std::os::unix::fs::symlink(f.path("elsewhere"), &own).unwrap();
    assert_eq!(home(data(plain(&["status"]))), own);
    let split = data(plain(&["migrate"]));
    assert!(split["findings"].as_array().unwrap().iter().any(|f| f["id"] == "home.split"));

    // A missing drive does not start an empty home.
    fs::remove_dir(f.path("elsewhere")).unwrap();
    let calls = read(f.path("calls"));
    for argv in [&["start"][..], &["restart"], &["service", "install"], &["migrate", "--fix"]] {
        let e = command_error(plain(argv), 3);
        assert_eq!(e["kind"], "not_found", "{argv:?}");
        assert!(e["message"].as_str().unwrap().contains("elsewhere"));
    }
    assert_eq!(read(f.path("calls")), calls);
    assert!(!root.join("elsewhere").exists());
}

#[cfg(unix)]
#[test]
fn a_fresh_home_is_ready_for_paseo() {
    let f = Fixture::new();
    f.release("echo '{\"pid\":null}'");
    f.bundled();
    let done = f.cmd(&["plugins", "sync"]).env_remove("PASEO_HOME").output().unwrap();
    assert_eq!(data(done)["seeded"], json!(["demo"]));
    let (own, paseo) = (f.path(".hexu/server/paseo"), f.path(".paseo"));
    assert!(own.symlink_metadata().unwrap().is_dir());
    assert_eq!(fs::read_link(&paseo).unwrap(), own);
    let config: Value = serde_json::from_str(&read(paseo.join("config.json"))).unwrap();
    assert_eq!(config["plugins"]["demo"]["path"], json!(own.join("plugins/demo")));
    assert!(paseo.join("plugins/demo/paseo-plugin.json").exists());
    assert!(f.path(".hexu/config.json").symlink_metadata().is_err(), "that is for settings of hexu");
}

#[cfg(unix)]
#[test]
fn plugins_of_the_shared_home_have_the_path_of_hexu() {
    let f = Fixture::new();
    f.release("echo '{\"pid\":null}'");
    f.bundled();
    let plain = |argv: &[&str]| data(f.cmd(argv).env_remove("PASEO_HOME").output().unwrap());
    plain(&["plugins", "sync"]);
    // As upstream Paseo and hexu-ui write them.
    let (own, paseo) = (f.path(".hexu/server/paseo"), f.path(".paseo"));
    let manager = paseo.join("plugins/.hexu-ui/manager");
    let config = json!({"plugins": {
        "demo": {"source": "directory", "path": paseo.join("plugins/demo"), "enabled": false},
        "user": {"source": "directory", "path": paseo.join("plugins/user"), "enabled": true},
        "other": {"source": "directory", "path": "/srv/plugins/other", "enabled": true},
        "manager": {"source": "directory", "path": manager, "enabled": true},
    }});
    f.put(".paseo/config.json", &config.to_string());
    let shown = plain(&["plugin", "list"]);
    for plugin in shown["plugins"].as_array().unwrap() {
        let path = plugin["path"].as_str().unwrap();
        assert!(!path.contains("/.paseo/"), "{path}");
    }
    let done = plain(&["plugins", "sync"]);
    assert_eq!(done["unchanged"], json!(["demo"]), "{done}");
    assert_eq!(done["skipped_user"], json!([]), "{done}");

    let saved: Value = serde_json::from_str(&read(paseo.join("config.json"))).unwrap();
    for name in ["demo", "user"] {
        assert_eq!(saved["plugins"][name]["path"], json!(own.join("plugins").join(name)));
    }
    assert_eq!(saved["plugins"]["demo"]["enabled"], false);
    assert_eq!(saved["plugins"]["other"]["path"], "/srv/plugins/other");
    assert_eq!(saved["plugins"]["manager"]["path"], json!(manager), "hexu-ui compares it");
    assert!(saved.get("pluginsEnabled").is_none());
}

#[cfg(unix)]
#[test]
fn migration_moves_the_home_only_when_asked_and_stopped() {
    let f = Fixture::new();
    f.release(r#"cat "$HOME/status""#);
    f.exe("prefix/bin/systemctl", "echo disabled");
    f.put("status", r#"{"pid":null}"#);
    f.put(".paseo/paseo.db", "sessions");
    let plain = |argv: &[&str]| data(f.cmd(argv).env_remove("PASEO_HOME").output().unwrap());
    let (own, paseo) = (f.path(".hexu/server/paseo"), f.path(".paseo"));
    let planned = |j: &Value| j["actions"].as_array().unwrap().iter().any(|a| a["id"] == "home.move");

    assert!(planned(&plain(&["migrate", "--move-home", "--dry-run"])));
    assert!(own.symlink_metadata().is_err());
    assert!(!planned(&plain(&["migrate", "--fix"])));
    assert_eq!(fs::read_link(&own).unwrap(), paseo);

    f.put("status", &json!({"pid": std::process::id(), "listen": "127.0.0.1:9"}).to_string());
    assert!(!planned(&plain(&["migrate", "--move-home", "--dry-run"])), "a daemon runs");
    f.put("status", r#"{"pid":null}"#);

    plain(&["migrate", "--move-home", "--fix"]);
    assert!(own.symlink_metadata().unwrap().is_dir());
    assert_eq!(fs::read_link(&paseo).unwrap(), own);
    assert_eq!(read(paseo.join("paseo.db")), "sessions");
    assert!(!planned(&plain(&["migrate", "--move-home", "--fix"])));
    f.fails(&["migrate", "--move-home"], 2, "usage");
}

#[cfg(target_os = "linux")]
#[test]
fn migration_names_the_command_and_home_as_hexu_does_in_its_unit() {
    let f = Fixture::new();
    f.release("echo '{\"pid\":null}'");
    f.exe(
        "prefix/bin/systemctl",
        r#"case "$2" in is-active) echo inactive;; is-enabled) echo enabled;; esac"#,
    );
    f.put(".paseo/paseo.db", "sessions");
    // An installation from before `hexu-server` was the name of the command.
    let exe = f.path("prefix/bin/hexud");
    let program = f.path("prefix/opt/hexu/current/hexu-server");
    std::os::unix::fs::symlink(&program, &exe).unwrap();
    let unit = f.put(
        "cfg/systemd/user/hexu.service",
        &format!(
            "# Created by hexu\n[Service]\nKillMode=process\nExecStart={0} daemon run --home %h/.paseo\nExecReload={0} daemon restart --home %h/.paseo\n",
            exe.display()
        ),
    );
    let old = read(&unit);
    let plain = |argv: &[&str]| data(f.cmd(argv).env_remove("PASEO_HOME").output().unwrap());
    let seen = plain(&["migrate"]);
    assert!(seen["findings"].as_array().unwrap().iter().any(|f| f["id"] == "service.stale_systemd_user"));
    assert_eq!(read(&unit), old);
    assert_eq!(plain(&["status"])["link"], json!(exe));
    plain(&["migrate", "--fix"]);
    let link = f.path("prefix/bin/hexu-server");
    assert_eq!(
        read(&unit),
        old.replace("%h/.paseo", "%h/.hexu/server/paseo")
            .replace(exe.to_str().unwrap(), link.to_str().unwrap())
    );
    assert_eq!(fs::read_link(&link).unwrap(), program);
    assert_eq!(fs::read_link(&exe).unwrap(), program, "scripts may still use it");
    assert_eq!(plain(&["status"])["link"], json!(link));
    assert_eq!(plain(&["migrate", "--fix"])["changed"], false);
}

#[cfg(target_os = "linux")]
#[test]
fn migration_moves_turbopaseo_to_hexu() {
    let f = Fixture::new();
    f.release("echo '{\"pid\":null}'");
    f.exe(
        "prefix/bin/systemctl",
        r#"echo "$*" >> "$HOME/calls"
        case "$2" in
            is-active) echo active;;
            is-enabled) test "$3" = paseo.service && echo enabled || echo disabled;;
        esac"#,
    );
    let plain = |argv: &[&str]| data(f.cmd(argv).env_remove("PASEO_HOME").output().unwrap());
    // An installation as `tp` left it, which also ran upstream Paseo's home.
    let old = f.exe("prefix/opt/turbopaseo/paseo-0.23.2/paseo-tp", "exit 0");
    for (name, target) in [
        ("prefix/opt/turbopaseo/current", "paseo-0.23.2".into()),
        ("prefix/bin/paseo-tp", f.path("prefix/opt/turbopaseo/current/paseo-tp")),
        ("prefix/bin/paseo", f.path("prefix/opt/turbopaseo/current/paseo-tp")),
        ("prefix/bin/tpui", f.path("prefix/opt/turbopaseo/current/tpui")),
    ] {
        std::os::unix::fs::symlink(target, f.path(name)).unwrap();
    }
    f.exe("prefix/bin/tp", "exit 0");
    f.put(
        "prefix/share/applications/turbopaseo.desktop",
        "[Desktop Entry]\nX-Turbopaseo-Managed=true\n",
    );
    f.put("cfg/turbopaseo/config.json", r#"{"memory":"2G"}"#);
    let unit = f.put(
        "cfg/systemd/user/paseo.service",
        "# Created by tp migrate --install-service\n[Unit]\nDescription=Paseo Daemon\n\n[Service]\nKillMode=process\nExecStart=%h/.local/bin/paseo-tp daemon run --home %h/.paseo\nExecReload=%h/.local/bin/paseo-tp daemon restart --home %h/.paseo\n",
    );
    f.put(
        "cfg/systemd/user/paseo.service.d/limits.conf",
        "[Service]\nMemoryMax=8G\n",
    );
    f.put(".paseo/paseo.db", "sessions");
    f.put(
        ".paseo/config.json",
        &json!({"plugins": {
            "demo": {"source": "directory", "path": f.path(".paseo/plugins/demo"), "enabled": true},
            "paseo-manager": {"source": "directory", "path": f.path(".paseo/plugins/.tpui/paseo-manager"), "enabled": true},
        }})
        .to_string(),
    );
    f.put(".paseo/plugins/demo/.turbopaseo-bundled", r#"{"version":1,"id":"demo"}"#);
    f.put(".paseo/plugins/.turbopaseo-seeded.json", r#"{"version":1,"seeded":["demo"]}"#);
    f.put(
        ".paseo/plugins/.tpui/paseo-manager/.turbopaseo-bundled",
        r#"{"owner":"tpui","id":"paseo-manager","version":1}"#,
    );

    let done = plain(&["migrate", "--fix"]);
    assert_eq!(done["skipped"], json!([]));
    assert_eq!(plain(&["config", "get", "memory"])["value"], "2G");
    assert_eq!(read(f.path(".paseo/paseo.db")), "sessions");
    assert_eq!(fs::read_link(f.path(".hexu/server/paseo")).unwrap(), f.path(".paseo"));

    // The service runs hexu-server with the limits of before, and starts on login in place of the old one.
    let own = read(f.path("cfg/systemd/user/hexu.service"));
    assert!(own.contains("bin/hexu-server daemon run --home %h/.hexu/server/paseo"), "{own}");
    assert!(own.contains("bin/hexu-server daemon restart --home %h/.hexu/server/paseo"), "{own}");
    assert!(!own.contains("paseo-tp"), "{own}");
    assert!(own.contains("Description=hexu daemon\n") && !own.contains("Paseo Daemon"), "{own}");
    assert_eq!(
        read(f.path("cfg/systemd/user/hexu.service.d/limits.conf")),
        "[Service]\nMemoryMax=8G\n"
    );
    assert!(!unit.exists() && !f.path("cfg/systemd/user/paseo.service.d").exists());
    assert!(f.path("cfg/systemd/user/paseo.service.pre-hexu-migrate.bak").exists());
    let calls = read(f.path("calls"));
    assert!(calls.contains("--user disable paseo.service\n--user enable hexu.service\n"));
    assert!(!calls.contains("--user start") && !calls.contains("--user stop"));
    assert!(
        done["manual_steps"]
            .as_array()
            .unwrap()
            .contains(&json!("systemctl --user start hexu.service"))
    );

    let plugins = f.path(".paseo/plugins");
    assert!(plugins.join("demo/.hexu-bundled").exists());
    assert!(plugins.join(".hexu-seeded.json").exists());
    let config: Value = serde_json::from_str(&read(f.path(".paseo/config.json"))).unwrap();
    let manager = plugins.join(".hexu-ui/paseo-manager");
    assert_eq!(config["plugins"]["paseo-manager"]["path"], json!(manager));
    let marker: Value = serde_json::from_str(&read(manager.join(".hexu-bundled"))).unwrap();
    assert_eq!(marker["owner"], "hexu-ui");

    assert!(!old.exists());
    for name in ["tp", "paseo-tp", "tpui"] {
        assert!(f.path("prefix/bin").join(name).symlink_metadata().is_err(), "{name}");
    }
    assert!(f.path("prefix/bin/tp.pre-hexu-migrate.bak").exists());
    assert!(!f.path("prefix/share/applications/turbopaseo.desktop").exists());
    assert_eq!(
        fs::read_link(f.path("prefix/bin/paseo")).unwrap(),
        f.path("prefix/opt/hexu/current/hexu-server")
    );
    let again = plain(&["migrate", "--fix"]);
    assert_eq!(again["changed"], false, "{}", again["applied"]);
}

fn skill_status(result: &Value, name: &str) -> Option<Value> {
    result["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .cloned()
}

#[test]
fn skills_list_reports_empty_installations_and_offline_bundles() {
    let f = Fixture::new();
    let result = f.data(&["skills", "list", "--json"]);
    let items = result["skills"].as_array().unwrap();
    assert!(items.len() >= 5);
    assert!(items.iter().all(|row| row["status"] == "available"));
    let row = skill_status(&result, "hexu-ui-plugin").unwrap();
    assert_eq!(row["source"], "bundled");
    assert!(row["path"].as_str().unwrap().ends_with("hexu-ui-plugin"));
    assert!(!f.path(".agents").exists());
    assert!(!f.path(".hexu").exists());

    let out = f.run(&["skills", "list", "--output", "text"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("hexu-ui-plugin"));
    assert!(text.contains("available"));
}

#[test]
fn skills_install_single_and_all_from_binary() {
    let f = Fixture::new();
    let args = ["skills", "install", "hexu-ui-plugin", "--json"];
    let skill = f.path(".agents/skills/hexu-ui-plugin");
    let descriptor = skill.join("SKILL.md");
    let script = skill.join("scripts/preview.ts");
    assert_eq!(f.data(&args)["installed"].as_array().unwrap().len(), 1);
    assert_eq!(
        read(&descriptor),
        include_str!("../ui-skills/hexu-ui-plugin/SKILL.md")
    );
    assert_eq!(
        read(&script),
        include_str!("../ui-skills/hexu-ui-plugin/scripts/preview.ts")
    );
    let manifest = skill.join(".hexu-managed-files.json");
    let before = fs::metadata(&manifest).unwrap().modified().unwrap();
    assert_eq!(f.data(&args)["unchanged"].as_array().unwrap().len(), 1);
    assert_eq!(fs::metadata(manifest).unwrap().modified().unwrap(), before);
    let result = f.data(&["skills", "list"]);
    assert_eq!(
        skill_status(&result, "hexu-ui-plugin").unwrap()["status"],
        "installed"
    );

    fs::write(&descriptor, "my edits").unwrap();
    assert_eq!(f.data(&args)["skipped_user"].as_array().unwrap().len(), 1);
    assert_eq!(read(&descriptor), "my edits");
    let result = f.data(&["skills", "install", "hexu-ui-plugin", "--force"]);
    assert_eq!(result["installed"].as_array().unwrap().len(), 1);
    assert!(read(descriptor).starts_with("---"));

    let result = f.data(&["skills", "install", "--all"]);
    assert!(result["installed"].as_array().unwrap().len() >= 4);
    assert_eq!(result["unchanged"].as_array().unwrap().len(), 1);
    let result = f.data(&["skills", "list"]);
    assert!(
        result["skills"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "installed")
    );
    f.fails(
        &["skills", "install", "hexu-ui-plugin", "--all"],
        2,
        "usage",
    );
    f.fails(&["skills", "install"], 2, "usage");
}

#[test]
fn skills_local_source_and_custom_root_persist_for_update_and_remove() {
    let f = Fixture::new();
    let doc = "---\nname: 'sample-skill'\ndescription: A sample skill\n---\n";
    let source = f.put("source/nested/folder/SKILL.md", doc);
    f.put("source/nested/folder/scripts/run", "version 1");
    f.put("source/second/SKILL.md", "# No frontmatter");
    let result = f.data(&[
        "skills", "install", "--all", "--from", "source", "--dir", "custom",
    ]);
    assert_eq!(result["installed"].as_array().unwrap().len(), 2);
    assert_eq!(read(f.path("custom/sample-skill/SKILL.md")), doc);
    assert_eq!(read(f.path("custom/sample-skill/scripts/run")), "version 1");
    let existing = f.data(&["skills", "list"]);
    assert_eq!(
        skill_status(&existing, "sample-skill").unwrap()["source"],
        "local"
    );
    fs::write(&source, format!("{doc}v2")).unwrap();
    fs::remove_file(f.path("source/nested/folder/scripts/run")).unwrap();
    let rows = f.data(&["skills", "list"]);
    assert_eq!(
        skill_status(&rows, "sample-skill").unwrap()["status"],
        "update-available"
    );

    let check = f.data(&["skills", "update", "--check", "--all"]);
    assert_eq!(check["update_available"].as_array().unwrap().len(), 1);
    assert_eq!(check["unchanged"].as_array().unwrap().len(), 1);
    assert_eq!(read(f.path("custom/sample-skill/SKILL.md")), doc);
    let result = f.data(&["skills", "update", "sample-skill"]);
    assert_eq!(result["updated"].as_array().unwrap().len(), 1);
    assert!(!f.path("custom/sample-skill/scripts/run").exists());
    assert_eq!(
        read(f.path("custom/sample-skill/SKILL.md")),
        format!("{doc}v2")
    );
    let result = f.data(&["skills", "remove", "sample-skill"]);
    assert_eq!(result["removed"].as_array().unwrap().len(), 1);
    assert!(!f.path("custom/sample-skill").exists());
    assert!(source.exists());
}

#[test]
fn skills_update_check_and_force_guard_user_changes() {
    let f = Fixture::new();
    let original = f.put("source/example/SKILL.md", "# Upstream v1");
    f.data(&["skills", "install", "example", "--from", "source"]);
    let path = f.path(".agents/skills/example/SKILL.md");
    let marker = f.path(".agents/skills/example/.hexu-managed-files.json");
    let original_marker = read(&marker);
    fs::write(&original, "# Upstream v2").unwrap();
    let check = f.data(&["skills", "update", "example", "--check"]);
    assert_eq!(check["update_available"].as_array().unwrap().len(), 1);
    assert_eq!(read(&path), "# Upstream v1");
    assert_eq!(read(&marker), original_marker);

    fs::write(&path, "# My change").unwrap();
    f.put(".agents/skills/example/user-note", "keep this");
    assert_eq!(
        skill_status(&f.data(&["skills", "list"]), "example").unwrap()["status"],
        "modified"
    );
    for args in [
        ["skills", "update", "--all"],
        ["skills", "update", "--check"],
    ] {
        let result = f.data(&args);
        assert_eq!(result["skipped_user"].as_array().unwrap().len(), 1);
        assert_eq!(read(&path), "# My change");
        assert_eq!(read(&marker), original_marker);
    }
    let check = f.data(&["skills", "update", "example", "--check", "--force"]);
    assert_eq!(check["update_available"].as_array().unwrap().len(), 1);
    assert_eq!(read(&path), "# My change");
    let result = f.data(&["skills", "update", "example", "--force"]);
    assert_eq!(result["updated"].as_array().unwrap().len(), 1);
    assert_eq!(read(path), "# Upstream v2");
    assert!(!f.path(".agents/skills/example/user-note").exists());
    assert_ne!(read(marker), original_marker);
}

#[test]
fn skills_remove_requires_force_for_unmanaged_changes() {
    let f = Fixture::new();
    f.data(&["skills", "install", "hexu-ui-tabbar"]);
    let extra = f.put(".agents/skills/hexu-ui-tabbar/notes.txt", "my notes");
    f.fails(
        &["skills", "remove", "hexu-ui-tabbar", "--json"],
        4,
        "conflict",
    );
    assert_eq!(read(&extra), "my notes");
    let result = f.data(&["skills", "remove", "hexu-ui-tabbar", "--force"]);
    assert_eq!(result["removed"].as_array().unwrap().len(), 1);
    assert!(!extra.exists());
    let unknown = f.put(".agents/skills/third-party/SKILL.md", "unmanaged");
    f.fails(
        &["skills", "remove", "third-party", "--force"],
        3,
        "not_found",
    );
    assert_eq!(read(unknown), "unmanaged");
}

#[test]
fn skills_reject_traversal_in_names_sources_and_destinations() {
    let f = Fixture::new();
    f.fails(&["skills", "install", "../escape"], 2, "usage");
    f.fails(&["skills", "remove", "../escape", "--force"], 2, "usage");
    f.fails(
        &[
            "skills",
            "install",
            "hexu-ui-tabbar",
            "--dir",
            "elsewhere/../outside",
        ],
        2,
        "usage",
    );
    f.put("source/folder/SKILL.md", "---\nname: ../../escape\n---\n");
    f.fails(
        &["skills", "install", "--all", "--from", "source"],
        2,
        "usage",
    );
    assert!(!f.path("outside").exists());
    assert!(!f.path(".agents").exists());
}

#[cfg(unix)]
#[test]
fn skills_reject_symlinked_roots_descriptors_and_destinations() {
    use std::os::unix::fs::symlink;

    let f = Fixture::new();
    let outside = f.put("outside/SKILL.md", "outside");
    symlink(f.path("outside"), f.path("linked-root")).unwrap();
    f.fails(
        &[
            "skills",
            "install",
            "hexu-ui-tabbar",
            "--dir",
            "linked-root/sub",
            "--force",
        ],
        9,
        "io",
    );
    f.fails(
        &["skills", "install", "--all", "--from", "linked-root"],
        9,
        "io",
    );
    fs::create_dir_all(f.path("src/folder")).unwrap();
    symlink(&outside, f.path("src/folder/SKILL.md")).unwrap();
    f.fails(&["skills", "install", "--all", "--from", "src"], 9, "io");
    fs::create_dir_all(f.path(".agents/skills")).unwrap();
    symlink(f.path("outside"), f.path(".agents/skills/hexu-ui-tabbar")).unwrap();
    f.fails(&["skills", "install", "hexu-ui-tabbar", "--force"], 9, "io");
    f.fails(&["skills", "remove", "hexu-ui-tabbar", "--force"], 9, "io");
    assert_eq!(read(outside), "outside");
    assert!(!f.path("outside/sub").exists());
}

#[cfg(unix)]
#[test]
fn skills_update_uses_active_release_and_legacy_hashes() {
    use sha2::{Digest, Sha256};

    let f = Fixture::new();
    f.release("echo '{}'");
    f.put("prefix/opt/hexu/paseo-test/skills/paseo/SKILL.md", "latest");
    let descriptor = f.put(".claude/skills/paseo/SKILL.md", "previous");
    f.put(
        ".claude/skills/paseo/.paseo-managed-files.json",
        &json!({
            "version": 1,
            "files": {"SKILL.md": format!("{:x}", Sha256::digest("previous"))}
        })
        .to_string(),
    );
    let row = skill_status(&f.data(&["skills", "list"]), "paseo").unwrap();
    assert_eq!(row["status"], "update-available");
    assert_eq!(row["source"], "bundled");
    assert_eq!(
        f.data(&["skills", "update", "paseo"])["updated"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(read(descriptor), "latest");
    assert!(f.path(".claude/skills/paseo/.hexu-managed-files.json").is_file());
    assert!(!f.path(".claude/skills/paseo/.paseo-managed-files.json").exists());
}

#[test]
fn skills_hexu_embedded_catalog_install_update_and_remove() {
    let f = Fixture::new();
    let listed = f.data(&["skills", "list", "--json"]);
    for name in [
        "hexu",
        "hexu-advisor",
        "hexu-committee",
        "hexu-handoff",
        "hexu-help",
        "hexu-plugin",
        "hexu-tidy",
        "hexu-ui",
    ] {
        let row = skill_status(&listed, name)
            .unwrap_or_else(|| panic!("expected bundled skill {name}"));
        assert_eq!(row["status"], "available");
        assert_eq!(row["source"], "bundled");
    }

    assert_eq!(
        f.data(&["skills", "install", "hexu-ui", "--json"])["installed"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        read(f.path(".agents/skills/hexu-ui/SKILL.md")),
        include_str!("../ui-skills/hexu-ui/SKILL.md")
    );
    assert!(f.path(".agents/skills/hexu-ui/.hexu-managed-files.json").is_file());

    assert_eq!(
        f.data(&["skills", "install", "hexu", "--json"])["installed"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        read(f.path(".agents/skills/hexu/SKILL.md")),
        include_str!("../skills/hexu/SKILL.md")
    );
    assert!(f.path(".agents/skills/hexu/.hexu-managed-files.json").is_file());

    assert_eq!(
        f.data(&["skills", "install", "hexu-tidy", "--json"])["installed"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        read(f.path(".agents/skills/hexu-tidy/SKILL.md")),
        include_str!("../ui-skills/hexu-tidy/SKILL.md")
    );
    assert_eq!(
        read(f.path(".agents/skills/hexu-tidy/scripts/tidy.ts")),
        include_str!("../ui-skills/hexu-tidy/scripts/tidy.ts")
    );

    assert_eq!(
        f.data(&["skills", "remove", "hexu", "--json"])["removed"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!f.path(".agents/skills/hexu").exists());
}

#[test]
fn skills_paseo_legacy_manifests_and_paseo_tidy_remain_compatible() {
    use sha2::{Digest, Sha256};

    let f = Fixture::new();
    let legacy_tidy_body = "---\nname: paseo-tidy\n---\nold tidy";
    f.put(".claude/skills/paseo-tidy/SKILL.md", legacy_tidy_body);
    f.put(
        ".claude/skills/paseo-tidy/.paseo-managed-files.json",
        &json!({
            "version": 1,
            "files": {"SKILL.md": format!("{:x}", Sha256::digest(legacy_tidy_body))}
        })
        .to_string(),
    );

    let legacy_paseo_body = "---\nname: paseo-legacy-compat\n---\nclean";
    f.put(".agents/skills/paseo-legacy-compat/SKILL.md", legacy_paseo_body);
    f.put(
        ".agents/skills/paseo-legacy-compat/.paseo-managed-files.json",
        &json!({
            "version": 1,
            "files": {"SKILL.md": format!("{:x}", Sha256::digest(legacy_paseo_body))}
        })
        .to_string(),
    );

    let edited_body = "---\nname: paseo-edited\n---\nlocally modified";
    f.put(".agents/skills/paseo-edited/SKILL.md", edited_body);
    f.put(
        ".agents/skills/paseo-edited/.paseo-managed-files.json",
        &json!({
            "version": 1,
            "files": {"SKILL.md": format!("{:x}", Sha256::digest("original"))}
        })
        .to_string(),
    );

    let listed = f.data(&["skills", "list", "--json"]);
    assert_eq!(
        skill_status(&listed, "paseo-tidy").unwrap()["status"],
        "update-available"
    );
    assert_eq!(
        skill_status(&listed, "paseo-legacy-compat").unwrap()["status"],
        "installed"
    );
    assert_eq!(
        skill_status(&listed, "paseo-edited").unwrap()["status"],
        "modified"
    );

    let updated = f.data(&["skills", "update", "--all", "--json"]);
    assert_eq!(updated["updated"].as_array().unwrap().len(), 1);
    assert_eq!(updated["unchanged"].as_array().unwrap().len(), 1);
    assert_eq!(updated["skipped_user"].as_array().unwrap().len(), 1);
    assert_eq!(
        read(f.path(".claude/skills/paseo-tidy/SKILL.md")),
        include_str!("../ui-skills/hexu-tidy/SKILL.md")
    );
    assert!(f.path(".claude/skills/paseo-tidy/scripts/tidy.ts").is_file());
    assert!(f.path(".claude/skills/paseo-tidy/.hexu-managed-files.json").is_file());
    assert!(!f.path(".claude/skills/paseo-tidy/.paseo-managed-files.json").exists());
    assert_eq!(
        read(f.path(".agents/skills/paseo-edited/SKILL.md")),
        edited_body
    );

    assert_eq!(
        f.data(&["skills", "remove", "paseo-legacy-compat", "--json"])["removed"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!f.path(".agents/skills/paseo-legacy-compat").exists());

    f.fails(&["skills", "remove", "paseo-edited", "--json"], 4, "conflict");
    assert_eq!(
        f.data(&["skills", "remove", "paseo-edited", "--force", "--json"])["removed"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!f.path(".agents/skills/paseo-edited").exists());

    assert_eq!(
        f.data(&["skills", "remove", "paseo-tidy", "--json"])["removed"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!f.path(".claude/skills/paseo-tidy").exists());
}

#[cfg(unix)]
#[test]
fn skills_install_and_update_from_git_repository() {
    let f = Fixture::new();
    let descriptor = f.put(
        "repo/skills/folder/SKILL.md",
        "---\nname: git-skill\n---\nfirst",
    );
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(f.path("repo"))
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
    };
    git(&["init", "--quiet"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "Initial skill"]);
    let url = format!("file://{}", f.path("repo").display());
    let result = f.data(&["skills", "install", "git-skill", "--from", &url]);
    assert_eq!(result["installed"].as_array().unwrap().len(), 1);
    assert_eq!(
        skill_status(&f.data(&["skills", "list"]), "git-skill").unwrap()["source"],
        "git"
    );
    fs::write(descriptor, "---\nname: git-skill\n---\nsecond").unwrap();
    git(&["commit", "-qam", "Update skill"]);
    let result = f.data(&["skills", "update", "git-skill", "--check"]);
    assert_eq!(result["update_available"].as_array().unwrap().len(), 1);
    let result = f.data(&["skills", "update", "git-skill"]);
    assert_eq!(result["updated"].as_array().unwrap().len(), 1);
    assert!(read(f.path(".agents/skills/git-skill/SKILL.md")).ends_with("second"));
}

#[path = "cli/repositories.rs"]
mod repositories;

#[cfg(target_os = "linux")]
#[test]
fn shadows_are_private_validated_arrays() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    f.put(".agents/skills/host", "host");
    f.put("other dir/test", "test");
    f.put("test home/test", "test");
    f.put("run/test", "test");
    f.put("run/paseo/socket", "test");
    f.put(".cache/test", "test");
    f.data(&["config", "set", "cache-mount", "tmpfs"]);
    let rules = json!([
        {"target":"~/.agents/skills","readOnly":true},
        {"target":"~/.agents/skills","workspaceId":"wks_a","source":"~/other dir"},
        {"target":"~/missing","enabled":false}
    ]);
    let set = |s: &str| f.data(&["config", "set", "directory-shadows", s]);
    assert_eq!(set(&rules.to_string())["changed"], true);
    assert_eq!(set(&rules.to_string())["changed"], false);
    let config = f.path(".hexu/config.json");
    assert_eq!(
        fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        serde_json::from_str::<Value>(&read(&config)).unwrap()["directory-shadows"],
        rules
    );
    for invalid in [
        json!([{"target":"~/test home"}]),
        json!([{"target":"~/run"}]),
        json!([{"target":"~/run/paseo"}]),
        json!([{"target":"~/.cache"}]),
        json!([{"target":"~/.agents","source":"/etc"}]),
        json!([{"target":"~/.agents","source":"~/missing"}]),
        json!([{"target":"~/.agents","workspaceId":""}]),
        json!([{"target":"~/.agents","readOnly":"yes"}]),
        json!([{"target":"~/.agents","typo":true}]),
        json!([{"target":"~/.agents"},{"target":"~/.agents/skills"}]),
        json!([{"target":"~/.agents"},{"target":"~/.agents"}]),
    ] {
        f.fails(
            &["config", "set", "directory-shadows", &invalid.to_string()],
            2,
            "usage",
        );
    }
    assert_eq!(
        f.data(&["config", "get", "directory-shadows"])["value"],
        rules.to_string()
    );
    assert_eq!(
        f.data(&["config", "unset", "directory-shadows"])["value"],
        "[]"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn bubblewrap_shadows_on_fake_daemon_start() {
    let f = Fixture::new();
    if !Command::new("bwrap")
        .args(["--dev-bind", "/", "/", "--", "/bin/true"])
        .status()
        .is_ok_and(|s| s.success())
    {
        return;
    }
    f.put(
        "test home/config.json",
        &json!({"daemon": {"listen": f.path("test-daemon.sock")}}).to_string(),
    );
    f.release(
        r#"
case "$2" in
status) echo '{}';;
start)
    set -eu
    test ! -e "$HOME/.agents/skills/host"
    test ! -w "$HOME/.agents"
    test -f "$HOME/custom dir/visible"
    test ! -w "$HOME/custom dir"
    test ! -f "$HOME/scratch/host"
    touch "$HOME/scratch/local" "$HOME/redirect/shared"
    echo "$PASEO_WORKSPACE_SHADOWS" > "$HOME/scoped"
    echo '{"pid":999999981,"listen":"127.0.0.1:20888"}';;
esac"#,
    );
    for file in [
        ".agents/skills/host",
        "custom dir/host",
        "source/visible",
        "scratch/host",
        "redirect/host",
        "offline/skills",
    ] {
        f.put(file, "ok");
    }
    f.data(&["config", "set", "sandbox", "none"]);
    let rules = json!([
        {"target":"~/.agents","readOnly":true},
        {"target":"~/custom dir","source":"~/source","readOnly":true},
        {"target":"~/scratch"},
        {"target":"~/redirect","source":"~/source"},
        {"target":"~/.agents","workspaceId":"wks_b","source":"~/offline"}
    ]);
    f.data(&["config", "set", "directory-shadows", &rules.to_string()]);
    fs::remove_dir_all(f.path("offline")).unwrap();
    f.data(&["start"]);
    assert!(f.path(".agents/skills/host").exists());
    assert!(!f.path("scratch/local").exists());
    assert!(f.path("source/shared").exists());
    let scoped: Value = serde_json::from_str(&read(f.path("scoped"))).unwrap();
    assert_eq!(scoped.as_array().unwrap().len(), 1);
    assert_eq!(scoped[0]["target"], json!(f.path(".agents")));
    assert_eq!(scoped[0]["workspaceId"], "wks_b");
}

#[test]
fn proxy_controls_preserve_daemon_config_and_keep_the_token_private() {
    let f = Fixture::new();
    assert_eq!(
        f.data(&["proxy", "status", "--json"]),
        json!({"enabled": false, "base_url": "http://127.0.0.1:17922/v1", "changed": false})
    );
    assert!(!f.path("test home/config.json").exists());

    let config = json!({
        "daemon": {"listen": "127.0.0.1:6001"},
        "proxy": {
            "port": 19090,
            "tokenEnv": "HEXU_TEST_PROXY_TOKEN",
            "fallbackChain": [{"provider": "work", "model": "fast"}]
        }
    });
    let file = f.put("test home/config.json", &format!("\u{feff}{config}"));
    let output = f
        .cmd(&["proxy", "enable", "--json"])
        .env("HEXU_TEST_PROXY_TOKEN", "private-token")
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&output.stdout).contains("private-token"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("private-token"));
    assert_eq!(
        data(output),
        json!({"enabled": true, "base_url": "http://127.0.0.1:19090/v1", "changed": true})
    );
    assert_eq!(f.data(&["proxy", "enable", "--json"])["changed"], false);
    assert_eq!(f.data(&["proxy", "disable", "--json"])["changed"], true);
    let mut expected = config;
    expected["proxy"]["enabled"] = json!(false);
    assert_eq!(
        serde_json::from_str::<Value>(&read(file)).unwrap(),
        expected
    );
}

#[test]
fn proxy_enable_creates_config_in_the_selected_home() {
    let f = Fixture::new();
    let selected = f.path("separate-home");
    assert_eq!(
        f.data(&[
            "proxy",
            "enable",
            "--home",
            selected.to_str().unwrap(),
            "--json"
        ])["enabled"],
        true
    );
    assert_eq!(
        serde_json::from_str::<Value>(&read(selected.join("config.json"))).unwrap(),
        json!({"proxy": {"enabled": true}})
    );
}

#[test]
fn proxy_controls_preserve_invalid_config_for_repair() {
    let f = Fixture::new();
    let file = f.put("test home/config.json", r#"{"proxy":{"port":0}}"#);
    let output = f.run(&["proxy", "enable"]);
    assert!(!output.status.success());
    assert_eq!(read(file), r#"{"proxy":{"port":0}}"#);
}

#[test]
fn validates_source_and_wasm_plugin_manifests() {
    let f = Fixture::new();
    let source = f.put(
        "source/paseo-plugin.json",
        r#"{
          "id":"source","name":"Source","version":"1.0.0",
          "icon":"icon.PNG","media":["./img.png","https://example.com/preview.png"],
          "requirements":{"paseo":">=0.23.0"},"build":[["cargo","build"]],
          "capabilities":["session.list"],"permissions":["workspace.read"],
          "settings":{"type":"object","properties":{"enabled":{"type":"boolean"}},"required":["enabled"]}
        }"#,
    );
    for name in [
        "source/index.server.ts",
        "source/index.client.tsx",
        "source/icon.PNG",
        "source/img.png",
    ] {
        f.put(name, "");
    }
    assert_eq!(
        f.data(&["plugins", "validate", source.to_str().unwrap(), "--json"]),
        json!({"valid":true,"checked":1,"diagnostics":[]})
    );

    f.put("compiled/paseo-plugin.json",
        r#"{"id":"compiled","name":"Compiled","version":"2","wasm":{"abi":1,"ui":"modules/ui.wasm","server":"modules/server.wasm"}}"#);
    f.put("compiled/modules/ui.wasm", "");
    f.put("compiled/modules/server.wasm", "");
    let output = f.run(&["plugins", "validate", "compiled", "-otext"]);
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("Checked 1 manifest")
    );
}

#[test]
fn validation_reports_precise_paths_and_keeps_checking() {
    let f = Fixture::new();
    f.put(
        "bad/paseo-plugin.json",
        r#"{
        "id":42,"name":" ","icon":"missing.png","media":["../outside.png","nested/../inside.png",5],
        "permissions":["not.a.permission",3],"capabilities":"session.list",
        "settings":{"properties":{"a/b~c":{"type":"typo","surplus":true}},"required":[4]},
        "requirements":{"app":true,"unexpected":0},"build":[["run",false]],
        "wasm":{"abi":2,"ui":"absent.wasm","server":"../outside.wasm","unexpected":0},
        "typo":true
    }"#,
    );
    let output = f.run(&["plugins", "validate", "bad", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["valid"], false);
    let diagnostics = report["diagnostics"].as_array().unwrap();
    for (severity, paths) in [
        (
            "error",
            &[
                "/id",
                "/name",
                "/version",
                "/icon",
                "/media/0",
                "/media/1",
                "/media/2",
                "/permissions/1",
                "/capabilities",
                "/settings/properties/a~1b~0c/type",
                "/settings/required/0",
                "/requirements/app",
                "/build",
                "/build/0/1",
                "/wasm/abi",
                "/wasm/ui",
                "/wasm/server",
                "/wasm/unexpected",
            ][..],
        ),
        (
            "warning",
            &[
                "/permissions/0",
                "/settings/properties/a~1b~0c/surplus",
                "/requirements/unexpected",
                "/typo",
            ][..],
        ),
    ] {
        for path in paths {
            assert!(
                diagnostics.iter().any(|d| d["pointer"] == *path
                    && d["severity"] == severity
                    && d["hint"].as_str().is_some_and(|s| !s.is_empty())),
                "{path}: {report:#}"
            );
        }
    }
}

#[test]
fn validates_installed_plugin_batch_with_missing_entry_and_broken_json() {
    let f = Fixture::new();
    let good = r#"{"id":"good","name":"Good","version":"1","future":true}"#;
    f.put("test home/plugins/good/hexu-plugin.json", good);
    f.put("test home/plugins/good/index.hexu.tsx", "");
    let valid = f.data(&["plugins", "validate", "--json"]);
    assert_eq!(valid["valid"], true);
    assert_eq!(valid["diagnostics"][0]["severity"], "warning");
    f.put(
        "test home/plugins/missing/paseo-plugin.json",
        r#"{"id":"missing","name":"Missing","version":"1"}"#,
    );
    f.put("test home/plugins/broken/paseo-plugin.json", "{");
    let output = f.run(&["plugins", "validate", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["checked"], 3);
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 3, "{report:#}");
    assert!(
        diagnostics[0]["manifest"]
            .as_str()
            .unwrap()
            .contains("broken")
    );
    assert_eq!(diagnostics[0]["pointer"], "");
    assert!(
        diagnostics[2]["message"]
            .as_str()
            .unwrap()
            .contains("Missing plugin entrypoint")
    );
}

#[cfg(unix)]
#[test]
fn validation_rejects_symlinked_files_and_absolute_paths() {
    let f = Fixture::new();
    let outside = f.put("outside.png", "");
    let manifest =
        json!({"id":"link","name":"Link","version":"1","icon":"linked.png","media":[outside]});
    f.put("plugin/paseo-plugin.json", &manifest.to_string());
    std::os::unix::fs::symlink(&outside, f.path("plugin/linked.png")).unwrap();
    std::os::unix::fs::symlink(&outside, f.path("plugin/index.server.ts")).unwrap();
    let output = f.run(&["plugins", "validate", "plugin", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["pointer"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["/icon", "/media/0", ""]
    );
}
