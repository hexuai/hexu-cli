use super::*;
use crate::skill_catalog::{HOME_ROOTS, ROOTS, canonical_skill_name, is_release_skill};
use source::{Catalog, Source, Tree};
use std::collections::{BTreeMap, BTreeSet};
use store::Snapshot;

mod source;
mod store;

const REGISTRY: &str = "skill-roots.json";

struct Roots {
    default: PathBuf,
    standard: BTreeSet<PathBuf>,
    registry: PathBuf,
}

impl Roots {
    fn new() -> Result<Self> {
        let home = env::home_dir().ok_or_else(|| error("io", "cannot find the home directory"))?;
        let home = home.canonicalize()?;
        let standard = ROOTS
            .iter()
            .chain(HOME_ROOTS)
            .map(|path| home.join(path))
            .chain(var("CODEX_HOME").map(|path| PathBuf::from(path).join("skills")))
            .chain(var("XDG_CONFIG_HOME").into_iter().flat_map(|path| {
                let path = PathBuf::from(path);
                [path.join("opencode/skills"), path.join("opencode/skill")]
            }))
            .map(|path| store::absolute(&path))
            .collect::<Result<_>>()?;
        Ok(Self {
            default: home.join(".agents/skills"),
            standard,
            registry: paseo_home::hexu_home(&home).join(REGISTRY),
        })
    }

    fn registered(&self) -> Result<BTreeSet<PathBuf>> {
        if store::directory(self.registry.parent().unwrap(), false)?.is_none() {
            return Ok(BTreeSet::new());
        }
        let Some(registry) = store::read_json(&self.registry)? else {
            return Ok(BTreeSet::new());
        };
        let invalid = || {
            error(
                "io",
                format!("invalid skill root registry {}", self.registry.display()),
            )
        };
        let roots = registry["roots"]
            .as_array()
            .filter(|_| registry["version"] == 1)
            .ok_or_else(invalid)?;
        roots
            .iter()
            .map(|root| {
                let path = root
                    .as_str()
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .ok_or_else(invalid)?;
                store::absolute(&path)
            })
            .collect()
    }

    fn register(&self, root: &Path) -> Result {
        if self.standard.contains(root) {
            return Ok(());
        }
        store::directory(self.registry.parent().unwrap(), true)?;
        let _lock = store::update_lock(&self.registry)?;
        let mut paths = self.registered()?;
        if paths.insert(root.to_owned()) {
            files::save(&self.registry, &json!({"version": 1, "roots": paths}))?;
        }
        Ok(())
    }

    fn candidates(
        &self,
        bundle: &Catalog,
        name: Option<&str>,
        recover: bool,
        listing: bool,
    ) -> Result<(Vec<Installed>, Vec<PathBuf>)> {
        let mut roots = self.registered()?;
        roots.extend(self.standard.iter().cloned());
        let mut seen = BTreeSet::new();
        let mut installed = Vec::new();
        let mut linked = Vec::new();
        for root in roots {
            let Some(root) = store::search_root(&root)? else {
                continue;
            };
            if !seen.insert(root.clone()) {
                continue;
            }
            let mut names = BTreeSet::new();
            if let Some(name) = name {
                names.insert(name.to_owned());
            } else {
                for entry in fs::read_dir(&root)? {
                    let Ok(name) = entry?.file_name().into_string() else {
                        continue;
                    };
                    let name = name.strip_prefix(".hexu-skill-backup-").unwrap_or(&name);
                    if source::valid_name(name) {
                        names.insert(name.to_owned());
                    }
                }
            }
            for name in names {
                let path = root.join(&name);
                if recover && store::backup_exists(&path)? {
                    let _lock = store::update_lock(&path)?;
                    store::recover(&path)?;
                }
                let bundled = bundled_for(bundle, &name);
                if listing && bundled.is_some() && store::linked(&path)? {
                    linked.push(path);
                    continue;
                }
                if let Some(skill) = Installed::read(path, bundled)? {
                    installed.push(skill);
                }
            }
        }
        Ok((installed, linked))
    }
}

