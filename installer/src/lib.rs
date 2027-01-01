pub mod fs_ops;
pub mod net;
pub mod win_system;

#[cfg(windows)]
pub mod gui_windows;

use fs_ops::{EXE, InstallerError, PrefixLock, Result};
use net::{DiscoveredReleases, DownloadProgress, Net, ReleaseTarget};
use serde_json::Value as Json;
use std::{
    env, fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
};

pub const VERSION: &str = env!("HEXU_VERSION");

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Args {
    pub yes: bool,
    pub headless: bool,
    pub no_launch: bool,
    pub dir: Option<PathBuf>,
    pub show_help: bool,
    pub show_version: bool,
}

impl Args {
    pub fn parse<I, S>(iter: I) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut args = Self::default();
        let mut it = iter.into_iter();
        while let Some(raw) = it.next() {
            let arg = raw.as_ref();
            match arg {
                "-y" | "--yes" => args.yes = true,
                "--headless" => args.headless = true,
                "--no-launch" => args.no_launch = true,
                "-h" | "--help" => args.show_help = true,
                "-V" | "--version" => args.show_version = true,
                "--dir" => {
                    let value = it.next().ok_or_else(|| {
                        InstallerError::new("usage", "--dir requires a directory path")
                            .hint("example: hexu-installer --dir C:\\Users\\you\\.local")
                    })?;
                    let value = value.as_ref().trim();
                    if value.is_empty() {
                        return Err(InstallerError::new("usage", "--dir cannot be empty"));
                    }
                    args.dir = Some(PathBuf::from(value));
                }
                _ if arg.starts_with("--dir=") => {
                    let value = arg["--dir=".len()..].trim();
                    if value.is_empty() {
                        return Err(InstallerError::new("usage", "--dir cannot be empty"));
                    }
                    args.dir = Some(PathBuf::from(value));
                }
                other => {
                    return Err(
                        InstallerError::new("usage", format!("unknown option: {other}"))
                            .hint("run hexu-installer --help for usage"),
                    );
                }
            }
        }
        Ok(args)
    }

    pub fn wants_console(&self) -> bool {
        self.yes || self.headless || self.show_help || self.show_version || !cfg!(windows)
    }
}

