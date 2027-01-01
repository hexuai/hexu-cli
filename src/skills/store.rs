use super::source::{SkillFile, Tree, hashes};
use super::*;
use crate::skill_catalog::{LEGACY_MANIFEST, MANIFEST, is_manifest_file};
use std::path::Component;

const FILE_LIMIT: u64 = 8 * 1024 * 1024;
const SKILL_LIMIT: usize = 64 * 1024 * 1024;

pub(super) fn unsafe_path(path: &Path) -> Error {
    error("io", format!("unsafe skill path {}", path.display()))
        .hint("use a directory with regular files and no symbolic links")
}

pub(super) fn absolute(path: &Path) -> Result<PathBuf> {
    if path.components().any(|c| c == Component::ParentDir)
        || !path.is_absolute()
            && (path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_))))
    {
        return Err(usage(format!("invalid skill path {}", path.display())));
    }
    if path.is_absolute() {
        Ok(path.to_owned())
    } else {
        Ok(env::current_dir()?.canonicalize()?.join(path))
    }
}

pub(super) fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return true;
        }
    }
    meta.is_symlink()
}

pub(super) fn is_dir(meta: &fs::Metadata) -> bool {
    meta.is_dir() && !is_link(meta)
}

pub(super) fn portable_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap().to_ascii_uppercase();
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(['\\', ':', '<', '>', '|', '?', '*', '"', '/'])
        && !name.chars().any(char::is_control)
        && !matches!(
            base.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !["COM", "LPT"].iter().any(|prefix| {
            base.strip_prefix(prefix).is_some_and(|s| {
                matches!(
                    s,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn directory(path: &Path, create: bool) -> Result<Option<PathBuf>> {
    walk_dirs(path, create, false)
}

pub(super) fn search_root(path: &Path) -> Result<Option<PathBuf>> {
    walk_dirs(path, false, true)
}

fn walk_dirs(path: &Path, create: bool, skip_links: bool) -> Result<Option<PathBuf>> {
    let path = absolute(path)?;
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        if !matches!(component, Component::Normal(_)) {
            continue;
        }
        match metadata(&current)? {
            Some(meta) if is_dir(&meta) => {}
            Some(meta) if skip_links && is_link(&meta) => return Ok(None),
            Some(_) => return Err(unsafe_path(&current)),
            None if create => match fs::create_dir(&current) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    if !metadata(&current)?.is_some_and(|meta| is_dir(&meta)) {
                        return Err(unsafe_path(&current));
                    }
                }
                Err(e) => return Err(e.into()),
            },
            None => return Ok(None),
        }
    }
    Ok(Some(current.canonicalize()?))
}

pub(super) fn linked(path: &Path) -> Result<bool> {
    Ok(metadata(path)?.is_some_and(|meta| is_link(&meta)))
}

pub(super) fn regular(path: &Path) -> Result<bool> {
    match metadata(path)? {
        Some(meta) if meta.is_file() && !is_link(&meta) => Ok(true),
        Some(_) => Err(unsafe_path(path)),
        None => Ok(false),
    }
}

fn no_follow(options: &mut fs::OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
}

fn read_file(path: &Path) -> Result<SkillFile> {
    if !regular(path)? {
        return Err(error(
            "io",
            format!("skill file {} disappeared", path.display()),
        ));
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    no_follow(&mut options);
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || is_link(&meta) {
        return Err(unsafe_path(path));
    }
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err(error(
            "io",
            format!("skill file {} exceeds 8 MiB", path.display()),
        ));
    }
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    };
    #[cfg(not(unix))]
    let executable = false;
    Ok(SkillFile { bytes, executable })
}

pub(super) fn read_json(path: &Path) -> Result<Option<Json>> {
    Ok(optional_file(path)?.map(|bytes| serde_json::from_slice(&bytes).unwrap_or_default()))
}

pub(super) fn read_manifest_json(dir: &Path) -> Result<Option<Json>> {
    let primary = optional_file(&dir.join(MANIFEST))?;
    let legacy = optional_file(&dir.join(LEGACY_MANIFEST))?;
    Ok(primary
        .or(legacy)
        .map(|bytes| serde_json::from_slice(&bytes).unwrap_or_default()))
}

fn optional_file(path: &Path) -> Result<Option<Vec<u8>>> {
    if regular(path)? {
        Ok(Some(read_file(path)?.bytes))
    } else {
        Ok(None)
    }
}

pub(super) fn read_tree(root: &Path) -> Result<Tree> {
    tree(root, true)
}

fn tree(root: &Path, reading_source: bool) -> Result<Tree> {
    fn visit(
        root: &Path,
        relative: &Path,
        depth: usize,
        reading_source: bool,
        total: &mut usize,
        out: &mut Tree,
    ) -> Result {
        if depth > 32 {
            return Err(unsafe_path(&root.join(relative)));
        }
        for entry in fs::read_dir(root.join(relative))? {
            let entry = entry?;
            let path = entry.path();
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| unsafe_path(&path))?;
            if !portable_name(&name) {
                return Err(unsafe_path(&path));
            }
            let relative = relative.join(name);
            let meta = fs::symlink_metadata(&path)?;
            if is_link(&meta) {
                return Err(unsafe_path(&path));
            }
            if is_manifest_file(&relative)
                || reading_source && relative.file_name().is_some_and(|part| part == ".git")
            {
                continue;
            }
            if is_dir(&meta) {
                visit(root, &relative, depth + 1, reading_source, total, out)?;
            } else {
                let file = read_file(&path)?;
                *total += file.bytes.len();
                if *total > SKILL_LIMIT || out.len() >= 1024 {
                    return Err(error(
                        "io",
                        format!("skill at {} exceeds 64 MiB or 1024 files", root.display()),
                    ));
                }
                let key = relative
                    .iter()
                    .map(|s| s.to_str().unwrap())
                    .collect::<Vec<_>>()
                    .join("/");
                out.insert(key, file);
            }
        }
        Ok(())
    }

    if !metadata(root)?.is_some_and(|meta| is_dir(&meta)) {
        return Err(unsafe_path(root));
    }
    let mut out = Tree::new();
    visit(root, Path::new(""), 0, reading_source, &mut 0, &mut out)?;
    Ok(out)
}

#[derive(Eq, PartialEq)]
pub(super) struct Snapshot {
    pub hashes: Json,
    marker: Option<Vec<u8>>,
    legacy_marker: Option<Vec<u8>>,
}

impl Snapshot {
    pub fn read(path: &Path) -> Result<Option<Self>> {
        let Some(meta) = metadata(path)? else {
            return Ok(None);
        };
        if !is_dir(&meta) {
            return Err(unsafe_path(path));
        }
        let marker = optional_file(&path.join(MANIFEST))?;
        let legacy_marker = optional_file(&path.join(LEGACY_MANIFEST))?;
        let hashes = hashes(&tree(path, false)?);
        Ok(Some(Self {
            hashes,
            marker,
            legacy_marker,
        }))
    }

    pub fn has_marker(&self) -> bool {
        self.marker.is_some() || self.legacy_marker.is_some()
    }

    pub fn marker(&self) -> Json {
        self.marker
            .as_deref()
            .or(self.legacy_marker.as_deref())
            .and_then(|raw| serde_json::from_slice(raw).ok())
            .unwrap_or_default()
    }
}

pub(super) fn update_lock(path: &Path) -> Result<fs::File> {
    let name = path.file_name().unwrap().to_string_lossy();
    let lock = path.with_file_name(format!(".hexu-ui-update-lock-{name}"));
    regular(&lock)?;
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true);
    no_follow(&mut options);
    let file = options.open(lock)?;
    let meta = file.metadata()?;
    if !meta.is_file() || is_link(&meta) {
        return Err(unsafe_path(path));
    }
    file.try_lock().map_err(|e| match e {
        fs::TryLockError::WouldBlock => error(
            "locked",
            format!("another process is changing {}", path.display()),
        ),
        fs::TryLockError::Error(e) => e.into(),
    })?;
    Ok(file)
}

