use super::*;
use channel::Channel;
use sha2::{Digest, Sha256};
const CLI_REPO: &str = "hexuai/hexu-cli";
const UI_REPO: &str = "hexuai/hexu-ui";
/// Has the desktop packages. The release `hexu-packages-v1.2.3` is made from `hexu-ui-v1.2.3`.
const PACKAGES_REPO: &str = "hexuai/hexu";
const PACKAGES_TAG: &str = "hexu-packages-v";
const SERVER_REPO: &str = "hexuai/hexu-server";
pub fn sha(path: &Path) -> Result<String> {
    let mut h = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}
fn base() -> String {
    var("HEXU_GITHUB")
        .unwrap_or_else(|| "https://github.com".into())
        .trim_end_matches('/')
        .to_owned()
}
fn url(repo: &str, tag: &str, asset: &str) -> String {
    format!("{}/{repo}/releases/download/{tag}/{asset}", base())
}
fn hexu_asset() -> String {
    format!("hexu-{}{EXE}", host())
}
fn server_asset() -> String {
    format!("hexu-server-{}{EXE}", host())
}
fn daemon_asset_candidates() -> [String; 2] {
    [server_asset(), format!("hexud-{}{EXE}", host())]
}
fn ui_asset(image: bool) -> Option<(&'static str, &'static str)> {
    match host().as_str() {
        "linux-x64" if image => Some(("hexu-ui-linux-x64.AppImage", "hexu-ui.AppImage")),
        "linux-x64" => Some(("hexu-ui-linux-x64", "hexu-ui")),
        "windows-x64" => Some(("hexu-ui-windows-x64.exe", "hexu-ui.exe")),
        "darwin-arm64" | "darwin-x64" => Some(("hexu-ui-macos.dmg", "hexu.app")),
        _ => None,
    }
}
/// Whether `asset` is a desktop package. Releases of hexu-ui up to 1.1.17 have them too.
fn packaged(asset: &str) -> bool {
    [".AppImage", ".dmg", ".flatpak"]
        .iter()
        .any(|ext| asset.ends_with(ext))
}
fn safe(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}
fn hexu_tag(s: &str) -> bool {
    s.strip_prefix("hexu-v").is_some_and(numbered)
}
/// Whether `rest` of a tag is `X.Y.Z` or `X.Y.Z-N`.
fn numbered(rest: &str) -> bool {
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
fn server_tag(s: &str) -> bool {
    s.starts_with("hexu-server-v") || s.starts_with('v')
}
fn newer_server(installed: &str, available: &str) -> bool {
    server_tag(installed) && server_tag(available) && rank(installed) > rank(available)
}
fn rank(s: &str) -> (bool, Vec<u64>) {
    (
        hexu_tag(s) || s.starts_with("hexu-ui-v") || s.starts_with("hexu-server-v"),
        s.split(|c: char| !c.is_ascii_digit())
            .filter_map(|n| n.parse().ok())
            .collect(),
    )
}
fn newer(s: &str) -> bool {
    hexu_tag(s)
        && rank(s)
            > rank(&if VERSION.starts_with("hexu-v") {
                VERSION.into()
            } else {
                format!("hexu-v{VERSION}")
            })
}
fn select<'a>(list: &'a [Json], asset: &str, track: &str, channel: Channel) -> Option<&'a str> {
    list.iter()
        .filter(|j| {
            channel.accepts(j)
                && j.arr("assets").iter().any(|a| a["name"] == asset)
        })
        .map(|j| j.s("tag_name"))
        .filter(|s| {
            safe(s)
                && match track {
                    "hexu" => hexu_tag(s),
                    "ui" => s.starts_with('v') || s.starts_with("hexu-ui-v"),
                    _ => server_tag(s),
                }
        })
        .max_by_key(|s| rank(s))
}
/// The newest hexu-ui release with `asset`, as a tag of hexu-ui. That is the name that hexu-ui gives
/// itself, also when it comes from a package.
fn select_ui(packages: &[Json], list: &[Json], asset: &str, channel: Channel) -> Option<String> {
    packages
        .iter()
        .filter(|j| {
            channel.accepts(j)
                && j.arr("assets").iter().any(|a| a["name"] == asset)
        })
        .filter_map(|j| j.s("tag_name").strip_prefix(PACKAGES_TAG))
        .filter(|version| numbered(version))
        .map(|version| format!("hexu-ui-v{version}"))
        .chain(select(list, asset, "ui", channel).map(String::from))
        .max_by_key(|s| rank(s))
}
fn select_server(list: &[Json], channel: Channel) -> Option<(&str, String)> {
    let candidates = daemon_asset_candidates();
    list.iter()
        .filter(|j| channel.accepts(j))
        .filter_map(|j| {
            let tag = j.s("tag_name");
            if !safe(tag) || !server_tag(tag) {
                return None;
            }
            let assets = j.arr("assets");
            let name = candidates
                .iter()
                .find(|cand| assets.iter().any(|a| a["name"] == cand.as_str()))?;
            Some((tag, name.clone()))
        })
        .max_by_key(|(tag, _)| rank(tag))
}
/// How often a request or download is tried when the connection fails.
const ATTEMPTS: u32 = 3;
/// Whether the connection failed on a certificate that nothing here trusts.
fn untrusted(e: &ureq::Error) -> bool {
    e.to_string().contains("certificate")
}
/// Whether asking again can help. A refused or unknown address stays that way.
fn transient(e: &ureq::Error) -> bool {
    match e {
        e if untrusted(e) => false,
        ureq::Error::Timeout(_) => true,
        ureq::Error::Io(e) => e.kind() != io::ErrorKind::ConnectionRefused,
        _ => false,
    }
}
#[derive(Clone, Copy)]
struct Net {
    deadline: Option<Instant>,
}
impl Net {
    fn get(
        self,
        url: &str,
        redirect: bool,
        download: bool,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        self.response(url, redirect, download, false)
    }

