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
/// Puts the program `staged` in place of `target`, which may run.
pub fn replace(staged: &Path, target: &Path) -> Result {
    mode(staged, 0o755)?;
    OpenOptions::new()
        .read(true)
        .write(cfg!(windows))
        .open(staged)?
        .sync_all()?;
    #[cfg(windows)]
    {
        swap(staged, target)?;
        sweep_executable(target);
    }
    #[cfg(unix)]
    fs::rename(staged, target)?;
    sync_dir(target.parent().unwrap());
    Ok(())
}

/// Windows neither overwrites nor deletes the only name of a running program. It does replace one of
/// several names, so the old program gets a second one first and `target` always names a whole program.
#[cfg(windows)]
fn swap(staged: &Path, target: &Path) -> io::Result<()> {
    recover_executable(target)?;
    if !target.try_exists()? {
        return rename_scanned(staged, target);
    }
    let aside = set_aside(target)
        .skip(1)
        .find(|old| !old.exists() || fs::remove_file(old).is_ok())
        .ok_or_else(|| {
            io::Error::other(format!(
                "too many old versions of {} still run",
                target.display()
            ))
        })?;
    if fs::hard_link(target, &aside).is_ok() {
        return rename_scanned(staged, target).inspect_err(|_| {
            let _ = fs::remove_file(&aside);
        });
    }
    // FAT has no second names. If this process ends between the two renames, `recover_executable`
    // of the next update or start of hexu-ui brings the old program back.
    rename_scanned(target, &aside)?;
    rename_scanned(staged, target).map_err(|error| match rename_scanned(&aside, target) {
        Ok(()) => error,
        Err(restore) => io::Error::other(format!(
            "{error}; could not restore {}: {restore}",
            aside.display()
        )),
    })
}

/// The names of replaced programs, which stay until the last process that runs them ends. hexu up to
/// 1.1.10 used the first one. hexu-ui uses the others too (`set_aside` in its `releases.rs`).
#[cfg(windows)]
fn set_aside(target: &Path) -> impl Iterator<Item = PathBuf> {
    let name = target
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    std::iter::once(format!("{name}.old"))
        .chain((0..10).map(move |n| format!(".{name}.{n}.old")))
        .map(move |old| target.with_file_name(old))
}

/// Brings back the latest replaced program if an interrupted update left none at `target`.
#[cfg(windows)]
pub fn recover_executable(target: &Path) -> io::Result<()> {
    if target.try_exists()? {
        return Ok(());
    }
    let latest = set_aside(target)
        .filter_map(|old| Some((old.metadata().ok()?.modified().ok()?, old)))
        .max();
    match latest {
        Some((_, old)) => rename_scanned(&old, target),
        None => Ok(()),
    }
}

/// Deletes the replaced programs that no process runs any more.
#[cfg(windows)]
pub fn sweep_executable(target: &Path) {
    if target.is_file() {
        for old in set_aside(target) {
            let _ = fs::remove_file(old);
        }
    }
}

