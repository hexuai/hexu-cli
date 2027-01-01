#[cfg(windows)]
use super::fs_ops::InstallerError;
use super::fs_ops::Result;
use std::path::{Path, PathBuf};

#[cfg(windows)]
#[path = "../../src/install_shared/url_handlers.rs"]
mod url_handlers;

/// Normalizes a Windows PATH entry for case-insensitive duplicate detection.
/// Trims whitespace and surrounding quotes, converts `/` to `\`, strips trailing `\`
/// (except drive roots like `C:\`), and lowercases ASCII characters.
pub fn normalize_windows_path_key(entry: &str) -> String {
    let trimmed = entry.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut normalized = trimmed.replace('/', "\\");
    while normalized.ends_with('\\') && !is_drive_root(&normalized) {
        normalized.pop();
    }
    normalized.to_ascii_lowercase()
}

/// Formats a directory path for insertion into Windows `PATH` (`\` separators, no trailing `\`
/// unless drive root).
pub fn format_windows_path_entry(dir: &str) -> String {
    let trimmed = dir.trim().trim_matches('"').trim();
    let mut formatted = trimmed.replace('/', "\\");
    while formatted.ends_with('\\') && !is_drive_root(&formatted) {
        formatted.pop();
    }
    formatted
}

fn is_drive_root(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\'
}

/// Appends `bin_dir` to a Windows `PATH` string if not already present (case-insensitive,
/// ignoring slash direction and trailing backslashes). Preserves all existing entries and
/// their original casing/order. Returns `None` when no update is needed.
pub fn merge_windows_path(existing: &str, bin_dir: &str) -> Option<String> {
    let target_key = normalize_windows_path_key(bin_dir);
    if target_key.is_empty() {
        return None;
    }
    let mut kept = Vec::new();
    for part in existing.split(';') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if normalize_windows_path_key(trimmed) == target_key {
            return None;
        }
        kept.push(trimmed);
    }
    let formatted = format_windows_path_entry(bin_dir);
    if kept.is_empty() {
        Some(formatted)
    } else {
        let mut out = kept.join(";");
        out.push(';');
        out.push_str(&formatted);
        Some(out)
    }
}

/// Adds `bin_dir` to `HKCU\Environment\Path` on Windows and broadcasts `WM_SETTINGCHANGE`.
/// Returns `Ok(true)` if the registry value was modified, `Ok(false)` if already present or
/// skipped on non-Windows/tests.
pub fn register_user_path(bin_dir: &Path, skip_system: bool) -> Result<bool> {
    if cfg!(test) || skip_system {
        return Ok(false);
    }
    #[cfg(windows)]
    {
        register_user_path_windows(bin_dir)
    }
    #[cfg(not(windows))]
    {
        let _ = bin_dir;
        Ok(false)
    }
}

/// Creates a Start Menu shortcut for `hexu` pointing to `ui_exe` on Windows.
pub fn create_start_menu_shortcut(ui_exe: &Path, skip_system: bool) -> Result<Option<PathBuf>> {
    if cfg!(test) || skip_system {
        return Ok(None);
    }
    #[cfg(windows)]
    {
        create_start_menu_shortcut_windows(ui_exe).map(Some)
    }
    #[cfg(not(windows))]
    {
        let _ = ui_exe;
        Ok(None)
    }
}

/// Registers `hexu://` and `paseo://` URL protocol handlers on Windows.
pub fn register_url_handlers(ui_exe: &Path, skip_system: bool) -> Result<bool> {
    if cfg!(test) || skip_system {
        return Ok(false);
    }
    #[cfg(windows)]
    {
        url_handlers::register(ui_exe).map_err(|err| {
            InstallerError::new("io", format!("could not register URL handlers: {err}"))
        })?;
        Ok(true)
    }
    #[cfg(not(windows))]
    {
        let _ = ui_exe;
        Ok(false)
    }
}

