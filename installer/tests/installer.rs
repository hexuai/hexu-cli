use hexu_installer::{
    Component, InstallConfig, ProgressEvent, StepStatus,
    net::{self, CLI_REPO, SERVER_REPO, UI_REPO},
    run_install,
    win_system::merge_windows_path,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use tempfile::TempDir;

const INSTALLER_BIN: &str = env!("CARGO_BIN_EXE_hexu-installer");

struct MockGitHub {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockGitHub {
    fn start(
        releases_by_repo: HashMap<String, Value>,
        latest_by_repo: HashMap<String, String>,
        files: HashMap<String, Vec<u8>>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let api_bodies: HashMap<String, Vec<u8>> = releases_by_repo
            .into_iter()
            .map(|(repo, val)| (repo, val.to_string().into_bytes()))
            .collect();

        let handle = thread::spawn(move || {
            while !stop_srv.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut req = [0u8; 4096];
                let n = stream.read(&mut req).unwrap_or(0);
                let line = std::str::from_utf8(&req[..n])
                    .unwrap_or("")
                    .lines()
                    .next()
                    .unwrap_or("");
                let path = line.split_whitespace().nth(1).unwrap_or("");

                if let Some(rest) = path.strip_prefix("/repos/")
                    && let Some((repo, _)) = rest.split_once("/releases")
                    && let Some(api_body) = api_bodies.get(repo)
                {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        api_body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(api_body);
                } else if let Some(rest) = path.strip_prefix('/')
                    && let Some(repo) = rest.strip_suffix("/releases/latest")
                {
                    if let Some(tag) = latest_by_repo.get(repo) {
                        let resp = format!(
                            "HTTP/1.1 302 Found\r\nLocation: http://{addr}/{repo}/releases/tag/{tag}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                } else if let Some(body) = files.get(path) {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(body);
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        });

        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Drop for MockGitHub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = std::net::TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn sha256_hex(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn add_asset(
    files: &mut HashMap<String, Vec<u8>>,
    repo: &str,
    tag: &str,
    name: &str,
    body: Vec<u8>,
) {
    let sum = sha256_hex(&body);
    files.insert(format!("/{repo}/releases/download/{tag}/{name}"), body);
    files.insert(
        format!("/{repo}/releases/download/{tag}/{name}.sha256"),
        format!("{sum}  {name}\n").into_bytes(),
    );
}

#[cfg(unix)]
fn fake_hexu_cli(marker_log: &std::path::Path) -> Vec<u8> {
    format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"--version\" ]; then echo hexu-v1.0.0; exit 0; fi\n\
         printf '%s\\n' \"$*\" >> \"{}\"\n\
         exit 0\n",
        marker_log.display()
    )
    .into_bytes()
}

#[cfg(unix)]
fn fake_hexu_ui() -> Vec<u8> {
    b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo hexu-ui 1.2.0; exit 0; fi\nexit 0\n".to_vec()
}

#[cfg(unix)]
fn fake_hexud_unpacker() -> Vec<u8> {
    b"#!/bin/sh\n\
      case \"$1\" in --unpack=*) ;; *) exit 1 ;; esac\n\
      dir=\"${1#--unpack=}\"\n\
      mkdir -p \"$dir\" || exit 1\n\
      printf '#!/bin/sh\\necho hexud 0.23.2\\n' > \"$dir/hexud\"\n\
      chmod 755 \"$dir/hexud\"\n\
      printf '{\"version\":\"0.23.2\"}' > \"$dir/package.json\"\n"
        .to_vec()
}

#[cfg(unix)]
fn fake_hexu_server_standalone() -> Vec<u8> {
    b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo hexu-server 0.24.0; exit 0; fi\nexit 1\n".to_vec()
}

fn installer_cmd(tmp: &TempDir, github_url: &str, args: &[&str]) -> Command {
    let mut cmd = Command::new(INSTALLER_BIN);
    cmd.args(args)
        .stdin(Stdio::null())
        .env("HEXU_GITHUB", github_url)
        .env("HEXU_PREFIX", tmp.path().join("prefix"))
        .env("HOME", tmp.path())
        .env("USERPROFILE", tmp.path())
        .env("PASEO_HOME", tmp.path().join("paseo-home"))
        .env("HEXU_HOME", tmp.path().join("hexu-home"))
        .env("HEXU_INSTALLER_NO_SYSTEM", "1");
    cmd
}

#[test]
fn cli_flags_help_version_and_non_tty_guard() {
    let tmp = tempfile::tempdir().unwrap();

    let ver = installer_cmd(&tmp, "http://127.0.0.1:9", &["--version"])
        .output()
        .unwrap();
    assert!(ver.status.success(), "{ver:?}");
    assert!(
        String::from_utf8_lossy(&ver.stdout).starts_with("hexu-installer "),
        "{}",
        String::from_utf8_lossy(&ver.stdout)
    );

    let help = installer_cmd(&tmp, "http://127.0.0.1:9", &["--help"])
        .output()
        .unwrap();
    assert!(help.status.success(), "{help:?}");
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("--yes"));
    assert!(help_text.contains("--no-launch"));
    assert!(help_text.contains("--dir"));
    assert!(!tmp.path().join("prefix").exists(), "--help must not create files");

    let bad = installer_cmd(&tmp, "http://127.0.0.1:9", &["--bogus-flag"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));

    // Non-TTY stdin without --yes must fail cleanly instead of hanging.
    let no_yes = installer_cmd(&tmp, "http://127.0.0.1:9", &["--headless"])
        .output()
        .unwrap();
    assert_eq!(no_yes.status.code(), Some(2), "{no_yes:?}");
    assert!(
        String::from_utf8_lossy(&no_yes.stderr).contains("--yes"),
        "{}",
        String::from_utf8_lossy(&no_yes.stderr)
    );
}

#[cfg(unix)]
#[test]
fn end_to_end_installs_cli_ui_and_daemon_with_sha256_verification() {
    let tmp = tempfile::tempdir().unwrap();
    let cli_log = tmp.path().join("cli-calls.log");
    let cli_asset = net::hexu_asset();
    let (ui_asset, ui_stored) = net::ui_asset().unwrap();
    let daemon_asset = format!("hexud-{}", net::host());

    let mut files = HashMap::new();
    add_asset(&mut files, CLI_REPO, "hexu-v1.0.0", &cli_asset, fake_hexu_cli(&cli_log));
    add_asset(&mut files, UI_REPO, "hexu-ui-v1.2.0", ui_asset, fake_hexu_ui());
    add_asset(&mut files, SERVER_REPO, "v0.23.2-hexu-5", &daemon_asset, fake_hexud_unpacker());

    let releases = HashMap::from([
        (
            CLI_REPO.to_owned(),
            json!([{"tag_name": "hexu-v1.0.0", "draft": false, "prerelease": false, "assets": [{"name": cli_asset}]}]),
        ),
        (
            UI_REPO.to_owned(),
            json!([{"tag_name": "hexu-ui-v1.2.0", "draft": false, "prerelease": false, "assets": [{"name": ui_asset}]}]),
        ),
        (
            SERVER_REPO.to_owned(),
            json!([{"tag_name": "v0.23.2-hexu-5", "draft": false, "prerelease": false, "assets": [{"name": daemon_asset}]}]),
        ),
    ]);
    let latest = HashMap::from([
        (CLI_REPO.to_owned(), "hexu-v1.0.0".to_owned()),
        (UI_REPO.to_owned(), "hexu-ui-v1.2.0".to_owned()),
        (SERVER_REPO.to_owned(), "v0.23.2-hexu-5".to_owned()),
    ]);
    let server = MockGitHub::start(releases, latest, files);

    // Pre-place a foreign `paseo` binary to verify the installer preserves it.
    let prefix = tmp.path().join("custom-prefix");
    let bin_dir = prefix.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::write(bin_dir.join("paseo"), "upstream paseo").unwrap();

    let out = installer_cmd(
        &tmp,
        &server.base_url(),
        &["--yes", "--no-launch", "--dir", prefix.to_str().unwrap()],
    )
    .output()
    .unwrap();
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    assert!(bin_dir.join("hexu").is_file());
    assert!(bin_dir.join("hexud").symlink_metadata().is_ok());
    assert!(bin_dir.join("hexu-ui").symlink_metadata().is_ok());
    // Foreign paseo stays untouched.
    assert_eq!(fs::read_to_string(bin_dir.join("paseo")).unwrap(), "upstream paseo");

    let opt = prefix.join("opt/hexu");
    assert_eq!(fs::read_to_string(opt.join("release")).unwrap().trim(), "v0.23.2-hexu-5");
    let current_dir = opt.join("current");
    assert!(current_dir.join("hexud").is_file());
    assert!(current_dir.join(ui_stored).is_file());
    assert_eq!(
        fs::read_to_string(current_dir.join(".hexu-tag")).unwrap().trim(),
        "v0.23.2-hexu-5"
    );
    assert_eq!(
        fs::read_to_string(current_dir.join(".hexu-ui-tag")).unwrap().trim(),
        "hexu-ui-v1.2.0"
    );

    // Confirm bundled plugins sync and skills install were invoked on the installed hexu CLI.
    let calls = fs::read_to_string(&cli_log).unwrap();
    assert!(calls.contains("plugins sync"), "calls: {calls}");
    assert!(calls.contains("skills install --all"), "calls: {calls}");
}

#[cfg(unix)]
#[test]
fn rejects_tampered_sha256_without_installing_corrupt_binary() {
    let tmp = tempfile::tempdir().unwrap();
    let cli_log = tmp.path().join("cli.log");
    let cli_asset = net::hexu_asset();
    let (ui_asset, _) = net::ui_asset().unwrap();

    let mut files = HashMap::new();
    add_asset(&mut files, CLI_REPO, "hexu-v1.0.0", &cli_asset, fake_hexu_cli(&cli_log));
    add_asset(&mut files, UI_REPO, "hexu-ui-v1.2.0", ui_asset, fake_hexu_ui());
    // Tamper with the UI binary bytes after computing its .sha256.
    files
        .get_mut(&format!("/{UI_REPO}/releases/download/hexu-ui-v1.2.0/{ui_asset}"))
        .unwrap()
        .extend_from_slice(b"# tampered");

    let releases = HashMap::from([
        (
            CLI_REPO.to_owned(),
            json!([{"tag_name": "hexu-v1.0.0", "draft": false, "prerelease": false, "assets": [{"name": cli_asset}]}]),
        ),
        (
            UI_REPO.to_owned(),
            json!([{"tag_name": "hexu-ui-v1.2.0", "draft": false, "prerelease": false, "assets": [{"name": ui_asset}]}]),
        ),
        (SERVER_REPO.to_owned(), json!([])),
    ]);
    let latest = HashMap::from([(CLI_REPO.to_owned(), "hexu-v1.0.0".to_owned())]);
    let server = MockGitHub::start(releases, latest, files);

    let out = installer_cmd(&tmp, &server.base_url(), &["--yes", "--no-launch"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "tampered download must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("SHA-256 checksum mismatch"), "stderr: {stderr}");
    assert!(!tmp.path().join("prefix/bin/hexu-ui").exists());
    assert!(!tmp.path().join("prefix/opt/hexu/hexu-ui").exists());
}

#[cfg(unix)]
#[test]
fn handles_partial_availability_when_daemon_release_is_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let cli_log = tmp.path().join("cli.log");
    let cli_asset = net::hexu_asset();
    let (ui_asset, ui_stored) = net::ui_asset().unwrap();

    let mut files = HashMap::new();
    add_asset(&mut files, CLI_REPO, "hexu-v1.0.0", &cli_asset, fake_hexu_cli(&cli_log));
    add_asset(&mut files, UI_REPO, "hexu-ui-v1.2.0", ui_asset, fake_hexu_ui());

    let releases = HashMap::from([
        (
            CLI_REPO.to_owned(),
            json!([{"tag_name": "hexu-v1.0.0", "draft": false, "prerelease": false, "assets": [{"name": cli_asset}]}]),
        ),
        (
            UI_REPO.to_owned(),
            json!([{"tag_name": "hexu-ui-v1.2.0", "draft": false, "prerelease": false, "assets": [{"name": ui_asset}]}]),
        ),
        (SERVER_REPO.to_owned(), json!([])),
    ]);
    let latest = HashMap::from([(UI_REPO.to_owned(), "hexu-ui-v1.2.0".to_owned())]);
    let server = MockGitHub::start(releases, latest, files);

    let out = installer_cmd(&tmp, &server.base_url(), &["--yes", "--no-launch"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "partial install should succeed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let prefix = tmp.path().join("prefix");
    assert!(prefix.join("bin/hexu").is_file());
    assert!(prefix.join("bin/hexu-ui").symlink_metadata().is_ok());
    assert!(prefix.join("opt/hexu/hexu-ui").join(ui_stored).is_file());
    assert!(!prefix.join("bin/hexud").exists());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("No daemon release is published"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(unix)]
#[test]
fn supports_future_hexu_server_standalone_asset_and_cancellation() {
    let tmp = tempfile::tempdir().unwrap();
    let cli_log = tmp.path().join("cli.log");
    let cli_asset = net::hexu_asset();
    let (ui_asset, _) = net::ui_asset().unwrap();
    let server_asset = format!("hexu-server-{}", net::host());

    let mut files = HashMap::new();
    add_asset(&mut files, CLI_REPO, "hexu-v1.0.0", &cli_asset, fake_hexu_cli(&cli_log));
    add_asset(&mut files, UI_REPO, "hexu-ui-v1.2.0", ui_asset, fake_hexu_ui());
    add_asset(
        &mut files,
        SERVER_REPO,
        "hexu-server-v0.24.0-1",
        &server_asset,
        fake_hexu_server_standalone(),
    );

    let releases = HashMap::from([
        (
            CLI_REPO.to_owned(),
            json!([{"tag_name": "hexu-v1.0.0", "draft": false, "prerelease": false, "assets": [{"name": cli_asset}]}]),
        ),
        (
            UI_REPO.to_owned(),
            json!([{"tag_name": "hexu-ui-v1.2.0", "draft": false, "prerelease": false, "assets": [{"name": ui_asset}]}]),
        ),
        (
            SERVER_REPO.to_owned(),
            json!([{"tag_name": "hexu-server-v0.24.0-1", "draft": false, "prerelease": false, "assets": [{"name": server_asset}]}]),
        ),
    ]);
    let latest = HashMap::from([
        (CLI_REPO.to_owned(), "hexu-v1.0.0".to_owned()),
        (UI_REPO.to_owned(), "hexu-ui-v1.2.0".to_owned()),
        (SERVER_REPO.to_owned(), "hexu-server-v0.24.0-1".to_owned()),
    ]);
    let server = MockGitHub::start(releases, latest, files);

    // Pre-cancelled run stops immediately without mutating anything.
    let cancel = AtomicBool::new(true);
    let config = InstallConfig {
        prefix: tmp.path().join("cancelled-prefix"),
        paseo_home: tmp.path().join("paseo"),
        skip_system_integration: true,
        timeout_secs: 5,
    };
    let err = run_install(&config, &cancel, |_| {}).unwrap_err();
    assert_eq!(err.kind, "cancelled");
    assert!(!config.prefix.exists());

    // Live run via CLI succeeds with hexu-server.
    let out = installer_cmd(&tmp, &server.base_url(), &["--yes", "--no-launch"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let prefix = tmp.path().join("prefix");
    assert!(prefix.join("bin/hexud").symlink_metadata().is_ok());
    assert!(prefix.join("opt/hexu/current/hexu-server").is_file());
    let _ = PathBuf::from(&prefix);
    let _ = (Component::ALL, StepStatus::Pending, ProgressEvent::ClearTransfer);
}

#[test]
fn windows_path_dedup_handles_quotes_spaces_and_idempotency() {
    let base = r#"C:\Program Files\Git\cmd;C:\Users\Ada Lovelace\.local\bin"#;
    assert_eq!(
        merge_windows_path(base, r"c:\users\ada lovelace\.local\bin\"),
        None
    );
    let added = merge_windows_path(r"C:\Windows\System32", r"C:\Users\Ada\.local\bin\").unwrap();
    assert_eq!(added, r"C:\Windows\System32;C:\Users\Ada\.local\bin");
    // Second merge is a no-op.
    assert_eq!(merge_windows_path(&added, r"C:\Users\Ada\.local\bin"), None);
}

#[cfg(unix)]
#[test]
fn progress_marks_ui_done_immediately_after_verification_before_hexu_server_starts() {
    struct EnvGuard {
        key: &'static str,
        prev: Option<std::ffi::OsString>,
    }
    impl EnvGuard {
        fn set(key: &'static str, val: &str) -> Self {
            let prev = std::env::var_os(key);
            unsafe {
                std::env::set_var(key, val);
            }
            Self { key, prev }
        }
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.prev {
                    Some(v) => std::env::set_var(self.key, v),
                    None => std::env::remove_var(self.key),
                }
            }
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let cli_log = tmp.path().join("cli.log");
    let cli_asset = net::hexu_asset();
    let (ui_asset, _) = net::ui_asset().unwrap();
    let server_asset = format!("hexu-server-{}", net::host());

    let mut files = HashMap::new();
    add_asset(&mut files, CLI_REPO, "hexu-v1.1.7", &cli_asset, fake_hexu_cli(&cli_log));
    add_asset(&mut files, UI_REPO, "hexu-ui-v1.2.0", ui_asset, fake_hexu_ui());
    add_asset(
        &mut files,
        SERVER_REPO,
        "hexu-server-v0.24.0-1",
        &server_asset,
        fake_hexu_server_standalone(),
    );

    let releases = HashMap::from([
        (
            CLI_REPO.to_owned(),
            json!([{"tag_name": "hexu-v1.1.7", "draft": false, "prerelease": false, "assets": [{"name": cli_asset}]}]),
        ),
        (
            UI_REPO.to_owned(),
            json!([{"tag_name": "hexu-ui-v1.2.0", "draft": false, "prerelease": false, "assets": [{"name": ui_asset}]}]),
        ),
        (
            SERVER_REPO.to_owned(),
            json!([{"tag_name": "hexu-server-v0.24.0-1", "draft": false, "prerelease": false, "assets": [{"name": server_asset}]}]),
        ),
    ]);
    let latest = HashMap::from([
        (CLI_REPO.to_owned(), "hexu-v1.1.7".to_owned()),
        (UI_REPO.to_owned(), "hexu-ui-v1.2.0".to_owned()),
        (SERVER_REPO.to_owned(), "hexu-server-v0.24.0-1".to_owned()),
    ]);
    let server = MockGitHub::start(releases, latest, files);

    let _gh = EnvGuard::set("HEXU_GITHUB", &server.base_url());
    let config = InstallConfig {
        prefix: tmp.path().join("progress-prefix"),
        paseo_home: tmp.path().join("paseo"),
        skip_system_integration: true,
        timeout_secs: 10,
    };
    let cancel = AtomicBool::new(false);
    let mut step_events: Vec<(Component, StepStatus)> = Vec::new();
    let outcome = run_install(&config, &cancel, |event| {
        if let ProgressEvent::Step { component, status } = event {
            step_events.push((component, status));
        }
    })
    .unwrap();
    assert_eq!(outcome.ui_tag.as_deref(), Some("hexu-ui-v1.2.0"));
    assert_eq!(outcome.daemon_tag.as_deref(), Some("hexu-server-v0.24.0-1"));

    let ui_verifying_idx = step_events
        .iter()
        .position(|(c, s)| *c == Component::Ui && *s == StepStatus::Verifying)
        .expect("hexu-ui should emit Verifying");
    let ui_done_indices: Vec<usize> = step_events
        .iter()
        .enumerate()
        .filter_map(|(i, (c, s))| {
            (*c == Component::Ui && matches!(s, StepStatus::Done(tag) if tag == "hexu-ui-v1.2.0"))
                .then_some(i)
        })
        .collect();
    assert_eq!(
        ui_done_indices.len(),
        1,
        "hexu-ui must emit Done exactly once: {step_events:?}"
    );
    let ui_done_idx = ui_done_indices[0];
    assert!(
        ui_done_idx > ui_verifying_idx,
        "hexu-ui Done must follow Verifying: {step_events:?}"
    );

    let first_daemon_work_idx = step_events
        .iter()
        .position(|(c, s)| *c == Component::Daemon && *s != StepStatus::Pending)
        .expect("hexu-server should emit work progress");
    assert!(
        ui_done_idx < first_daemon_work_idx,
        "hexu-ui must be marked Done before hexu-server begins (ui_done={ui_done_idx}, daemon_start={first_daemon_work_idx}): {step_events:?}"
    );

    assert!(
        step_events.iter().any(|(c, s)| {
            *c == Component::Daemon
                && matches!(s, StepStatus::Done(tag) if tag == "hexu-server-v0.24.0-1")
        }),
        "hexu-server should finish Done: {step_events:?}"
    );

    // Also confirm headless CLI output uses hexu-server and never prints hexud.
    let out = installer_cmd(&tmp, &server.base_url(), &["--yes", "--no-launch"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("hexu-server background service"), "stdout:\n{stdout}");
    assert!(stdout.contains("hexu-server: hexu-server-v0.24.0-1"), "stdout:\n{stdout}");
    assert!(
        !stdout.to_ascii_lowercase().contains("hexud"),
        "headless output must not contain stale hexud labels:\n{stdout}"
    );
}
