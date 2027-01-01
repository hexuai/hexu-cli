use super::*;
use std::fs::{File, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

/// Why git could not run at all.
pub fn git_not_run(e: io::Error) -> Error {
    match e.kind() {
        io::ErrorKind::NotFound => error("not_found", "git is not installed").hint("install git and try again"),
        io::ErrorKind::TimedOut => error("timeout", "git took too long").hint("check the network and try again"),
        _ => error("io", format!("could not run git: {e}")),
    }
}
/// `what` went wrong, with the first error that git printed. URLs with credentials are left out.
pub fn git_failure(what: &str, stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let Some(reason) = text
        .lines()
        .find_map(|l| l.strip_prefix("fatal: ").or_else(|| l.strip_prefix("error: ")))
    else {
        return what.into();
    };
    let reason = reason
        .split(' ')
        .map(|w| if w.contains("://") && w.contains('@') { "<url>" } else { w })
        .collect::<Vec<_>>()
        .join(" ");
    let reason: String = reason.chars().filter(|c| !c.is_control()).take(300).collect();
    format!("{what}: {reason}")
}
pub fn read(p: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(p).ok()
}
pub fn tag(p: impl AsRef<Path>) -> Option<String> {
    read(p).map(|t| t.trim().to_owned())
}
pub fn list(p: impl AsRef<Path>) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths
}
pub fn mode(_path: &Path, _mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    fs::set_permissions(_path, fs::Permissions::from_mode(_mode))?;
    Ok(())
}
pub fn mkdir(p: &Path) -> io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    b.mode(0o700);
    b.create(p)
}
pub fn sync_dir(_p: &Path) {
    #[cfg(unix)]
    let _ = File::open(_p).and_then(|f| f.sync_all());
}
pub fn sync_tree(p: &Path) -> Result {
    for e in fs::read_dir(p)? {
        let e = e?;
        let kind = e.file_type()?;
        if kind.is_dir() {
            sync_tree(&e.path())?
        } else if kind.is_file() {
            OpenOptions::new()
                .read(true)
                .write(cfg!(windows))
                .open(e.path())?
                .sync_all()?
        }
    }
    #[cfg(unix)]
    File::open(p)?.sync_all()?;
    Ok(())
}
pub fn atomic(
    p: &Path,
    permissions: u32,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> Result {
    atomic_if(p, permissions, write, || Ok(true)).map(drop)
}
pub fn atomic_if(
    p: &Path,
    permissions: u32,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    still_current: impl FnOnce() -> io::Result<bool>,
) -> Result<bool> {
    let parent = p.parent().unwrap_or(Path::new("."));
    mkdir(parent)?;
    let mut draft = tempfile::NamedTempFile::new_in(parent)?;
    write(draft.as_file_mut())?;
    mode(draft.path(), permissions)?;
    draft.as_file().sync_all()?;
    if !still_current()? {
        return Ok(false);
    }
    draft.persist(p).map_err(|e| e.error)?;
    sync_dir(parent);
    Ok(true)
}
pub fn private(p: &Path, data: impl AsRef<[u8]>) -> Result {
    atomic(p, 0o600, |f| f.write_all(data.as_ref()))
}
pub fn save(p: &Path, data: &Json) -> Result {
    private(p, format!("{data:#}\n"))
}
#[cfg(unix)]
pub fn symlink(target: &Path, p: &Path) -> Result {
    let parent = p.parent().unwrap();
    mkdir(parent)?;
    let dir = tempfile::tempdir_in(parent)?;
    let tmp = dir.path().join("link");
    std::os::unix::fs::symlink(target, &tmp)?;
    fs::rename(tmp, p)?;
    sync_dir(parent);
    Ok(())
}
pub fn replace(staged: &Path, target: &Path, _running: bool) -> Result {
    mode(staged, 0o755)?;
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
        // Windows cannot replace a running executable in a single rename.
        if target.try_exists()? {
            if old.try_exists()? {
                fs::remove_file(&old)?;
            }
            rename_scanned(target, &old)?;
        }
        if let Err(error) = rename_scanned(&ready, target) {
            if let Err(restore) = recover_executable(target) {
                return Err(super::error(
                    "io",
                    format!("{error}; could not restore {}: {restore}", old.display()),
                ));
            }
            return Err(error.into());
        }
        if !_running
            && let Err(error) = fs::remove_file(&old)
            && error.kind() != io::ErrorKind::NotFound
        {
            warn(format!("could not remove {}: {error}", old.display()));
        }
    }
    #[cfg(unix)]
    fs::rename(staged, target)?;
    sync_dir(target.parent().unwrap());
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

/// Whether a process runs the program at `p`, also one that hides what it runs. The system refuses to
/// open such a file for writing.
pub fn busy(p: &Path) -> bool {
    #[cfg(unix)]
    if p.metadata()
        .is_ok_and(|m| m.permissions().mode() & 0o111 == 0)
    {
        return false;
    }
    OpenOptions::new().write(true).open(p).is_err_and(|e| {
        // The second is a sharing violation of Windows.
        e.kind() == io::ErrorKind::ExecutableFileBusy
            || cfg!(windows) && e.raw_os_error() == Some(32)
    })
}
pub fn alive(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as i32, 0) == 0
            || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::{Foundation::*, System::Threading::*};
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0;
        let running = GetExitCodeProcess(h, &mut code) != 0 && code == 259;
        CloseHandle(h);
        running
    }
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

