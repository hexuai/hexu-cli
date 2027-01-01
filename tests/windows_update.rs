//! Updates on Windows, where a running program can be neither overwritten nor deleted: `hexu.exe` by
//! itself, a hexu-ui and a daemon that run, and the shortcuts to hexu-ui. Updates of hexu-ui register
//! its URLs for the account that runs the test, so those tests only run on a throwaway machine where
//! `HEXU_TEST_WINDOWS_SYSTEM` is set.
#![cfg(windows)]
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    env, fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::{Arc, LazyLock, Mutex},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

/// Stands for `hexu`, `hexu-ui` and `hexu-server`. The release tag and a fault are appended to the file.
const FAKE: &str = r##"
use std::{env, fs, io::Read, path::Path, process::{Command, Stdio}, time::Duration};
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let exe = env::current_exe().unwrap();
    let all = fs::read(&exe).unwrap();
    let mark = all.windows(8).rposition(|w| w == b"\n#FAKE# ").map(|i| String::from_utf8_lossy(&all[i + 8..]).into_owned());
    let mark = mark.unwrap_or_default();
    let (tag, fault) = mark.split_once(' ').unwrap_or((&mark, ""));
    let here = exe.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
    if fault == "installed" && here == "bin" { std::process::exit(3) }
    let state = env::var_os("PASEO_HOME").map(|home| Path::new(&home).join("fake.pid"));
    let pid = || fs::read_to_string(state.as_ref().unwrap()).ok();
    let status = || match pid() {
        Some(pid) => println!(r#"{{"pid":{pid},"workerPid":{pid},"listen":"unix:/none","connectedDaemon":"reachable"}}"#),
        None => println!(r#"{{"pid":null}}"#),
    };
    match &words[..] {
        ["--version", ..] => println!("{tag}"),
        ["schema", ..] => println!(r#"{{"version":"{tag}"}}"#),
        ["--wait"] => { let _ = std::io::stdin().read_to_end(&mut vec![]); }
        ["--serve"] => std::thread::sleep(Duration::from_secs(120)),
        [unpack] if unpack.starts_with("--unpack=") => {
            let dir = Path::new(&unpack[9..]);
            fs::create_dir_all(dir).unwrap();
            fs::copy(&exe, dir.join("hexu-server.exe")).unwrap();
            fs::write(dir.join("package.json"), r#"{"version":"0.24.0"}"#).unwrap();
        }
        ["daemon", "status", ..] => status(),
        ["daemon", "start", ..] => {
            // A child of this process would keep its output open, and hexu reads that to the end.
            let out = Command::new("powershell")
                .args(["-NoProfile", "-Command", "(Start-Process -FilePath $env:EXE -ArgumentList --serve -WindowStyle Hidden -PassThru).Id"])
                .env("EXE", &exe).output().unwrap();
            fs::write(state.as_ref().unwrap(), String::from_utf8(out.stdout).unwrap().trim()).unwrap();
            status()
        }
        ["daemon", "stop", ..] => {
            if let Some(pid) = pid() {
                Command::new("taskkill").args(["/F", "/PID", &pid]).stdout(Stdio::null()).status().unwrap();
                fs::remove_file(state.as_ref().unwrap()).unwrap();
            }
            println!("{{}}")
        }
        _ => println!("{{}}"),
    }
}
"##;

static PROGRAM: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let dir = tempfile::tempdir().unwrap();
    let (source, program) = (dir.path().join("fake.rs"), dir.path().join("fake.exe"));
    fs::write(&source, FAKE).unwrap();
    let status = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--edition", "2024", "-o"])
        .args([&program, &source])
        .status()
        .unwrap();
    assert!(status.success(), "could not build the fake program");
    fs::read(program).unwrap()
});
fn fake(tag: &str, fault: &str) -> Vec<u8> {
    [&PROGRAM[..], format!("\n#FAKE# {tag} {fault}").as_bytes()].concat()
}

/// The files of a GitHub by path.
#[derive(Clone)]
struct GitHub {
    base: String,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}
impl GitHub {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
        let served = files.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let Some(Ok(line)) = lines.next() else { continue };
                while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
                let path = line.split(' ').nth(1).unwrap();
                let body = served.lock().unwrap().get(path.split('?').next().unwrap()).cloned();
                let code = if body.is_some() { "200 OK" } else { "404 Not Found" };
                let body = body.unwrap_or_default();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
            }
        });
        Self { base, files }
    }
    /// Makes `program` the only release of `hexuai/<repo>`.
    fn publish(&self, repo: &str, tag: &str, asset: &str, program: Vec<u8>) {
        let sum = format!("{:x}  {asset}\n", Sha256::digest(&program));
        let list = json!([{"tag_name": tag, "assets": [{"name": asset}]}]);
        let at = format!("/hexuai/{repo}/releases/download/{tag}/{asset}");
        let mut files = self.files.lock().unwrap();
        files.insert(format!("/repos/hexuai/{repo}/releases"), list.to_string().into());
        files.insert(format!("{at}.sha256"), sum.into());
        files.insert(at, program);
    }
    fn ui(&self, tag: &str) {
        self.publish("hexu-ui", tag, "hexu-ui-windows-x64.exe", fake(tag, ""));
    }
    fn server(&self, tag: &str) {
        self.publish("hexu-server", tag, "hexu-server-windows-x64.exe", fake(tag, ""));
    }
}

