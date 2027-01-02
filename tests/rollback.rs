//! Old versions stay for a while, and come back when a new one does not start. All releases here are
//! scripts in a folder of the test.
#![cfg(target_os = "linux")]
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
    thread,
};
use tempfile::TempDir;

/// A daemon whose behavior the file `mode` in its release folder sets. It is a `sleep` that says it
/// listens on a socket, which needs no port.
const DAEMON: &str = r#"
here=$(cd "$(dirname "$0")" && pwd -P)
name=$(basename "$here")
mode=$(cat "$here/mode" 2>/dev/null || echo good)
state="$HOME/daemon.pid"
echo "$name $*" >> "$HOME/calls"
alive() { [ -s "$state" ] && kill -0 "$(cat "$state")" 2>/dev/null; }
status() {
  if alive; then
    reach=reachable; [ "$mode" = mute ] && reach=unreachable
    echo "{\"pid\":$(cat "$state"),\"workerPid\":$(cat "$state"),\"listen\":\"unix:/none\",\"connectedDaemon\":\"$reach\"}"
  else echo '{"pid":null}'; fi
}
launch() {
  life=60; [ "$mode" = short ] && life=0.3
  "$here/paseo-daemon" $life >/dev/null 2>&1 & echo $! > "$state"
}
case "$1 $2" in
  "--version ") [ "$mode" = broken ] && exit 1; echo 1 ;;
  "daemon status") status ;;
  "daemon stop") alive && kill "$(cat "$state")"; rm -f "$state"; echo '{}' ;;
  "daemon start") [ "$mode" = fail ] && { echo "cannot open the database"; exit 1; }; launch; status ;;
  "daemon restart") [ "$mode" = fail ] && exit 1; echo '{}' ;;
esac
"#;

/// A program that is still open for writing does not start, and a process that another thread starts
/// has it open for a moment. So programs are written and started one at a time.
static PROGRAMS: Mutex<()> = Mutex::new(());
fn output(mut command: Command) -> Output {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = {
        let _guard = PROGRAMS.lock().unwrap_or_else(|e| e.into_inner());
        command.spawn().unwrap()
    };
    child.wait_with_output().unwrap()
}
fn program(from: impl AsRef<Path>, to: impl AsRef<Path>) {
    let _guard = PROGRAMS.lock().unwrap_or_else(|e| e.into_inner());
    fs::copy(from, to).unwrap();
}

