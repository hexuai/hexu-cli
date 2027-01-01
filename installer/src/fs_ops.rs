use std::{
    env, fmt,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::{self, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

#[allow(dead_code)]
#[path = "../../src/install_shared/paseo_home.rs"]
pub mod paseo_home;

pub const EXE: &str = env::consts::EXE_SUFFIX;

#[derive(Debug, Clone)]
pub struct InstallerError {
    pub kind: &'static str,
    pub message: String,
    pub hint: Option<String>,
}

impl InstallerError {
    pub fn new(kind: &'static str, message: impl ToString) -> Self {
        Self {
            kind,
            message: message.to_string(),
            hint: None,
        }
    }

    pub fn hint(mut self, hint: impl ToString) -> Self {
        self.hint = Some(hint.to_string());
        self
    }

    pub fn cancelled() -> Self {
        Self::new("cancelled", "installation cancelled")
    }
}

impl fmt::Display for InstallerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)?;
        if let Some(hint) = &self.hint {
            write!(f, "\n{hint}")?;
        }
        Ok(())
    }
}

impl From<io::Error> for InstallerError {
    fn from(err: io::Error) -> Self {
        let base = Self::new("io", err.to_string());
        match err.kind() {
            io::ErrorKind::PermissionDenied => base.hint("check permissions on the install folder"),
            io::ErrorKind::StorageFull => base.hint("free disk space and try again"),
            _ => base,
        }
    }
}

pub type Result<T = ()> = std::result::Result<T, InstallerError>;

pub fn env_non_empty(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.is_empty())
}

pub fn user_home() -> PathBuf {
    env::home_dir().unwrap_or_default()
}

pub fn resolve_path(path: impl AsRef<Path>) -> PathBuf {
    let mut out = PathBuf::new();
    let base = env::current_dir().unwrap_or_default();
    for part in base.join(path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

pub fn default_prefix() -> PathBuf {
    resolve_path(
        env::var_os("HEXU_PREFIX")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| user_home().join(".local")),
    )
}

pub fn default_paseo_home() -> PathBuf {
    match env_non_empty("PASEO_HOME") {
        Some(dir) => {
            if dir == "~" {
                user_home()
            } else if let Some(tail) = dir.strip_prefix("~/") {
                user_home().join(tail)
            } else {
                resolve_path(dir)
            }
        }
        None => paseo_home::linked(&user_home()),
    }
}

pub fn read_text(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok()
}

pub fn read_tag(path: impl AsRef<Path>) -> Option<String> {
    read_text(path).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

pub fn list_dir(path: impl AsRef<Path>) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    paths
}

pub fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    fs::set_permissions(_path, fs::Permissions::from_mode(_mode))?;
    Ok(())
}

pub fn mkdir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(path)
}

pub fn sync_dir(_path: &Path) {
    #[cfg(unix)]
    let _ = File::open(_path).and_then(|file| file.sync_all());
}

pub fn sync_tree(path: &Path) -> Result {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_tree(&entry.path())?;
        } else if kind.is_file() {
            OpenOptions::new()
                .read(true)
                .write(cfg!(windows))
                .open(entry.path())?
                .sync_all()?;
        }
    }
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    Ok(())
}