pub fn help_text() -> String {
    let default_dir = fs_ops::default_prefix();
    format!(
        "hexu-installer {VERSION}\n\
A blazingly fast home for all your coding agents.\n\n\
USAGE\n\
  hexu-installer [options]\n\n\
OPTIONS\n\
  -y, --yes         Install without prompting (headless console mode)\n\
      --headless    Run in console mode instead of opening the installer window\n\
      --no-launch   Do not launch hexu after installation\n\
      --dir <path>  Install prefix (default: {})\n\
  -V, --version     Print version and exit\n\
  -h, --help        Print this help text and exit\n\n\
ENVIRONMENT\n\
  HEXU_PREFIX       Override the default install prefix\n\
  HEXU_GITHUB       Override the GitHub base URL for releases\n",
        default_dir.display()
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Component {
    Cli,
    Ui,
    Daemon,
    Integration,
}

impl Component {
    pub const ALL: [Self; 4] = [Self::Cli, Self::Ui, Self::Daemon, Self::Integration];

    pub const fn index(self) -> usize {
        match self {
            Self::Cli => 0,
            Self::Ui => 1,
            Self::Daemon => 2,
            Self::Integration => 3,
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Cli => "hexu command line tool",
            Self::Ui => "hexu-ui desktop app",
            Self::Daemon => "hexu-server background service",
            Self::Integration => "PATH, Start Menu shortcut and skills",
        }
    }
}

pub const WELCOME_ITEMS: [(&str, &str); 4] = [
    ("hexu", "Command line tool in bin"),
    ("hexu-ui", "Native desktop app"),
    ("hexu-server", "Background service when published for Windows"),
    ("Setup", "User PATH, Start Menu shortcut and bundled skills"),
];

pub fn done_summary_rows(outcome: &InstallOutcome) -> Vec<(&'static str, String)> {
    let mut rows: Vec<(&'static str, String)> = vec![("hexu CLI", outcome.hexu_tag.clone())];
    if let Some(tag) = &outcome.ui_tag {
        rows.push(("hexu-ui", tag.clone()));
    }
    if let Some(tag) = &outcome.daemon_tag {
        rows.push(("hexu-server", tag.clone()));
    }
    rows.push((
        "User PATH",
        if outcome.path_updated {
            "Added (open a new terminal to use hexu)".into()
        } else {
            "Already configured".into()
        },
    ));
    if outcome.shortcut_path.is_some() {
        rows.push(("Start Menu", "Shortcut created".into()));
    }
    rows
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    Active(String),
    Verifying,
    Done(String),
    Skipped(String),
    Failed(String),
}

#[derive(Clone, Debug)]
pub enum ProgressEvent {
    Headline(String),
    OverallPercent(f32),
    Transfer {
        downloaded: u64,
        total: Option<u64>,
        bytes_per_sec: f64,
    },
    ClearTransfer,
    Step {
        component: Component,
        status: StepStatus,
    },
}

#[derive(Clone, Debug)]
pub struct InstallConfig {
    pub prefix: PathBuf,
    pub paseo_home: PathBuf,
    pub skip_system_integration: bool,
    pub timeout_secs: u64,
}

impl InstallConfig {
    pub fn from_args(args: &Args) -> Self {
        let prefix = args
            .dir
            .as_deref()
            .map(fs_ops::resolve_path)
            .unwrap_or_else(fs_ops::default_prefix);
        let skip_system = cfg!(test)
            || fs_ops::env_non_empty("HEXU_INSTALLER_NO_SYSTEM").as_deref() == Some("1");
        Self {
            prefix,
            paseo_home: fs_ops::default_paseo_home(),
            skip_system_integration: skip_system,
            timeout_secs: 30,
        }
    }

    pub fn bin_dir(&self) -> PathBuf {
        self.prefix.join("bin")
    }

    pub fn opt_dir(&self) -> PathBuf {
        self.prefix.join("opt").join("hexu")
    }
}

#[derive(Clone, Debug)]
pub struct InstallOutcome {
    pub prefix: PathBuf,
    pub bin_dir: PathBuf,
    pub hexu_exe: PathBuf,
    pub hexu_tag: String,
    pub ui_exe: Option<PathBuf>,
    pub ui_tag: Option<String>,
    pub daemon_exe: Option<PathBuf>,
    pub daemon_tag: Option<String>,
    pub path_updated: bool,
    pub shortcut_path: Option<PathBuf>,
    pub url_handlers_registered: bool,
    pub warnings: Vec<String>,
}

pub fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= MIB {
        format!("{:.1} MB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_transfer(downloaded: u64, total: Option<u64>, bytes_per_sec: f64) -> String {
    let size = match total {
        Some(total) if total > 0 => format!("{} / {}", format_bytes(downloaded), format_bytes(total)),
        _ => format_bytes(downloaded),
    };
    if bytes_per_sec >= 1024.0 {
        format!("{size}  ({}/s)", format_bytes(bytes_per_sec as u64))
    } else {
        size
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> Result {
    if cancelled.load(Ordering::Relaxed) {
        Err(InstallerError::cancelled())
    } else {
        Ok(())
    }
}

fn probe_version(program: &Path) -> bool {
    let mut cmd = Command::new(program);
    cmd.arg("--version");
    for key in [
        "APPIMAGE",
        "APPDIR",
        "ARGV0",
        "OWD",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "WAYLAND_SOCKET",
    ] {
        cmd.env_remove(key);
    }
    fs_ops::run_command(&mut cmd, 30).is_ok_and(|out| out.status.success())
}

fn emit_download_progress(
    component: Component,
    base_pct: f32,
    span_pct: f32,
    progress: DownloadProgress,
    on_event: &mut impl FnMut(ProgressEvent),
) {
    let frac = match progress.total {
        Some(total) if total > 0 => (progress.downloaded as f32 / total as f32).clamp(0.0, 1.0),
        _ => 0.35,
    };
    on_event(ProgressEvent::OverallPercent(base_pct + span_pct * frac));
    on_event(ProgressEvent::Transfer {
        downloaded: progress.downloaded,
        total: progress.total,
        bytes_per_sec: progress.bytes_per_sec,
    });
    let detail = match progress.total {
        Some(total) if total > 0 => {
            let pct = ((progress.downloaded as f64 / total as f64) * 100.0).round() as u64;
            format!("Downloading {pct}%")
        }
        _ => format!("Downloading {}", format_bytes(progress.downloaded)),
    };
    on_event(ProgressEvent::Step {
        component,
        status: StepStatus::Active(detail),
    });
}

fn install_cli(
    net: Net,
    target: &ReleaseTarget,
    bin_dir: &Path,
    cancelled: &AtomicBool,
    on_event: &mut impl FnMut(ProgressEvent),
) -> Result<PathBuf> {
    check_cancelled(cancelled)?;
    on_event(ProgressEvent::Headline(format!(
        "Downloading {}",
        target.asset
    )));
    on_event(ProgressEvent::Step {
        component: Component::Cli,
        status: StepStatus::Active("Fetching checksum".into()),
    });
    let expected = net.fetch_checksum(&target.repo, &target.tag, &target.asset)?;

    fs_ops::mkdir(bin_dir)?;
    let stage = tempfile::tempdir_in(bin_dir)?;
    let staged = stage.path().join(format!("hexu{EXE}"));
    net.download_verified(
        &target.repo,
        &target.tag,
        &target.asset,
        &expected,
        &staged,
        cancelled,
        |p| emit_download_progress(Component::Cli, 0.05, 0.25, p, on_event),
    )?;

    on_event(ProgressEvent::ClearTransfer);
    on_event(ProgressEvent::Step {
        component: Component::Cli,
        status: StepStatus::Verifying,
    });
    if net::sha256_file(&staged)? != expected {
        return Err(InstallerError::new(
            "checksum",
            format!("SHA-256 verification failed for {}", target.asset),
        ));
    }
    if !probe_version(&staged) {
        return Err(InstallerError::new(
            "io",
            format!("downloaded {} did not start", target.asset),
        )
        .hint("verify that this machine is x64 and retry"));
    }

    let dest = bin_dir.join(format!("hexu{EXE}"));
    fs_ops::replace_executable(&staged, &dest)?;
    on_event(ProgressEvent::Step {
        component: Component::Cli,
        status: StepStatus::Done(target.tag.clone()),
    });
    on_event(ProgressEvent::OverallPercent(0.30));
    Ok(dest)
}

fn download_ui_staged(
    net: Net,
    target: &ReleaseTarget,
    stage_dir: &Path,
    stored_name: &str,
    cancelled: &AtomicBool,
    on_event: &mut impl FnMut(ProgressEvent),
) -> Result<PathBuf> {
    check_cancelled(cancelled)?;
    on_event(ProgressEvent::Headline(format!(
        "Downloading {}",
        target.asset
    )));
    on_event(ProgressEvent::Step {
        component: Component::Ui,
        status: StepStatus::Active("Fetching checksum".into()),
    });
    let expected = net.fetch_checksum(&target.repo, &target.tag, &target.asset)?;

    let staged = stage_dir.join(stored_name);
    net.download_verified(
        &target.repo,
        &target.tag,
        &target.asset,
        &expected,
        &staged,
        cancelled,
        |p| emit_download_progress(Component::Ui, 0.30, 0.30, p, on_event),
    )?;

    on_event(ProgressEvent::ClearTransfer);
    on_event(ProgressEvent::Step {
        component: Component::Ui,
        status: StepStatus::Verifying,
    });
    if net::sha256_file(&staged)? != expected {
        return Err(InstallerError::new(
            "checksum",
            format!("SHA-256 verification failed for {}", target.asset),
        ));
    }
    if !probe_version(&staged) {
        return Err(InstallerError::new(
            "io",
            format!("downloaded {} did not start", target.asset),
        )
        .hint("try downloading again or install hexu-ui later with hexu update --only ui"));
    }

    on_event(ProgressEvent::Step {
        component: Component::Ui,
        status: StepStatus::Done(target.tag.clone()),
    });
    on_event(ProgressEvent::OverallPercent(0.60));
    Ok(staged)
}

fn activate_release(
    opt_dir: &Path,
    bin_dir: &Path,
    paseo_home: &Path,
    release_name: &str,
    daemon_tag: &str,
    warnings: &mut Vec<String>,
) -> Result<PathBuf> {
    let cur = opt_dir.join("current");
    if let Some(prev) = fs_ops::read_tag(&cur)
        .or_else(|| {
            #[cfg(unix)]
            {
                fs::read_link(&cur)
                    .ok()
                    .and_then(|p| p.into_os_string().into_string().ok())
            }
            #[cfg(not(unix))]
            {
                None
            }
        })
        .filter(|s| !s.is_empty() && s != release_name)
    {
        fs_ops::write_private(&opt_dir.join("previous"), format!("{prev}\n"))?;
    }

    #[cfg(windows)]
    fs_ops::write_private(&cur, format!("{release_name}\n"))?;
    #[cfg(unix)]
    fs_ops::atomic_symlink(Path::new(release_name), &cur)?;

    fs_ops::write_private(&opt_dir.join("release"), format!("{daemon_tag}\n"))?;

    let active_dir = if cfg!(windows) {
        opt_dir.join(release_name)
    } else {
        opt_dir.join("current")
    };
    let daemon_bin = fs_ops::release_bin(&active_dir).ok_or_else(|| {
        InstallerError::new("not_found", "installed release has no daemon binary")
    })?;

    let preserve_paseo = fs_ops::preserve_existing_paseo(paseo_home);
    for name in ["hexud", "paseo"] {
        let link = fs_ops::link_path(bin_dir, name);
        if fs_ops::is_foreign_launcher(opt_dir, bin_dir, name) {
            warnings.push(format!(
                "left existing {} untouched (not managed by hexu)",
                link.display()
            ));
            continue;
        }
        if name == "paseo" && preserve_paseo && link.symlink_metadata().is_err() {
            continue;
        }
        fs_ops::create_launcher(&daemon_bin, &link)?;
    }

    Ok(daemon_bin)
}

fn install_daemon_and_place_ui(
    net: Net,
    daemon_target: Option<&ReleaseTarget>,
    staged_ui: Option<(&Path, &str, &str)>,
    config: &InstallConfig,
    cancelled: &AtomicBool,
    warnings: &mut Vec<String>,
    on_event: &mut impl FnMut(ProgressEvent),
) -> Result<(Option<PathBuf>, Option<String>, Option<PathBuf>)> {
    let opt_dir = config.opt_dir();
    let bin_dir = config.bin_dir();
    fs_ops::mkdir(&opt_dir)?;

    let Some(daemon_target) = daemon_target else {
        on_event(ProgressEvent::Step {
            component: Component::Daemon,
            status: StepStatus::Skipped("Not published yet".into()),
        });
        warnings.push(
            "No daemon release is published for this platform yet. Installed hexu and hexu-ui; run `hexu install` once a daemon release is published.".into(),
        );
        let ui_installed = if let Some((staged, stored, ui_tag)) = staged_ui {
            let ui_dir = opt_dir.join("hexu-ui");
            fs_ops::mkdir(&ui_dir)?;
            let ui_dest = ui_dir.join(stored);
            fs_ops::replace_executable(staged, &ui_dest)?;
            fs_ops::write_private(&ui_dir.join(".hexu-ui-tag"), format!("{ui_tag}\n"))?;
            link_ui_launcher(&opt_dir, &bin_dir, &ui_dest, warnings)?;
            Some(ui_dest)
        } else {
            None
        };
        on_event(ProgressEvent::OverallPercent(0.85));
        return Ok((None, None, ui_installed));
    };

    check_cancelled(cancelled)?;
    if fs_ops::is_foreign_launcher(&opt_dir, &bin_dir, "hexud") {
        return Err(InstallerError::new(
            "conflict",
            format!(
                "{} already exists and is not managed by hexu",
                fs_ops::link_path(&bin_dir, "hexud").display()
            ),
        )
        .hint("move or remove that file and retry"));
    }

    on_event(ProgressEvent::Headline(format!(
        "Downloading {}",
        daemon_target.asset
    )));
    on_event(ProgressEvent::Step {
        component: Component::Daemon,
        status: StepStatus::Active("Fetching checksum".into()),
    });
    let expected = net.fetch_checksum(&daemon_target.repo, &daemon_target.tag, &daemon_target.asset)?;

    let stage = tempfile::Builder::new()
        .prefix(".installer-stage-")
        .tempdir_in(&opt_dir)?;
    let downloaded = stage.path().join(&daemon_target.asset);
    net.download_verified(
        &daemon_target.repo,
        &daemon_target.tag,
        &daemon_target.asset,
        &expected,
        &downloaded,
        cancelled,
        |p| emit_download_progress(Component::Daemon, 0.60, 0.20, p, on_event),
    )?;

    on_event(ProgressEvent::ClearTransfer);
    on_event(ProgressEvent::Step {
        component: Component::Daemon,
        status: StepStatus::Verifying,
    });
    if net::sha256_file(&downloaded)? != expected {
        return Err(InstallerError::new(
            "checksum",
            format!("SHA-256 verification failed for {}", daemon_target.asset),
        ));
    }

    on_event(ProgressEvent::Headline(format!(
        "Installing {}",
        daemon_target.asset
    )));
    on_event(ProgressEvent::Step {
        component: Component::Daemon,
        status: StepStatus::Active("Unpacking".into()),
    });

    let files = stage.path().join("files");
    let mut unpack = Command::new(&downloaded);
    unpack.arg(format!("--unpack={}", files.display()));
    let unpacked = fs_ops::run_command(&mut unpack, 120).is_ok_and(|out| out.status.success())
        && fs_ops::release_bin(&files).is_some();

    let version_label = if unpacked {
        let program = fs_ops::release_bin(&files).unwrap();
        if !probe_version(&program) {
            return Err(InstallerError::new(
                "io",
                format!("{} did not start after unpacking", daemon_target.asset),
            ));
        }
        let pkg = fs_ops::read_text(files.join("package.json"))
            .and_then(|s| serde_json::from_str::<Json>(&s).ok())
            .unwrap_or_default();
        let v = pkg["version"].as_str().unwrap_or_default();
        if net::safe_tag(v) {
            v.to_owned()
        } else {
            daemon_target
                .tag
                .strip_prefix("hexu-server-v")
                .or_else(|| daemon_target.tag.strip_prefix('v'))
                .unwrap_or(&daemon_target.tag)
                .to_owned()
        }
    } else if daemon_target.asset.starts_with("hexu-server-") && probe_version(&downloaded) {
        // Standalone hexu-server binary that does not use self-unpacking.
        fs_ops::mkdir(&files)?;
        let bin_name = format!("hexu-server{EXE}");
        fs::rename(&downloaded, files.join(&bin_name))?;
        daemon_target
            .tag
            .strip_prefix("hexu-server-v")
            .or_else(|| daemon_target.tag.strip_prefix('v'))
            .unwrap_or(&daemon_target.tag)
            .to_owned()
    } else {
        return Err(InstallerError::new(
            "io",
            format!("{} could not unpack itself", daemon_target.asset),
        ));
    };

    let mut ui_rel_name = None;
    if let Some((staged, stored, ui_tag)) = staged_ui {
        let target = files.join(stored);
        fs_ops::replace_executable(staged, &target)?;
        fs_ops::write_private(&files.join(".hexu-ui-tag"), format!("{ui_tag}\n"))?;
        ui_rel_name = Some(stored.to_owned());
    }

    fs_ops::write_private(&files.join(".hexu-tag"), format!("{}\n", daemon_target.tag))?;
    fs_ops::sync_tree(&files)?;

    let base_name = format!("paseo-{version_label}-porffor-{}", net::host());
    let mut release_name = base_name.clone();
    for idx in 2.. {
        if !opt_dir.join(&release_name).exists() {
            break;
        }
        release_name = format!("{base_name}-{idx}");
    }
    let final_dir = opt_dir.join(&release_name);
    fs::rename(&files, &final_dir)?;

    let daemon_bin = activate_release(
        &opt_dir,
        &bin_dir,
        &config.paseo_home,
        &release_name,
        &daemon_target.tag,
        warnings,
    )?;

    let ui_installed = if let Some(stored) = ui_rel_name {
        let active_dir = if cfg!(windows) {
            final_dir.clone()
        } else {
            opt_dir.join("current")
        };
        let ui_dest = active_dir.join(stored);
        link_ui_launcher(&opt_dir, &bin_dir, &ui_dest, warnings)?;
        Some(ui_dest)
    } else {
        None
    };

    on_event(ProgressEvent::Step {
        component: Component::Daemon,
        status: StepStatus::Done(daemon_target.tag.clone()),
    });
    on_event(ProgressEvent::OverallPercent(0.85));
    Ok((Some(daemon_bin), Some(daemon_target.tag.clone()), ui_installed))
}

fn link_ui_launcher(
    opt_dir: &Path,
    bin_dir: &Path,
    ui_target: &Path,
    warnings: &mut Vec<String>,
) -> Result {
    let link = fs_ops::link_path(bin_dir, "hexu-ui");
    if fs_ops::is_foreign_launcher(opt_dir, bin_dir, "hexu-ui") {
        warnings.push(format!(
            "left existing {} untouched (not managed by hexu)",
            link.display()
        ));
        return Ok(());
    }
    fs_ops::create_launcher(ui_target, &link)
}

fn seed_plugins_and_skills(
    hexu_exe: &Path,
    config: &InstallConfig,
    daemon_installed: bool,
    warnings: &mut Vec<String>,
) {
    if daemon_installed && !fs_ops::preserve_existing_paseo(&config.paseo_home) {
        let mut cmd = Command::new(hexu_exe);
        cmd.args(["plugins", "sync", "--home"])
            .arg(&config.paseo_home)
            .env("HEXU_PREFIX", &config.prefix);
        match fs_ops::run_command(&mut cmd, 30) {
            Ok(out) if out.status.success() => {}
            Ok(out) => {
                let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                if !msg.is_empty() {
                    warnings.push(format!("bundled plugin sync skipped: {msg}"));
                }
            }
            Err(err) => warnings.push(format!("bundled plugin sync skipped: {err}")),
        }
    }

    let mut skills_cmd = Command::new(hexu_exe);
    skills_cmd
        .args(["skills", "install", "--all"])
        .env("HEXU_PREFIX", &config.prefix)
        .env("PASEO_HOME", &config.paseo_home);
    match fs_ops::run_command(&mut skills_cmd, 30) {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            if !msg.is_empty() {
                warnings.push(format!("bundled skill install skipped: {msg}"));
            }
        }
        Err(err) => warnings.push(format!("bundled skill install skipped: {err}")),
    }
}

pub fn run_install(
    config: &InstallConfig,
    cancelled: &AtomicBool,
    mut on_event: impl FnMut(ProgressEvent),
) -> Result<InstallOutcome> {
    check_cancelled(cancelled)?;
    for component in Component::ALL {
        on_event(ProgressEvent::Step {
            component,
            status: StepStatus::Pending,
        });
    }
    on_event(ProgressEvent::Headline("Checking latest releases".into()));
    on_event(ProgressEvent::OverallPercent(0.02));

    let opt_dir = config.opt_dir();
    let bin_dir = config.bin_dir();
    let _lock = PrefixLock::acquire(&config.prefix.join("opt").join(".hexu.lock"), &opt_dir)?;

    let net = Net {
        timeout_secs: config.timeout_secs,
    };
    let DiscoveredReleases { hexu, ui, daemon } = net.discover_releases()?;
    check_cancelled(cancelled)?;

    let cli_target = hexu.ok_or_else(|| {
        InstallerError::new(
            "not_found",
            format!("no release found for {}", net::hexu_asset()),
        )
        .hint("check https://github.com/maci0/hexu-cli/releases and retry later")
    })?;

    let hexu_exe = install_cli(net, &cli_target, &bin_dir, cancelled, &mut on_event)?;

    let mut warnings = Vec::new();
    let ui_stage_dir = tempfile::tempdir_in(&config.prefix)?;
    let staged_ui = match (ui, net::ui_asset()) {
        (Some(ui_target), Some((_, stored))) if !stored.ends_with(".app") => {
            let staged_path = download_ui_staged(
                net,
                &ui_target,
                ui_stage_dir.path(),
                stored,
                cancelled,
                &mut on_event,
            )?;
            Some((staged_path, stored, ui_target.tag))
        }
        _ => {
            on_event(ProgressEvent::Step {
                component: Component::Ui,
                status: StepStatus::Skipped("Not available for this platform".into()),
            });
            on_event(ProgressEvent::OverallPercent(0.60));
            None
        }
    };

    let (daemon_exe, daemon_tag, ui_exe) = install_daemon_and_place_ui(
        net,
        daemon.as_ref(),
        staged_ui
            .as_ref()
            .map(|(path, stored, tag)| (path.as_path(), *stored, tag.as_str())),
        config,
        cancelled,
        &mut warnings,
        &mut on_event,
    )?;
    let ui_tag = staged_ui.map(|(_, _, tag)| tag);

    check_cancelled(cancelled)?;
    on_event(ProgressEvent::Headline("Finishing setup".into()));
    on_event(ProgressEvent::Step {
        component: Component::Integration,
        status: StepStatus::Active("Updating PATH and shortcuts".into()),
    });
    on_event(ProgressEvent::OverallPercent(0.90));

    if !config.skip_system_integration && fs_ops::env_non_empty("PASEO_HOME").is_none() {
        if let Err(err) = fs_ops::paseo_home::link(&fs_ops::user_home()) {
            warnings.push(format!("could not link ~/.hexu/paseo: {err}"));
        }
    }

    seed_plugins_and_skills(&hexu_exe, config, daemon_exe.is_some(), &mut warnings);

    let path_updated = match win_system::register_user_path(&bin_dir, config.skip_system_integration) {
        Ok(changed) => changed,
        Err(err) => {
            warnings.push(err.message);
            false
        }
    };

    let mut shortcut_path = None;
    let mut url_handlers_registered = false;
    if let Some(ui_path) = &ui_exe {
        match win_system::create_start_menu_shortcut(ui_path, config.skip_system_integration) {
            Ok(path) => shortcut_path = path,
            Err(err) => warnings.push(err.message),
        }
        match win_system::register_url_handlers(ui_path, config.skip_system_integration) {
            Ok(ok) => url_handlers_registered = ok,
            Err(err) => warnings.push(err.message),
        }
    }

    let summary = if path_updated {
        "PATH and shortcuts updated".into()
    } else if config.skip_system_integration || !cfg!(windows) {
        "Configured".into()
    } else {
        "Already on PATH".into()
    };
    on_event(ProgressEvent::Step {
        component: Component::Integration,
        status: StepStatus::Done(summary),
    });
    on_event(ProgressEvent::Headline("hexu is installed".into()));
    on_event(ProgressEvent::OverallPercent(1.0));

    Ok(InstallOutcome {
        prefix: config.prefix.clone(),
        bin_dir,
        hexu_exe,
        hexu_tag: cli_target.tag,
        ui_exe,
        ui_tag,
        daemon_exe,
        daemon_tag,
        path_updated,
        shortcut_path,
        url_handlers_registered,
        warnings,
    })
}

pub fn launch_ui(ui_exe: &Path) -> Result {
    let mut cmd = Command::new(ui_exe);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(DETACHED_PROCESS);
    }
    cmd.spawn()
        .map_err(|err| InstallerError::new("io", format!("could not launch hexu-ui: {err}")))?;
    Ok(())
}

pub fn run_headless(args: &Args) -> i32 {
    if args.show_version {
        println!("hexu-installer {VERSION}");
        return 0;
    }
    if args.show_help {
        print!("{}", help_text());
        return 0;
    }

    let config = InstallConfig::from_args(args);
    let interactive = io::stdin().is_terminal() && !args.yes;
    if !args.yes {
        if !io::stdin().is_terminal() {
            eprintln!("hexu-installer: stdin is not a terminal; pass --yes to install non-interactively");
            return 2;
        }
        println!("hexu installer {VERSION}");
        println!("A blazingly fast home for all your coding agents.\n");
        println!("Install prefix: {}", config.prefix.display());
        println!("Components:");
        for component in Component::ALL {
            println!("  - {}", component.title());
        }
        print!("\nInstall hexu now? [Y/n] ");
        let _ = io::stdout().flush();
        let mut line = String::new();
        if io::stdin().read_line(&mut line).is_err() {
            eprintln!("hexu-installer: could not read response");
            return 1;
        }
        let answer = line.trim().to_ascii_lowercase();
        if !answer.is_empty() && answer != "y" && answer != "yes" {
            println!("Installation cancelled.");
            return 0;
        }
    }

    let cancelled = AtomicBool::new(false);
    let mut last_headline = String::new();
    let result = run_install(&config, &cancelled, |event| match event {
        ProgressEvent::Headline(text) if text != last_headline => {
            println!("==> {text}");
            last_headline = text;
        }
        ProgressEvent::Step { component, status } => match status {
            StepStatus::Done(detail) => println!("  [ok] {}: {detail}", component.title()),
            StepStatus::Skipped(detail) => println!("  [skip] {}: {detail}", component.title()),
            StepStatus::Failed(detail) => eprintln!("  [fail] {}: {detail}", component.title()),
            _ => {}
        },
        _ => {}
    });

    match result {
        Ok(outcome) => {
            println!("\nInstalled hexu {} to {}", outcome.hexu_tag, outcome.prefix.display());
            if let Some(ui_tag) = &outcome.ui_tag {
                println!("  hexu-ui:     {ui_tag}");
            }
            if let Some(daemon_tag) = &outcome.daemon_tag {
                println!("  hexu-server: {daemon_tag}");
            }
            for warning in &outcome.warnings {
                eprintln!("warning: {warning}");
            }
            if !args.no_launch
                && let Some(ui_exe) = &outcome.ui_exe
            {
                let should_launch = if interactive {
                    print!("\nLaunch hexu now? [Y/n] ");
                    let _ = io::stdout().flush();
                    let mut reply = String::new();
                    let _ = io::stdin().read_line(&mut reply);
                    let r = reply.trim().to_ascii_lowercase();
                    r.is_empty() || r == "y" || r == "yes"
                } else {
                    true
                };
                if should_launch {
                    if let Err(err) = launch_ui(ui_exe) {
                        eprintln!("warning: {err}");
                    }
                }
            }
            0
        }
        Err(err) => {
            eprintln!("hexu-installer: {err}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_flags_and_rejects_invalid_options() {
        let parsed = Args::parse(["--yes", "--no-launch", "--dir", "/tmp/hexu-test"]).unwrap();
        assert!(parsed.yes);
        assert!(parsed.no_launch);
        assert_eq!(parsed.dir, Some(PathBuf::from("/tmp/hexu-test")));
        assert!(parsed.wants_console());

        let eq = Args::parse(["--dir=/tmp/custom", "--headless"]).unwrap();
        assert_eq!(eq.dir, Some(PathBuf::from("/tmp/custom")));
        assert!(eq.headless);

        assert!(Args::parse(["--dir"]).is_err());
        assert!(Args::parse(["--dir="]).is_err());
        assert!(Args::parse(["--unknown"]).is_err());
    }

    #[test]
    fn formats_byte_sizes_and_transfer_rates() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(15 * 1024 * 1024), "15.0 MB");
        assert_eq!(
            format_transfer(10 * 1024 * 1024, Some(20 * 1024 * 1024), 5.0 * 1024.0 * 1024.0),
            "10.0 MB / 20.0 MB  (5.0 MB/s)"
        );
    }

    #[test]
    fn gui_copy_and_component_titles_use_hexu_server_not_hexud() {
        assert_eq!(Component::Daemon.title(), "hexu-server background service");
        for component in Component::ALL {
            assert!(
                !component.title().to_ascii_lowercase().contains("hexud"),
                "stale hexud label in component title: {}",
                component.title()
            );
        }

        assert!(
            WELCOME_ITEMS.iter().any(|(name, _)| *name == "hexu-server"),
            "welcome screen must list hexu-server"
        );
        for (name, desc) in WELCOME_ITEMS {
            assert!(
                !name.to_ascii_lowercase().contains("hexud")
                    && !desc.to_ascii_lowercase().contains("hexud"),
                "stale hexud label in welcome item: {name}: {desc}"
            );
        }

        let outcome = InstallOutcome {
            prefix: PathBuf::from(r"C:\Users\Alex\.local"),
            bin_dir: PathBuf::from(r"C:\Users\Alex\.local\bin"),
            hexu_exe: PathBuf::from(r"C:\Users\Alex\.local\bin\hexu.exe"),
            hexu_tag: "hexu-v1.1.7".into(),
            ui_exe: Some(PathBuf::from(r"C:\Users\Alex\.local\opt\hexu\hexu-ui.exe")),
            ui_tag: Some("hexu-ui-v1.2.0".into()),
            daemon_exe: Some(PathBuf::from(r"C:\Users\Alex\.local\opt\hexu\hexu-server.exe")),
            daemon_tag: Some("hexu-server-v0.24.0".into()),
            path_updated: true,
            shortcut_path: Some(PathBuf::from(r"C:\Users\Alex\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\hexu.lnk")),
            url_handlers_registered: true,
            warnings: Vec::new(),
        };
        let rows = done_summary_rows(&outcome);
        assert!(
            rows.iter()
                .any(|(k, v)| *k == "hexu-server" && v == "hexu-server-v0.24.0"),
            "done summary must label server as hexu-server: {rows:?}"
        );
        for (k, v) in &rows {
            assert!(
                !k.to_ascii_lowercase().contains("hexud")
                    && !v.to_ascii_lowercase().contains("hexud"),
                "stale hexud label in done summary row: {k}: {v}"
            );
        }

        let gui_source = include_str!("gui_windows.rs");
        assert!(
            !gui_source.to_ascii_lowercase().contains("hexud"),
            "gui_windows.rs must not contain stale hexud text"
        );
    }
}
