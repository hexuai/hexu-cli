//! The state folder of hexu and the Paseo home in it, shared with upstream Paseo.
//!
//! `~/.hexu/server/paseo` and `~/.paseo` are one folder under two names, so `hexu-server` and
//! upstream Paseo can take turns on the same sessions and workspaces. Whichever exists first is the
//! folder and the other links to it. It is one link to the whole folder: Paseo replaces files by
//! renaming over them, which would turn a link to a single file into a copy, and SQLite needs its log
//! beside the database. The shared `paseo.pid` also keeps two daemons from opening one database.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::{env, fs, io};

fn setting(name: &str) -> Option<OsString> {
    env::var_os(name).filter(|value| !value.is_empty())
}

/// An absolute path without `.` and `..`. Links stay as they are.
fn absolute(path: &Path, base: &Path) -> PathBuf {
    let mut out = PathBuf::new();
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

/// A path from a setting, where `~` is the folder of the user.
fn expand(dir: &Path, user: &Path) -> PathBuf {
    match dir.strip_prefix("~") {
        Ok(tail) => user.join(tail),
        Err(_) => absolute(dir, &env::current_dir().unwrap_or_default()),
    }
}

/// `HEXU_HOME`, or `.hexu` in the folder of the user.
pub fn hexu_home(user: &Path) -> PathBuf {
    match setting("HEXU_HOME") {
        Some(dir) => expand(Path::new(&dir), user),
        None => user.join(".hexu"),
    }
}

/// Returns whether `path` is a symlink or (on Windows) an NTFS directory junction.
pub fn is_link(path: &Path) -> bool {
    fs::read_link(path).is_ok()
}

/// Strips a Windows `\\?\` verbatim drive or UNC prefix returned by `fs::read_link`
/// for NTFS junctions while leaving volume GUID paths intact.
pub fn strip_verbatim_prefix_str(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if rest.len() >= 4
            && rest[..4].eq_ignore_ascii_case(r"UNC\")
        {
            return format!(r"\\{}", &rest[4..]);
        }
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            return rest.to_owned();
        }
    }
    raw.to_owned()
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    match path.to_str() {
        Some(raw) => PathBuf::from(strip_verbatim_prefix_str(raw)),
        None => path.to_path_buf(),
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn is_windows_drive_root(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\'
}

/// Normalizes a Windows path for junction target construction and case-insensitive comparison.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn normalize_windows_path(raw: &str) -> String {
    let stripped = strip_verbatim_prefix_str(raw.trim());
    let mut normalized = stripped.replace('/', "\\");
    while normalized.ends_with('\\') && !is_windows_drive_root(&normalized) {
        normalized.pop();
    }
    normalized
}

/// Compares two Windows paths ignoring verbatim `\\?\` prefixes, slash direction,
/// trailing backslashes, and ASCII casing.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn same_windows_path(a: &str, b: &str) -> bool {
    normalize_windows_path(a).eq_ignore_ascii_case(&normalize_windows_path(b))
}

/// Compares two filesystem paths, handling Windows junction normalization rules.
pub fn same_path(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        if let (Some(sa), Some(sb)) = (a.to_str(), b.to_str()) {
            return same_windows_path(sa, sb);
        }
    }
    a == b
}