/// An account with hexu in `.local`, where the Windows installer puts it.
struct Account {
    dir: TempDir,
    hub: GitHub,
}
impl Account {
    fn new() -> Self {
        let hub = GitHub::new();
        hub.files.lock().unwrap().insert("/repos/hexuai/hexu-cli/releases".into(), b"[]".into());
        let account = Self { dir: tempfile::tempdir().unwrap(), hub };
        for dir in [".local/bin", "AppData/Roaming/Microsoft/Windows/Start Menu/Programs", "state"] {
            fs::create_dir_all(account.home().join(dir)).unwrap();
        }
        fs::copy(env!("CARGO_BIN_EXE_hexu"), account.hexu()).unwrap();
        account
    }
    /// The long form of the path, as short names differ from what shortcuts hold. It has a space, as
    /// many account names do.
    fn home(&self) -> PathBuf {
        let long = self.dir.path().canonicalize().unwrap();
        Path::new(long.to_str().unwrap().trim_start_matches(r"\\?\")).join("Ada Lovelace")
    }
    fn hexu(&self) -> PathBuf {
        self.home().join(r".local\bin\hexu.exe")
    }
    fn opt(&self) -> PathBuf {
        self.home().join(r".local\opt\hexu")
    }
    fn release(&self) -> PathBuf {
        self.opt().join(fs::read_to_string(self.opt().join("current")).unwrap().trim())
    }
    fn run(&self, args: &[&str]) -> Output {
        let home = self.home();
        Command::new(self.hexu())
            .args(args)
            .stdin(Stdio::null())
            .env("USERPROFILE", &home)
            .env("HOME", &home)
            .env("APPDATA", home.join(r"AppData\Roaming"))
            .env("LOCALAPPDATA", home.join(r"AppData\Local"))
            .env("HEXU_PREFIX", home.join(".local"))
            .env("HEXU_HOME", home.join(".hexu"))
            .env("PASEO_HOME", home.join("state"))
            .env("HEXU_GITHUB", &self.hub.base)
            .env("HEXU_START_WINDOW", "20")
            .env_remove("HEXU_UPDATED")
            .output()
            .unwrap()
    }
    fn data(&self, args: &[&str]) -> Value {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{out:?}: {e}"))
    }
}
fn version(program: &Path) -> String {
    let out = Command::new(program).arg("--version").output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
fn start(program: &Path) -> Child {
    Command::new(program).arg("--wait").stdin(Stdio::piped()).spawn().unwrap()
}
fn stop(mut child: Child) {
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
}
fn olds(program: &Path) -> Vec<PathBuf> {
    let all = fs::read_dir(program.parent().unwrap()).unwrap().map(|e| e.unwrap().path());
    all.filter(|p| p.extension().is_some_and(|e| e == "old")).collect()
}
fn shortcut(link: &Path, target: Option<&Path>) -> PathBuf {
    let script = if target.is_some() {
        "$l = (New-Object -ComObject WScript.Shell).CreateShortcut($env:LNK); $l.TargetPath = $env:TARGET; $l.Save()"
    } else {
        "[Console]::OutputEncoding = [Text.Encoding]::UTF8; (New-Object -ComObject WScript.Shell).CreateShortcut($env:LNK).TargetPath"
    };
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("LNK", link)
        .env("TARGET", target.unwrap_or(Path::new("")))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}
fn is_throwaway() -> bool {
    let set = env::var_os("HEXU_TEST_WINDOWS_SYSTEM").is_some();
    if !set {
        println!("not run: HEXU_TEST_WINDOWS_SYSTEM is not set");
    }
    set
}

#[test]
fn hexu_replaces_itself_while_it_runs() {
    let a = Account::new();
    // An older hexu left this name, and something still runs from it.
    let left = a.home().join(r".local\bin\hexu.exe.old");
    fs::write(&left, fake("hexu-v1.0.0", "")).unwrap();
    let wait = a.home().join("wait.exe");
    fs::hard_link(&left, &wait).unwrap();
    let still_runs = start(&wait);
    a.hub.publish("hexu-cli", "hexu-v99.0.0", "hexu-windows-x64.exe", fake("hexu-v99.0.0", ""));
    let report = a.data(&["update", "--only", "hexu", "--json"]);
    assert_eq!(report["hexu_changed"], true, "{report}");
    assert_eq!(version(&a.hexu()), "hexu-v99.0.0");
    stop(still_runs);
}

#[test]
fn a_hexu_that_fails_in_its_place_gives_way_to_the_one_that_runs() {
    let a = Account::new();
    let before = version(&a.hexu());
    a.hub.publish("hexu-cli", "hexu-v99.0.0", "hexu-windows-x64.exe", fake("hexu-v99.0.0", "installed"));
    let out = a.run(&["update", "--only", "hexu", "--json"]);
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && text.contains("Rolled back to hexu"), "{text}");
    assert_eq!(version(&a.hexu()), before);
    // The programs that ran until now are gone with the next update.
    a.hub.files.lock().unwrap().insert("/repos/hexuai/hexu-cli/releases".into(), b"[]".into());
    a.hub.ui("hexu-ui-v1.0.0");
    if is_throwaway() {
        a.data(&["update", "--only", "hexu-ui", "--json"]);
        assert_eq!(olds(&a.hexu()), [] as [PathBuf; 0]);
    }
}

#[test]
fn server_updates_keep_the_desktop_when_its_release_is_older_or_pending() {
    if !is_throwaway() {
        return;
    }
    let a = Account::new();
    let installed = "hexu-ui-v3.0.0";
    a.hub.server("hexu-server-v1.0.0");
    a.hub.ui(installed);
    a.data(&["install", "--json"]);
    let original = fs::read(a.release().join("hexu-ui.exe")).unwrap();

    a.hub.ui("hexu-ui-v2.0.0");
    for server in ["hexu-server-v2.0.0", "hexu-server-v3.0.0"] {
        a.hub.server(server);
        let report = a.data(&["update", "--json"]);
        assert_eq!(report["paseo_changed"], true, "{report}");
        assert_eq!(report["hexu_ui_changed"], false, "{report}");
        let release = a.release();
        assert_eq!(fs::read(release.join("hexu-ui.exe")).unwrap(), original);
        assert_eq!(version(&release.join("hexu-ui.exe")), installed);
        assert_eq!(
            fs::read_to_string(release.join(".hexu-ui-tag")).unwrap().trim(),
            installed
        );

        // The next server publishes before a Windows desktop build is listed.
        a.hub.files.lock().unwrap().insert("/repos/hexuai/hexu-ui/releases".into(), b"[]".into());
    }
}

#[test]
fn a_running_hexu_ui_and_daemon_are_updated_and_handed_over() {
    if !is_throwaway() {
        return;
    }
    let a = Account::new();
    a.hub.server("hexu-server-v1.0.0");
    a.hub.ui("hexu-ui-v1.0.0");
    a.data(&["install", "--json"]);
    let first = a.release();
    let ui = first.join("hexu-ui.exe");
    assert_eq!(version(&ui), "hexu-ui-v1.0.0");

    // Each window that stays open holds another old program.
    let mut windows = vec![];
    for tag in ["hexu-ui-v1.1.0", "hexu-ui-v1.2.0", "hexu-ui-v1.3.0"] {
        windows.push(start(&ui));
        a.hub.ui(tag);
        let report = a.data(&["update", "--only", "hexu-ui", "--json"]);
        assert_eq!(report["hexu_ui_changed"], true, "{report}");
        assert_eq!(version(&ui), tag);
    }
    assert_eq!(olds(&ui).len(), 3);
    windows.into_iter().for_each(stop);

    // A kill between two renames of an older hexu left only the old program.
    fs::rename(&ui, first.join("hexu-ui.exe.old")).unwrap();
    for old in olds(&ui).iter().filter(|p| !p.ends_with("hexu-ui.exe.old")) {
        fs::remove_file(old).unwrap();
    }
    a.data(&["update", "--only", "hexu-ui", "--json"]);
    assert_eq!(version(&ui), "hexu-ui-v1.3.0");
    assert_eq!(olds(&ui), [] as [PathBuf; 0]);

    // The installer made the shortcut for the release folder. Other shortcuts are not ours.
    let menu = a.home().join(r"AppData\Roaming\Microsoft\Windows\Start Menu\Programs");
    let other = PathBuf::from(env::var_os("ComSpec").unwrap());
    shortcut(&menu.join("hexu.lnk"), Some(&ui));
    shortcut(&menu.join("other.lnk"), Some(&other));

    let started = a.data(&["start", "--json"]);
    let old = started["pid"].as_u64().unwrap();
    let window = start(&ui);
    a.hub.server("hexu-server-v1.1.0");
    let report = a.data(&["update", "--apply", "--json"]);
    assert_eq!((&report["paseo_changed"], &report["daemon_applied"]), (&json!(true), &json!(true)), "{report}");
    let second = a.release();
    assert_ne!(first, second);
    let status = a.data(&["status", "--json"]);
    let new = fs::read_to_string(a.home().join(r"state\fake.pid")).unwrap();
    assert_ne!(new, old.to_string(), "{status}");
    let runs = Command::new("powershell")
        .args(["-NoProfile", "-Command", &format!("(Get-Process -Id {new}).Path")])
        .output()
        .unwrap();
    let runs = String::from_utf8_lossy(&runs.stdout).trim().to_owned();
    assert!(runs.ends_with(&format!(r"{}\hexu-server.exe", second.file_name().unwrap().display())), "{runs}");

    assert_eq!(shortcut(&menu.join("hexu.lnk"), None), second.join("hexu-ui.exe"));
    let same = shortcut(&menu.join("other.lnk"), None);
    assert!(same.as_os_str().eq_ignore_ascii_case(&other), "{}", same.display());

    // Nothing holds the earlier release any more.
    a.data(&["stop", "--json"]);
    stop(window);
    let retired = first.join(".hexu-ui.exe.0.old");
    fs::copy(&ui, &retired).unwrap();
    a.data(&["update", "--only", "hexu-ui", "--json"]);
    assert!(!retired.exists());
    assert_eq!(version(&ui), "hexu-ui-v1.3.0");
    let end = Instant::now() + Duration::from_secs(5);
    while fs::remove_dir_all(&first).is_err() {
        assert!(Instant::now() < end, "{} is in use", first.display());
        thread::sleep(Duration::from_millis(100));
    }
}