/// Whether a virus scanner or a process that is ending may hold a file, which passes in a moment.
#[cfg(windows)]
fn is_held(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

#[cfg(windows)]
fn until_free<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match attempt() {
            Err(error) if is_held(&error) && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

#[cfg(windows)]
fn rename_scanned(from: &Path, to: &Path) -> io::Result<()> {
    until_free(|| fs::rename(from, to))
}

/// Starts a program that may have been written just now.
pub fn spawn(command: &mut Command) -> io::Result<process::Child> {
    #[cfg(windows)]
    return until_free(|| command.spawn());
    #[cfg(not(windows))]
    command.spawn()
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
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn(command)?;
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

    #[cfg(windows)]
    mod windows {
        use super::*;
        use std::os::windows::fs::OpenOptionsExt as _;
        use std::sync::mpsc::{self, TryRecvError};

        /// A program that runs until its input closes.
        fn program(dir: &Path) -> PathBuf {
            let target = dir.join("app.exe");
            fs::copy(var("ComSpec").unwrap(), &target).unwrap();
            target
        }
        fn start(target: &Path) -> process::Child {
            Command::new(target)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        }
        fn stop(mut child: process::Child) {
            drop(child.stdin.take());
            child.wait().unwrap();
        }
        fn olds(target: &Path) -> Vec<PathBuf> {
            set_aside(target).filter(|p| p.exists()).collect()
        }
        fn staged(dir: &Path, body: &str) -> PathBuf {
            let staged = dir.join("staged.exe");
            fs::write(&staged, body).unwrap();
            staged
        }

        #[test]
        fn a_running_program_is_replaced_again_and_again_and_swept_once_it_ends() {
            let dir = tempfile::tempdir().unwrap();
            let target = program(dir.path());
            let bytes = fs::read(&target).unwrap();
            let mut running = vec![];
            for count in 1..=3 {
                running.push(start(&target));
                let next = dir.path().join("next.exe");
                fs::write(&next, &bytes).unwrap();
                replace(&next, &target).unwrap();
                assert_eq!(olds(&target).len(), count);
            }
            assert!(running.iter_mut().all(|c| c.try_wait().unwrap().is_none()));
            running.into_iter().for_each(stop);
            replace(&staged(dir.path(), "new"), &target).unwrap();
            assert_eq!(read(&target).unwrap(), "new");
            assert_eq!(list(dir.path()), [target]);
        }

        #[test]
        fn a_running_program_never_lacks_its_name() {
            let dir = tempfile::tempdir().unwrap();
            let target = program(dir.path());
            let running = start(&target);
            thread::scope(|s| {
                let (watching, completion) = mpsc::channel::<()>();
                let watched = &target;
                let watch = s.spawn(move || {
                    let (mut looks, mut missing) = (0u32, 0u32);
                    while matches!(completion.try_recv(), Err(TryRecvError::Empty)) {
                        looks += 1;
                        let found = watched.symlink_metadata();
                        missing += u32::from(found.is_err_and(|e| e.kind() == io::ErrorKind::NotFound));
                    }
                    (looks, missing)
                });
                for n in 0..200 {
                    replace(&staged(dir.path(), &n.to_string()), &target).unwrap();
                }
                drop(watching);
                let (looks, missing) = watch.join().unwrap();
                assert!(looks > 1000, "{looks} looks");
                assert_eq!(missing, 0, "of {looks} looks");
            });
            stop(running);
        }

        #[test]
        fn an_interrupted_update_goes_back_to_the_latest_program() {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("app.exe");
            for (name, body, age) in [("app.exe.old", "1", 30), (".app.exe.0.old", "3", 10), (".app.exe.1.old", "2", 20)] {
                let old = dir.path().join(name);
                fs::write(&old, body).unwrap();
                let then = std::time::SystemTime::now() - Duration::from_secs(age);
                OpenOptions::new().write(true).open(&old).unwrap().set_modified(then).unwrap();
            }
            recover_executable(&target).unwrap();
            assert_eq!(read(&target).unwrap(), "3");
            sweep_executable(&target);
            assert_eq!(list(dir.path()), [target.clone()]);

            // One that ends after the second name was made has lost nothing.
            fs::hard_link(&target, dir.path().join(".app.exe.0.old")).unwrap();
            recover_executable(&target).unwrap();
            replace(&staged(dir.path(), "4"), &target).unwrap();
            assert_eq!(read(&target).unwrap(), "4");
            assert_eq!(list(dir.path()), [target]);
        }

        #[test]
        fn a_scanner_delays_an_update_and_a_lasting_lock_leaves_the_program() {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("app.exe");
            fs::write(&target, "old").unwrap();
            let hold = || {
                // Without sharing, like a scanner.
                OpenOptions::new().read(true).share_mode(1).open(&target).unwrap()
            };
            let held = hold();
            let scanner = thread::spawn(move || {
                thread::sleep(Duration::from_millis(600));
                drop(held);
            });
            replace(&staged(dir.path(), "new"), &target).unwrap();
            scanner.join().unwrap();
            assert_eq!(read(&target).unwrap(), "new");

            let held = hold();
            let error = replace(&staged(dir.path(), "newer"), &target).unwrap_err();
            assert_eq!(read(&target).unwrap(), "new", "{}", error.message);
            assert!(olds(&target).is_empty());
            drop(held);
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
