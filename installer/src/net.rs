use super::fs_ops::{self, EXE, InstallerError, Result};
use serde_json::Value as Json;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub const REPO: &str = "maci0/hexu";

pub fn host() -> String {
    format!(
        "{}-{}",
        if cfg!(target_os = "macos") {
            "darwin"
        } else {
            env::consts::OS
        },
        match env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            other => other,
        }
    )
}

pub fn hexu_asset() -> String {
    format!("hexu-{}{EXE}", host())
}

pub fn ui_asset() -> Option<(&'static str, &'static str)> {
    match host().as_str() {
        "windows-x64" => Some(("hexu-ui-windows-x64.exe", "hexu-ui.exe")),
        "linux-x64" => Some(("hexu-ui-linux-x64", "hexu-ui")),
        "darwin-arm64" | "darwin-x64" => Some(("hexu-ui-macos.dmg", "hexu.app")),
        _ => None,
    }
}

pub fn daemon_asset_candidates() -> [String; 2] {
    let h = host();
    [
        format!("hexud-{h}{EXE}"),
        format!("hexu-server-{h}{EXE}"),
    ]
}

pub fn github_base() -> String {
    fs_ops::env_non_empty("HEXU_GITHUB")
        .unwrap_or_else(|| "https://github.com".into())
        .trim_end_matches('/')
        .to_owned()
}

pub fn release_url(tag: &str, asset: &str) -> String {
    format!("{}/{REPO}/releases/download/{tag}/{asset}", github_base())
}

