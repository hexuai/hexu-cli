//! The state folder of hexu and its link to the Paseo home, for hexu and hexu-ui.
//!
//! `~/.hexu/paseo` links to `~/.paseo`, so hexu and upstream Paseo use the same sessions and
//! workspaces. It is one link to the whole folder: Paseo replaces files by renaming over them, which
//! would turn a link to a single file into a copy, and SQLite needs its log beside the database. The
//! shared `paseo.pid` also keeps two daemons from opening one database.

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

/// `HEXU_HOME`, or `.hexu` in the folder of the user.
pub fn hexu_home(user: &Path) -> PathBuf {
    let Some(dir) = setting("HEXU_HOME").map(PathBuf::from) else {
        return user.join(".hexu");
    };
    match dir.strip_prefix("~") {
        Ok(tail) => user.join(tail),
        Err(_) => absolute(&dir, &env::current_dir().unwrap_or_default()),
    }
}

/// The link to the Paseo home.
pub fn bridge(user: &Path) -> PathBuf {
    hexu_home(user).join("paseo")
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

/// The Paseo home when neither `--home` nor `PASEO_HOME` names one: where the link leads, or
/// `~/.paseo`. A real folder in place of the link is a home of its own.
///
/// Follows one link only. Paseo stores paths below its home, which must not change if `~/.paseo` is
/// a link too.
pub fn linked(user: &Path) -> PathBuf {
    let link = bridge(user);
    match read_link_target(&link) {
        Ok(target) => absolute(&target, link.parent().unwrap_or(user)),
        Err(_) if link.is_dir() => link,
        Err(_) => user.join(".paseo"),
    }
}

/// Creates the link, and `~/.paseo` if it is missing. Returns whether the link is new.
///
/// Fails with `NotFound` if an existing link leads to a folder that is gone, such as one on a drive
/// that is not connected: starting a daemon there would begin an empty home.
pub fn link(user: &Path) -> io::Result<bool> {
    let link = bridge(user);
    let shared = user.join(".paseo");
    let existing = link.symlink_metadata().is_ok();
    let target = if existing { linked(user) } else { shared.clone() };
    if same_path(&target, &shared) {
        private_dir(&shared)?;
    }
    if existing {
        return if link.is_dir() {
            Ok(false)
        } else {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                match read_link_target(&link) {
                    Ok(_) => format!("{} leads to {}, which is not a folder", link.display(), target.display()),
                    Err(_) => format!("{} is not a folder or a link to one", link.display()),
                },
            ))
        };
    }
    private_dir(&hexu_home(user))?;
    match link_dir(&shared, &link) {
        // Another hexu was faster.
        Err(_) if link.is_dir() => Ok(false),
        done => done.map(|()| true),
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

    // `HEXU_HOME` is unset here: changing it would race with other tests of the process.
    #[test]
    fn the_link_shares_the_paseo_home_both_ways() {
        let user = user("share");
        assert_eq!(linked(&user), user.join(".paseo"), "without a link");
        assert!(link(&user).unwrap());
        assert!(!link(&user).unwrap(), "a second call changes nothing");
        assert_eq!(linked(&user), user.join(".paseo"));
        fs::write(user.join(".paseo/paseo.db"), "from paseo").unwrap();
        assert_eq!(fs::read_to_string(bridge(&user).join("paseo.db")).unwrap(), "from paseo");
        // As Paseo writes its files: replaced by a rename, through either path.
        fs::write(bridge(&user).join("new"), "from hexu").unwrap();
        fs::rename(bridge(&user).join("new"), bridge(&user).join("paseo.db")).unwrap();
        assert_eq!(fs::read_to_string(user.join(".paseo/paseo.db")).unwrap(), "from hexu");
        assert!(fs::read_link(bridge(&user)).is_ok());
        fs::remove_dir_all(user).unwrap();
    }

    #[test]
    fn a_folder_in_place_of_the_link_is_a_home_of_its_own() {
        let user = user("own");
        fs::create_dir_all(bridge(&user)).unwrap();
        assert!(!link(&user).unwrap());
        assert_eq!(linked(&user), bridge(&user));
        assert!(!user.join(".paseo").exists());
        fs::remove_dir_all(user).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_elsewhere_is_followed_once_and_must_lead_somewhere() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let user = user("elsewhere");
        fs::create_dir_all(user.join("drive/real")).unwrap();
        fs::create_dir_all(hexu_home(&user)).unwrap();
        // `~/.paseo` is a link itself: the paths stay below `~/.paseo`.
        symlink(user.join("drive/real"), user.join(".paseo")).unwrap();
        symlink("../.paseo", bridge(&user)).unwrap();
        assert_eq!(linked(&user), user.join(".paseo"));
        assert!(!link(&user).unwrap());
        fs::remove_file(bridge(&user)).unwrap();
        symlink(user.join("drive/gone"), bridge(&user)).unwrap();
        assert_eq!(linked(&user), user.join("drive/gone"));
        assert_eq!(link(&user).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(!user.join("drive/gone").exists(), "no empty home on a missing drive");
        // A link to a `~/.paseo` that was deleted starts it again.
        for path in [bridge(&user), user.join(".paseo")] {
            fs::remove_file(path).unwrap();
        }
        symlink(user.join(".paseo"), bridge(&user)).unwrap();
        assert!(!link(&user).unwrap());
        let mode = user.join(".paseo").metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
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

    #[test]
    fn is_link_and_read_link_target_confirm_idempotent_reinstall() {
        let user = user("idempotent");
        assert!(!is_link(&bridge(&user)));
        assert!(link(&user).unwrap());
        assert!(is_link(&bridge(&user)));
        assert_eq!(
            absolute(&read_link_target(&bridge(&user)).unwrap(), &hexu_home(&user)),
            user.join(".paseo")
        );
        assert!(!link(&user).unwrap());
        fs::remove_dir_all(user).unwrap();
    }
}