pub struct Lock(File);

fn legacy_owner(raw: &str) -> bool {
    raw.lines().nth(2) != Some("flock")
        && raw
            .lines()
            .next()
            .and_then(|line| line.trim().parse().ok())
            .is_some_and(alive)
}

impl Lock {
    pub fn is_held(path: &Path) -> bool {
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(err) => return err.kind() != io::ErrorKind::NotFound,
        };
        if file.try_lock_shared().is_err() {
            return true;
        }
        let mut raw = String::new();
        file.read_to_string(&mut raw).is_err() || legacy_owner(&raw)
    }

    pub fn acquire(path: &Path, label: &Path) -> Result<Self> {
        use std::io::Seek as _;
        let parent = path.parent().unwrap();
        mkdir(parent)?;
        let locked = || {
            error(
                "locked",
                format!("another hexu is changing {}", label.display()),
            )
            .hint("try again when it is done")
        };
        for _ in 0..5 {
            let mut options = OpenOptions::new();
            options.read(true).write(true).create(true).truncate(false);
            #[cfg(unix)]
            options.mode(0o600);
            let mut file = options.open(path)?;
            match file.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => return Err(locked()),
                Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
            }
            match same_lock_file(&file, path) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            }
            let mut raw = String::new();
            file.read_to_string(&mut raw).map_err(|e| {
                error("io", format!("cannot read lock {}: {e}", path.display()))
                    .hint("run hexu doctor and check the lock file before retrying")
            })?;
            if legacy_owner(&raw) {
                return Err(locked());
            }
            file.rewind()?;
            let record = format!("{}\n\nflock\n", process::id());
            file.write_all(record.as_bytes())?;
            file.set_len(record.len() as u64)?;
            file.sync_all()?;
            match same_lock_file(&file, path) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            }
            sync_dir(parent);
            return Ok(Self(file));
        }
        Err(locked())
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.set_len(0);
        let _ = self.0.sync_all();
        let _ = self.0.unlock();
    }
}

fn wait(mut child: process::Child, seconds: u64) -> io::Result<process::ExitStatus> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if start.elapsed() >= Duration::from_secs(seconds) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

pub fn background(command: &mut Command, seconds: u64) -> io::Result<process::Output> {
    use std::io::Seek;
    let mut log = tempfile::tempfile()?;
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log.try_clone()?)
        .spawn()?;
    let status = wait(child, seconds)?;
    let mut stderr = vec![];
    if !status.success() {
        log.rewind()?;
        log.take(65536).read_to_end(&mut stderr)?;
    }
    Ok(process::Output {
        status,
        stdout: vec![],
        stderr,
    })
}

pub fn run(command: &mut Command, seconds: u64) -> io::Result<process::Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let drain = |mut pipe: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut data = vec![];
            let _ = pipe.read_to_end(&mut data);
            data
        })
    };
    let out = drain(Box::new(child.stdout.take().unwrap()));
    let err = drain(Box::new(child.stderr.take().unwrap()));
    let status = wait(child, seconds)?;
    Ok(process::Output {
        status,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aborted_write() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("file");
        private(&p, "original").unwrap();
        assert!(
            atomic(&p, 0o600, |f| {
                f.write_all(b"half")?;
                Err(io::Error::other("fault"))
            })
            .is_err()
        );
        assert_eq!(read(p).unwrap(), "original");
        assert_eq!(list(tmp.path()).len(), 1);
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_is_busy_while_it_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let prog = tmp.path().join("prog");
        // A process that another thread starts has the open files of this one for a moment, and a program
        // that is open for writing does not start.
        let copied = Command::new("cp").arg("/usr/bin/sleep").arg(&prog).status();
        assert!(copied.unwrap().success());
        let mut child = Command::new(&prog).arg("30").spawn().unwrap();
        assert!(busy(&prog));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!busy(&prog) && !busy(&tmp.path().join("none")));
    }
    #[test]
    fn released_kernel_lock_beats_a_reused_pid_but_respects_legacy_owners() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        private(&path, format!("{}\nlegacy-token\n", process::id())).unwrap();
        assert!(matches!(
            Lock::acquire(&path, &path),
            Err(Error { kind: "locked", .. })
        ));
        private(&path, format!("{}\nstale-token\nflock\n", process::id())).unwrap();
        let lock = Lock::acquire(&path, &path).unwrap();
        let child = Command::new(env::current_exe().unwrap())
            .args(["--exact", "files::tests::lock_competitor", "--nocapture"])
            .env("HEXU_TEST_LOCK_PATH", &path)
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stdout)
        );
        assert!(String::from_utf8_lossy(&child.stdout).contains("competing lock rejected"));
        drop(lock);
        assert_eq!(read(&path).as_deref(), Some(""));
        Lock::acquire(&path, &path).unwrap();
    }

    #[test]
    fn lock_competitor() {
        if let Some(path) = env::var_os("HEXU_TEST_LOCK_PATH") {
            let path = Path::new(&path);
            assert!(matches!(
                Lock::acquire(path, path),
                Err(Error { kind: "locked", .. })
            ));
            println!("competing lock rejected");
        }
    }

    #[test]
    fn publish_failure_cleans_up_the_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("file");
        fs::create_dir(&target).unwrap();
        assert!(private(&target, "bytes").is_err());
        assert!(target.is_dir());
        assert_eq!(list(dir.path()), [target])
    }
}