struct Fixture(TempDir);
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(pid) = self.daemon() {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}
impl Fixture {
    fn new() -> Self {
        let f = Self(tempfile::tempdir().unwrap());
        let home = f.path("home");
        fs::create_dir_all(&home).unwrap();
        fs::write(
            home.join("config.json"),
            json!({"daemon": {"listen": f.path("daemon.sock")}}).to_string(),
        )
        .unwrap();
        f.data(&["config", "set", "sandbox", "none"]);
        f
    }
    fn path(&self, part: &str) -> PathBuf {
        self.0.path().join(part)
    }
    fn opt(&self, part: &str) -> PathBuf {
        self.path("prefix/opt/hexu").join(part)
    }
    fn daemon(&self) -> Option<i32> {
        fs::read_to_string(self.path("daemon.pid"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }
    fn with(&self, program: impl AsRef<Path>, argv: &[&str]) -> Command {
        let mut c = Command::new(program.as_ref());
        c.current_dir(self.0.path())
            .args(argv)
            .env("HEXU_PREFIX", self.path("prefix"))
            .env("HOME", self.0.path())
            .env("PASEO_HOME", self.path("home"))
            .env("XDG_STATE_HOME", self.path("state"))
            .env("XDG_CONFIG_HOME", self.path("cfg"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("XDG_RUNTIME_DIR", self.path("run"))
            .env("HEXU_GITHUB", "http://127.0.0.1:9")
            // A release that works is only confirmed after 2 of these seconds.
            .env("HEXU_START_WINDOW", "8")
            .env_remove("HEXU_UPDATED")
            .env_remove("HEXU_APPIMAGE_PATH");
        c
    }
    fn run(&self, argv: &[&str]) -> Output {
        output(self.with(env!("CARGO_BIN_EXE_hexu"), argv))
    }
    fn data(&self, argv: &[&str]) -> Value {
        parse(&self.run(argv))
    }
    fn fails(&self, argv: &[&str]) -> String {
        message(&self.run(argv))
    }
    /// A release folder as an installation leaves it.
    fn release(&self, name: &str, tag: &str, mode: &str) {
        let dir = self.opt(name);
        fs::create_dir_all(&dir).unwrap();
        script(&dir.join("hexud"), DAEMON);
        program("/usr/bin/sleep", dir.join("paseo-daemon"));
        fs::write(dir.join("mode"), mode).unwrap();
        fs::write(dir.join(".hexu-tag"), format!("{tag}\n")).unwrap();
    }
    fn activate(&self, name: &str, previous: Option<&str>) {
        let _ = fs::remove_file(self.opt("current"));
        symlink(name, self.opt("current")).unwrap();
        if let Some(previous) = previous {
            fs::write(self.opt("previous"), format!("{previous}\n")).unwrap();
        }
    }
    fn current(&self) -> String {
        fs::read_link(self.opt("current"))
            .unwrap()
            .display()
            .to_string()
    }
    /// The release folder that the running daemon was started from.
    fn runs_from(&self) -> String {
        let exe = fs::read_link(format!("/proc/{}/exe", self.daemon().unwrap())).unwrap();
        exe.parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .into()
    }
    fn skipped(&self, tool: &str) -> Value {
        fs::read_to_string(self.opt(&format!("versions/{tool}/skipped.json")))
            .map_or(Value::Null, |s| serde_json::from_str(&s).unwrap())
    }
    fn starts(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.path("calls")).unwrap_or_default();
        calls
            .lines()
            .filter(|l| l.contains("daemon start"))
            .map(|l| l.split(' ').next().unwrap().to_owned())
            .collect()
    }
}
fn script(path: &Path, body: &str) {
    let _guard = PROGRAMS.lock().unwrap_or_else(|e| e.into_inner());
    fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}
fn parse(o: &Output) -> Value {
    assert!(o.status.success(), "{o:?}");
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{o:?}: {e}"))
}
fn message(o: &Output) -> String {
    assert!(!o.status.success(), "{o:?}");
    let text = String::from_utf8_lossy(&o.stderr);
    let j: Value =
        serde_json::from_str(text.lines().last().unwrap()).unwrap_or_else(|_| panic!("{text}"));
    j["error"]["message"].as_str().unwrap().to_owned()
}

/// Runs each case on a thread of its own, as they spend their time waiting.
fn each<T: Send>(cases: impl IntoIterator<Item = T>, check: impl Fn(T) + Sync) {
    thread::scope(|s| {
        for case in cases {
            s.spawn(|| check(case));
        }
    })
}
#[test]
fn an_update_that_does_not_start_gives_way_to_the_daemon_before_it() {
    let cases = [
        ("fail", "cannot open the database"),
        ("short", "ended right after its start"),
        ("mute", "did not answer in time"),
    ];
    each(cases, |(mode, reason)| {
        let f = Fixture::new();
        f.release("paseo-1", "v1", "good");
        f.activate("paseo-1", None);
        assert_eq!(f.data(&["start"])["changed"], true);
        assert!(f.opt("paseo-1/.hexu-verified").is_file());
        f.release("paseo-2", "v2", mode);
        f.activate("paseo-2", Some("paseo-1"));

        let error = f.fails(&["restart"]);
        assert!(
            error.contains("v2 did not start") && error.contains(reason),
            "{mode}: {error}"
        );
        assert!(error.contains("Rolled back to v1"), "{mode}: {error}");
        assert_eq!(
            (f.current(), f.runs_from()),
            ("paseo-1".into(), "paseo-1".into()),
            "{mode}"
        );
        assert_eq!(f.skipped("hexud")["tag"], "v2");
        assert_eq!(f.skipped("hexud")["restored"], "v1");
        // One attempt each, and later restarts leave the release alone.
        assert_eq!(f.starts(), ["paseo-1", "paseo-2", "paseo-1"], "{mode}");
        f.data(&["restart"]);
        assert_eq!(f.starts().last().unwrap(), "paseo-1");
        let items = f.data(&["releases"]);
        assert!(
            items["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["directory"] == "paseo-2")
        );
        f.data(&["stop"]);
    });
}
#[test]
fn a_first_start_after_an_update_goes_back_too() {
    let f = Fixture::new();
    f.release("paseo-1", "v1", "good");
    f.release("paseo-2", "v2", "fail");
    f.activate("paseo-2", Some("paseo-1"));
    assert!(f.fails(&["start"]).contains("Rolled back to v1"));
    assert_eq!(
        (f.current(), f.runs_from()),
        ("paseo-1".into(), "paseo-1".into())
    );
    assert!(
        !f.opt("previous").exists(),
        "the failed release is not the next one to go back to"
    );
    f.data(&["stop"]);
}
#[test]
fn an_occupied_port_does_not_launch_or_roll_back_a_release() {
    let f = Fixture::new();
    f.release("paseo-1", "v1", "good");
    f.release("paseo-2", "v2", "fail");
    f.activate("paseo-2", Some("paseo-1"));
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = held.local_addr().unwrap();
    let port = address.port();
    for listen in [
        address.to_string(),
        format!("localhost:{port}"),
        port.to_string(),
        format!(":{port}"),
    ] {
        let config = json!({"daemon": {"listen": listen}});
        fs::write(f.path("home/config.json"), config.to_string()).unwrap();

        assert_eq!(f.data(&["doctor"])["listener"], "occupied", "{listen}");
        assert!(f.fails(&["start"]).contains("already used by another program"), "{listen}");
        assert!(f.starts().is_empty(), "{listen}");
        assert_eq!(f.current(), "paseo-2");
        assert!(f.opt("previous").exists());
    }
}
#[test]
fn a_reload_into_a_broken_worker_goes_back() {
    let f = Fixture::new();
    f.release("paseo-1", "v1", "good");
    f.activate("paseo-1", None);
    f.data(&["start"]);
    let pid = f.daemon();
    f.release("paseo-2", "v2", "fail");
    f.activate("paseo-2", Some("paseo-1"));
    assert!(f.fails(&["reload"]).contains("Rolled back to v1"));
    assert_eq!(f.current(), "paseo-1");
    assert_eq!(f.daemon(), pid, "the daemon itself went on");
    f.data(&["stop"]);
}
#[test]
fn a_release_is_not_blamed_if_the_one_before_it_does_not_start_either() {
    let f = Fixture::new();
    f.release("paseo-1", "v1", "fail");
    f.release("paseo-2", "v2", "fail");
    f.activate("paseo-2", Some("paseo-1"));
    let error = f.fails(&["start"]);
    assert!(error.contains("going back to v1 failed too"), "{error}");
    assert_eq!(f.current(), "paseo-2");
    assert_eq!(f.skipped("hexud"), Value::Null);
    // A release that has worked is not left for a failed start.
    fs::write(f.opt("paseo-1/mode"), "good").unwrap();
    fs::write(f.opt("paseo-2/.hexu-verified"), "").unwrap();
    assert!(!f.fails(&["start"]).contains("Rolled back"));
    assert_eq!(f.current(), "paseo-2");
}

/// A program that unpacks itself into a release with the version `n`.
fn bundle(f: &Fixture, n: u32) {
    let body = format!(
        r#"dir=${{1#--unpack=}}
mkdir "$dir"
echo '{{"version":"0.0.{n}"}}' > "$dir/package.json"
cat > "$dir/hexud" <<'END'
#!/bin/sh
{DAEMON}
END
chmod 755 "$dir/hexud"
cp /usr/bin/sleep "$dir/paseo-daemon"
"#
    );
    script(&f.path("bundle"), &body);
    let sum = Sha256::digest(fs::read(f.path("bundle")).unwrap());
    fs::write(f.path("bundle.sha256"), format!("{sum:x}")).unwrap();
}
fn folders(f: &Fixture) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(f.opt(""))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("paseo-"))
        .collect();
    names.sort();
    names
        .iter()
        .map(|n| n.split('-').nth(1).unwrap().to_owned())
        .collect()
}
#[test]
fn an_installation_keeps_three_releases_before_it_and_those_in_use() {
    let f = Fixture::new();
    let mut runs = None;
    for n in 1..=6 {
        bundle(&f, n);
        f.data(&["install", "bundle"]);
        if n == 1 {
            // It hides nothing here, but is found by its open program too.
            runs = Some(
                Command::new(f.opt(&f.current()).join("paseo-daemon"))
                    .arg("60")
                    .spawn()
                    .unwrap(),
            );
        }
        assert!(f.current().contains(&format!("paseo-0.0.{n}-")));
    }
    assert_eq!(folders(&f), ["0.0.1", "0.0.3", "0.0.4", "0.0.5", "0.0.6"]);
    let mut runs = runs.unwrap();
    runs.kill().unwrap();
    runs.wait().unwrap();
    assert_eq!(f.data(&["prune"])["changed"], true);
    assert_eq!(folders(&f), ["0.0.3", "0.0.4", "0.0.5", "0.0.6"]);
    // The active release stays when an old one is active.
    f.data(&["rollback", &f.releases_named("0.0.3")]);
    bundle(&f, 7);
    f.data(&["install", "bundle"]);
    assert!(
        folders(&f).contains(&"0.0.3".to_owned()),
        "a rollback goes there"
    );
    assert_eq!(folders(&f).len(), 4);
}
impl Fixture {
    fn releases_named(&self, version: &str) -> String {
        let items = self.data(&["releases"]);
        let rows = items["items"].as_array().unwrap();
        let row = rows
            .iter()
            .find(|r| r["directory"].as_str().unwrap().contains(version));
        row.unwrap()["directory"].as_str().unwrap().to_owned()
    }
}
#[test]
fn a_program_that_does_not_start_is_not_installed() {
    let f = Fixture::new();
    bundle(&f, 1);
    f.data(&["install", "bundle"]);
    let good = f.current();
    let body = fs::read_to_string(f.path("bundle")).unwrap();
    script(
        &f.path("bundle"),
        &body
            .replacen("#!/bin/sh\n", "", 1)
            .replace("mode=$(cat", "exit 1\nmode=$(cat"),
    );
    let sum = Sha256::digest(fs::read(f.path("bundle")).unwrap());
    fs::write(f.path("bundle.sha256"), format!("{sum:x}")).unwrap();
    assert!(
        f.fails(&["install", "bundle"])
            .contains("did not start here")
    );
    assert_eq!(f.current(), good);
}

/// Serves releases of hexu, given as tag and program.
struct GitHub {
    base: String,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    asked: Arc<Mutex<Vec<String>>>,
}
fn answer(
    mut stream: TcpStream,
    files: &Mutex<HashMap<String, Vec<u8>>>,
    asked: &Mutex<Vec<String>>,
) {
    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
    let line = lines.next().unwrap().unwrap();
    while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
    let path = line.split([' ', '?']).nth(1).unwrap().to_owned();
    let body = files.lock().unwrap().get(&path).cloned();
    asked.lock().unwrap().push(path.clone());
    let head = if path.ends_with("/latest") {
        "302 Found\r\nLocation: http://x/releases/tag/v1"
    } else if body.is_some() {
        "200 OK"
    } else {
        "404 Not Found"
    };
    let body = body.unwrap_or_default();
    let _ = write!(
        stream,
        "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(&body);
}
impl GitHub {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let hub = Self {
            base: format!("http://{}", listener.local_addr().unwrap()),
            files: Arc::default(),
            asked: Arc::default(),
        };
        let (files, asked) = (hub.files.clone(), hub.asked.clone());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let (stream, files, asked) = (stream.unwrap(), files.clone(), asked.clone());
                thread::spawn(move || answer(stream, &files, &asked));
            }
        });
        hub
    }
    fn publish(&self, tag: &str, body: &str) {
        let body = format!("#!/bin/sh\n{body}").into_bytes();
        let mut files = self.files.lock().unwrap();
        let at = format!("/hexuai/hexu-cli/releases/download/{tag}/hexu-linux-x64");
        files.insert(
            format!("{at}.sha256"),
            format!("{:x}  hexu\n", Sha256::digest(&body)).into_bytes(),
        );
        files.insert(at, body);
        let list = json!([{"tag_name": tag, "assets": [{"name": "hexu-linux-x64"}]}]);
        files.insert(
            "/repos/hexuai/hexu-cli/releases".into(),
            list.to_string().into_bytes(),
        );
    }
    fn downloads(&self) -> usize {
        self.asked
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.ends_with("/hexu-linux-x64"))
            .count()
    }
}
/// What a hexu of the release `tag` answers before `rest` runs.
fn cli(tag: &str, rest: &str) -> String {
    format!(
        "case \"$1\" in --version) echo {tag}; exit ;; schema) echo '{{\"version\":\"{tag}\"}}'; exit ;; esac\n{rest}\n"
    )
}
impl Fixture {
    fn hexu(&self) -> PathBuf {
        let exe = self.path("prefix/bin/hexu");
        if !exe.exists() {
            fs::create_dir_all(exe.parent().unwrap()).unwrap();
            program(env!("CARGO_BIN_EXE_hexu"), &exe);
        }
        exe
    }
    fn update(&self, hub: &GitHub, argv: &[&str]) -> Output {
        let mut command = self.with(self.hexu(), argv);
        command.env("HEXU_GITHUB", &hub.base);
        output(command)
    }
    /// Looks for updates. A busy computer can need more than the second that `hexu` takes for that.
    fn check(&self, hub: &GitHub) -> Value {
        for _ in 0..20 {
            let done = self.update(hub, &["update", "--check"]);
            if done.status.success() || !message(&done).ends_with("no answer") {
                return parse(&done);
            }
        }
        panic!("no check in time");
    }
    fn is_original(&self) -> bool {
        fs::read(self.hexu()).unwrap() == fs::read(env!("CARGO_BIN_EXE_hexu")).unwrap()
    }
    fn kept(&self, tool: &str) -> usize {
        let dir = fs::read_dir(self.opt(&format!("versions/{tool}")));
        dir.map_or(0, |d| {
            d.filter(|e| e.as_ref().unwrap().path().join("kept").exists())
                .count()
        })
    }
}
#[test]
fn a_hexu_that_does_not_work_is_replaced_by_the_one_before_it() {
    // It fails before it takes the place of the present one, in its place, and at its first work.
    let moved = r#"case "$0" in */bin/hexu) exit 1 ;; esac"#;
    let cases = [
        ("exit 1".to_owned(), true, "failed its version check"),
        (cli("hexu-v98.0.0", ""), true, "failed its version check"),
        (
            format!("{moved}\n{}", cli("hexu-v99.0.0", "")),
            true,
            "Rolled back to hexu",
        ),
        (
            cli("hexu-v99.0.0", "kill -SEGV $$"),
            false,
            "Rolled back to hexu",
        ),
    ];
    each(cases, |(body, only, says)| {
        let (f, hub) = (Fixture::new(), GitHub::new());
        hub.publish("hexu-v99.0.0", &body);
        // The daemon is up to date.
        f.release("paseo-1", "v1", "good");
        f.activate("paseo-1", None);
        hub.publish_daemon("v1");
        let argv: &[&str] = if only {
            &["update", "--only", "hexu"]
        } else {
            &["update"]
        };
        let error = message(&f.update(&hub, argv));
        assert!(error.contains(says), "{body}: {error}");
        assert!(f.is_original(), "{body}");
        assert_eq!(f.skipped("hexu")["tag"], "hexu-v99.0.0");

        // It is not downloaded again, unless someone asks for it.
        let before = hub.downloads();
        let again = f.update(&hub, &["update"]);
        assert_eq!(parse(&again)["hexu_changed"], false);
        assert!(
            String::from_utf8_lossy(&again.stderr).contains("hexu-v99.0.0 is skipped"),
            "{again:?}"
        );
        let check = f.check(&hub);
        assert_eq!(check["hexu_update_available"], false);
        assert_eq!(check["skipped"]["hexu"]["tag"], "hexu-v99.0.0");
        assert_eq!(hub.downloads(), before);
        f.update(&hub, &["update", "--only", "hexu"]);
        assert_eq!(hub.downloads(), before + 1);
    });
}
impl GitHub {
    /// Lists the daemon and UI release `tag` in their split repositories.
    fn publish_daemon(&self, tag: &str) {
        let mut files = self.files.lock().unwrap();
        let server_list = json!([{"tag_name": tag, "assets": [{"name": "hexu-server-linux-x64"}]}]);
        files.insert(
            "/repos/hexuai/hexu-server/releases".into(),
            server_list.to_string().into_bytes(),
        );
        let ui_list = json!([{"tag_name": tag, "assets": [{"name": "hexu-ui-linux-x64"}]}]);
        files.insert(
            "/repos/hexuai/hexu-ui/releases".into(),
            ui_list.to_string().into_bytes(),
        );
    }
}

