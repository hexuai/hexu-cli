use flate2::{Compression, write::DeflateEncoder};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write as _,
    path::{Path, PathBuf},
};

fn pack_commands() {
    println!("cargo:rerun-if-changed=src/commands.json");
    let raw = std::fs::read("src/commands.json").expect("src/commands.json is readable");
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&raw).expect("commands.json deflate succeeds");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(out.join("commands.json.deflate"), enc.finish().expect("deflate finish"))
        .expect("OUT_DIR commands.json.deflate is writable");
}

fn is_bundled_skill_name(name: &str) -> bool {
    matches!(name, "hexu" | "paseo") || name.starts_with("hexu-") || name.starts_with("paseo-")
}

fn collect_skill_root(root: &Path, files: &mut BTreeMap<String, PathBuf>) {
    fn collect(root: &Path, dir: &Path, files: &mut BTreeMap<String, PathBuf>) {
        println!("cargo:rerun-if-changed={}", dir.display());
        for entry in fs::read_dir(dir).expect("read bundled skill directory") {
            let entry = entry.expect("read bundled skill entry");
            let kind = entry.file_type().expect("read bundled skill entry type");
            if kind.is_dir() {
                collect(root, &entry.path(), files);
            } else if kind.is_file() {
                let rel = entry.path().strip_prefix(root).unwrap().to_owned();
                let key = rel
                    .iter()
                    .map(|part| part.to_str().expect("UTF-8 skill path"))
                    .collect::<Vec<_>>()
                    .join("/");
                let canonical = entry
                    .path()
                    .canonicalize()
                    .expect("resolve embedded skill file");
                println!("cargo:rerun-if-changed={}", canonical.display());
                files.insert(key, canonical);
            }
        }
    }

    println!("cargo:rerun-if-changed={}", root.display());
    for entry in fs::read_dir(root).expect("read bundled skills root") {
        let entry = entry.expect("read bundled skill");
        let name = entry.file_name();
        let name = name.to_str().expect("UTF-8 skill name");
        if is_bundled_skill_name(name)
            && entry.file_type().expect("read bundled skill type").is_dir()
            && entry.path().join("SKILL.md").is_file()
        {
            collect(root, &entry.path(), files);
        }
    }
}

fn resolve_paseo_skills_root() -> Option<PathBuf> {
    println!("cargo:rerun-if-env-changed=HEXU_PASEO_DIR");
    let root = match env::var_os("HEXU_PASEO_DIR").filter(|value| !value.is_empty()) {
        Some(dir) => {
            let base = PathBuf::from(dir);
            let nested = base.join("skills");
            if nested.is_dir() {
                return Some(nested);
            }
            if base.is_dir() {
                return Some(base);
            }
            nested
        }
        None => PathBuf::from("../hexu-paseo/skills"),
    };
    if root.is_dir() {
        return Some(root);
    }
    if let Some(parent) = root.parent() {
        if parent.exists() {
            println!("cargo:rerun-if-changed={}", parent.display());
        } else {
            println!("cargo:rerun-if-changed={}", root.display());
        }
    }
    None
}

fn pack_bundled_skills() {
    let mut files = BTreeMap::new();
    // Optional Paseo release skills (backwards compatibility when available).
    if let Some(paseo_root) = resolve_paseo_skills_root() {
        collect_skill_root(&paseo_root, &mut files);
    }
    // First-class Hexu skills live in the repository root and take precedence.
    let hexu_root = Path::new("skills");
    if hexu_root.is_dir() {
        collect_skill_root(hexu_root, &mut files);
    } else {
        println!("cargo:rerun-if-changed=skills");
    }

    let mut source = String::from("&[\n");
    for (key, path) in files {
        source.push_str(&format!(
            "    ({key:?}, include_bytes!({:?})),\n",
            path.to_str().unwrap()
        ));
    }
    source.push_str("]\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    fs::write(out.join("bundled-skill-files.rs"), source).expect("write embedded skill catalog");
}

fn main() {
    pack_commands();
    pack_bundled_skills();
    println!("cargo:rerun-if-env-changed=HEXU_DARWIN_STUBS_SHA256");
    println!("cargo:rerun-if-changed=VERSION");
    println!("cargo:rerun-if-env-changed=HEXU_RELEASE_TAG");
    let version = include_str!("VERSION").trim();
    let tag = std::env::var("HEXU_RELEASE_TAG").unwrap_or_default();
    let base = format!("hexu-v{version}");
    let matches = tag.strip_prefix(&base).is_some_and(|suffix| {
        suffix.is_empty()
            || suffix.strip_prefix('-').is_some_and(|n| {
                !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
            })
    });
    println!(
        "cargo:rustc-env=HEXU_VERSION={}",
        if matches { &tag } else { version }
    );
    for path in ["standard-paseo.ts"] {
        if let Ok(source) = std::fs::read_to_string(path) {
            println!("cargo:rerun-if-changed={path}");
            let text = source.split_once('`').unwrap().1.split_once('`').unwrap().0;
            println!(
                "cargo:rustc-env=HEXU_STANDARD_NOTICE={}",
                text.replace('\r', "").replace('\n', "\\n")
            );
            return;
        }
    }
    panic!("missing hexu Standard Paseo notice");
}