    fn response(
        self,
        url: &str,
        redirect: bool,
        download: bool,
        only_headers: bool,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let mut attempt = 1;
        loop {
            match self.request(url, redirect, download, only_headers) {
                // A deadline leaves no time to try again.
                Err((_, true)) if self.deadline.is_none() && attempt < ATTEMPTS => {
                    thread::sleep(Duration::from_secs(attempt.into()));
                    attempt += 1;
                }
                done => return done.map_err(|(e, _)| e),
            }
        }
    }
    /// One try, and whether another one can succeed.
    fn request(
        self,
        url: &str,
        redirect: bool,
        download: bool,
        only_headers: bool,
    ) -> std::result::Result<ureq::http::Response<ureq::Body>, (Error, bool)> {
        let timeout = self.deadline.map_or(Duration::from_secs(30), |d| {
            d.saturating_duration_since(Instant::now())
        });
        let timed = || error("timeout", format!("{url}: no answer")).hint("try again");
        if timeout.is_zero() {
            return Err((timed(), false));
        }
        let proxy = trust::proxy(url).map_err(|e| (e, false))?;
        // The variable to name when the proxy is on the way.
        let via = proxy
            .as_ref()
            .filter(|(_, p)| {
                !url
                    .parse::<ureq::http::Uri>()
                    .is_ok_and(|u| p.is_no_proxy(&u))
            })
            .map(|(name, _)| *name);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .user_agent("hexu")
            .proxy(proxy.map(|(_, p)| p))
            .tls_config(trust::tls())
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
        let request = if only_headers { agent.head(url) } else { agent.get(url) };
        let r = request
            .header("Connection", "close")
            .call()
            .map_err(|e| {
                let again = transient(&e);
                let host = url.split('/').nth(2).unwrap_or(url);
                let through = via.map_or(String::new(), |v| format!(" through the proxy in {v}"));
                let e = match e {
                    ureq::Error::Timeout(_) => timed(),
                    e if untrusted(&e) => error(
                        "unavailable",
                        format!("the certificate of {host}{through} is not trusted"),
                    )
                    .hint(
                        "behind a proxy that inspects TLS, add its root certificate to the system store or set SSL_CERT_FILE",
                    ),
                    _ => error("unavailable", format!("cannot reach {host}{through}"))
                        .hint("check the network or proxy and try again"),
                };
                (e, again)
            })?;
        match r.status().as_u16() {
            404 => Err((error("not_found", format!("{url} does not exist")), false)),
            code @ (403 | 429) => Err((
                error("unavailable", format!("{url}: HTTP {code}")).hint(
                    "GitHub may be limiting requests from this network; wait a few minutes and try again",
                ),
                false,
            )),
            code if code >= 400 => Err((
                error("unavailable", format!("{url}: HTTP {code}")).hint("try again later"),
                code == 408 || code >= 500,
            )),
            _ => Ok(r),
        }
    }
    fn checksum(self, repo: &str, tag: &str, asset: &str) -> Result<String> {
        let addr = url(repo, tag, &format!("{asset}.sha256"));
        let mut response = self.get(&addr, true, false)?;
        let body = response.body_mut().read_to_string().map_err(|e| {
            if matches!(e, ureq::Error::Timeout(_)) {
                error("timeout", format!("{addr}: checksum request timed out")).hint("try again")
            } else {
                error("unavailable", format!("{addr}: the connection broke")).hint("try again")
            }
        })?;
        let sum = body.split_whitespace().next().unwrap_or("");
        if sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(error("checksum", format!("invalid checksum for {asset}")));
        }
        Ok(sum.to_lowercase())
    }
    fn optional(self, repo: &str, tag: &str, asset: &str) -> Result<Option<String>> {
        match self.checksum(repo, tag, asset) {
            Err(e) if e.kind == "not_found" => Ok(None),
            r => r.map(Some),
        }
    }
    fn asset_exists(self, repo: &str, tag: &str, asset: &str) -> Result<bool> {
        match self.response(&url(repo, tag, asset), true, false, true) {
            Ok(_) => Ok(true),
            Err(e) if e.kind == "not_found" => Ok(false),
            Err(e) => Err(e),
        }
    }
    fn latest_server_asset(self, tag: &str) -> Result<String> {
        for asset in daemon_asset_candidates() {
            if self.asset_exists(SERVER_REPO, tag, &asset)? {
                return Ok(asset);
            }
        }
        Err(error(
            "unavailable",
            format!("{tag} has no gateway build for {}", host()),
        )
        .hint("the release list is unavailable; try again to check for an earlier build"))
    }
    /// Where `asset` of the hexu-ui release `tag` is, if it is published.
    fn desktop(self, tag: &str, asset: &str) -> Result<Option<Source>> {
        let checksum = |repo: &str, tag: &str| -> Result<Option<String>> {
            if packaged(asset) && !self.asset_exists(repo, tag, asset)? {
                return Ok(None);
            }
            self.optional(repo, tag, asset)
        };
        if packaged(asset)
            && let Some(version) = tag.strip_prefix("hexu-ui-v")
        {
            let tag = format!("{PACKAGES_TAG}{version}");
            if let Some(sum) = checksum(PACKAGES_REPO, &tag)? {
                return Ok(Some(Source {
                    repo: PACKAGES_REPO,
                    tag,
                    sum,
                }));
            }
        }
        Ok(checksum(UI_REPO, tag)?.map(|sum| Source {
            repo: UI_REPO,
            tag: tag.into(),
            sum,
        }))
    }
    fn releases(self, repo: &str) -> Result<Vec<Json>> {
        let mut api = base();
        if api == "https://github.com" {
            api = "https://api.github.com".into()
        }
        let mut response = self.get(
            &format!("{api}/repos/{repo}/releases?per_page=100"),
            true,
            false,
        )?;
        serde_json::from_reader(response.body_mut().as_reader().take(32 * 1024 * 1024)).map_err(
            |_| {
                error(
                    "unavailable",
                    format!("could not read the releases of {repo}"),
                )
                .hint("try again later")
            },
        )
    }
    fn latest(self, repo: &str) -> Result<String> {
        let url = format!("{}/{repo}/releases/latest", base());
        let r = self.get(&url, false, false)?;
        r.headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit_once("/releases/tag/"))
            .map(|(_, s)| s.to_string())
            .filter(|t| safe(t))
            .ok_or_else(|| {
                error("not_found", format!("no release found for {repo}"))
                    .hint(format!("see: {}/{repo}/releases", base()))
            })
    }
}
/// The release that has a file of hexu-ui, and the checksum of that file.
#[derive(Debug, PartialEq)]
struct Source {
    repo: &'static str,
    tag: String,
    sum: String,
}
struct Tags {
    tag: String,
    daemon_asset: Option<String>,
    hexu: Option<String>,
    ui: Option<String>,
}
fn resolve_tags(net: Net, hexu: bool, daemon: bool, ui: Option<&str>, channel: Channel) -> Result<Tags> {
    let (cli_list, server_list, server_latest, ui_list, packages) = thread::scope(|s| {
        let cli = s.spawn(|| hexu.then(|| net.releases(CLI_REPO)));
        let srv = s.spawn(|| daemon.then(|| net.releases(SERVER_REPO).ok()).flatten());
        let srv_latest = s.spawn(|| daemon.then(|| net.latest(SERVER_REPO)));
        let ui_rel = s.spawn(|| ui.is_some().then(|| net.releases(UI_REPO).ok()).flatten());
        let packages = s.spawn(|| match ui {
            Some(asset) if packaged(asset) => net.releases(PACKAGES_REPO).ok(),
            _ => Some(vec![]),
        });
        (
            cli.join().unwrap(),
            srv.join().unwrap(),
            srv_latest.join().unwrap(),
            ui_rel.join().unwrap(),
            packages.join().unwrap(),
        )
    });
    let (server_latest, server_latest_err) = match server_latest {
        Some(Ok(tag)) => (Some(tag), None),
        Some(Err(err)) => (None, Some(err)),
        None => (None, None),
    };
    let cli_list = match cli_list {
        Some(Err(e)) if !daemon => return Err(e),
        Some(Err(e)) => {
            warn(format!(
                "could not check hexu releases, skipping CLI self-update: {}",
                e.message
            ));
            vec![]
        }
        list => list.and_then(Result::ok).unwrap_or_default(),
    };
    let mut desktop = ui.and_then(|asset| {
        select_ui(
            packages.as_deref().unwrap_or_default(),
            ui_list.as_deref().unwrap_or_default(),
            asset,
            channel,
        )
    });
    if let Some(asset) = ui
        && (ui_list.is_none() || packages.is_none())
    {
        // An unlisted package may match the latest UI release. Only replace a
        // known release when that package actually exists.
        match net.latest(UI_REPO) {
            Ok(tag) if (tag.starts_with("hexu-ui-v") || tag.starts_with('v'))
                && desktop.as_ref().is_none_or(|current| rank(&tag) > rank(current)) =>
            {
                match if packaged(asset) { net.desktop(&tag, asset).map(|source| source.is_some()) }
                    else { Ok(true) }
                {
                    Ok(true) => desktop = Some(tag),
                    Err(err) if desktop.is_none() && !hexu && !daemon => return Err(err),
                    _ => {}
                }
            }
            Err(err) if desktop.is_none() && !hexu && !daemon => return Err(err),
            _ => {}
        }
    }
    let cli = hexu.then(|| select(&cli_list, &hexu_asset(), "hexu", channel)).flatten();
    let (tag, daemon_asset) = if daemon {
        // The latest release may be published before this host's build.
        match server_list.as_deref() {
            Some(releases) => select_server(releases, channel).map(|(tag, asset)| (tag, Some(asset))),
            None => match server_latest.as_deref().filter(|tag| server_tag(tag)) {
                Some(tag) => Some((tag, Some(net.latest_server_asset(tag)?))),
                None => None,
            },
        }
    } else if hexu {
        cli.map(|t| (t, None))
    } else {
        desktop.as_deref().map(|t| (t, None))
    }
    .ok_or_else(|| {
        if daemon && server_list.is_none() {
            if let Some(err) = server_latest_err {
                return err;
            }
            if let Some(other) = server_latest.as_deref() {
                return error(
                    "unavailable",
                    format!("could not check daemon releases (/releases/latest points to {other})"),
                )
                .hint("check the network or GitHub API limit and try again");
            }
        }
        error(
            "not_found",
            format!(
                "no release found for {}",
                if hexu && !daemon {
                    hexu_asset()
                } else if let Some(a) = ui.filter(|_| !daemon && !hexu) {
                    a.to_owned()
                } else {
                    host()
                }
            ),
        )
    })?;
    Ok(Tags {
        tag: tag.into(),
        daemon_asset,
        hexu: cli.map(String::from),
        ui: desktop,
    })
}
/// Downloads `addr` to `dest`, from the start again if the connection breaks or the file is damaged.
fn download(c: &Cli, addr: &str, what: &str, expected: &str, dest: &Path) -> Result {
    let mut attempt = 1;
    loop {
        match receive(c, addr, what, expected, dest) {
            Err(e) if attempt < ATTEMPTS && e.broken => {
                match fs::remove_file(dest) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
                c.note(format!("{}; trying again", e.error.message));
                thread::sleep(Duration::from_secs(attempt.into()));
                attempt += 1;
            }
            done => return done.map_err(|e| e.error),
        }
    }
}
/// A download that failed, and whether the transfer itself went wrong.
struct Failed {
    error: Error,
    broken: bool,
}
impl From<Error> for Failed {
    fn from(error: Error) -> Self {
        Self {
            error,
            broken: false,
        }
    }
}
impl From<io::Error> for Failed {
    fn from(e: io::Error) -> Self {
        Error::from(e).into()
    }
}
fn broken(error: Error) -> Failed {
    Failed {
        error,
        broken: true,
    }
}
fn receive(
    c: &Cli,
    addr: &str,
    what: &str,
    expected: &str,
    dest: &Path,
) -> std::result::Result<(), Failed> {
    let mut response = Net { deadline: None }.get(addr, true, true)?;
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
        .unwrap_or(0);
    let mut label = format!("downloading {what}");
    if total > 0 {
        label += &format!(" ({:.1} MB)", total as f64 / 1048576.)
    }
    let progress = io::stderr().is_terminal() && !c.quiet && total > 0;
    if !progress {
        c.note(&label)
    }
    let mut input = response.body_mut().as_reader();
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    let mut done = 0;
    let mut last = None;
    let mut file = fs::File::create_new(dest)?;
    loop {
        let n = input.read(&mut buf).map_err(|e| {
            broken(if e.kind() == io::ErrorKind::TimedOut {
                error("timeout", format!("{addr}: no data for 30 seconds")).hint("try again")
            } else {
                error("unavailable", format!("{addr}: the connection broke")).hint("try again")
            })
        })?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n])?;
        done += n as u64;
        if progress {
            let pct = done * 100 / total;
            if last != Some(pct) {
                eprint!("\r{label} {pct}%");
                last = Some(pct)
            }
        }
    }
    if progress {
        eprintln!()
    }
    if format!("{:x}", hash.finalize()) != expected {
        return Err(broken(
            error("checksum", format!("checksum mismatch for {what}")).hint("try again"),
        ));
    }
    file.sync_all()?;
    files::mode(dest, 0o755)?;
    Ok(())
}
fn asset(c: &Cli, repo: &str, tag: &str, name: &str, sum: &str, dest: &Path) -> Result {
    download(
        c,
        &url(repo, tag, name),
        &format!("{name} from {tag}"),
        sum,
        dest,
    )
}
pub struct Ui {
    pub path: PathBuf,
    pub tag: Option<String>,
    external: bool,
}
impl Ui {
    /// The release tag, or a name made from the file for a program that came another way.
    fn version(&self) -> String {
        self.tag.clone().unwrap_or_else(|| {
            sha(&self.path).map_or("unknown".into(), |s| format!("build-{}", &s[..12]))
        })
    }
    fn digest(&self, p: &Paths) -> Option<String> {
        if cfg!(target_os = "macos") {
            return read(p.opt.join("hexu-ui-macos.json"))
                .and_then(|s| serde_json::from_str::<Json>(&s).ok())
                .filter(|j| j["path"] == json!(self.path))
                .and_then(|j| j["sha256"].as_str().map(String::from));
        }
        sha(&self.path).ok()
    }
}
#[cfg(any(target_os = "macos", all(test, unix)))]
fn is_macos_app_path(path: &Path) -> bool {
    path.is_absolute() && path.extension().is_some_and(|ext| ext == "app")
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn macos_app_backup(root: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    files::list(root).into_iter().rev().find(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.starts_with(".hexu.app.old.")
                    || name.starts_with(".hexu.app.") && name.ends_with(".old")
            })
            && path.symlink_metadata().is_ok_and(|entry| entry.is_dir())
            && path
                .join("Contents/MacOS/hexu-ui")
                .metadata()
                .is_ok_and(|bin| bin.is_file() && bin.permissions().mode() & 0o111 != 0)
    })
}