#[test]
fn a_missing_platform_build_does_not_downgrade_the_installed_gateway() {
    let (f, hub) = (Fixture::new(), GitHub::new());
    let installed = "hexu-server-v1.0.4";
    let available = "hexu-server-v1.0.0";
    f.release("paseo-current", installed, "good");
    f.activate("paseo-current", None);
    hub.files.lock().unwrap().insert(
        "/repos/hexuai/hexu-server/releases".into(),
        json!([
            {"tag_name": "hexu-server-v1.0.5", "assets": [{"name": "hexu-server-windows-x64.exe"}]},
            {"tag_name": available, "assets": [{"name": "hexu-server-linux-x64"}]}
        ]).to_string().into_bytes(),
    );

    let checked = f.update(&hub, &["update", "--only-daemon", "--check"]);
    let check = parse(&checked);
    assert_eq!(check["current_tag"], installed);
    assert_eq!(check["paseo_update_available"], false);
    assert_eq!(check["update_available"], false);
    let updated = f.update(&hub, &["update", "--only-daemon"]);
    assert_eq!(parse(&updated)["tag"], installed);
    assert_eq!(f.current(), "paseo-current");
    assert!(!hub.asked.lock().unwrap().iter().any(|path| path.contains("/releases/download/")));
}

#[test]
fn desktop_version_survives_server_updates_when_its_release_lags() {
    let (f, hub) = (Fixture::new(), GitHub::new());
    let here = env!("CARGO_PKG_VERSION");
    hub.publish(&format!("hexu-v{here}"), "");
    let installed_ui = "hexu-ui-v3.0.0";
    let older_ui = "hexu-ui-v2.0.0";
    f.release("paseo-current", "hexu-server-v1.0.0", "good");
    f.activate("paseo-current", None);
    script(&f.opt("paseo-current/hexu-ui"), "echo original desktop");
    fs::write(f.opt("paseo-current/.hexu-ui-tag"), installed_ui).unwrap();
    let original = fs::read(f.opt("paseo-current/hexu-ui")).unwrap();
    for (n, available_ui) in [(2, Some(older_ui)), (3, None)] {
        let server = format!("hexu-server-v{n}.0.0");
        hub.publish_daemon(&server);
        bundle(&f, n);
        let mut files = hub.files.lock().unwrap();
        for (repo, tag, asset, bytes) in [
            (
                "hexu-server",
                server.as_str(),
                "hexu-server-linux-x64",
                fs::read(f.path("bundle")).unwrap(),
            ),
            (
                "hexu-ui",
                older_ui,
                "hexu-ui-linux-x64",
                b"#!/bin/sh\necho older desktop\n".to_vec(),
            ),
        ] {
            let path = format!("/hexuai/{repo}/releases/download/{tag}/{asset}");
            files.insert(
                format!("{path}.sha256"),
                format!("{:x}  {asset}\n", Sha256::digest(&bytes)).into_bytes(),
            );
            files.insert(path, bytes);
        }
        let releases = available_ui.map_or_else(Vec::new, |tag| {
            vec![json!({"tag_name": tag, "assets": [{"name": "hexu-ui-linux-x64"}]})]
        });
        files.insert(
            "/repos/hexuai/hexu-ui/releases".into(),
            json!(releases).to_string().into_bytes(),
        );
        drop(files);

        let preview = f.check(&hub);
        assert_eq!(preview["paseo_update_available"], true);
        assert_eq!(preview["hexu_ui_update_available"], false);
        let result = f.update(&hub, &["update", "--output", "text"]);
        assert!(result.status.success(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stdout).contains(installed_ui),
            "{result:?}"
        );
        let active = f.opt(&f.current());
        assert_eq!(fs::read(active.join("hexu-ui")).unwrap(), original);
        assert_eq!(
            fs::read_to_string(active.join(".hexu-ui-tag")).unwrap().trim(),
            installed_ui
        );
    }
    assert!(
        !hub.asked.lock().unwrap().iter().any(|path| path.ends_with("/hexu-ui-linux-x64"))
    );
}

