use super::*;
const IMAGE: &str = "docker.io/trycua/xfce-cua:latest";
pub fn find(name: &str, extra: &[PathBuf]) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .chain(extra.iter().cloned())
        .filter(|d| !d.as_os_str().is_empty())
        .flat_map(|d| {
            if cfg!(windows) {
                vec![d.join(format!("{name}.exe")), d.join(format!("{name}.cmd"))]
            } else {
                vec![d.join(name)]
            }
        })
        .find(|p| p.is_file())
}
fn item(id: &str, label: &str, state: &str, detail: &str, command: Option<&str>) -> Json {
    let target = if matches!(id, "runtime" | "image") {
        "private-desktop"
    } else {
        "this-computer"
    };
    json!({
        "id": id,
        "target": target,
        "label": label,
        "state": state,
        "detail": detail,
        "command": command,
        "action": (id=="image"&&command.is_some()).then_some("pull_image"),
    })
}
fn install_command() -> Option<&'static str> {
    if cfg!(windows) {
        return Some("winget install -e --id RedHat.Podman-Desktop");
    }
    if cfg!(target_os = "macos") {
        return Some("brew install podman && podman machine init && podman machine start");
    }
    [
        ("pacman", "sudo pacman -S podman"),
        ("apt-get", "sudo apt-get install -y podman"),
        ("dnf", "sudo dnf install -y podman"),
        ("zypper", "sudo zypper install -y podman"),
        ("apk", "sudo apk add podman"),
    ]
    .into_iter()
    .find_map(|(n, c)| find(n, &["/usr/bin".into(), "/sbin".into()]).map(|_| c))
}
pub fn checks() -> Vec<Json> {
    let driver = var("CUA_DRIVER_PATH")
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .or_else(|| find("cua-driver", &[home().join(".local/bin")]));
    let mut items = vec![];
    if let Some(path) = &driver {
        let version = files::run(Command::new(path).arg("--version"), 5)
            .ok()
            .and_then(|o| {
                let text = String::from_utf8_lossy(&o.stdout);
                let bytes = text.as_bytes();
                let mut i = 0;
                while i < bytes.len() {
                    if bytes[i].is_ascii_digit() {
                        let start = i;
                        while i < bytes.len() && bytes[i].is_ascii_digit() { i += 1; }
                        if i < bytes.len() && bytes[i] == b'.' {
                            i += 1;
                            let d2 = i;
                            while i < bytes.len() && bytes[i].is_ascii_digit() { i += 1; }
                            if i > d2 && i < bytes.len() && bytes[i] == b'.' {
                                i += 1;
                                let d3 = i;
                                while i < bytes.len() && bytes[i].is_ascii_digit() { i += 1; }
                                if i > d3 {
                                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() { i += 1; }
                                    return Some(format!("Version {}", &text[start..i]));
                                }
                            }
                        }
                    } else {
                        i += 1;
                    }
                }
                None
            });
        items.push(item(
            "driver",
            "Cua Driver",
            "ok",
            version.as_deref().unwrap_or("Installed"),
            None,
        ))
    } else {
        items.push(item(
            "driver",
            "Cua Driver",
            "missing",
            "Controls the mouse, keyboard and screen of this computer.",
            Some(if cfg!(windows) {
                "irm https://cua.ai/driver/install.ps1 | iex"
            } else {
                r#"/bin/bash -c "$(curl -fsSL https://cua.ai/driver/install.sh)""#
            }),
        ))
    }
    #[cfg(target_os = "macos")]
    {
        let status = driver
            .and_then(|d| {
                files::run(Command::new(d).args(["permissions", "status", "--json"]), 5).ok()
            })
            .filter(|o| o.status.success());
        let mut missing = vec![];
        if let Some(out) = &status {
            let text = String::from_utf8_lossy(&out.stdout);
            let parsed = serde_json::from_str::<Json>(&text).ok();
            let granted = |v: &Json| {
                v.as_bool() == Some(true)
                    || v.as_str() == Some("granted")
                    || v.get("granted").and_then(Json::as_bool) == Some(true)
            };
            fn find_key<'a>(v: &'a Json, key: &str) -> Option<&'a Json> {
                match v {
                    Json::Object(map) => map
                        .get(key)
                        .or_else(|| map.values().find_map(|child| find_key(child, key))),
                    Json::Array(arr) => arr.iter().find_map(|child| find_key(child, key)),
                    _ => None,
                }
            }
            for (keys, label) in [
                (&["accessibility"][..], "Accessibility"),
                (&["screen_recording", "screenRecording"][..], "Screen Recording"),
            ] {
                let ok = parsed
                    .as_ref()
                    .is_some_and(|doc| keys.iter().any(|k| find_key(doc, k).is_some_and(granted)));
                if !ok {
                    missing.push(label)
                }
            }
        }
        items.push(item(
            "permissions",
            "macOS permissions",
            if status.is_none() {
                "blocked"
            } else if missing.is_empty() {
                "ok"
            } else {
                "missing"
            },
            &if status.is_none() {
                "Checked once Cua Driver is installed.".into()
            } else if missing.is_empty() {
                "Accessibility and Screen Recording granted".into()
            } else {
                format!(
                    "Grant {} in System Settings, Privacy & Security.",
                    missing.join(" and ")
                )
            },
            (!missing.is_empty()).then_some("cua-driver permissions grant"),
        ))
    }
    #[cfg(windows)]
    items.push(item(
        "permissions",
        "Screen and input access",
        "ok",
        "Windows asks for no extra permission.",
        None,
    ));
    #[cfg(target_os = "linux")]
    {
        let display = var("WAYLAND_DISPLAY")
            .map(|_| "Wayland")
            .or_else(|| var("DISPLAY").map(|_| "X11"));
        items.push(item(
            "display",
            "Graphical session",
            if display.is_some() { "ok" } else { "missing" },
            display.unwrap_or(
                "The daemon sees no X11 or Wayland session. Its own desktop works without one.",
            ),
            None,
        ))
    }
    let mut runtime = "";
    let mut ready = false;
    let mut denied = false;
    for n in ["podman", "docker"] {
        if let Some(exe) = find(n, &[]) {
            let out = files::run(Command::new(exe).arg("info"), 5);
            if out.as_ref().is_ok_and(|o| o.status.success()) {
                runtime = n;
                ready = true;
                break;
            }
            if runtime.is_empty() {
                runtime = n;
                denied = out.is_ok_and(|o| {
                    String::from_utf8_lossy(&o.stderr)
                        .to_lowercase()
                        .contains("permission denied")
                })
            }
        }
    }
    let (detail, cmd) = match runtime {
        "" => (
            "Runs the desktop in a container. Install either one.",
            install_command(),
        ),
        "podman" if ready => ("Podman is running", None),
        "podman" if cfg!(target_os = "linux") => (
            "Podman is installed but reports an error.",
            Some("podman info"),
        ),
        "podman" => (
            "Podman is installed but its machine is stopped.",
            Some("podman machine start"),
        ),
        _ if ready => ("Docker is running", None),
        _ if cfg!(windows) => (
            "Docker is installed but not running. Start Docker Desktop.",
            None,
        ),
        _ if cfg!(target_os = "macos") => (
            "Docker is installed but not running.",
            Some("open -a Docker"),
        ),
        _ if denied => (
            "Docker refuses this user. After the command, log out and in again and restart the daemon. Members of the docker group have root access to this host.",
            Some("sudo usermod -aG docker \"$USER\""),
        ),
        _ => (
            "Docker is installed but not running.",
            Some("sudo systemctl enable --now docker"),
        ),
    };
    items.push(item(
        "runtime",
        "Podman or Docker",
        if ready {
            "ok"
        } else if runtime.is_empty() {
            "missing"
        } else {
            "warning"
        },
        detail,
        cmd,
    ));
    let exists = ready
        && files::run(Command::new(runtime).args(["image", "inspect", IMAGE]), 5)
            .is_ok_and(|o| o.status.success());
    let msg = format!("{IMAGE} is not downloaded yet. About 500 MB.");
    let pull = format!("{runtime} pull {IMAGE}");
    items.push(item(
        "image",
        "Desktop image",
        if !ready {
            "blocked"
        } else if exists {
            "ok"
        } else {
            "missing"
        },
        if !ready {
            "Checked once Podman or Docker is running."
        } else if exists {
            IMAGE
        } else {
            &msg
        },
        (ready && !exists).then_some(&pull),
    ));
    items
}
pub fn text(items: &[Json]) -> String {
    let mut out = "computer use (optional):".to_owned();
    for j in items {
        out += &format!(
            "\n  {}: {} ({}): {}",
            j.s("state"),
            j.s("label"),
            if j["target"] == "this-computer" {
                "this computer"
            } else {
                "its own desktop"
            },
            j.s("detail")
        );
        if let Some(cmd) = j["command"].as_str() {
            out += &format!("\n    fix: {cmd}")
        }
    }
    out
}
pub fn command(c: &Cli) -> Result {
    let items = checks();
    c.emit(json!({"computer_use":items}), text(&items))
}