struct Installed {
    path: PathBuf,
    source: Source,
    explicit_source: bool,
    snapshot: Snapshot,
    modified: bool,
}

fn bundled_for<'a>(bundle: &'a Catalog, name: &str) -> Option<&'a Tree> {
    bundle
        .get(name)
        .or_else(|| bundle.get(canonical_skill_name(name)))
}

impl Installed {
    fn read(path: PathBuf, bundled: Option<&Tree>) -> Result<Option<Self>> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let known_bundled = bundled.is_some();
        match fs::symlink_metadata(&path) {
            Ok(meta) if store::is_dir(&meta) => {}
            Ok(_) if known_bundled => return Err(store::unsafe_path(&path)),
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        let marker = store::read_manifest_json(&path)?;
        let origin = marker
            .as_ref()
            .and_then(|value| Source::from_record(&value["hexu_source"]));
        let managed_release = is_release_skill(name)
            && marker
                .as_ref()
                .is_some_and(|value| managed_hashes(value).is_some());
        let known = known_bundled || managed_release;
        if origin.is_none()
            && !(known && (marker.is_some() || store::regular(&path.join("SKILL.md"))?))
        {
            return Ok(None);
        }
        let Some(snapshot) = Snapshot::read(&path)? else {
            return Ok(None);
        };
        let marker_value = snapshot.marker();
        let origin = Source::from_record(&marker_value["hexu_source"]);
        let managed_release =
            is_release_skill(name) && managed_hashes(&marker_value).is_some();
        let known = known_bundled || managed_release;
        if origin.is_none() && !known {
            return Ok(None);
        }
        let explicit_source = origin.is_some();
        let source = origin.unwrap_or(Source::Bundled);
        let actual = &snapshot.hashes;
        let modified = if let Some(expected) = managed_hashes(&marker_value) {
            actual != &expected || actual["SKILL.md"].is_null()
        } else {
            snapshot.has_marker() || bundled.is_none_or(|tree| actual != &source::hashes(tree))
        };
        Ok(Some(Self {
            path,
            source,
            explicit_source,
            snapshot,
            modified,
        }))
    }

    fn name(&self) -> &str {
        self.path.file_name().unwrap().to_str().unwrap()
    }

    fn row(&self, status: &str) -> Json {
        row(self.name(), status, &self.source, &self.path)
    }
}

fn row(name: &str, status: &str, source: &Source, path: &Path) -> Json {
    json!({"name": name, "status": status, "source": source.label(), "path": path})
}

fn marker(source: &Source, tree: &Tree) -> Json {
    json!({"version": 1, "files": source::hashes(tree), "hexu_source": source.record()})
}

fn managed_hashes(marker: &Json) -> Option<Json> {
    let entries = marker["files"]
        .as_object()
        .filter(|_| marker["version"] == 1)?;
    Some(
        entries
            .iter()
            .map(|(path, hash)| (path.replace('\\', "/"), hash.clone()))
            .collect(),
    )
}

fn matches_tree(snapshot: &Snapshot, tree: &Tree) -> bool {
    snapshot.hashes == source::hashes(tree)
}

fn not_found(name: &str) -> Error {
    error("not_found", format!("skill {name} was not found")).hint("see: hexu skills list")
}