#[test]
fn update_check_describes_a_missing_desktop_and_install_repairs_it() {
    let (f, hub) = (Fixture::new(), GitHub::new());
    hub.publish(&format!("hexu-v{}", env!("CARGO_PKG_VERSION")), "");
    let server = "hexu-server-v1.0.0";
    f.release("paseo-current", server, "good");
    f.activate("paseo-current", None);
    hub.publish_daemon(server);
    let desktop = "hexu-ui-v2.0.0";
    let desktop_program = b"#!/bin/sh\necho 'hexu-ui 2.0.0'\n";
    let mut files = hub.files.lock().unwrap();
    files.insert(
        "/repos/hexuai/hexu-ui/releases".into(),
        json!([{"tag_name": desktop, "assets": [{"name": "hexu-ui-linux-x64"}]}])
            .to_string()
            .into_bytes(),
    );
    files.insert(
        format!("/hexuai/hexu-ui/releases/download/{desktop}/hexu-ui-linux-x64.sha256"),
        format!("{:x}  hexu-ui-linux-x64\n", Sha256::digest(desktop_program)).into_bytes(),
    );
    files.insert(
        format!("/hexuai/hexu-ui/releases/download/{desktop}/hexu-ui-linux-x64"),
        desktop_program.to_vec(),
    );
    drop(files);
    let check = f.update(&hub, &["update", "--check", "--output", "text"]);
    assert!(check.status.success(), "{check:?}");
    let stdout = String::from_utf8_lossy(&check.stdout);
    assert!(stdout.contains("hexu-ui: not installed"), "{stdout}");
    assert!(stdout.contains("hexu update --only-ui"), "{stdout}");

    let installed = parse(&f.update(&hub, &["install"]));
    assert_eq!(installed["tag"], server);
    assert_eq!(installed["hexu_ui_tag"], desktop);
    assert_eq!(installed["changed"], true);
    assert_eq!(f.current(), "paseo-current");
    assert_eq!(
        fs::read(f.opt("paseo-current/hexu-ui")).unwrap(),
        desktop_program
    );

    let repeated = f.update(&hub, &["install", "--output", "text"]);
    assert!(repeated.status.success(), "{repeated:?}");
    assert_eq!(
        String::from_utf8_lossy(&repeated.stdout).trim(),
        "hexu-server v1.0.0 (hexu-ui v2.0.0) is installed already"
    );
}