/// Reads a symlink or Windows NTFS junction target with any verbatim `\\?\` drive prefix removed.
pub fn read_link_target(link: &Path) -> io::Result<PathBuf> {
    fs::read_link(link).map(|target| strip_verbatim_prefix(&target))
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// Whether both paths lead to one existing folder.
fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Where a link leads, one step only.
fn target(link: &Path) -> Option<PathBuf> {
    let target = read_link_target(link).ok()?;
    Some(absolute(&target, link.parent()?))
}

/// The home that `PASEO_HOME` names. `HEXU_HOME` goes first. None if it names the default home, as
/// for an agent of either daemon, which inherits the variable.
pub fn named(user: &Path) -> Option<PathBuf> {
    if setting("HEXU_HOME").is_some() {
        return None;
    }
    let dir = expand(Path::new(&setting("PASEO_HOME")?), user);
    (!Layout::new(user).is_default(&dir)).then_some(dir)
}

/// The names of the Paseo home.
pub struct Layout {
    /// `~/.hexu/server/paseo`, the name that hexu uses and shows.
    pub home: PathBuf,
    /// `~/.paseo`, the name that upstream Paseo uses.
    pub upstream: PathBuf,
    /// `~/.hexu/paseo`, the link of hexu 1.1.10 and older. hexu-ui still follows it.
    legacy: PathBuf,
}

impl Layout {
    pub fn new(user: &Path) -> Self {
        let layout = Self::at(&hexu_home(user), user.join(".paseo"));
        // With both variables set, `PASEO_HOME` is where upstream Paseo keeps its data.
        match (setting("HEXU_HOME"), setting("PASEO_HOME")) {
            (Some(_), Some(dir)) => {
                let dir = expand(Path::new(&dir), user);
                if dir.starts_with(&layout.home) || layout.home.starts_with(&dir) {
                    layout
                } else {
                    Self { upstream: dir, ..layout }
                }
            }
            _ => layout,
        }
    }

    fn at(hexu: &Path, upstream: PathBuf) -> Self {
        Self {
            home: hexu.join("server").join("paseo"),
            upstream,
            legacy: hexu.join("paseo"),
        }
    }

    fn is_default(&self, dir: &Path) -> bool {
        let current = self.current();
        same_path(dir, &self.home)
            || same_path(dir, &self.upstream)
                && (same_path(&current, dir) || same_dir(&current, dir))
    }

    /// The folder with data from before `home` existed.
    fn existing(&self) -> Option<PathBuf> {
        let dir = match target(&self.legacy) {
            Some(dir) => dir,
            None if self.legacy.is_dir() => self.legacy.clone(),
            None => self.upstream.clone(),
        };
        let gone = same_path(&dir, &self.upstream)
            && (!exists(&dir) || target(&dir).is_some_and(|to| same_path(&to, &self.home)));
        (!gone && !same_path(&dir, &self.home)).then_some(dir)
    }

    /// The home to use now. Changes nothing.
    pub fn current(&self) -> PathBuf {
        if exists(&self.home) {
            return self.home.clone();
        }
        self.existing().unwrap_or_else(|| self.home.clone())
    }

    /// Makes `home` and `upstream` one folder. Returns whether `home` is new.
    ///
    /// Two folders that both hold data stay as they are, see `split`. Fails with `NotFound` if a link
    /// leads to a folder that is gone, such as one on a drive that is not connected: starting a daemon
    /// there would begin an empty home.
    pub fn link(&self) -> io::Result<bool> {
        let new = !exists(&self.home);
        if new {
            match self.existing() {
                Some(dir) if dir.is_dir() => {
                    private_dir(self.home.parent().unwrap_or(&self.home))?;
                    link_once(&dir, &self.home)?;
                }
                Some(dir) => return Err(missing(&self.home, &dir)),
                None => private_dir(&self.home)?,
            }
        } else if !self.home.is_dir() {
            match target(&self.home) {
                Some(dir) if same_path(&dir, &self.upstream) && !exists(&dir) => private_dir(&dir)?,
                Some(dir) => return Err(missing(&self.home, &dir)),
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("{} is not a folder or a link to one", self.home.display()),
                    ));
                }
            }
        }
        if !exists(&self.upstream) {
            private_dir(self.upstream.parent().unwrap_or(&self.upstream))?;
            link_once(&self.home, &self.upstream)?;
        }
        Ok(new)
    }

    /// Whether `home` and `upstream` are one folder.
    pub fn shared(&self) -> bool {
        same_dir(&self.home, &self.upstream)
    }

    /// Whether `home` and `upstream` are two folders, so the daemons see different sessions.
    pub fn split(&self) -> bool {
        self.home.is_dir() && self.upstream.is_dir() && !self.shared()
    }

    /// `path` below `home` if it uses another name of that folder. Other links stay as they are.
    pub fn rebase(&self, path: &Path) -> PathBuf {
        for name in [&self.upstream, &self.legacy] {
            if let Ok(rest) = path.strip_prefix(name)
                && same_dir(name, &self.home)
            {
                // An empty `rest` would add a separator.
                return if rest.as_os_str().is_empty() {
                    self.home.clone()
                } else {
                    self.home.join(rest)
                };
            }
        }
        path.to_path_buf()
    }

    /// The other names of the folder that is the home now.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn aliases(&self) -> Vec<PathBuf> {
        let current = self.current();
        [&self.upstream, &self.legacy]
            .into_iter()
            .filter(|name| same_dir(name, &current))
            .cloned()
            .collect()
    }

    /// Whether the folder itself is at `upstream`, and `home` links to it.
    pub fn movable(&self) -> bool {
        is_link(&self.home) && !is_link(&self.upstream) && self.shared()
    }

    /// Moves the folder from `upstream` to `home` and leaves a link. No daemon may use it. If this is
    /// interrupted, `link` completes it.
    pub fn relocate(&self) -> io::Result<()> {
        if !self.movable() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a folder that can move", self.upstream.display()),
            ));
        }
        unlink_dir(&self.home)?;
        let moved = fs::rename(&self.upstream, &self.home).and_then(|()| {
            link_dir(&self.home, &self.upstream).inspect_err(|_| {
                let _ = fs::rename(&self.home, &self.upstream);
            })
        });
        if moved.is_err() && !exists(&self.home) {
            let _ = link_dir(&self.upstream, &self.home);
        }
        moved
    }
}

