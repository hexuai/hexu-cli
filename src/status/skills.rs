use super::*;
use crate::skill_catalog::{LEGACY_SKILL_ALIASES, is_release_skill};
use std::collections::HashSet;

const ROOTS: &[&str] = &[
    ".agents/skills",
    ".agent/skills",
    ".codex/skills",
    ".claude/skills",
    ".gemini/skills",
    ".gemini/config/skills",
    ".gemini/antigravity/skills",
    ".gemini/antigravity-cli/skills",
    ".config/opencode/skills",
    ".config/opencode/skill",
    ".opencode/skills",
    ".opencode/skill",
    ".cursor/skills",
    ".github/skills",
    ".windsurf/skills",
    ".kiro/skills",
    ".copilot/skills",
    ".microagent/skills",
];

pub(super) fn outdated(release: &Path) -> Vec<String> {
    let mut roots = ROOTS.iter().map(|d| home().join(d)).collect::<Vec<_>>();
    if let Some(path) = var("CODEX_HOME") {
        roots.push(Path::new(&path).join("skills"))
    }
    if let Some(path) = var("XDG_CONFIG_HOME") {
        for d in ["opencode/skills", "opencode/skill"] {
            roots.push(Path::new(&path).join(d))
        }
    }
    roots.retain(|p| p.is_dir());
    if roots.is_empty() {
        return vec![];
    }
    let mut seen = HashSet::new();
    let mut issues = vec![];
    let regular = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_file());
    let mut compare = |name: &str, file: &str, expected: &str| {
        for root in &roots {
            let dir = root.join(name);
            if !regular(&dir.join("SKILL.md")) {
                continue;
            }
            let Ok(real) = dir.canonicalize() else {
                continue;
            };
            if seen.contains(&real) {
                continue;
            }
            let local = dir.join(file);
            match local.symlink_metadata() {
                Ok(m) if m.is_file() && m.len() <= 8 * 1024 * 1024 => {
                    if updates::sha(&local)
                        .ok()
                        .is_none_or(|hash| hash == expected)
                    {
                        continue;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                _ => continue,
            }
            seen.insert(real);
            issues.push(format!(
                "Outdated local skill: {}. Open Settings > Skills to update.",
                dir.display()
            ))
        }
    };
    for dir in files::list(release.join("skills")) {
        let name = dir.file_name().unwrap().to_string_lossy();
        if !is_release_skill(&name) {
            continue;
        }
        let source = dir.join("SKILL.md");
        if regular(&source)
            && let Ok(hash) = updates::sha(&source)
        {
            compare(&name, "SKILL.md", &hash)
        }
    }
    // A separately updated desktop can embed different files from the daemon release.
    let ui = release.join(".hexu-ui-tag");
    if ui.exists() && files::tag(ui) != files::tag(release.join(".hexu-tag")) {
        return issues;
    }
    if let Some(manifest) = read(release.join("hexu-ui-skills.sha256")) {
        let slug = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
        };
        for line in manifest.lines() {
            let line = line.trim();
            let Some((hash, rest)) = line.split_once(|c: char| matches!(c, ' ' | '\t')) else {
                continue;
            };
            if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'a'..=b'f' | b'0'..=b'9')) {
                continue;
            }
            let rest = rest.trim_start_matches([' ', '\t']);
            let rest = rest.strip_prefix('*').unwrap_or(rest);
            let Some((skill, rel)) = rest.split_once('/') else {
                continue;
            };
            let ok_rel = rel == "SKILL.md"
                || rel
                    .strip_prefix("scripts/")
                    .and_then(|s| s.strip_suffix(".ts"))
                    .is_some_and(slug);
            if slug(skill) && ok_rel {
                compare(skill, rel, hash);
                for &(legacy, canonical) in LEGACY_SKILL_ALIASES {
                    if canonical == skill {
                        compare(legacy, rel, hash);
                    }
                }
            }
        }
    }
    issues
}