pub(super) fn command(c: &Cli, paths: &Paths) -> Result {
    let name = c.get("name");
    if let Some(name) = name
        && !source::valid_name(name)
    {
        return Err(usage(format!("invalid skill name {name:?}")));
    }
    if name.is_some() && c.has("all") {
        return Err(usage("choose either a skill name or --all"));
    }
    if c.command == "skills install" && name.is_none() && !c.has("all") {
        return Err(usage("specify a skill name or --all").hint("see: hexu skills list"));
    }

    let roots = Roots::new()?;
    if c.command == "skills install" {
        return install(c, paths, &roots, name);
    }
    let bundle = Source::Bundled.load(paths)?;
    let recover = c.command == "skills remove" || c.command == "skills update" && !c.has("check");
    let (installed, linked) =
        roots.candidates(&bundle, name, recover, c.command == "skills list")?;
    if installed.is_empty()
        && let Some(name) = name
    {
        return Err(not_found(name));
    }
    match c.command.as_str() {
        "skills list" => list(c, paths, &roots.default, bundle, installed, linked),
        "skills update" => update(c, paths, bundle, installed),
        "skills remove" => remove(c, installed),
        _ => unreachable!(),
    }
}

fn list(
    c: &Cli,
    paths: &Paths,
    default: &Path,
    bundle: Catalog,
    installed: Vec<Installed>,
    linked: Vec<PathBuf>,
) -> Result {
    let mut catalogs = BTreeMap::new();
    let mut rows = BTreeMap::new();
    let mut names = BTreeSet::new();
    for skill in installed {
        let status = if skill.modified {
            "modified"
        } else {
            let latest = match &skill.source {
                Source::Bundled => bundled_for(&bundle, skill.name()),
                Source::Local(_) => catalogs
                    .entry(skill.source.clone())
                    .or_insert_with(|| skill.source.load(paths).unwrap_or_default())
                    .get(skill.name()),
                Source::Git(_) => None,
            };
            if latest.is_some_and(|tree| !matches_tree(&skill.snapshot, tree)) {
                "update-available"
            } else {
                "installed"
            }
        };
        names.insert(skill.name().to_owned());
        rows.insert(
            (skill.name().to_owned(), skill.path.clone()),
            skill.row(status),
        );
    }
    for path in linked {
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        names.insert(name.clone());
        rows.insert(
            (name.clone(), path.clone()),
            row(&name, "modified", &Source::Bundled, &path),
        );
    }
    for name in bundle.keys().filter(|name| !names.contains(*name)) {
        let path = default.join(name);
        rows.insert(
            (name.clone(), path.clone()),
            row(name, "available", &Source::Bundled, &path),
        );
    }
    let rows = rows.into_values().collect::<Vec<_>>();
    let text = rows
        .iter()
        .map(|row| {
            format!(
                "{:<24} {:<16} {:<8} {}",
                row.s("name"),
                row.s("status"),
                row.s("source"),
                row.s("path")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    c.emit(
        json!({"skills": rows}),
        if text.is_empty() {
            "no hexu skills found"
        } else {
            &text
        },
    )
}

fn install(c: &Cli, paths: &Paths, roots: &Roots, name: Option<&str>) -> Result {
    let source = c
        .get("from")
        .map(Source::parse)
        .transpose()?
        .unwrap_or(Source::Bundled);
    let catalog = source.load(paths)?;
    let selected = if let Some(name) = name {
        let tree = if source == Source::Bundled {
            bundled_for(&catalog, name)
        } else {
            catalog.get(name)
        }
        .ok_or_else(|| not_found(name))?;
        vec![(name, tree)]
    } else {
        catalog
            .iter()
            .map(|(name, tree)| (name.as_str(), tree))
            .collect()
    };
    let dest = c
        .get("dir")
        .map(expand)
        .unwrap_or_else(|| roots.default.clone());
    let root = store::directory(&dest, true)?.unwrap();
    if root.to_str().is_none() {
        return Err(usage("skill destination must be UTF-8"));
    }
    roots.register(&root)?;
    let (mut installed, mut unchanged, mut skipped_user) = (Vec::new(), Vec::new(), Vec::new());
    for (name, tree) in selected {
        let path = root.join(name);
        let _lock = store::update_lock(&path)?;
        store::recover(&path)?;
        let snapshot = Snapshot::read(&path)?;
        let record = marker(&source, tree);
        if let Some(local) = &snapshot {
            let previous = local.marker();
            let has_skill = !local.hashes["SKILL.md"].is_null();
            let clean =
                has_skill && managed_hashes(&previous).is_some_and(|files| files == local.hashes);
            if !has_skill && previous["version"] != 1 {
                return Err(error(
                    "conflict",
                    format!("{} already exists and has no SKILL.md", path.display()),
                ));
            }
            let matches = local.hashes == record["files"];
            if !clean && (local.has_marker() || !matches) && !c.has("force") {
                skipped_user.push(path);
                continue;
            }
            if previous == record && matches {
                unchanged.push(path);
                continue;
            }
        }
        store::install(&path, snapshot.as_ref(), tree, &record)?;
        installed.push(path);
    }
    emit_paths(
        c,
        [
            ("installed", installed),
            ("unchanged", unchanged),
            ("skipped_user", skipped_user),
        ],
    )
}

fn update(c: &Cli, paths: &Paths, bundle: Catalog, installed: Vec<Installed>) -> Result {
    let mut catalogs = BTreeMap::from([(Source::Bundled, bundle)]);
    let mut plan = Vec::new();
    let (mut updated, mut pending, mut unchanged, mut skipped_user) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for skill in installed {
        if skill.modified && !c.has("force") {
            skipped_user.push(skill.path);
            continue;
        }
        if !catalogs.contains_key(&skill.source) {
            catalogs.insert(skill.source.clone(), skill.source.load(paths)?);
        }
        let target_tree = if skill.source == Source::Bundled {
            bundled_for(&catalogs[&skill.source], skill.name())
        } else {
            catalogs[&skill.source].get(skill.name())
        };
        if target_tree.is_none() {
            if skill.source == Source::Bundled && c.get("name").is_none() && !skill.explicit_source
            {
                unchanged.push(skill.path);
                continue;
            }
            return Err(error(
                "not_found",
                format!("source no longer contains {}", skill.name()),
            ));
        }
        plan.push(skill);
    }
    for skill in plan {
        let tree = if skill.source == Source::Bundled {
            bundled_for(&catalogs[&skill.source], skill.name()).unwrap()
        } else {
            &catalogs[&skill.source][skill.name()]
        };
        if !skill.modified && matches_tree(&skill.snapshot, tree) {
            unchanged.push(skill.path);
        } else if c.has("check") {
            pending.push(skill.path);
        } else {
            let _lock = store::update_lock(&skill.path)?;
            store::install(
                &skill.path,
                Some(&skill.snapshot),
                tree,
                &marker(&skill.source, tree),
            )?;
            updated.push(skill.path);
        }
    }
    emit_paths(
        c,
        [
            ("updated", updated),
            ("update_available", pending),
            ("unchanged", unchanged),
            ("skipped_user", skipped_user),
        ],
    )
}

fn remove(c: &Cli, installed: Vec<Installed>) -> Result {
    if !c.has("force")
        && let Some(skill) = installed.iter().find(|skill| skill.modified)
    {
        return Err(error(
            "conflict",
            format!("{} has local modifications", skill.path.display()),
        )
        .hint("review the files and pass --force to remove them"));
    }
    let mut removed = Vec::new();
    for skill in installed {
        let _lock = store::update_lock(&skill.path)?;
        store::remove(&skill.path, &skill.snapshot)?;
        removed.push(skill.path);
    }
    emit_paths(c, [("removed", removed)])
}

fn emit_paths<const N: usize>(c: &Cli, results: [(&str, Vec<PathBuf>); N]) -> Result {
    let text = results
        .iter()
        .flat_map(|(status, paths)| {
            paths
                .iter()
                .map(move |path| format!("{status}  {}", path.display()))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let data = results
        .into_iter()
        .map(|(status, paths)| (status.to_owned(), json!(paths)))
        .collect::<serde_json::Map<_, _>>();
    c.emit(
        Json::Object(data),
        if text.is_empty() {
            "no matching skills installed"
        } else {
            &text
        },
    )
}