#[test]
fn a_daemon_or_hexu_ui_that_was_rolled_back_is_not_installed_again() {
    let (f, hub) = (Fixture::new(), GitHub::new());
    let here = env!("CARGO_PKG_VERSION");
    hub.publish(&format!("hexu-v{here}"), "");
    f.release("paseo-1", "v1", "good");
    f.activate("paseo-1", None);
    script(&f.opt("paseo-1/hexu-ui"), "echo hexu-ui");
    fs::write(f.opt("paseo-1/.hexu-ui-tag"), "v1\n").unwrap();
    hub.publish_daemon("v2");
    for tool in ["hexud", "hexu-ui"] {
        let file = f.opt(&format!("versions/{tool}/skipped.json"));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            file,
            r#"{"tag":"v2","restored":"v1","reason":"it stopped"}"#,
        )
        .unwrap();
    }
    let fetched = |part: &str| hub.asked.lock().unwrap().iter().any(|p| p.contains(part));
    for links_are_new in [true, false] {
        let done = f.update(&hub, &["update"]);
        let says = String::from_utf8_lossy(&done.stderr).into_owned();
        assert_eq!(parse(&done)["changed"], links_are_new, "{done:?}");
        assert!(
            says.contains("left hexu-server as it is: v2 is skipped (it stopped)"),
            "{says}"
        );
        assert!(
            says.contains("left hexu-ui as it is: v2 is skipped (it stopped)"),
            "{says}"
        );
    }
    let check = f.check(&hub);
    assert_eq!(check["paseo_update_available"], false);
    assert_eq!(check["hexu_ui_update_available"], false);
    assert_eq!(f.current(), "paseo-1");
    assert!(!fetched("/v2/"), "no download");
    // Naming one of them asks for it again.
    f.update(&hub, &["update", "--only", "hexu-ui"]);
    assert!(fetched("/v2/hexu-ui-linux-x64.sha256"));
}
#[test]
fn a_working_hexu_is_kept_for_a_rollback() {
    let (f, hub) = (Fixture::new(), GitHub::new());
    hub.publish("hexu-v99.0.0", &cli("hexu-v99.0.0", "echo '{}'"));
    let done = parse(&f.update(&hub, &["update", "--only", "hexu"]));
    assert_eq!(done["hexu_changed"], true);
    assert!(!f.is_original());
    assert_eq!((f.kept("hexu"), f.skipped("hexu")), (1, Value::Null));

    // An earlier hexu comes back when asked for, and the one that was left does not return by itself.
    let f = Fixture::new();
    let old = f.opt("versions/hexu/hexu-v0.9.0");
    fs::create_dir_all(&old).unwrap();
    script(&old.join("hexu"), &cli("hexu-v0.9.0", ""));
    fs::write(old.join("kept"), "1").unwrap();
    let wrong = output(f.with(f.hexu(), &["rollback", "--only", "hexu", "hexu-v0.8.0"]));
    assert!(message(&wrong).contains("no kept version of hexu matches hexu-v0.8.0") && f.is_original());
    let back = parse(&output(f.with(f.hexu(), &["rollback", "--only", "hexu"])));
    assert_eq!(
        (&back["tool"], &back["tag"]),
        (&json!("hexu"), &json!("hexu-v0.9.0"))
    );
    assert!(fs::read_to_string(f.hexu()).unwrap().contains("hexu-v0.9.0"));
    assert_eq!(f.skipped("hexu")["restored"], "hexu-v0.9.0");
    assert_eq!(
        f.kept("hexu"),
        2,
        "the one that was left, and a copy of this one"
    );
}