fn missing(link: &Path, dir: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("{} leads to {}, which is not a folder", link.display(), dir.display()),
    )
}

/// Creates a link unless another hexu was faster.
fn link_once(target: &Path, link: &Path) -> io::Result<()> {
    match link_dir(target, link) {
        Err(_) if link.is_dir() => Ok(()),
        done => done,
    }
}

/// Removes a link to a folder, not the folder.
fn unlink_dir(link: &Path) -> io::Result<()> {
    if cfg!(windows) {
        fs::remove_dir(link)
    } else {
        fs::remove_file(link)
    }
}

fn private_dir(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Builds a Win32 `REPARSE_DATA_BUFFER` payload for `FSCTL_SET_REPARSE_POINT`
/// using `IO_REPARSE_TAG_MOUNT_POINT` (`0xA000_0003`) to create an NTFS directory junction.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn build_junction_reparse_buffer(target: &str) -> io::Result<Vec<u8>> {
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    const MAXIMUM_REPARSE_DATA_BUFFER_SIZE: usize = 16 * 1024;

    let normalized = normalize_windows_path(target);
    if normalized.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "junction target path cannot be empty",
        ));
    }

    let (substitute_name, print_name) = if let Some(rest) = normalized.strip_prefix(r"\\?\") {
        (format!(r"\??\{rest}"), normalized.clone())
    } else if let Some(rest) = normalized.strip_prefix(r"\??\") {
        let print = if rest.len() >= 3
            && rest.as_bytes()[0].is_ascii_alphabetic()
            && rest.as_bytes()[1] == b':'
            && rest.as_bytes()[2] == b'\\'
        {
            rest.to_owned()
        } else {
            String::new()
        };
        (normalized.clone(), print)
    } else {
        let bytes = normalized.as_bytes();
        let is_drive_abs = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\';
        if !is_drive_abs {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("junction target must be an absolute local Windows path: {target}"),
            ));
        }
        (format!(r"\??\{normalized}"), normalized)
    };

    let sub_u16: Vec<u16> = substitute_name.encode_utf16().collect();
    let print_u16: Vec<u16> = print_name.encode_utf16().collect();

    let sub_len_bytes = sub_u16
        .len()
        .checked_mul(2)
        .and_then(|n| u16::try_from(n).ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction target is too long"))?;
    let print_offset_bytes = (sub_u16.len() + 1)
        .checked_mul(2)
        .and_then(|n| u16::try_from(n).ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction target is too long"))?;
    let print_len_bytes = print_u16
        .len()
        .checked_mul(2)
        .and_then(|n| u16::try_from(n).ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction target is too long"))?;

    let path_buf_bytes = (sub_u16.len() + 1 + print_u16.len() + 1) * 2;
    let reparse_data_len = 8usize
        .checked_add(path_buf_bytes)
        .and_then(|n| u16::try_from(n).ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction target is too long"))?;
    let total_len = 8usize + reparse_data_len as usize;
    if total_len > MAXIMUM_REPARSE_DATA_BUFFER_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "junction reparse data exceeds Windows limit",
        ));
    }

    let mut buf = Vec::with_capacity(total_len);
    buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buf.extend_from_slice(&reparse_data_len.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    buf.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
    buf.extend_from_slice(&sub_len_bytes.to_le_bytes());
    buf.extend_from_slice(&print_offset_bytes.to_le_bytes());
    buf.extend_from_slice(&print_len_bytes.to_le_bytes());
    for unit in sub_u16 {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    for unit in print_u16 {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    debug_assert_eq!(buf.len(), total_len);
    Ok(buf)
}

#[cfg(unix)]
fn link_dir(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn create_junction(target: &Path, link: &Path) -> io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_SHARE_DELETE: u32 = 0x0000_0004;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: *mut c_void,
        ) -> *mut c_void;
        fn DeviceIoControl(
            h_device: *mut c_void,
            dw_io_control_code: u32,
            lp_in_buffer: *const c_void,
            n_in_buffer_size: u32,
            lp_out_buffer: *mut c_void,
            n_out_buffer_size: u32,
            lp_bytes_returned: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    struct HandleGuard(*mut c_void);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    let abs_target = absolute(target, &env::current_dir().unwrap_or_default());
    let target_str = abs_target.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("junction target is not valid Unicode: {}", abs_target.display()),
        )
    })?;
    let reparse_buf = build_junction_reparse_buffer(target_str)?;

    fs::create_dir(link)?;

    let wide_link: Vec<u16> = link
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe {
        CreateFileW(
            wide_link.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        let err = io::Error::last_os_error();
        let _ = fs::remove_dir(link);
        return Err(err);
    }

    let result = {
        let _guard = HandleGuard(handle);
        let mut bytes_returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_SET_REPARSE_POINT,
                reparse_buf.as_ptr().cast(),
                reparse_buf.len() as u32,
                ptr::null_mut(),
                0,
                &mut bytes_returned,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    };

    if let Err(err) = result {
        let _ = fs::remove_dir(link);
        return Err(err);
    }
    Ok(())
}

/// Windows allows symbolic links only to administrators and in developer mode, while NTFS
/// directory junctions work for standard unprivileged users without console flashing.
#[cfg(windows)]
fn link_dir(target: &Path, link: &Path) -> io::Result<()> {
    if link.symlink_metadata().is_ok()
        && read_link_target(link).is_ok_and(|existing| same_path(&existing, target))
    {
        return Ok(());
    }
    match create_junction(target, link) {
        Ok(()) => Ok(()),
        Err(junction_err) => {
            std::os::windows::fs::symlink_dir(target, link).map_err(|_| junction_err)
        }
    }
}

#[cfg(not(any(unix, windows)))]
fn link_dir(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("hexu-home-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    // Without the variables: in an agent's shell `PASEO_HOME` is the home of a live daemon.
    fn layout(user: &Path) -> Layout {
        Layout::at(&user.join(".hexu"), user.join(".paseo"))
    }

    const FILES: [&str; 5] = [
        "paseo.db",
        "config.json",
        "daemon-keypair.json",
        "hosts.json",
        "plugins/demo/index.server.ts",
    ];

    fn write_all(home: &Path, text: &str) {
        fs::create_dir_all(home.join("plugins/demo")).unwrap();
        for name in FILES {
            // As Paseo writes its files: replaced by a rename.
            fs::write(home.join("next"), text).unwrap();
            fs::rename(home.join("next"), home.join(name)).unwrap();
        }
    }

    fn assert_all(home: &Path, text: &str) {
        for name in FILES {
            assert_eq!(fs::read_to_string(home.join(name)).unwrap(), text, "{name}");
        }
    }

    /// Both daemons write in turn, each through the home it is started with.
    fn take_turns(layout: &Layout) {
        for turn in ["hexu-server", "paseo", "hexu-server again"] {
            let (writer, reader) = if turn == "paseo" {
                (&layout.upstream, &layout.home)
            } else {
                (&layout.home, &layout.upstream)
            };
            write_all(writer, turn);
            assert_all(reader, turn);
            assert!(!layout.link().unwrap(), "a later start changes nothing");
        }
        assert!(layout.shared() && !layout.split());
    }

    #[test]
    fn a_fresh_home_is_shared_with_a_later_paseo() {
        let user = user("fresh");
        let layout = layout(&user);
        assert_eq!(layout.current(), user.join(".hexu/server/paseo"));
        assert!(!user.join(".hexu").exists(), "reading creates nothing");
        assert!(layout.link().unwrap());
        assert!(!is_link(&layout.home) && is_link(&layout.upstream));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for dir in [&layout.home, &user.join(".hexu/server"), &user.join(".hexu")] {
                assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
            }
        }
        take_turns(&layout);
        assert!(!layout.movable());
        fs::remove_dir_all(user).unwrap();
    }

    #[test]
    fn an_existing_paseo_home_stays_and_can_move_later() {
        let user = user("existing");
        let layout = layout(&user);
        write_all(&layout.upstream, "sessions");
        assert_eq!(layout.current(), layout.upstream, "not linked yet");
        assert!(layout.link().unwrap());
        assert!(is_link(&layout.home) && !is_link(&layout.upstream));
        assert_eq!(layout.current(), layout.home, "the link is not followed");
        assert_all(&layout.home, "sessions");
        let plugin = Path::new("plugins/demo");
        assert_eq!(layout.rebase(&layout.upstream), layout.home);
        assert_eq!(layout.rebase(&layout.upstream.join(plugin)), layout.home.join(plugin));
        assert_eq!(layout.rebase(&user.join("other")), user.join("other"));
        take_turns(&layout);

        assert!(layout.movable());
        write_all(&layout.home, "sessions");
        layout.relocate().unwrap();
        assert!(!is_link(&layout.home) && is_link(&layout.upstream));
        assert_all(&layout.home, "sessions");
        assert!(layout.relocate().is_err(), "only once");
        take_turns(&layout);
        fs::remove_dir_all(user).unwrap();
    }

    #[test]
    fn an_interrupted_move_is_completed() {
        let user = user("interrupted");
        let layout = layout(&user);
        // `relocate` stopped before it left a link.
        write_all(&layout.home, "sessions");
        assert!(!layout.link().unwrap());
        assert_all(&layout.upstream, "sessions");
        fs::remove_dir_all(user).unwrap();
    }

    #[test]
    fn the_link_of_an_older_hexu_keeps_its_home() {
        let user = user("legacy");
        let layout = layout(&user);
        fs::create_dir_all(user.join(".hexu")).unwrap();
        write_all(&user.join("drive"), "sessions");
        link_dir(&user.join("drive"), &layout.legacy).unwrap();
        assert_eq!(layout.current(), user.join("drive"));
        assert!(layout.link().unwrap());
        assert_eq!(target(&layout.home).unwrap(), user.join("drive"));
        assert!(is_link(&layout.legacy), "hexu-ui follows it");
        assert_eq!(layout.rebase(&layout.legacy.join("plugins")), layout.home.join("plugins"));
        take_turns(&layout);
        fs::remove_dir_all(&user).unwrap();

        // A folder in place of the link was a home of its own.
        fs::create_dir_all(&layout.legacy).unwrap();
        write_all(&layout.upstream, "of upstream");
        assert!(layout.link().unwrap());
        write_all(&layout.home, "of hexu");
        assert_all(&layout.legacy, "of hexu");
        assert_all(&layout.upstream, "of upstream");
        assert!(layout.split());
        assert_eq!(layout.rebase(&layout.upstream), layout.upstream);
        fs::remove_dir_all(user).unwrap();
    }

    #[test]
    fn a_link_must_lead_somewhere() {
        let user = user("gone");
        let layout = layout(&user);
        fs::create_dir_all(user.join(".hexu/server")).unwrap();
        fs::create_dir(user.join("drive")).unwrap();
        link_dir(&user.join("drive"), &layout.legacy).unwrap();
        fs::remove_dir(user.join("drive")).unwrap();
        assert_eq!(layout.link().unwrap_err().kind(), io::ErrorKind::NotFound);
        unlink_dir(&layout.legacy).unwrap();
        fs::create_dir(user.join("drive")).unwrap();
        link_dir(&user.join("drive"), &layout.home).unwrap();
        fs::remove_dir(user.join("drive")).unwrap();
        assert_eq!(layout.link().unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(!user.join("drive").exists(), "no empty home on a missing drive");

        // A `~/.paseo` that was deleted starts again, whichever name was the folder.
        unlink_dir(&layout.home).unwrap();
        fs::create_dir(&layout.upstream).unwrap();
        assert!(layout.link().unwrap());
        fs::remove_dir(&layout.upstream).unwrap();
        assert!(!layout.link().unwrap());
        take_turns(&layout);
        unlink_dir(&layout.home).unwrap();
        fs::remove_dir_all(&layout.upstream).unwrap();
        assert!(layout.link().unwrap());
        fs::remove_dir_all(&layout.home).unwrap();
        assert!(layout.link().unwrap(), "only the upstream link is left");
        take_turns(&layout);
        fs::remove_dir_all(user).unwrap();
    }

    fn decode_utf16le(bytes: &[u8]) -> String {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn junction_reparse_buffer_encodes_mount_point_structure() {
        let buf = build_junction_reparse_buffer(r"C:/Users/Jane & !Bob%/.paseo/").unwrap();
        assert!(buf.len() >= 16);

        let tag = u32::from_le_bytes(buf[0..4].try_into().unwrap());
        let data_len = u16::from_le_bytes(buf[4..6].try_into().unwrap()) as usize;
        let reserved = u16::from_le_bytes(buf[6..8].try_into().unwrap());
        let sub_offset = u16::from_le_bytes(buf[8..10].try_into().unwrap()) as usize;
        let sub_len = u16::from_le_bytes(buf[10..12].try_into().unwrap()) as usize;
        let print_offset = u16::from_le_bytes(buf[12..14].try_into().unwrap()) as usize;
        let print_len = u16::from_le_bytes(buf[14..16].try_into().unwrap()) as usize;

        assert_eq!(tag, 0xA000_0003);
        assert_eq!(reserved, 0);
        assert_eq!(buf.len(), 8 + data_len);
        assert_eq!(sub_offset, 0);

        let path_buf = &buf[16..];
        assert_eq!(
            decode_utf16le(&path_buf[sub_offset..sub_offset + sub_len]),
            r"\??\C:\Users\Jane & !Bob%\.paseo"
        );
        // Trailing NUL terminator after substitute name.
        assert_eq!(&path_buf[sub_offset + sub_len..sub_offset + sub_len + 2], &[0, 0]);
        assert_eq!(print_offset, sub_offset + sub_len + 2);
        assert_eq!(
            decode_utf16le(&path_buf[print_offset..print_offset + print_len]),
            r"C:\Users\Jane & !Bob%\.paseo"
        );
        // Trailing NUL terminator after print name.
        assert_eq!(
            &path_buf[print_offset + print_len..print_offset + print_len + 2],
            &[0, 0]
        );
        assert_eq!(print_offset + print_len + 2, path_buf.len());

        // Drive root retains trailing backslash and verbatim prefixes normalize cleanly.
        let root_buf = build_junction_reparse_buffer(r"\\?\D:\").unwrap();
        let root_sub_len = u16::from_le_bytes(root_buf[10..12].try_into().unwrap()) as usize;
        let root_print_off = u16::from_le_bytes(root_buf[12..14].try_into().unwrap()) as usize;
        let root_print_len = u16::from_le_bytes(root_buf[14..16].try_into().unwrap()) as usize;
        assert_eq!(decode_utf16le(&root_buf[16..16 + root_sub_len]), r"\??\D:\");
        assert_eq!(
            decode_utf16le(&root_buf[16 + root_print_off..16 + root_print_off + root_print_len]),
            r"D:\"
        );

        // Rejects empty, relative, and oversized paths.
        assert_eq!(
            build_junction_reparse_buffer("").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            build_junction_reparse_buffer(r"..\.paseo").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        let huge = format!(r"C:\{}", "a".repeat(9000));
        assert_eq!(
            build_junction_reparse_buffer(&huge).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn windows_junction_target_normalization_and_idempotent_matching() {
        assert_eq!(
            strip_verbatim_prefix_str(r"\\?\C:\Users\Alice\.paseo"),
            r"C:\Users\Alice\.paseo"
        );
        assert_eq!(
            strip_verbatim_prefix_str(r"\\?\UNC\fileserver\homes\alice\.paseo"),
            r"\\fileserver\homes\alice\.paseo"
        );
        assert_eq!(
            strip_verbatim_prefix_str(r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\.paseo"),
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\.paseo"
        );
        assert_eq!(
            strip_verbatim_prefix_str("/home/alice/.paseo"),
            "/home/alice/.paseo"
        );

        assert!(same_windows_path(
            r"\\?\C:\Users\Alice\.paseo\",
            r"c:/users/alice/.paseo"
        ));
        assert!(same_windows_path(r"\\?\D:\", r"d:/"));
        assert!(!same_windows_path(
            r"C:\Users\Alice\.paseo",
            r"C:\Users\Bob\.paseo"
        ));
    }
}