fn backup(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap().to_string_lossy();
    path.with_file_name(format!(".hexu-skill-backup-{name}"))
}

pub(super) fn backup_exists(path: &Path) -> Result<bool> {
    Ok(metadata(&backup(path))?.is_some())
}

pub(super) fn recover(path: &Path) -> Result {
    let old = backup(path);
    if let Some(meta) = metadata(&old)? {
        if !is_dir(&meta) || metadata(path)?.is_some() {
            return Err(error(
                "conflict",
                format!("inspect skill backup {} before retrying", old.display()),
            ));
        }
        fs::rename(old, path)?;
        files::sync_dir(path.parent().unwrap());
    }
    Ok(())
}

fn verify(path: &Path, expected: Option<&Snapshot>) -> Result {
    if directory(path.parent().unwrap(), false)?.as_deref() != path.parent()
        || Snapshot::read(path)?.as_ref() != expected
    {
        return Err(error(
            "conflict",
            format!("{} changed during the operation", path.display()),
        )
        .hint("review the skill and retry"));
    }
    Ok(())
}

pub(super) fn install(
    path: &Path,
    expected: Option<&Snapshot>,
    tree: &Tree,
    marker: &Json,
) -> Result {
    let root = path.parent().unwrap();
    let stage = tempfile::Builder::new()
        .prefix(".hexu-skill-")
        .tempdir_in(root)?;
    let pending = stage.path().join("pending");
    fs::create_dir(&pending)?;
    for (relative, file) in tree {
        let target = pending.join(relative);
        fs::create_dir_all(target.parent().unwrap())?;
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
        output.write_all(&file.bytes)?;
        if file.executable {
            files::mode(&target, 0o755)?;
        }
    }
    files::save(&pending.join(MANIFEST), marker)?;
    files::sync_tree(&pending)?;
    verify(path, expected)?;
    if expected.is_none() {
        fs::rename(&pending, path)?;
    } else if !exchange(path, &pending) {
        let old = backup(path);
        fs::rename(path, &old)?;
        files::sync_dir(root);
        if let Err(e) = fs::rename(&pending, path) {
            fs::rename(&old, path).map_err(|restore| {
                error("io", format!("{e}; restore {}: {restore}", old.display()))
            })?;
            return Err(e.into());
        }
        files::sync_dir(root);
        fs::remove_dir_all(old)?;
    }
    files::sync_dir(root);
    Ok(())
}

pub(super) fn remove(path: &Path, expected: &Snapshot) -> Result {
    let root = path.parent().unwrap();
    let stage = tempfile::Builder::new()
        .prefix(".hexu-skill-remove-")
        .tempdir_in(root)?;
    verify(path, Some(expected))?;
    fs::rename(path, stage.path().join("removed"))?;
    files::sync_dir(root);
    stage.close()?;
    Ok(())
}

fn exchange(_one: &Path, _other: &Path) -> bool {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let one = std::ffi::CString::new(_one.as_os_str().as_bytes()).unwrap();
        let other = std::ffi::CString::new(_other.as_os_str().as_bytes()).unwrap();
        // Both arguments are NUL-terminated and live through the call.
        #[cfg(target_os = "linux")]
        let result = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                one.as_ptr(),
                libc::AT_FDCWD,
                other.as_ptr(),
                libc::RENAME_EXCHANGE as libc::c_uint,
            )
        };
        #[cfg(target_os = "macos")]
        let result = unsafe { libc::renamex_np(one.as_ptr(), other.as_ptr(), libc::RENAME_SWAP) };
        result == 0
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    false
}