#[cfg(windows)]
fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn register_user_path_windows(bin_dir: &Path) -> Result<bool> {
    use std::ptr;
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE,
            REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegQueryValueExW, RegSetValueExW,
        },
        UI::WindowsAndMessaging::{
            HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
        },
    };

    let subkey = to_wide_nul("Environment");
    let value_name = to_wide_nul("Path");
    let mut hkey: HKEY = ptr::null_mut();

    let open_status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_SET_VALUE,
            ptr::null(),
            &mut hkey,
            ptr::null_mut(),
        )
    };
    if open_status != ERROR_SUCCESS {
        return Err(InstallerError::new(
            "io",
            format!("could not open HKCU\\Environment (error {open_status})"),
        ));
    }

    struct KeyGuard(HKEY);
    impl Drop for KeyGuard {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
    let _guard = KeyGuard(hkey);

    let mut value_type: REG_VALUE_TYPE = REG_EXPAND_SZ;
    let mut byte_len: u32 = 0;
    let query_size = unsafe {
        RegQueryValueExW(
            hkey,
            value_name.as_ptr(),
            ptr::null_mut(),
            &mut value_type,
            ptr::null_mut(),
            &mut byte_len,
        )
    };

    let existing = if query_size == ERROR_FILE_NOT_FOUND {
        value_type = REG_EXPAND_SZ;
        String::new()
    } else if query_size == ERROR_SUCCESS || query_size == ERROR_MORE_DATA {
        let mut buf = vec![0u8; byte_len as usize];
        let mut actual_len = byte_len;
        let query_data = unsafe {
            RegQueryValueExW(
                hkey,
                value_name.as_ptr(),
                ptr::null_mut(),
                &mut value_type,
                buf.as_mut_ptr(),
                &mut actual_len,
            )
        };
        if query_data != ERROR_SUCCESS {
            return Err(InstallerError::new(
                "io",
                format!("could not read HKCU\\Environment\\Path (error {query_data})"),
            ));
        }
        if value_type != REG_SZ && value_type != REG_EXPAND_SZ {
            return Err(InstallerError::new(
                "io",
                format!("unexpected registry type {value_type} for HKCU\\Environment\\Path"),
            ));
        }
        let words: Vec<u16> = buf[..actual_len as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let trimmed = words
            .iter()
            .position(|&w| w == 0)
            .map_or(words.as_slice(), |idx| &words[..idx]);
        String::from_utf16_lossy(trimmed)
    } else {
        return Err(InstallerError::new(
            "io",
            format!("could not query HKCU\\Environment\\Path (error {query_size})"),
        ));
    };

    let bin_str = bin_dir.to_string_lossy();
    let Some(updated) = merge_windows_path(&existing, &bin_str) else {
        return Ok(false);
    };

    let wide = to_wide_nul(&updated);
    let bytes: Vec<u8> = wide.iter().flat_map(|w| w.to_le_bytes()).collect();
    let write_type = if value_type == REG_SZ {
        REG_SZ
    } else {
        REG_EXPAND_SZ
    };
    let write_status = unsafe {
        RegSetValueExW(
            hkey,
            value_name.as_ptr(),
            0,
            write_type,
            bytes.as_ptr(),
            bytes.len() as u32,
        )
    };
    if write_status != ERROR_SUCCESS {
        return Err(InstallerError::new(
            "io",
            format!("could not update HKCU\\Environment\\Path (error {write_status})"),
        ));
    }

    let env_name = to_wide_nul("Environment");
    let mut result_ptr: usize = 0;
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            env_name.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            5000,
            &mut result_ptr,
        );
    }
    Ok(true)
}

#[cfg(windows)]
fn create_start_menu_shortcut_windows(ui_exe: &Path) -> Result<PathBuf> {
    use super::fs_ops;
    use std::process::Command;

    let appdata = fs_ops::env_non_empty("APPDATA")
        .ok_or_else(|| InstallerError::new("io", "APPDATA is not set"))?;
    let shortcut_path = PathBuf::from(appdata)
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("hexu.lnk");
    let workdir = ui_exe.parent().unwrap_or(Path::new("."));
    let system_root = fs_ops::env_non_empty("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let powershell = Path::new(&system_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");

    let script = r#"
$ErrorActionPreference = 'Stop'
$ws = New-Object -ComObject WScript.Shell
$dir = Split-Path -Parent $env:HEXU_SHORTCUT_PATH
if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
$s = $ws.CreateShortcut($env:HEXU_SHORTCUT_PATH)
$s.TargetPath = $env:HEXU_SHORTCUT_TARGET
$s.WorkingDirectory = $env:HEXU_SHORTCUT_WORKDIR
$s.IconLocation = $env:HEXU_SHORTCUT_TARGET + ',0'
$s.Description = 'hexu'
$s.Save()
"#;
    let mut cmd = Command::new(powershell);
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("HEXU_SHORTCUT_PATH", &shortcut_path)
        .env("HEXU_SHORTCUT_TARGET", ui_exe)
        .env("HEXU_SHORTCUT_WORKDIR", workdir);
    let output = fs_ops::run_command(&mut cmd, 30)?;
    if !output.status.success() {
        return Err(InstallerError::new(
            "io",
            format!(
                "could not create Start Menu shortcut: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ));
    }
    Ok(shortcut_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_path_merge_appends_and_preserves_existing_entries() {
        let existing = r"C:\Windows\System32;C:\Users\Alex\AppData\Local\Programs\Git\cmd";
        let merged = merge_windows_path(existing, r"C:\Users\Alex\.local\bin").unwrap();
        assert_eq!(
            merged,
            r"C:\Windows\System32;C:\Users\Alex\AppData\Local\Programs\Git\cmd;C:\Users\Alex\.local\bin"
        );
    }

    #[test]
    fn windows_path_merge_deduplicates_case_insensitively_and_ignores_trailing_slash() {
        let existing = r"C:\Tools;c:\users\alex\.local\bin\;C:\Other";
        assert_eq!(merge_windows_path(existing, r"C:\Users\Alex\.local\bin"), None);
        assert_eq!(merge_windows_path(existing, "C:/Users/Alex/.local/bin/"), None);
        assert_eq!(
            merge_windows_path(r#""C:\Users\Alex\.local\bin""#, r"C:\Users\Alex\.local\bin"),
            None
        );
    }

    #[test]
    fn windows_path_merge_handles_empty_existing_and_drive_roots() {
        assert_eq!(
            merge_windows_path("", r"C:\Users\Alex\.local\bin\"),
            Some(r"C:\Users\Alex\.local\bin".into())
        );
        assert_eq!(
            merge_windows_path(";; ;", r"D:\"),
            Some(r"D:\".into())
        );
        assert_eq!(merge_windows_path(r"d:\", r"D:\"), None);
        assert_eq!(merge_windows_path(r"C:\Tools", ""), None);
    }
}
