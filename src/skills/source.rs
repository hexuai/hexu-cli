use super::{store, *};
use crate::skill_catalog::{SKILL_FILES, is_release_skill, parse_frontmatter};
use sha2::{Digest, Sha256};

const BUNDLED_FILES: &[(&str, &[u8])] =
    include!(concat!(env!("OUT_DIR"), "/bundled-skill-files.rs"));

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Source {
    Bundled,
    Local(PathBuf),
    Git(String),
}

impl Source {
    pub fn parse(value: &str) -> Result<Self> {
        if is_git_url(value) {
            return Ok(Self::Git(value.into()));
        }
        let path = store::absolute(&expand(value))?;
        let dir = store::directory(&path, false)?.ok_or_else(|| {
            error(
                "not_found",
                format!("skill source {} is missing", path.display()),
            )
        })?;
        if dir.to_str().is_none() {
            return Err(usage("skill source must be UTF-8"));
        }
        Ok(Self::Local(dir))
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Bundled => "bundled",
            Self::Local(_) => "local",
            Self::Git(_) => "git",
        }
    }

    pub fn record(&self) -> Json {
        match self {
            Self::Bundled => json!({"kind": self.label()}),
            Self::Local(path) => json!({"kind": self.label(), "location": path}),
            Self::Git(url) => json!({"kind": self.label(), "location": url}),
        }
    }

    pub fn from_record(record: &Json) -> Option<Self> {
        match (record.s("kind"), record.s("location")) {
            ("bundled", "") => Some(Self::Bundled),
            ("local", path) if Path::new(path).is_absolute() => Some(Self::Local(path.into())),
            ("git", url) if is_git_url(url) => Some(Self::Git(url.into())),
            _ => None,
        }
    }

    pub fn load(&self, paths: &Paths) -> Result<Catalog> {
        match self {
            Self::Bundled => bundled(&paths.active().join("skills")),
            Self::Local(path) => {
                let path = store::directory(path, false)?.ok_or_else(|| {
                    error(
                        "not_found",
                        format!("skill source {} is missing", path.display()),
                    )
                })?;
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                discover(&path, name)
            }
            Self::Git(url) => {
                let stage = tempfile::tempdir()?;
                let checkout = stage.path().join("checkout");
                let output = files::background(
                    Command::new("git")
                        .current_dir(stage.path())
                        .env("GIT_TERMINAL_PROMPT", "0")
                        .env("LC_ALL", "C")
                        .env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git:file")
                        .args(["clone", "--quiet", "--depth", "1", "--", url])
                        .arg(&checkout),
                    120,
                )
                .map_err(|e| {
                    if e.kind() == io::ErrorKind::TimedOut {
                        error(
                            "timeout",
                            "cloning the skill repository took longer than 120 seconds",
                        )
                    } else {
                        files::git_not_run(e)
                    }
                })?;
                if !output.status.success() {
                    let message = files::git_failure("could not clone the skill source", &output.stderr);
                    return Err(error("io", message)
                        .hint("check that the repository and credentials are accessible"));
                }
                let name = url
                    .trim_end_matches('/')
                    .rsplit(['/', ':'])
                    .next()
                    .unwrap_or_default();
                discover(&checkout, name.strip_suffix(".git").unwrap_or(name))
            }
        }
    }
}

fn is_git_url(value: &str) -> bool {
    ["https://", "http://", "ssh://", "git://", "file://"]
        .iter()
        .any(|prefix| value.starts_with(prefix))
        || value.starts_with("git@") && value.contains(':')
}

pub(super) type Catalog = BTreeMap<String, Tree>;
pub(super) type Tree = BTreeMap<String, SkillFile>;

#[derive(Clone, Eq, PartialEq)]
pub(super) struct SkillFile {
    pub bytes: Vec<u8>,
    pub executable: bool,
}

pub(super) fn hashes(tree: &Tree) -> Json {
    json!(
        tree.iter()
            .map(|(path, file)| { (path, format!("{:x}", Sha256::digest(&file.bytes))) })
            .collect::<BTreeMap<_, _>>()
    )
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && store::portable_name(name)
}

fn embedded(entries: &[(&str, &[u8])]) -> Catalog {
    let mut catalog = Catalog::new();
    for (path, bytes) in entries {
        let (name, file) = path.split_once('/').unwrap();
        catalog.entry(name.into()).or_default().insert(
            file.into(),
            SkillFile {
                bytes: bytes.to_vec(),
                executable: false,
            },
        );
    }
    catalog
}

fn bundled(release: &Path) -> Result<Catalog> {
    let mut catalog = embedded(BUNDLED_FILES);
    let desktop = embedded(&SKILL_FILES);
    let entries = match fs::symlink_metadata(release) {
        Ok(meta) if store::is_dir(&meta) => Some(fs::read_dir(release)?),
        Ok(_) => return Err(store::unsafe_path(release)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    for entry in entries.into_iter().flatten() {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if valid_name(&name)
            && is_release_skill(&name)
            && !desktop.contains_key(&name)
            && store::is_dir(&fs::symlink_metadata(entry.path())?)
            && store::regular(&entry.path().join("SKILL.md"))?
        {
            catalog.insert(name, store::read_tree(&entry.path())?);
        }
    }
    catalog.extend(desktop);
    Ok(catalog)
}

fn discover(root: &Path, root_name: &str) -> Result<Catalog> {
    let mut found = Catalog::new();
    discover_in(root, root_name, 0, &mut found)?;
    if found.is_empty() {
        return Err(error(
            "not_found",
            format!("no SKILL.md files in {}", root.display()),
        ));
    }
    Ok(found)
}

fn discover_in(dir: &Path, folder_name: &str, depth: usize, found: &mut Catalog) -> Result {
    if depth > 32 {
        return Err(error(
            "io",
            format!("skill source is nested too deeply at {}", dir.display()),
        ));
    }
    let descriptor = dir.join("SKILL.md");
    if store::regular(&descriptor)? {
        let tree = store::read_tree(dir)?;
        let text = std::str::from_utf8(&tree["SKILL.md"].bytes)
            .map_err(|_| error("io", format!("{} must be UTF-8", descriptor.display())))?;
        let mut name = parse_frontmatter(text).name;
        if name.is_empty() {
            name = folder_name.into();
        }
        if !valid_name(&name) {
            return Err(usage(format!(
                "invalid skill name {name:?} in {}",
                descriptor.display()
            )));
        }
        if found.insert(name.clone(), tree).is_some() {
            return Err(error(
                "conflict",
                format!("source contains more than one skill named {name}"),
            ));
        }
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let meta = fs::symlink_metadata(entry.path())?;
        if store::is_link(&meta) {
            return Err(store::unsafe_path(&entry.path()));
        }
        if store::is_dir(&meta) {
            discover_in(
                &entry.path(),
                &entry.file_name().to_string_lossy(),
                depth + 1,
                found,
            )?;
        }
    }
    Ok(())
}