pub fn installed_ui(p: &Paths) -> Option<Ui> {
    #[cfg(target_os = "macos")]
    {
        let rec = read(p.opt.join("hexu-ui-macos.json"))
            .and_then(|s| serde_json::from_str::<Json>(&s).ok())
            .unwrap_or_default();
        let recorded = PathBuf::from(rec.s("path"));
        let mut candidates = vec![];
        if is_macos_app_path(&recorded) && recorded.is_dir() {
            candidates.push(recorded.clone())
        }
        for dir in [PathBuf::from("/Applications"), home().join("Applications")] {
            candidates.push(dir.join("hexu.app"))
        }
        if let Some(path) = candidates.into_iter().find(|v| v.is_dir()) {
            return Some(Ui {
                tag: if path == recorded {
                    rec["tag"].as_str().map(String::from)
                } else {
                    None
                },
                path,
                external: false,
            });
        }
    }
    for dir in p.release().into_iter().chain([p.opt.join("hexu-ui")]) {
        if let Some(path) = install::ui_bin(&dir) {
            return Some(Ui {
                path,
                tag: files::tag(dir.join(".hexu-ui-tag")).or_else(|| {
                    if dir == p.opt.join("hexu-ui") {
                        None
                    } else {
                        p.tag()
                    }
                }),
                external: false,
            });
        }
    }
    if host() == "linux-x64" {
        let link = fs::read_link(p.link("hexu-ui")).ok().filter(|v| {
            v.extension().is_some_and(|ext| ext == "AppImage") && !v.starts_with(&p.opt)
        });
        for path in var("HEXU_APPIMAGE_PATH")
            .map(PathBuf::from)
            .into_iter()
            .chain(link)
            .chain([
                p.bin.join("hexu-ui.AppImage"),
                p.bin.join("hexu-ui-linux-x64.AppImage"),
            ])
        {
            if path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                return Some(Ui {
                    path,
                    tag: None,
                    external: true,
                });
            }
        }
    }
    None
}
/// Replaces hexu by the release `tag`. The present one is kept, and comes back if the new one does not
/// work in its place.
fn self_update(c: &Cli, p: &Paths, exe: &Path, tag: &str, net: Net) -> Result<bool> {
    let name = hexu_asset();
    let sum = net.checksum(CLI_REPO, tag, &name)?;
    if sum == sha(exe)? {
        return Ok(false);
    }
    let stage = tempfile::tempdir_in(exe.parent().unwrap())?;
    let staged = stage.path().join(exe.file_name().unwrap());
    asset(c, CLI_REPO, tag, &name, &sum, &staged)?;
    if sha(&staged)? != sum {
        return Err(error("checksum", "checksum mismatch for hexu"));
    }
    if let Err(e) = versions::probe(&staged, Some(tag)) {
        versions::skip(p, versions::HEXU, tag, None, &e)?;
        return Err(error(
            "io",
            format!("downloaded hexu failed its version check: {e}"),
        ));
    }
    versions::keep(p, versions::HEXU, VERSION, exe)?;
    files::replace(&staged, exe)?;
    if let Err(e) = versions::probe(exe, Some(tag)) {
        return Err(undo_hexu(p, exe, tag, &e));
    }
    versions::unskip(p, versions::HEXU)?;
    versions::prune(p, versions::HEXU, tag);
    Ok(true)
}
/// Puts this hexu back in place of the release `tag`, which does not work.
fn undo_hexu(p: &Paths, exe: &Path, tag: &str, reason: &str) -> Error {
    let back = versions::earlier(p, versions::HEXU, tag, Some(VERSION))
        .ok_or_else(|| error("not_found", "it was not kept"))
        .and_then(|k| versions::restore(&k.path, exe))
        .and_then(|_| versions::skip(p, versions::HEXU, tag, Some(VERSION), reason));
    match back {
        Ok(()) => error(
            "io",
            format!("{tag} does not work here ({reason}). Rolled back to hexu {VERSION}"),
        )
        .hint("updates leave it out; to try it again: hexu update --only hexu"),
        Err(e) => error(
            "io",
            format!(
                "{tag} does not work here ({reason}), and hexu {VERSION} did not come back: {}",
                e.message
            ),
        )
        .hint(if cfg!(windows) {
            "install hexu again with hexu-installer-windows-x64.exe"
        } else {
            "install hexu again with install.sh"
        }),
    }
}
/// `hexu rollback --only hexu`
pub fn rollback_hexu(c: &Cli, p: &Paths) -> Result {
    let exe = env::current_exe()?;
    let back = versions::earlier(p, versions::HEXU, VERSION, c.get("tag"))
        .ok_or_else(|| none_kept(p, c, "hexu"))?;
    if let Err(e) = versions::probe(&back.path, None) {
        return Err(error(
            "io",
            format!("hexu {} does not work here: {e}", back.version),
        ));
    }
    versions::keep(p, versions::HEXU, VERSION, &exe)?;
    versions::restore(&back.path, &exe)?;
    left_by_hand(p, versions::HEXU, Some(VERSION), &back.version)?;
    versions::prune(p, versions::HEXU, &back.version);
    rolled_back(c, "hexu", &back.version)
}
/// `hexu rollback --only hexu-ui`
pub fn rollback_ui(c: &Cli, p: &Paths) -> Result {
    let ui = installed_ui(p).ok_or_else(|| {
        error("not_found", "hexu-ui is not installed").hint("run: hexu update --only hexu-ui")
    })?;
    let current = ui.version();
    let back = versions::earlier(p, versions::UI, &current, c.get("tag"))
        .ok_or_else(|| none_kept(p, c, "hexu-ui"))?;
    let image = back.path.extension().is_some_and(|e| e == "AppImage");
    let program = if back.path.is_dir() {
        back.path.join("Contents/MacOS/hexu-ui")
    } else {
        back.path.clone()
    };
    if !ui_helper(&program, None, image) {
        return Err(error(
            "io",
            format!("hexu-ui {} does not start here", back.version),
        ));
    }
    versions::keep(p, versions::UI, &current, &ui.path)?;
    #[cfg(target_os = "macos")]
    if back.path.is_dir() {
        mac::restore(p, &back.path, &ui.path, &back.version)?;
        left_by_hand(p, versions::UI, Some(&current), &back.version)?;
        versions::prune(p, versions::UI, &back.version);
        return rolled_back(c, "hexu-ui", &back.version);
    }
    let dir = ui.path.parent().unwrap();
    let path = if ui.external {
        ui.path.clone()
    } else {
        dir.join(back.path.file_name().unwrap())
    };
    let stage = tempfile::tempdir_in(dir)?;
    let staged = stage.path().join("hexu-ui");
    fs::copy(&back.path, &staged)?;
    versions::forget_ui(p)?;
    place_ui(p, &staged, &path, ui.external, image, &back.version)?;
    left_by_hand(p, versions::UI, Some(&current), &back.version)?;
    versions::prune(p, versions::UI, &back.version);
    rolled_back(c, "hexu-ui", &back.version)
}
fn none_kept(p: &Paths, c: &Cli, tool: &str) -> Error {
    let kept = versions::kept(p, tool);
    let e = error(
        "not_found",
        c.get("tag")
            .map_or(format!("no earlier version of {tool}"), |t| {
                format!("no kept version of {tool} matches {t}")
            }),
    );
    if kept.is_empty() {
        return e.hint(format!("an update of {tool} keeps the version that it replaces"));
    }
    e.hint(format!(
        "kept: {}",
        kept.iter()
            .map(|k| k.version.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}
/// A version that the user left does not come back by itself. One that they went to may update again.
fn left_by_hand(p: &Paths, tool: &str, left: Option<&str>, now: &str) -> Result {
    if versions::is_skipped(p, tool, now) {
        return versions::unskip(p, tool);
    }
    match left {
        Some(left) => versions::skip(p, tool, left, Some(now), install::BY_HAND),
        None => Ok(()),
    }
}
fn rolled_back(c: &Cli, tool: &str, version: &str) -> Result {
    c.emit(
        json!({"directory":null,"tool":tool,"tag":version,"active":true,"rollback":false,"changed":true}),
        format!("active {tool}: {version}"),
    )
}
fn ui_helper(program: &Path, dir: Option<&Path>, image: bool) -> bool {
    let mut cmd = Command::new(program);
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
    if let Some(d) = dir {
        cmd.arg("desktop-files").arg(d);
    } else {
        cmd.arg("--version");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let starts = |cmd: &mut Command| {
        files::spawn(cmd)
            .and_then(|mut child| child.wait())
            .is_ok_and(|s| s.success())
    };
    starts(&mut cmd) || image && starts(cmd.env("APPIMAGE_EXTRACT_AND_RUN", "1"))
}
fn unpublished(asset: &str, tag: &str) -> Error {
    error("not_found", format!("{asset} is not published for {tag} yet"))
}
fn update_ui(c: &Cli, p: &Paths, tag: &str, image: bool, required: bool) -> Result<bool> {
    let (name, stored) = ui_asset(image).ok_or_else(|| {
        error(
            "unsupported",
            format!("no hexu-ui release is published for {}", host()),
        )
    })?;
    #[cfg(target_os = "macos")]
    mac::recover(p)?;
    let ui = installed_ui(p);
    if cfg!(target_os = "macos") && !required && ui.is_none() {
        c.note("Install the macOS desktop app with hexu update --only-ui");
        return Ok(false);
    }
    if let Some(old) = ui
        .as_ref()
        .and_then(|u| u.tag.as_deref())
        .filter(|old| rank(old) > rank(tag))
    {
        c.note(format!("kept hexu-ui {old}, which is newer than {tag}"));
        return Ok(false);
    }
    let Some(source) = (Net { deadline: None }).desktop(tag, name)? else {
        let missing = unpublished(name, tag);
        if required {
            return Err(missing);
        }
        warn(missing.message);
        return Ok(false);
    };
    #[cfg(target_os = "macos")]
    if name.ends_with(".dmg") {
        return mac::update(c, p, tag, &source, ui);
    }
    let external = ui.as_ref().is_some_and(|u| u.external) && !c.has("appimage");
    let path = if external {
        ui.as_ref().unwrap().path.clone()
    } else {
        p.release()
            .unwrap_or_else(|| p.opt.join("hexu-ui"))
            .join(stored)
    };
    let dir = path.parent().unwrap();
    files::mkdir(dir)?;
    if sha(&path).ok().as_ref() == Some(&source.sum) {
        if !external {
            p.link_ui()?;
        }
        return Ok(false);
    }
    let stage = tempfile::tempdir_in(dir)?;
    let staged = stage.path().join(stored);
    asset(c, source.repo, &source.tag, name, &source.sum, &staged)?;
    if !ui_helper(&staged, None, image) {
        let old = ui.as_ref().map(Ui::version);
        versions::skip(p, versions::UI, tag, old.as_deref(), "it did not start")?;
        return Err(error("io", format!("downloaded {name} did not start")));
    }
    if let Some(ui) = &ui {
        keep_ui(p, ui, tag)?
    }
    place_ui(p, &staged, &path, external, image, tag)?;
    versions::prune(p, versions::UI, tag);
    Ok(true)
}
/// Undoes an update that ended halfway, and deletes the programs that earlier updates replaced.
#[cfg(windows)]
fn repair(p: &Paths) -> Result {
    let desktop = p.release().into_iter().chain([p.opt.join("hexu-ui")]);
    for program in desktop
        .map(|dir| dir.join("hexu-ui.exe"))
        .chain([p.bin.join("hexu.exe")])
    {
        files::recover_executable(&program)?;
        files::sweep_executable(&program);
    }
    for release in p.releases().into_iter().filter(|release| !release.yes("active")) {
        let program = p.opt.join(release.s("directory")).join("hexu-ui.exe");
        files::sweep_executable(&program);
    }
    Ok(())
}
/// Keeps the present hexu-ui before the release `tag` takes its place, and has hexu-ui go back to it if the
/// new one ends before it has shown a window.
fn keep_ui(p: &Paths, ui: &Ui, tag: &str) -> Result {
    let old = ui.version();
    if old == tag {
        return Ok(());
    }
    versions::keep(p, versions::UI, &old, &ui.path)?;
    if versions::is_skipped(p, versions::UI, tag) {
        versions::unskip(p, versions::UI)?
    }
    if ui.external {
        return Ok(());
    }
    versions::expect_ui(p, tag, &old)
}
fn place_ui(
    p: &Paths,
    staged: &Path,
    path: &Path,
    external: bool,
    image: bool,
    tag: &str,
) -> Result {
    let dir = path.parent().unwrap();
    files::replace(staged, path)?;
    if !external {
        if !cfg!(windows) {
            ui_helper(path, Some(dir), image);
            let other = dir.join(if image { "hexu-ui" } else { "hexu-ui.AppImage" });
            if other.is_file() {
                fs::remove_file(other)?
            }
        }
        private(&dir.join(".hexu-ui-tag"), format!("{tag}\n"))?;
        p.link_ui()?;
    }
    Ok(())
}
fn transcribe(c: &Cli, dir: &Path) {
    let manifest = dir.join("transcribe.json");
    let dest = dir.join("transcribe");
    if !manifest.exists() || dest.exists() {
        return;
    }
    let fetch = || -> Result {
        let j: Json =
            serde_json::from_str(&fs::read_to_string(manifest)?).map_err(|e| error("parse", e))?;
        let stage = tempfile::tempdir_in(dir)?;
        let archive = stage.path().join("transcribe.tar.gz");
        let partial = stage.path().join("transcribe.partial");
        download(
            c,
            j.s("url"),
            &format!("transcribe.cpp {}", j.s("version")),
            j.s("sha256"),
            &archive,
        )?;
        fs::create_dir(&partial)?;
        let tar = if cfg!(windows) {
            PathBuf::from(var("SystemRoot").unwrap_or("C:\\Windows".into()))
                .join("System32/tar.exe")
        } else {
            "tar".into()
        };
        if !Command::new(tar)
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&partial)
            .arg("--strip-components=1")
            .status()?
            .success()
        {
            return Err(error("io", format!("tar failed on {}", archive.display())));
        }
        files::sync_tree(&partial)?;
        fs::rename(partial, dest)?;
        Ok(())
    };
    if let Err(e) = fetch() {
        warn(format!(
            "{}. GGUF speech models will not work until \"hexu install\" fetches transcribe.cpp",
            e.message
        ))
    }
}

/// Checks that a local build and its checksum file are there.
pub fn check_local(src: &Path) -> Result<PathBuf> {
    let check = PathBuf::from(format!("{}.sha256", src.display()));
    for f in [src, check.as_path()] {
        if !f.is_file() {
            let e = error("not_found", format!("{} does not exist", f.display()));
            return Err(if f == src {
                e
            } else {
                e.hint("a local build needs its .sha256 file beside it: make dist writes both")
            });
        }
    }
    Ok(check)
}
fn local_copy(src: &Path, dest: &Path) -> Result {
    let check = check_local(src)?;
    fs::copy(src, dest)?;
    if Some(sha(dest)?.as_str()) != fs::read_to_string(check)?.split_whitespace().next() {
        return Err(error(
            "checksum",
            format!("checksum mismatch for {}", src.display()),
        )
        .hint("build it again: make dist"));
    }
    files::mode(dest, 0o755)?;
    Ok(())
}
fn install(c: &Cli, p: &Paths, t: &Tags, image: bool, include_ui: bool) -> Result<(bool, bool)> {
    p.check_link()?;
    let local = c.get("file").map(Path::new);
    let spec = ui_asset(image).filter(|_| include_ui);
    if local.is_none()
        && p.tag().as_ref() == Some(&t.tag)
        && p.binary().is_some()
        && let Some(dir) = p.release()
    {
        transcribe(c, &dir);
        let server = p.link_paseo()?;
        let mut ui = false;
        if let Some((_, stored)) = spec
            && let Some(ui_tag) = t.ui.as_deref()
        {
            if cfg!(target_os = "macos") {
                ui = update_ui(c, p, ui_tag, image, false)?
            } else if c.has("appimage") && !dir.join(stored).exists()
                || installed_ui(p).map_or(c.command == "install", |u| {
                    u.external
                        || u.tag
                            .as_ref()
                            .is_none_or(|old| old != ui_tag && rank(old) <= rank(ui_tag))
                })
            {
                ui = update_ui(c, p, ui_tag, image, true)?
            }
        }
        return Ok((server, p.link_ui()? || ui));
    }
    files::mkdir(&p.opt)?;
    let stage = p.opt.join(".stage");
    if stage.exists() {
        fs::remove_dir_all(&stage)?
    }
    fs::create_dir(&stage)?;
    let files = stage.join("files");
    let net = Net { deadline: None };
    let (name, bin) = if let Some(file) = local {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(server_asset);
        let bin = stage.join(&name);
        local_copy(file, &bin)?;
        (name, bin)
    } else if let Some(name) = t.daemon_asset.clone() {
        let bin = stage.join(&name);
        let sum = net.checksum(SERVER_REPO, &t.tag, &name)?;
        asset(c, SERVER_REPO, &t.tag, &name, &sum, &bin)?;
        (name, bin)
    } else {
        let [primary, fallback] = daemon_asset_candidates();
        let (name, sum) = if let Some(sum) = net.optional(SERVER_REPO, &t.tag, &primary)? {
            (primary, sum)
        } else {
            let sum = net.checksum(SERVER_REPO, &t.tag, &fallback)?;
            (fallback, sum)
        };
        let bin = stage.join(&name);
        asset(c, SERVER_REPO, &t.tag, &name, &sum, &bin)?;
        (name, bin)
    };
    let mut ui = false;
    let existing_ui = installed_ui(p);
    if let Some((a, _)) = spec.filter(|_| !cfg!(target_os = "macos")) {
        let dst = stage.join(a);
        if let Some(f) = local {
            let src = f.with_file_name(a);
            if src.exists() {
                local_copy(&src, &dst)?;
                ui = true
            }
        } else if let Some(ui_tag) = t.ui.as_deref() {
            if let Some(old) = existing_ui
                .as_ref()
                .and_then(|u| u.tag.as_deref())
                .filter(|old| rank(old) > rank(ui_tag))
            {
                c.note(format!("kept hexu-ui {old}, which is newer than {ui_tag}"));
            } else if let Some(source) = net.desktop(ui_tag, a)? {
                asset(c, source.repo, &source.tag, a, &source.sum, &dst)?;
                ui = true
            } else if existing_ui.is_none() && !cfg!(windows) {
                return Err(unpublished(a, ui_tag));
            } else {
                warn(unpublished(a, ui_tag).message);
            }
        } else {
            warn(format!("{a} is not published yet"));
        }
    }
    c.note(format!("unpacking {name}"));
    if !Command::new(&bin)
        .arg(format!("--unpack={}", files.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
    {
        return Err(error("io", format!("{name} could not unpack itself")));
    }
    let Some(program) = install::release_bin(&files) else {
        return Err(error("not_found", format!("{name} holds no hexu-server{EXE}")));
    };
    if !files::run(Command::new(program).arg("--version"), 60).is_ok_and(|o| o.status.success()) {
        if local.is_none() {
            versions::skip(
                p,
                versions::DAEMON,
                &t.tag,
                p.tag().as_deref(),
                "its program did not start",
            )?
        }
        return Err(error("io", format!("{name} did not start here")));
    }
    if let Some((a, stored)) = spec.filter(|_| ui) {
        let target = files.join(stored);
        fs::rename(stage.join(a), &target)?;
        if ui_helper(&target, (!cfg!(windows)).then_some(&files), image) {
            let ui_tag = t.ui.as_deref().unwrap_or(&t.tag);
            private(&files.join(".hexu-ui-tag"), format!("{ui_tag}\n"))?
        } else {
            fs::remove_file(target)?;
            ui = false;
            warn(if cfg!(windows) {
                "left out hexu-ui.exe, which did not start here"
            } else {
                "left out hexu-ui, which does not run here: it needs glibc 2.28 or newer"
            })
        }
    }
    if (!include_ui || install::ui_bin(&files).is_none())
        && let Some(prev) = p.release()
    {
        install::carry_ui(&prev, &files)?
    }
    let package = read(files.join("package.json"))
        .and_then(|s| serde_json::from_str::<Json>(&s).ok())
        .unwrap_or_default();
    let v = package.s("version");
    if !safe(v) {
        return Err(error("parse", format!("{name} has no usable version")));
    }
    transcribe(c, &files);
    let base = format!("paseo-{v}-porffor-{}", host());
    let mut release = base.clone();
    for i in 2.. {
        if !p.opt.join(&release).exists() {
            break;
        }
        release = format!("{base}-{i}")
    }
    private(&files.join(".hexu-tag"), format!("{}\n", t.tag))?;
    files::sync_tree(&files)?;
    // The new release can bring another desktop client.
    if let Some(new) = install::ui_bin(&files)
        && let Some(old) = installed_ui(p).filter(|u| !u.external && u.path.is_file())
        && sha(&new)? != sha(&old.path)?
    {
        keep_ui(
            p,
            &old,
            files::tag(files.join(".hexu-ui-tag"))
                .as_deref()
                .unwrap_or(&t.tag),
        )?;
    }
    fs::rename(files, p.opt.join(&release))?;
    fs::remove_dir_all(stage)?;
    p.activate(&release)?;
    if versions::is_skipped(p, versions::DAEMON, &t.tag) {
        versions::unskip(p, versions::DAEMON)?
    }
    tidy(c, p);
    if cfg!(target_os = "macos")
        && spec.is_some()
        && local.is_none()
        && let Some(ui_tag) = t.ui.as_deref()
    {
        ui = update_ui(c, p, ui_tag, false, false)?
    }
    Ok((true, ui))
}
/// Deletes what is older than the last versions kept. The update stands if that does not work.
fn tidy(c: &Cli, p: &Paths) {
    match install::retain(p, versions::KEEP, false) {
        Ok(gone) => {
            for j in gone {
                c.note(format!("removed the old release {}", j.s("directory")))
            }
        }
        Err(e) => warn(format!("kept all old releases: {}", e.message)),
    }
    if let Some(ui) = installed_ui(p) {
        versions::prune(p, versions::UI, &ui.version())
    }
}
/// Leaves releases out that did not start here before, or that the user went back from. Naming the
/// component installs them all the same.
fn hold(p: &Paths, t: &mut Tags) -> Vec<String> {
    let mut held = vec![];
    let mut leave = |tool: &str, tag: &str| {
        let Some(j) = versions::skipped(p, tool).filter(|j| j["tag"] == tag) else {
            return false;
        };
        let (name, only) = match tool {
            versions::DAEMON => ("hexu-server", "daemon"),
            _ => (tool, tool),
        };
        held.push(format!(
            "left {name} as it is: {tag} is skipped ({}). To install it: hexu update --only {only}",
            j.s("reason")
        ));
        true
    };
    if let Some(tag) = &t.hexu
        && leave(versions::HEXU, tag)
    {
        t.hexu = None
    }
    if let Some(current) = p.tag().filter(|c| *c != t.tag)
        && leave(versions::DAEMON, &t.tag)
    {
        t.tag = current
    }
    if let Some(ui_tag) = &t.ui
        && let Some(current) = installed_ui(p).and_then(|u| u.tag).filter(|c| c != ui_tag)
        && leave(versions::UI, ui_tag)
    {
        t.ui = Some(current)
    }
    held
}
fn check(c: &Cli, p: &Paths, t: &Tags, net: Net, only: Option<&str>, image: bool) -> Result {
    let daemon = only.is_none_or(|s| s == "hexud");
    let ui = only.is_none_or(|s| s == "hexu-ui");
    let current = daemon.then(|| p.tag()).flatten();
    let has = daemon && p.binary().is_some();
    let (cli_change, ui_sum, existing) = thread::scope(|s| -> Result<_> {
        let a = s.spawn(|| -> Result<bool> {
            if let Some(tag) = t.hexu.as_deref().filter(|t| newer(t)) {
                Ok(net.checksum(CLI_REPO, tag, &hexu_asset())? != sha(&env::current_exe()?)?)
            } else {
                Ok(false)
            }
        });
        let b = s.spawn(|| -> Result<Option<String>> {
            match ui_asset(image).filter(|_| ui).zip(t.ui.as_deref()) {
                Some(((name, _), ui_tag)) => {
                    Ok(net.desktop(ui_tag, name)?.map(|source| source.sum))
                }
                None => Ok(None),
            }
        });
        let existing = ui.then(|| installed_ui(p)).flatten();
        Ok((a.join().unwrap()?, b.join().unwrap()?, existing))
    })?;
    let daemon_ahead = has && current.as_deref().is_some_and(|tag| newer_server(tag, &t.tag));
    let daemon_change = daemon && !daemon_ahead && (!has || current.as_ref() != Some(&t.tag));
    let previous = existing.as_ref().and_then(|u| u.tag.as_deref());
    let ui_change = t
        .ui
        .as_deref()
        .zip(ui_sum.as_deref())
        .is_some_and(|(ui_tag, sum)| match existing.as_ref() {
            None => only.is_some() || !cfg!(target_os = "macos") && (daemon_change || c.has("appimage")),
            Some(_) if previous.is_some_and(|s| rank(s) > rank(ui_tag)) => false,
            Some(u) => u
                .digest(p)
                .map_or(previous != Some(ui_tag), |old| old != sum),
        });
    let any = cli_change || daemon_change || ui_change;
    let report = json!({
        "tag": t.tag,
        "hexu_tag": t.hexu,
        "hexu_ui_tag": ui.then(|| t.ui.as_deref()).flatten(),
        "current_tag": current,
        "current_hexu_ui_tag": previous,
        "hexu_version": VERSION,
        "hexu_update_available": cli_change,
        "paseo_update_available": daemon_change,
        "hexu_ui_update_available": ui_change,
        "update_available": any,
        "only": only,
        "skipped": {
            "hexu": versions::skipped(p, versions::HEXU),
            "hexud": versions::skipped(p, versions::DAEMON),
            "hexu_ui": versions::skipped(p, versions::UI),
        },
    });
    let mut lines = vec![match only {
        Some("hexu") => format!("latest hexu release: {}", t.tag),
        Some("hexu-ui") => format!(
            "latest hexu-ui release: {}",
            t.ui.as_deref().unwrap_or(&t.tag)
        ),
        None if t.ui.as_deref().is_some_and(|u| u != t.tag) => {
            format!(
                "latest compatible hexu-server release: {} (hexu-ui: {})",
                t.tag,
                t.ui.as_deref().unwrap()
            )
        }
        _ => format!("latest compatible hexu-server release: {}", t.tag),
    }];
    let state = |change: bool, from: &str, to: &str| {
        if change {
            format!("update available ({from} -> {to})")
        } else {
            format!("up to date ({from})")
        }
    };
    if only.is_none_or(|v| v == "hexu") {
        lines.push(format!(
            "hexu: {}",
            t.hexu.as_ref()
                .map_or(format!("{VERSION} (no standalone release found)"), |tag| {
                    state(cli_change, VERSION, tag)
                })
        ))
    }
    if daemon {
        let installed = current.as_deref().unwrap_or("not installed");
        let status = if daemon_ahead {
            format!("keeping {installed}, which is newer than {}", t.tag)
        } else {
            state(daemon_change, installed, &t.tag)
        };
        lines.push(format!("hexu-server: {status}"));
    }
    if ui {
        let installed = previous.unwrap_or("version unknown");
        let status = match (existing.is_some(), t.ui.as_deref()) {
            (false, Some(tag)) if ui_change => format!("installation available ({tag})"),
            (false, Some(_)) if ui_sum.is_some() => {
                "not installed. To install it, run hexu update --only-ui".into()
            }
            (false, _) => "not installed. No build found for this platform".into(),
            (true, Some(tag)) if previous.is_some_and(|old| rank(old) > rank(tag)) => {
                format!("keeping {installed}, which is newer than {tag}")
            }
            (true, Some(tag)) if ui_sum.is_some() => state(ui_change, installed, tag),
            (true, _) => format!("installed ({installed}). No update found for this platform"),
        };
        lines.push(format!("hexu-ui: {status}"));
    }
    c.emit(report, lines.join("\n"))?;
    if any {
        c.note("To install the selected updates, rerun without --check.")
    }
    Ok(())
}
pub fn run(c: &Cli, p: &Paths) -> Result {
    let installing = c.command == "install";
    let only = c.get("only").map(|s| match s {
        "daemon" => "hexud",
        "ui" => "hexu-ui",
        _ => s,
    });
    let cli = !installing && only.is_none_or(|v| v == "hexu");
    let server = only.is_none_or(|v| v == "hexud");
    let ui = only.is_none_or(|v| v == "hexu-ui");
    if c.has("check") && c.has("apply") {
        return Err(usage("choose either --check or --apply"));
    }
    if c.has("appimage") && !ui {
        return Err(usage(
            "--appimage is for hexu-ui, which --only leaves out",
        ));
    }
    if c.has("appimage") && host() != "linux-x64" {
        return Err(error(
            "unsupported",
            "--appimage is supported on Linux x64 only",
        ));
    }
    let image = c.has("appimage")
        || ui
            && !c.has("file")
            && installed_ui(p).is_some_and(|u| u.external || u.path.ends_with("hexu-ui.AppImage"));
    let net = Net {
        deadline: c
            .has("check")
            .then(|| Instant::now() + Duration::from_millis(950)),
    };
    let mut tags = if let Some(f) = c.get("file") {
        let tag = format!(
            "local:{}",
            Path::new(f)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        );
        Tags {
            ui: Some(tag.clone()),
            tag,
            daemon_asset: None,
            hexu: None,
        }
    } else {
        resolve_tags(
            net,
            cli,
            server,
            ui_asset(image).filter(|_| ui).map(|s| s.0),
            Channel::configured()?,
        )?
    };
    if !installing && only.is_none() {
        for line in hold(p, &mut tags) {
            c.note(line)
        }
    }
    if c.has("check") {
        return check(c, p, &tags, net, only, image);
    }
    if server {
        p.check_link()?
    }
    let mut hexu_changed = cli && var("HEXU_UPDATED").as_deref() == Some(VERSION);
    if let Some(tag) = tags.hexu.as_deref().filter(|t| newer(t))
        && !hexu_changed
    {
        let exe = env::current_exe()?;
        let lock = p.lock()?;
        hexu_changed = self_update(c, p, &exe, tag, net)?;
        drop(lock);
        if hexu_changed && only.is_none() {
            let run = Command::new(&exe)
                .args(env::args_os().skip(1))
                .env("HEXU_UPDATED", tag)
                .status();
            let reason = match run {
                Ok(status) if !versions::crashed(status) => {
                    process::exit(status.code().unwrap_or(1))
                }
                Ok(status) => format!("it ended with {status}"),
                Err(e) => e.to_string(),
            };
            let _lock = p.lock()?;
            return Err(undo_hexu(p, &exe, tag, &reason));
        }
    }
    let _lock = p.lock()?;
    #[cfg(windows)]
    repair(p)?;
    if server
        && p.binary().is_some()
        && let Some(installed) = p.tag().filter(|tag| newer_server(tag, &tags.tag))
    {
        c.note(format!(
            "keeping hexu-server {installed}, which is newer than {}",
            tags.tag
        ));
        tags.tag = installed;
        tags.daemon_asset = None;
    }
    let preserve = plugins::preserve(&p.home);
    let (paseo_changed, hexu_ui_changed) = if server {
        install(c, p, &tags, image, ui)?
    } else if ui {
        let ui_tag = tags
            .ui
            .as_deref()
            .ok_or_else(|| error("not_found", "no hexu-ui release found"))?;
        (false, update_ui(c, p, ui_tag, image, true)?)
    } else {
        (false, false)
    };
    let plugins_changed = server && plugins::auto(c, p, &tags.tag)?;
    let changed = hexu_changed || paseo_changed || hexu_ui_changed || plugins_changed;
    let Tags {
        tag,
        daemon_asset: _,
        hexu,
        ui: ui_tag,
    } = tags;
    let desktop = ui.then(|| installed_ui(p)).flatten();
    let installed_ui_tag = desktop.as_ref().and_then(|u| u.tag.as_deref());
    if installing {
        let path = p.release().unwrap_or_else(|| p.opt.join("current"));
        let server_version = tag.strip_prefix("hexu-server-").unwrap_or(&tag);
        let label = if let Some(ui_tag) = installed_ui_tag.filter(|u| *u != tag) {
            let version = ui_tag.strip_prefix("hexu-ui-").unwrap_or(ui_tag);
            format!("{server_version} (hexu-ui {version})")
        } else {
            server_version.to_owned()
        };
        c.emit(
            json!({
                "tag": tag,
                "hexu_ui_tag": (!c.has("file")).then_some(installed_ui_tag).flatten(),
                "path": path,
                "changed": changed,
            }),
            if changed {
                format!("installed hexu-server {label} in {}", path.display())
            } else {
                format!("hexu-server {label} is installed already")
            },
        )?;
        // A server without a screen gets no advice to open a window.
        let screen = cfg!(any(windows, target_os = "macos"))
            || var("DISPLAY").is_some()
            || var("WAYLAND_DISPLAY").is_some();
        if changed && screen && p.managed_ui().is_some() {
            c.note("open the desktop client: hexu-ui")
        }
        if changed && !preserve {
            c.note("start the daemon with hexu start, or switch a running daemon with hexu restart");
            #[cfg(target_os = "macos")]
            if service::status(|| None).is_null() {
                c.note("to have launchd start it at login and keep it running: hexu service install, then hexu service start")
            }
        }
        return Ok(());
    }
    let applied =
        c.has("apply") && (paseo_changed || plugins_changed) && daemon::apply(c, p, paseo_changed)?;
    let line = |name: &str, diff: bool, version: &str| {
        format!(
            "{name} {} {version}",
            if diff { "updated to" } else { "is up to date at" }
        )
    };
    let mut lines = vec![];
    if cli {
        lines.push(hexu.as_ref().map_or(
            format!("hexu: {VERSION} (no standalone release found)"),
            |t| line("hexu", hexu_changed, if hexu_changed { t } else { VERSION }),
        ))
    }
    if server {
        lines.push(line("hexu-server", paseo_changed, &tag))
    }
    if ui {
        let status = match (desktop.is_some(), installed_ui_tag) {
            (_, Some(tag)) if hexu_ui_changed => format!("updated to {tag}"),
            (_, Some(tag)) => format!("installed ({tag})"),
            (true, None) => "installed (version unknown)".into(),
            (false, None) => "not installed".into(),
        };
        lines.push(format!("hexu-ui: {status}"));
    }
    if applied {
        lines.push("daemon handed over to the updated release".into())
    }
    c.emit(
        json!({
            "tag": tag,
            "hexu_tag": hexu,
            "hexu_ui_tag": ui.then(|| ui_tag).flatten(),
            "hexu_changed": hexu_changed,
            "paseo_changed": paseo_changed,
            "hexu_ui_changed": hexu_ui_changed,
            "daemon_applied": applied,
            "changed": changed||applied,
        }),
        lines.join("\n"),
    )?;
    if (paseo_changed || plugins_changed) && !applied {
        c.note("hand over a running daemon without interrupting agents with hexu reload (worker) or hexu restart")
    }
    Ok(())
}
#[cfg(target_os = "macos")]
mod mac;
#[cfg(test)]
mod tests {
    use super::*;
    /// Held by tests that set `HEXU_GITHUB`.
    static GITHUB: std::sync::Mutex<()> = std::sync::Mutex::new(());
    #[cfg(unix)]
    #[test]
    fn recorded_macos_ui_path_must_be_an_absolute_app_bundle() {
        for path in ["/", "/Applications", "hexu.app", "/Applications/../"] {
            assert!(!is_macos_app_path(Path::new(path)), "{path}");
        }
        assert!(is_macos_app_path(Path::new("/Applications/hexu.app")));
    }
    #[cfg(unix)]
    #[test]
    fn finds_backups_from_both_mac_installers() {
        for name in [".hexu.app.old.42", ".hexu.app.42.old"] {
            let root = tempfile::tempdir().unwrap();
            let backup = root.path().join(name);
            let bin_dir = backup.join("Contents/MacOS");
            fs::create_dir_all(&bin_dir).unwrap();
            fs::create_dir(root.path().join(".hexu.app.old.99")).unwrap();
            assert_eq!(macos_app_backup(root.path()), None);
            let exe = bin_dir.join("hexu-ui");
            fs::write(&exe, "previous app").unwrap();
            files::mode(&exe, 0o755).unwrap();
            assert_eq!(macos_app_backup(root.path()), Some(backup));
        }
    }
    #[test]
    fn tracks() {
        let list = json!([
            {"tag_name":"v99-hexu-1","assets":[{"name":"a"}]},
            {"tag_name":"hexu-server-v0.23.2-1","assets":[{"name":"a"}]},
            {"tag_name":"hexu-ui-v1.0.0","assets":[{"name":"a"}]},
            {"tag_name":"hexu-v2.0.0-3","assets":[{"name":"a"}]},
            {"tag_name":"hexu-v3.0.0","draft":true,"assets":[{"name":"a"}]}
        ]);
        let l = list.as_array().unwrap();
        assert_eq!(select(l, "a", "hexu", Channel::Stable), Some("hexu-v2.0.0-3"));
        assert_eq!(select(l, "a", "ui", Channel::Stable), Some("hexu-ui-v1.0.0"));
        assert_eq!(select(l, "a", "daemon", Channel::Stable), Some("hexu-server-v0.23.2-1"));
        assert_eq!(select(l, "b", "hexu", Channel::Stable), None);
        assert!(rank("hexu-v1.0.0-10") > rank("hexu-v1.0.0-2"));
        assert!(rank("hexu-server-v0.23.2-10") > rank("hexu-server-v0.23.2-2"));
        assert!(rank("hexu-server-v0.23.2-1") > rank("v0.23.2-hexu-99"));
    }

    fn published(tag: &str, assets: &[&str]) -> Json {
        let assets: Vec<_> = assets.iter().map(|name| json!({"name": name})).collect();
        json!({"tag_name": tag, "draft": false, "prerelease": false, "assets": assets})
    }
    const APPIMAGE: &str = "hexu-ui-linux-x64.AppImage";
    const DMG: &str = "hexu-ui-macos.dmg";
    const FLATPAK: &str = "hexu-ui-linux-x64.flatpak";
    const RAW: &str = "hexu-ui-linux-x64";

    #[test]
    fn packages_and_programs_come_from_the_newest_release_that_has_them() {
        let old = published("hexu-ui-v1.1.17", &[RAW, APPIMAGE, DMG, FLATPAK]);
        let ui = [published("hexu-ui-v1.1.18", &[RAW]), old];
        let installer = published("hexu-installer-v9.0.0", &[APPIMAGE, DMG, FLATPAK]);
        let all = published(
            "hexu-packages-v1.1.18",
            &[APPIMAGE, DMG, FLATPAK, "hexu-installer-windows-x64.exe"],
        );
        let pick = |packages: &[Json], asset: &str| select_ui(packages, &ui, asset, Channel::Stable);
        for asset in [APPIMAGE, DMG, FLATPAK] {
            assert!(packaged(asset), "{asset}");
            let packages = [installer.clone(), all.clone()];
            assert_eq!(pick(&packages, asset).as_deref(), Some("hexu-ui-v1.1.18"), "{asset}");
            let none = [installer.clone()];
            assert_eq!(pick(&none, asset).as_deref(), Some("hexu-ui-v1.1.17"), "{asset}");
            // An older package never goes before a newer one of hexu-ui.
            let older = [published("hexu-packages-v1.1.16", &[asset])];
            assert_eq!(pick(&older, asset).as_deref(), Some("hexu-ui-v1.1.17"), "{asset}");
        }
        assert!(!packaged(RAW) && !packaged("hexu-ui-windows-x64.exe"));
        assert_eq!(pick(&[], RAW).as_deref(), Some("hexu-ui-v1.1.18"));
        // The disk image is attached after the Linux packages.
        let linux_only = [published("hexu-packages-v1.1.18", &[APPIMAGE, FLATPAK])];
        assert_eq!(pick(&linux_only, DMG).as_deref(), Some("hexu-ui-v1.1.17"));
        let revisions = ["hexu-packages-v1.1.18-2", "hexu-packages-v1.1.18-10", "hexu-packages-v2.0.0-rc1"]
            .map(|tag| published(tag, &[DMG]));
        assert_eq!(pick(&revisions, DMG).as_deref(), Some("hexu-ui-v1.1.18-10"));
        let mut early = published("hexu-packages-v1.1.19", &[DMG]);
        early["prerelease"] = json!(true);
        let early = [early, all];
        assert_eq!(pick(&early, DMG).as_deref(), Some("hexu-ui-v1.1.18"));
        assert_eq!(
            select_ui(&early, &ui, DMG, Channel::Nightly).as_deref(),
            Some("hexu-ui-v1.1.19")
        );
    }

    /// Answers like GitHub: `files` by path, the latest hexu-ui as a redirect, and 404 for the rest.
    /// Ends after a request for `/stop`.
    fn github(files: Vec<(String, String)>) -> (String, thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let root = addr.clone();
        let server = thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut buf = [0; 4096];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf).unwrap() {
                        0 => break,
                        n => request.extend_from_slice(&buf[..n]),
                    }
                }
                let request = String::from_utf8_lossy(&request).into_owned();
                let path = request.split_whitespace().nth(1).unwrap_or("");
                if path == "/stop" {
                    return;
                }
                let (status, body) = match files.iter().find(|(p, _)| p == path) {
                    Some((_, body)) => ("200 OK".to_owned(), body.as_str()),
                    None if path == format!("/{UI_REPO}/releases/latest") => (
                        format!("302 Found\r\nLocation: {root}/{UI_REPO}/releases/tag/hexu-ui-v1.1.18"),
                        "",
                    ),
                    None => ("404 Not Found".to_owned(), ""),
                };
                let length = body.len();
                let reply =
                    format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}");
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        (addr, server)
    }

    #[test]
    fn packages_are_found_and_verified_across_the_split_repositories() {
        let _github = GITHUB.lock().unwrap_or_else(|e| e.into_inner());
        let list = |repo: &str, releases: &[Json]| {
            (format!("/repos/{repo}/releases?per_page=100"), json!(releases).to_string())
        };
        let file = |repo: &str, tag: &str, name: &str| {
            let body = format!("{name} of {tag}");
            let sum = format!("{:x}", Sha256::digest(&body));
            let path = format!("/{repo}/releases/download/{tag}/{name}");
            [(format!("{path}.sha256"), format!("{sum}  {name}\n")), (path, body)]
        };
        let old = "hexu-ui-v1.1.17";
        let new = "hexu-packages-v1.1.18";
        let ui = [published("hexu-ui-v1.1.18", &[RAW]), published(old, &[RAW, APPIMAGE, DMG])];
        let ui_files: Vec<_> = [APPIMAGE, DMG]
            .iter()
            .flat_map(|name| file(UI_REPO, old, name))
            .chain(file(UI_REPO, "hexu-ui-v1.1.18", RAW))
            .collect();
        let package_files: Vec<_> = [APPIMAGE, DMG]
            .iter()
            .flat_map(|name| file(PACKAGES_REPO, new, name))
            .collect();
        let serve = |lists: Vec<(String, String)>, packages: bool| {
            let mut files = [lists, ui_files.clone()].concat();
            if packages {
                files.extend(package_files.clone())
            }
            let (addr, server) = github(files);
            unsafe { std::env::set_var("HEXU_GITHUB", &addr) };
            (addr, server)
        };
        let stop = |(addr, server): (String, thread::JoinHandle<()>)| {
            let mut stream = std::net::TcpStream::connect(addr.trim_start_matches("http://")).unwrap();
            stream.write_all(b"GET /stop HTTP/1.1\r\n\r\n").unwrap();
            server.join().unwrap();
        };
        let net = Net { deadline: None };
        let find = |asset: &str| {
            let tag = resolve_tags(net, false, false, Some(asset), Channel::Stable).unwrap().ui.unwrap();
            let source = net.desktop(&tag, asset).unwrap().unwrap();
            (tag, source)
        };
        let dir = tempfile::tempdir().unwrap();

        let both = serve(vec![list(UI_REPO, &ui), list(PACKAGES_REPO, &[published(new, &[APPIMAGE, DMG])])], true);
        for name in [APPIMAGE, DMG] {
            let (tag, source) = find(name);
            // The name that hexu-ui knows itself by.
            assert_eq!(tag, "hexu-ui-v1.1.18");
            assert_eq!((source.repo, source.tag.as_str()), (PACKAGES_REPO, new));
            let dest = dir.path().join(name);
            asset(&Cli::default(), source.repo, &source.tag, name, &source.sum, &dest).unwrap();
            assert_eq!(fs::read_to_string(&dest).unwrap(), format!("{name} of {new}"));
        }
        let (tag, source) = find(RAW);
        assert_eq!((tag.as_str(), source.repo), ("hexu-ui-v1.1.18", UI_REPO));
        stop(both);

        let none_yet = serve(vec![list(UI_REPO, &ui), list(PACKAGES_REPO, &[])], false);
        for name in [APPIMAGE, DMG] {
            let (tag, source) = find(name);
            assert_eq!((tag.as_str(), source.repo, source.tag.as_str()), (old, UI_REPO, old));
        }
        stop(none_yet);

        // The list of packages does not answer. The old package in the list of hexu-ui is no update.
        let unlisted = serve(vec![list(UI_REPO, &ui)], true);
        let (tag, source) = find(DMG);
        assert_eq!((tag.as_str(), source.repo), ("hexu-ui-v1.1.18", PACKAGES_REPO));
        stop(unlisted);

        let old_package_tag = "hexu-packages-v1.1.17";
        let orphan_sum = |tag| file(PACKAGES_REPO, tag, DMG).into_iter().next().unwrap();
        let checksum_only = serve(vec![list(UI_REPO, &ui), orphan_sum(new), orphan_sum(old_package_tag)], false);
        let (tag, source) = find(DMG);
        assert_eq!((tag.as_str(), source.repo, source.tag.as_str()), (old, UI_REPO, old));
        stop(checksum_only);
        unsafe { std::env::remove_var("HEXU_GITHUB") };
    }

    #[test]
    fn nightly_selects_newer_prereleases_and_keeps_stable_fallback() {
        let stable = json!({"tag_name":"hexu-v2.0.0","assets":[{"name":"a"}]});
        let nightly = json!({"tag_name":"hexu-v2.0.0-1","prerelease":true,"assets":[{"name":"a"}]});
        let draft = json!({"tag_name":"hexu-v3.0.0","draft":true,"prerelease":true,"assets":[{"name":"a"}]});
        let wrong_asset = json!({"tag_name":"hexu-v4.0.0","prerelease":true,"assets":[{"name":"b"}]});
        let list = [stable, nightly, draft, wrong_asset];
        assert_eq!(select(&list, "a", "hexu", Channel::Stable), Some("hexu-v2.0.0"));
        assert_eq!(select(&list, "a", "hexu", Channel::Nightly), Some("hexu-v2.0.0-1"));
        assert_eq!(select(&list[..1], "a", "hexu", Channel::Nightly), Some("hexu-v2.0.0"));
    }

    #[test]
    fn a_broken_or_damaged_download_is_tried_again() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}/file", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            // A transfer that ends early, a damaged one, then the whole file.
            for reply in [&b"pro"[..], b"progrXm", b"program"] {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.read(&mut [0; 4096]).unwrap();
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\n")
                    .unwrap();
                stream.write_all(reply).unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("file");
        let sum = format!("{:x}", Sha256::digest(b"program"));
        download(&Cli::default(), &addr, "file", &sum, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"program");
        server.join().unwrap();
    }

    #[test]
    fn select_server_prefers_hexu_server_asset_with_hexud_fallback() {
        let primary = server_asset();
        let legacy = format!("hexud-{}{EXE}", host());
        let both = json!([
            {"tag_name": "v0.23.2-hexu-2", "assets": [{"name": legacy}]},
            {"tag_name": "hexu-server-v0.23.2-1", "assets": [{"name": legacy}, {"name": primary}]}
        ]);
        assert_eq!(
            select_server(both.as_array().unwrap(), Channel::Stable),
            Some(("hexu-server-v0.23.2-1", primary.clone()))
        );

        let legacy_only = json!([
            {"tag_name": "v0.23.2-hexu-2", "assets": [{"name": legacy}]}
        ]);
        assert_eq!(
            select_server(legacy_only.as_array().unwrap(), Channel::Stable),
            Some(("v0.23.2-hexu-2", legacy))
        );
    }

    #[test]
    fn daemon_resolution_uses_split_repos_and_releases_list() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_file = server_asset();
        let legacy_file = format!("hexud-{}{EXE}", host());
        let cli_file = hexu_asset();
        let ui_file = "hexu-ui-linux-x64";
        let cli_body = json!([
            {"tag_name": "hexu-v1.1.7", "draft": false, "prerelease": false, "assets": [{"name": cli_file}]}
        ])
        .to_string();
        let ui_body = json!([
            {"tag_name": "hexu-ui-v1.1.14", "draft": false, "prerelease": false, "assets": [{"name": ui_file}]}
        ])
        .to_string();
        let srv_body = json!([
            {"tag_name": "hexu-server-v0.23.2-1", "draft": false, "prerelease": false, "assets": [{"name": server_file}]},
            {"tag_name": "v0.23.0-hexu-12", "draft": false, "prerelease": false, "assets": [{"name": legacy_file}]}
        ])
        .to_string();
        let mode = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
        let mode_srv = mode.clone();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_srv = seen.clone();
        let legacy_asset = legacy_file.clone();
        let server = thread::spawn(move || {
            for stream in listener.incoming().take(14) {
                let mut stream = stream.unwrap();
                let mut req = [0u8; 1024];
                let n = stream.read(&mut req).unwrap_or(0);
                let line = std::str::from_utf8(&req[..n]).unwrap_or("").lines().next().unwrap_or("");
                let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
                seen_srv.lock().unwrap().push(path.clone());
                let mode = mode_srv.load(std::sync::atomic::Ordering::SeqCst);
                let resp = if path.contains(&format!("/{SERVER_REPO}/releases/latest")) {
                    let tag = if mode < 2 {
                        "hexu-ui-v1.1.11"
                    } else {
                        "hexu-server-v1.0.5"
                    };
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{addr}/{SERVER_REPO}/releases/tag/{tag}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                } else if mode == 0 {
                    let body = if path.contains(&format!("/repos/{CLI_REPO}/releases")) {
                        &cli_body
                    } else if path.contains(&format!("/repos/{UI_REPO}/releases")) {
                        &ui_body
                    } else if path.contains(&format!("/repos/{SERVER_REPO}/releases")) {
                        &srv_body
                    } else {
                        "[]"
                    };
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else if path.contains("/releases/download/") {
                    assert!(line.starts_with("HEAD "), "{line}");
                    let status = if mode == 3 && path.ends_with(&legacy_asset) {
                        "200 OK"
                    } else {
                        "404 Not Found"
                    };
                    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                } else {
                    "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()
                };
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        let _github = GITHUB.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var("HEXU_GITHUB", format!("http://{addr}")) };
        let net = Net {
            deadline: Some(Instant::now() + Duration::from_secs(5)),
        };
        let resolved = resolve_tags(net, true, true, Some(ui_file), Channel::Stable).unwrap();
        assert_eq!(resolved.hexu.as_deref(), Some("hexu-v1.1.7"));
        assert_eq!(resolved.ui.as_deref(), Some("hexu-ui-v1.1.14"));
        assert_eq!(resolved.tag, "hexu-server-v0.23.2-1");
        assert_eq!(resolved.daemon_asset.as_deref(), Some(server_file.as_str()));

        mode.store(1, std::sync::atomic::Ordering::SeqCst);
        let err = resolve_tags(net, false, true, None, Channel::Stable).err().unwrap();
        assert_eq!(err.kind, "unavailable");
        assert!(err.message.contains("hexu-ui-v1.1.11"), "{}", err.message);

        mode.store(2, std::sync::atomic::Ordering::SeqCst);
        let err = resolve_tags(net, false, true, None, Channel::Stable).err().unwrap();
        assert_eq!(err.kind, "unavailable");
        assert!(err.message.contains("hexu-server-v1.0.5 has no gateway build"), "{}", err.message);

        mode.store(3, std::sync::atomic::Ordering::SeqCst);
        let fallback = resolve_tags(net, false, true, None, Channel::Stable).unwrap();
        assert_eq!(fallback.tag, "hexu-server-v1.0.5");
        assert_eq!(fallback.daemon_asset.as_deref(), Some(legacy_file.as_str()));
        unsafe { std::env::remove_var("HEXU_GITHUB") };
        server.join().unwrap();

        let paths = seen.lock().unwrap();
        assert!(paths.iter().any(|p| p.starts_with(&format!("/repos/{CLI_REPO}/releases"))));
        assert!(paths.iter().any(|p| p.starts_with(&format!("/repos/{UI_REPO}/releases"))));
        assert!(paths.iter().any(|p| p.starts_with(&format!("/repos/{SERVER_REPO}/releases"))));
    }
}