#[test]
fn warm_handover_rolls_back_release_without_stopping_live_daemon() {
    let f = Fixture::new();
    let v1 = f.opt("paseo-1");
    let v2 = f.opt("paseo-2");
    fs::create_dir_all(&v1).unwrap();
    fs::create_dir_all(&v2).unwrap();
    program("/bin/sleep", v1.join("paseo-daemon"));
    program("/bin/sleep", v2.join("paseo-daemon"));
    fs::write(v1.join(".hexu-tag"), "hexu-server-v1.0.0\n").unwrap();
    fs::write(v2.join(".hexu-tag"), "hexu-server-v2.0.0\n").unwrap();
    fs::write(v1.join(".hexu-verified"), "1\n").unwrap();

    // v1 starts normally and advertises handover.json; v2 fails warm-up and reports rolledBack: true.
    let v1_script = format!(
        "#!/bin/sh\n{DAEMON}\n"
    );
    let v2_script = r#"#!/bin/sh
here=$(cd "$(dirname "$0")" && pwd -P)
state="$HOME/daemon.pid"
echo "paseo-2 $*" >> "$HOME/calls"
case "$1 $2" in
  "daemon status")
    if [ -s "$state" ] && kill -0 "$(cat "$state")" 2>/dev/null; then
      echo "{\"pid\":$(cat "$state"),\"workerPid\":$(cat "$state"),\"listen\":\"unix:/none\",\"connectedDaemon\":\"reachable\"}"
    else
      echo '{"pid":null}'
    fi
    ;;
  "daemon handover")
    echo "{\"ok\":false,\"rolledBack\":true,\"activePid\":$(cat "$state"),\"error\":\"simulated plugin failure\"}"
    exit 1
    ;;
  "daemon stop")
    echo "UNEXPECTED_STOP" >> "$HOME/calls"
    exit 99
    ;;