pub fn atomic_write(
    path: &Path,
    permissions: u32,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> Result {
    let parent = path.parent().unwrap_or(Path::new("."));
    mkdir(parent)?;
    let mut draft = tempfile::NamedTempFile::new_in(parent)?;
    write(draft.as_file_mut())?;
    set_mode(draft.path(), permissions)?;
    draft.as_file().sync_all()?;
    draft.persist(path).map_err(|err| err.error)?;
    sync_dir(parent);
    Ok(())
}

pub fn write_private(path: &Path, data: impl AsRef<[u8]>) -> Result {
    atomic_write(path, 0o600, |file| file.write_all(data.as_ref()))
}

#[cfg(unix)]
pub fn atomic_symlink(target: &Path, link: &Path) -> Result {
    let parent = link.parent().unwrap_or(Path::new("."));
    mkdir(parent)?;
    let dir = tempfile::tempdir_in(parent)?;
    let tmp = dir.path().join("link");
    std::os::unix::fs::symlink(target, &tmp)?;
    fs::rename(tmp, link)?;
    sync_dir(parent);
    Ok(())
}

pub fn link_path(bin_dir: &Path, name: &str) -> PathBuf {
    bin_dir.join(if cfg!(windows) {
        format!("{name}.cmd")
    } else {
        name.to_owned()
    })
}

pub fn create_launcher(target: &Path, link: &Path) -> Result {
    #[cfg(unix)]
    {
        atomic_symlink(target, link)
    }
    #[cfg(windows)]
    {
        write_private(
            link,
            format!("@echo off\r\nREM hexu\r\n\"{}\" %*\r\n", target.display()),
        )
    }
}

pub fn launcher_target(opt_dir: &Path, bin_dir: &Path, name: &str) -> Option<PathBuf> {
    let link = link_path(bin_dir, name);
    link.symlink_metadata().ok()?;
    #[cfg(unix)]
    let target = fs::read_link(&link).ok().filter(|t| {
        if name == "hexu-ui" {
            t.starts_with(opt_dir)
        } else {
            ["paseo", "hexud", "hexu-server"]
                .iter()
                .any(|n| *t == opt_dir.join("current").join(n))
        }
    });
    #[cfg(windows)]
    let target = read_text(&link)
        .and_then(|s| {
            s.strip_prefix("@echo off\r\nREM hexu\r\n\"")?
                .strip_suffix("\" %*\r\n")
                .map(PathBuf::from)
        })
        .filter(|t| {
            t.parent().and_then(Path::parent) == Some(opt_dir)
                && t.file_name().is_some_and(|n| {
                    if name == "hexu-ui" {
                        n == "hexu-ui.exe"
                    } else {
                        n == "hexud.exe" || n == "paseo.exe" || n == "hexu-server.exe"
                    }
                })
        });
    Some(target.unwrap_or_default())
}

pub fn is_foreign_launcher(opt_dir: &Path, bin_dir: &Path, name: &str) -> bool {
    launcher_target(opt_dir, bin_dir, name).is_some_and(|t| t.as_os_str().is_empty())
}

pub fn replace_executable(staged: &Path, target: &Path) -> Result {
    let parent = target
        .parent()
        .ok_or_else(|| InstallerError::new("io", format!("{} has no parent directory", target.display())))?;
    mkdir(parent)?;
    set_mode(staged, 0o755)?;
    OpenOptions::new()
        .read(true)
        .write(cfg!(windows))
        .open(staged)?
        .sync_all()?;
    #[cfg(windows)]
    {
        recover_executable(target)?;
        let old = old_executable(target);
        let ready = staged.with_extension("ready.exe");
        rename_scanned(staged, &ready)?;
        if target.try_exists()? {
            if old.try_exists()? {
                let _ = fs::remove_file(&old);
            }
            rename_scanned(target, &old)?;
        }
        if let Err(err) = rename_scanned(&ready, target) {
            if let Err(restore) = recover_executable(target) {
                return Err(InstallerError::new(
                    "io",
                    format!("{err}; could not restore {}: {restore}", old.display()),
                ));
            }
            return Err(err.into());
        }
        let _ = fs::remove_file(&old);
    }
    #[cfg(unix)]
    fs::rename(staged, target)?;
    sync_dir(parent);
    Ok(())
}

#[cfg(windows)]
fn old_executable(target: &Path) -> PathBuf {
    let mut old = target.as_os_str().to_owned();
    old.push(".old");
    old.into()
}

#[cfg(windows)]
pub fn recover_executable(target: &Path) -> io::Result<()> {
    let old = old_executable(target);
    if !target.try_exists()? && old.try_exists()? {
        rename_scanned(&old, target)?;
    }
    Ok(())
}

#[cfg(windows)]
fn rename_scanned(from: &Path, to: &Path) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match fs::rename(from, to) {
            Err(err)
                if matches!(err.raw_os_error(), Some(5 | 32 | 33)) && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

pub fn release_bin(dir: &Path) -> Option<PathBuf> {
    ["hexud", "hexu-server", "paseo"]
        .map(|name| dir.join(format!("{name}{EXE}")))
        .into_iter()
        .find(|p| p.is_file())
}

pub fn preserve_existing_paseo(home: &Path) -> bool {
    let plugins = home.join("plugins");
    let managed = [home, &plugins]
        .iter()
        .any(|p| p.join(".hexu-seeded.json").exists())
        || list_dir(&plugins).iter().any(|p| {
            p.symlink_metadata().is_ok_and(|m| m.is_dir())
                && !p.file_name().unwrap().to_string_lossy().starts_with('.')
                && p.join(".hexu-bundled").exists()
        });
    home.exists()
        && !managed
        && [
            "config.json",
            "paseo.db",
            "daemon.sqlite",
            "daemon.pid",
            "paseo.pid",
            "daemon.sock",
            "paseo.sock",
        ]
        .iter()
        .any(|name| home.join(name).symlink_metadata().is_ok())
}

#[cfg(unix)]
fn same_lock_file(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let opened = file.metadata()?;
    let named = path.symlink_metadata()?;
    Ok((opened.dev(), opened.ino()) == (named.dev(), named.ino()))
}

#[cfg(windows)]
fn same_lock_file(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let identity = |file: &File| {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    };
    Ok(identity(file)? == identity(&File::open(path)?)?)
}

pub struct PrefixLock(File);

impl PrefixLock {
    pub fn acquire(path: &Path, label: &Path) -> Result<Self> {
        use std::io::Seek as _;
        let parent = path.parent().unwrap_or(Path::new("."));
        mkdir(parent)?;
        let locked = || {
            InstallerError::new(
                "locked",
                format!("another hexu process is updating {}", label.display()),
            )
            .hint("wait for it to finish and try again")
        };
        for _ in 0..5 {
            let mut options = OpenOptions::new();
            options.read(true).write(true).create(true).truncate(false);
            #[cfg(unix)]
            options.mode(0o600);
            let mut file = options.open(path)?;
            match file.try_lock() {
                Ok(()) => {}
                Err(fs::TryLockError::WouldBlock) => return Err(locked()),
                Err(fs::TryLockError::Error(err)) => return Err(err.into()),
            }
            match same_lock_file(&file, path) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err.into()),
            }
            file.rewind()?;
            let record = format!("{}\n\nflock\n", process::id());
            file.write_all(record.as_bytes())?;
            file.set_len(record.len() as u64)?;
            file.sync_all()?;
            sync_dir(parent);
            return Ok(Self(file));
        }
        Err(locked())
    }
}

impl Drop for PrefixLock {
    fn drop(&mut self) {
        let _ = self.0.set_len(0);
        let _ = self.0.sync_all();
        let _ = self.0.unlock();
    }
}

pub fn run_command(command: &mut Command, timeout_secs: u64) -> io::Result<Output> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let drain = |mut pipe: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut data = Vec::new();
            let _ = pipe.read_to_end(&mut data);
            data
        })
    };
    let out = drain(Box::new(child.stdout.take().unwrap()));
    let err = drain(Box::new(child.stderr.take().unwrap()));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= Duration::from_secs(timeout_secs) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(10));
    };
    Ok(Output {
        status,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    })
}