pub fn safe_tag(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

pub fn is_hexu_tag(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("hexu-v") else {
        return false;
    };
    let (ver, suffix) = rest.split_once('-').map_or((rest, None), |(a, b)| (a, Some(b)));
    let mut parts = ver.split('.');
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let ok_ver = parts.next().is_some_and(digits)
        && parts.next().is_some_and(digits)
        && parts.next().is_some_and(digits)
        && parts.next().is_none();
    ok_ver
        && suffix.is_none_or(|n| {
            !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
        })
}

pub fn tag_rank(s: &str) -> (bool, Vec<u64>) {
    (
        is_hexu_tag(s) || s.starts_with("hexu-ui-v"),
        s.split(|c: char| !c.is_ascii_digit())
            .filter_map(|n| n.parse().ok())
            .collect(),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseTarget {
    pub tag: String,
    pub asset: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredReleases {
    pub hexu: Option<ReleaseTarget>,
    pub ui: Option<ReleaseTarget>,
    pub daemon: Option<ReleaseTarget>,
}

#[derive(Clone, Copy, Debug)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub bytes_per_sec: f64,
}

fn select_from_list<'a>(list: &'a [Json], asset: &str, track: &str) -> Option<&'a str> {
    list.iter()
        .filter(|j| {
            j["draft"] != true
                && j["prerelease"] != true
                && j["assets"]
                    .as_array()
                    .is_some_and(|arr| arr.iter().any(|a| a["name"] == asset))
        })
        .filter_map(|j| j["tag_name"].as_str())
        .filter(|tag| {
            safe_tag(tag)
                && match track {
                    "hexu" => is_hexu_tag(tag),
                    "ui" => tag.starts_with('v') || tag.starts_with("hexu-ui-v"),
                    _ => tag.starts_with('v'),
                }
        })
        .max_by_key(|tag| tag_rank(tag))
}

#[derive(Clone, Copy)]
pub struct Net {
    pub timeout_secs: u64,
}

impl Default for Net {
    fn default() -> Self {
        Self { timeout_secs: 30 }
    }
}

impl Net {
    pub fn get(
        self,
        url: &str,
        redirect: bool,
        download: bool,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let timeout = Duration::from_secs(self.timeout_secs);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .user_agent("hexu-installer")
            .proxy(None)
            .max_redirects(if redirect { 10 } else { 0 })
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global((!download).then_some(timeout))
            .timeout_resolve(Some(timeout))
            .timeout_connect(Some(timeout))
            .timeout_recv_response(Some(timeout))
            .timeout_per_read(Some(timeout))
            .build()
            .into();
        let response = agent
            .get(url)
            .header("Connection", "close")
            .call()
            .map_err(|err| match err {
                ureq::Error::Timeout(_) => {
                    InstallerError::new("timeout", format!("{url}: request timed out"))
                        .hint("check your network connection and retry")
                }
                _ => InstallerError::new(
                    "unavailable",
                    format!("cannot reach {}", url.split('/').nth(2).unwrap_or(url)),
                )
                .hint("check your network connection and retry"),
            })?;
        match response.status().as_u16() {
            404 => Err(InstallerError::new("not_found", format!("{url} was not found"))),
            code if code >= 400 => Err(
                InstallerError::new("unavailable", format!("{url}: HTTP {code}"))
                    .hint("try again later"),
            ),
            _ => Ok(response),
        }
    }

    pub fn fetch_checksum(self, tag: &str, asset: &str) -> Result<String> {
        let addr = release_url(tag, &format!("{asset}.sha256"));
        let mut response = self.get(&addr, true, false)?;
        let body = response.body_mut().read_to_string().map_err(|err| {
            if matches!(err, ureq::Error::Timeout(_)) {
                InstallerError::new("timeout", format!("{addr}: checksum request timed out"))
                    .hint("try again")
            } else {
                InstallerError::new("unavailable", format!("{addr}: connection dropped"))
                    .hint("try again")
            }
        })?;
        let sum = body.split_whitespace().next().unwrap_or("");
        if sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(InstallerError::new(
                "checksum",
                format!("invalid SHA-256 checksum for {asset}"),
            ));
        }
        Ok(sum.to_lowercase())
    }

    pub fn optional_checksum(self, tag: &str, asset: &str) -> Result<Option<String>> {
        match self.fetch_checksum(tag, asset) {
            Err(err) if err.kind == "not_found" => Ok(None),
            other => other.map(Some),
        }
    }

    pub fn fetch_releases_api(self) -> Option<Vec<Json>> {
        let mut api = github_base();
        if api == "https://github.com" {
            api = "https://api.github.com".into();
        }
        let mut response = self
            .get(
                &format!("{api}/repos/{REPO}/releases?per_page=100"),
                true,
                false,
            )
            .ok()?;
        serde_json::from_reader(response.body_mut().as_reader().take(32 * 1024 * 1024)).ok()
    }

    pub fn fetch_latest_tag(self) -> Result<String> {
        let addr = format!("{}/{REPO}/releases/latest", github_base());
        let response = self.get(&addr, false, false)?;
        response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit_once("/releases/tag/"))
            .map(|(_, tag)| tag.to_owned())
            .filter(|t| safe_tag(t))
            .ok_or_else(|| {
                InstallerError::new(
                    "not_found",
                    format!("{addr}: no release found (HTTP {})", response.status().as_u16()),
                )
            })
    }

    pub fn discover_releases(self) -> Result<DiscoveredReleases> {
        let (list, latest) = thread::scope(|s| {
            let api = s.spawn(|| self.fetch_releases_api());
            let latest = s.spawn(|| self.fetch_latest_tag());
            (api.join().unwrap(), latest.join().unwrap())
        });
        let (latest, latest_err) = match latest {
            Ok(tag) => (Some(tag), None),
            Err(err) => (None, Some(err)),
        };

        if list.is_none() && latest.is_none() {
            return Err(latest_err.unwrap_or_else(|| {
                InstallerError::new("unavailable", "could not reach GitHub Releases")
                    .hint("check your network connection and retry")
            }));
        }

        let list = list.unwrap_or_default();
        let cli_name = hexu_asset();
        let mut hexu = select_from_list(&list, &cli_name, "hexu").map(|tag| ReleaseTarget {
            tag: tag.to_owned(),
            asset: cli_name.clone(),
        });
        if hexu.is_none()
            && let Some(tag) = latest.as_deref()
            && self.optional_checksum(tag, &cli_name)?.is_some()
        {
            hexu = Some(ReleaseTarget {
                tag: tag.to_owned(),
                asset: cli_name.clone(),
            });
        }

        let mut ui = ui_asset().and_then(|(asset, _)| {
            select_from_list(&list, asset, "ui").map(|tag| ReleaseTarget {
                tag: tag.to_owned(),
                asset: asset.to_owned(),
            })
        });
        if ui.is_none()
            && let Some((asset, _)) = ui_asset()
            && let Some(tag) = latest.as_deref()
            && self.optional_checksum(tag, asset)?.is_some()
        {
            ui = Some(ReleaseTarget {
                tag: tag.to_owned(),
                asset: asset.to_owned(),
            });
        }

        let daemon_candidates = daemon_asset_candidates();
        let mut daemon = daemon_candidates
            .iter()
            .filter_map(|asset| {
                select_from_list(&list, asset, "daemon").map(|tag| ReleaseTarget {
                    tag: tag.to_owned(),
                    asset: asset.clone(),
                })
            })
            .max_by(|a, b| tag_rank(&a.tag).cmp(&tag_rank(&b.tag)));

        if daemon.is_none()
            && let Some(tag) = latest.as_deref().filter(|t| t.starts_with('v'))
        {
            for asset in &daemon_candidates {
                if self.optional_checksum(tag, asset)?.is_some() {
                    daemon = Some(ReleaseTarget {
                        tag: tag.to_owned(),
                        asset: asset.clone(),
                    });
                    break;
                }
            }
        }

        Ok(DiscoveredReleases { hexu, ui, daemon })
    }

    pub fn download_verified(
        self,
        tag: &str,
        asset: &str,
        expected_sha256: &str,
        dest: &Path,
        cancelled: &AtomicBool,
        mut on_progress: impl FnMut(DownloadProgress),
    ) -> Result {
        if cancelled.load(Ordering::Relaxed) {
            return Err(InstallerError::cancelled());
        }
        let addr = release_url(tag, asset);
        let mut response = self.get(&addr, true, true)?;
        let total = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
            .filter(|&n| n > 0);
        let mut reader = response.body_mut().as_reader();
        let mut file = fs::File::create_new(dest)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 65536];
        let mut downloaded: u64 = 0;
        let started = Instant::now();
        let mut last_emit = Instant::now() - Duration::from_secs(1);

        on_progress(DownloadProgress {
            downloaded: 0,
            total,
            bytes_per_sec: 0.0,
        });

        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Err(InstallerError::cancelled());
            }
            let n = reader.read(&mut buf).map_err(|err| {
                if err.kind() == io::ErrorKind::TimedOut {
                    InstallerError::new("timeout", format!("{asset}: download timed out"))
                        .hint("check your connection and retry")
                } else {
                    InstallerError::new("unavailable", format!("{asset}: connection dropped"))
                        .hint("check your connection and retry")
                }
            })?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            file.write_all(&buf[..n])?;
            downloaded += n as u64;
            let now = Instant::now();
            if now.duration_since(last_emit) >= Duration::from_millis(33) {
                let elapsed = now.duration_since(started).as_secs_f64().max(0.001);
                on_progress(DownloadProgress {
                    downloaded,
                    total,
                    bytes_per_sec: downloaded as f64 / elapsed,
                });
                last_emit = now;
            }
        }

        let elapsed = started.elapsed().as_secs_f64().max(0.001);
        on_progress(DownloadProgress {
            downloaded,
            total: total.or(Some(downloaded)),
            bytes_per_sec: downloaded as f64 / elapsed,
        });

        if cancelled.load(Ordering::Relaxed) {
            return Err(InstallerError::cancelled());
        }

        let actual = format!("{:x}", hasher.finalize());
        if actual != expected_sha256 {
            return Err(InstallerError::new(
                "checksum",
                format!("SHA-256 checksum mismatch for {asset}"),
            )
            .hint("the download may be corrupted or tampered with; retry to download again"));
        }

        file.sync_all()?;
        fs_ops::set_mode(dest, 0o755)?;
        Ok(())
    }
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut file = fs::File::open(path)?;
    io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selects_highest_release_per_track_and_ignores_drafts() {
        let list = json!([
            {"tag_name": "hexu-v1.0.0", "draft": false, "prerelease": false, "assets": [{"name": "hexu-windows-x64.exe"}]},
            {"tag_name": "hexu-v1.0.0-10", "draft": false, "prerelease": false, "assets": [{"name": "hexu-windows-x64.exe"}]},
            {"tag_name": "hexu-v1.0.0-2", "draft": false, "prerelease": false, "assets": [{"name": "hexu-windows-x64.exe"}]},
            {"tag_name": "hexu-v2.0.0", "draft": true, "prerelease": false, "assets": [{"name": "hexu-windows-x64.exe"}]},
            {"tag_name": "hexu-ui-v1.2.0", "draft": false, "prerelease": false, "assets": [{"name": "hexu-ui-windows-x64.exe"}]},
            {"tag_name": "v0.23.2-hexu-2", "draft": false, "prerelease": false, "assets": [{"name": "hexu-ui-windows-x64.exe"}, {"name": "hexud-windows-x64.exe"}]},
            {"tag_name": "v0.24.0-hexu-1", "draft": false, "prerelease": true, "assets": [{"name": "hexud-windows-x64.exe"}]}
        ]);
        let entries = list.as_array().unwrap();
        assert_eq!(
            select_from_list(entries, "hexu-windows-x64.exe", "hexu"),
            Some("hexu-v1.0.0-10")
        );
        assert_eq!(
            select_from_list(entries, "hexu-ui-windows-x64.exe", "ui"),
            Some("hexu-ui-v1.2.0")
        );
        assert_eq!(
            select_from_list(entries, "hexud-windows-x64.exe", "daemon"),
            Some("v0.23.2-hexu-2")
        );
    }

    #[test]
    fn rejects_unsafe_tags() {
        assert!(!safe_tag(""));
        assert!(!safe_tag("."));
        assert!(!safe_tag(".."));
        assert!(!safe_tag("v1/../../etc"));
        assert!(safe_tag("hexu-v0.23.2-1"));
    }
}