esac
"#;
    fs::write(v1.join("hexu-server"), v1_script).unwrap();
    fs::set_permissions(v1.join("hexu-server"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(v2.join("hexu-server"), v2_script).unwrap();
    fs::set_permissions(v2.join("hexu-server"), fs::Permissions::from_mode(0o755)).unwrap();

    symlink("paseo-1", f.opt("current")).unwrap();
    fs::write(f.opt("release"), "hexu-server-v1.0.0\n").unwrap();
    let started = f.data(&["start"]);
    let old_pid = started["pid"].as_u64().unwrap() as u32;

    // Publish handover.json matching the live v1 daemon.
    fs::write(
        f.path("home/handover.json"),
        json!({
            "protocol": 1,
            "pid": old_pid,
            "endpoint": "/tmp/mock-handover.sock",
            "token": "deadbeef"
        })
        .to_string(),
    )
    .unwrap();

    // Activate v2 as unverified new release and run `hexu restart`.
    fs::remove_file(f.opt("current")).unwrap();
    symlink("paseo-2", f.opt("current")).unwrap();
    fs::write(f.opt("previous"), "paseo-1\n").unwrap();
    fs::write(f.opt("release"), "hexu-server-v2.0.0\n").unwrap();

    let out = f.run(&["restart"]);
    assert!(!out.status.success(), "{out:?}");
    let msg = message(&out);
    assert!(msg.contains("zero downtime"), "{msg}");
    assert!(msg.contains(&old_pid.to_string()), "{msg}");

    // Symlink rolled back to paseo-1, old daemon PID is STILL ALIVE, and daemon stop was NEVER called!
    assert_eq!(fs::read_link(f.opt("current")).unwrap(), PathBuf::from("paseo-1"));
    assert_eq!(f.daemon(), Some(old_pid as i32));
    assert_eq!(unsafe { libc::kill(old_pid as i32, 0) }, 0);
    let calls = fs::read_to_string(f.path("calls")).unwrap();
    assert!(!calls.contains("UNEXPECTED_STOP"), "{calls}");
}
