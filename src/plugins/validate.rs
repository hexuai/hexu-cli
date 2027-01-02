use super::{discover, *};
use serde::Serialize;
use std::fmt::Write;

const MANIFESTS: [&str; 2] = [discover::CURRENT, discover::LEGACY];
const ENTRIES: &[&str] = &[
    "index.server.ts",
    "index.server.tsx",
    "index.client.ts",
    "index.client.tsx",
    "index.client.js",
    "index.client.jsx",
    "index.hexu.ts",
    "index.hexu.tsx",
    "index.tpui.ts",
    "index.tpui.tsx",
];

// Keep these names in sync with the daemon permission and provider capability catalogs.
const PERMISSIONS: &[&str] = &[
    "daemon.read",
    "daemon.manage",
    "tunnel.manage",
    "access.manage",
    "workspace.read",
    "workspace.write",
    "workspace.manage",
    "automation.manage",
    "hub.execute",
];
const CAPABILITIES: &[&str] = &[
    "prompt.message",
    "prompt.command",
    "prompt.image",
    "prompt.output_schema",
    "prompt.steer",
    "session.can_stop_runtime",
    "session.archive",
    "session.configure",
    "session.host_process",
    "session.launch_wrap",
    "session.list",
    "session.metrics",
    "session.persistence",
    "session.revert.both",
    "session.revert.conversation",
    "session.revert.files",
    "session.subsession",
    "session.unarchive",
    "permission",
    "permission.tool_policy",
    "request.cancel",
    "timeline.plugin",
];

#[derive(Serialize)]
struct Diagnostic {
    manifest: PathBuf,
    pointer: String,
    severity: &'static str,
    message: String,
    hint: String,
}

struct Validator<'a> {
    manifest: &'a Path,
    diagnostics: &'a mut Vec<Diagnostic>,
}

fn pointer(parent: &str, key: impl ToString) -> String {
    format!(
        "{parent}/{}",
        key.to_string().replace('~', "~0").replace('/', "~1")
    )
}

fn nonempty(value: &Json) -> bool {
    value.as_str().is_some_and(|s| !s.trim().is_empty())
}

impl Validator<'_> {
    fn diagnostic(
        &mut self,
        severity: &'static str,
        pointer: &str,
        message: impl ToString,
        hint: impl ToString,
    ) {
        self.diagnostics.push(Diagnostic {
            manifest: self.manifest.to_owned(),
            pointer: pointer.into(),
            severity,
            message: message.to_string(),
            hint: hint.to_string(),
        });
    }

    fn error(&mut self, pointer: &str, message: impl ToString, hint: impl ToString) {
        self.diagnostic("error", pointer, message, hint);
    }

    fn unknown(&mut self, parent: &str, object: &serde_json::Map<String, Json>, known: &[&str]) {
        for key in object.keys().filter(|key| !known.contains(&key.as_str())) {
            self.diagnostic(
                "warning",
                &pointer(parent, key),
                "Unknown key",
                format!("Remove the key or use one of: {}", known.join(", ")),
            );
        }
    }

    fn file(&mut self, root: &Path, at: &str, value: &Json, suffix: Option<&str>) {
        let Some(path) = value.as_str().filter(|s| {
            !s.is_empty()
                && s.trim() == *s
                && !s.contains(['?', '#'])
                && !s.ends_with('/')
                && !s.ends_with("/.")
        }) else {
            self.error(
                at,
                "Expected a relative file path",
                "Use a package-relative path with forward slashes",
            );
            return;
        };
        if let Some(suffix) = suffix
            && !(if suffix == ".png" {
                path.to_ascii_lowercase().ends_with(suffix)
            } else {
                path.ends_with(suffix)
            })
        {
            self.error(
                at,
                "Unexpected file extension",
                format!("Reference a {suffix} file"),
            );
            return;
        }
        if !discover::inside(root, path).is_ok_and(|p| p.is_file()) {
            self.error(
                at,
                format!("Invalid or missing package file {path:?}"),
                "Use an existing regular file within the plugin directory without '..' or symbolic links",
            );
        }
    }

    fn allowlist(&mut self, at: &str, value: &Json, allowed: &[&str]) {
        let Some(items) = value.as_array() else {
            self.error(at, "Expected an array", "Use an array of strings");
            return;
        };
        let mut seen = BTreeSet::new();
        for (index, item) in items.iter().enumerate() {
            let at = pointer(at, index);
            if !nonempty(item) {
                self.error(&at, "Expected a non-empty string", "Use a supported name");
            } else {
                let name = item.as_str().unwrap();
                if !allowed.contains(&name) {
                    self.diagnostic(
                        "warning",
                        &at,
                        format!("Unknown name {name:?}"),
                        format!("Remove the name or choose one of: {}", allowed.join(", ")),
                    );
                } else if !seen.insert(name) {
                    self.diagnostic(
                        "warning",
                        &at,
                        "Duplicate name",
                        "Remove this duplicate entry",
                    );
                }
            }
        }
    }

    fn settings(&mut self, at: &str, value: &Json) {
        let Some(schema) = value.as_object() else {
            self.error(
                at,
                "Expected a settings schema object",
                "Use a JSON Schema object",
            );
            return;
        };
        self.unknown(
            at,
            schema,
            &[
                "$schema",
                "title",
                "description",
                "type",
                "properties",
                "required",
                "additionalProperties",
                "items",
                "default",
                "enum",
                "const",
            ],
        );
        for (key, value) in schema {
            let at = pointer(at, key);
            match key.as_str() {
                "$schema" | "title" | "description" if !value.is_string() => {
                    self.error(&at, "Expected a string", "Provide a string or omit the key")
                }
                "type"
                    if !matches!(
                        value.as_str(),
                        Some(
                            "object"
                                | "array"
                                | "string"
                                | "number"
                                | "integer"
                                | "boolean"
                                | "null"
                        )
                    ) =>
                {
                    self.error(
                        &at,
                        "Unknown settings type",
                        "Use object, array, string, number, integer, boolean, or null",
                    )
                }
                "properties" => {
                    if let Some(properties) = value.as_object() {
                        for (name, schema) in properties {
                            self.settings(&pointer(&at, name), schema);
                        }
                    } else {
                        self.error(
                            &at,
                            "Expected an object",
                            "Map each property name to its schema",
                        );
                    }
                }
                "required" => {
                    if let Some(items) = value.as_array() {
                        let mut seen = BTreeSet::new();
                        for (index, item) in items.iter().enumerate() {
                            if !item.as_str().is_some_and(|key| seen.insert(key)) {
                                self.error(
                                    &pointer(&at, index),
                                    "Expected a unique property name",
                                    "Use each required property name once as a string",
                                );
                            }
                        }
                    } else {
                        self.error(
                            &at,
                            "Expected an array",
                            "List required property names as strings",
                        );
                    }
                }
                "items" | "additionalProperties" if !value.is_boolean() => {
                    self.settings(&at, value)
                }
                "enum" if value.as_array().is_none_or(Vec::is_empty) => {
                    self.error(&at, "Expected a non-empty array", "List the allowed values")
                }
                _ => {}
            }
        }
    }

    fn validate(&mut self) {
        let raw = match discover::read_json(self.manifest) {
            Ok(Some(raw)) => raw,
            Ok(None) => {
                self.error(
                    "",
                    "Missing plugin manifest",
                    "Add paseo-plugin.json or hexu-plugin.json",
                );
                return;
            }
            Err(error) => {
                self.error(
                    "",
                    error.message,
                    "Provide a readable JSON manifest up to 256 KiB",
                );
                return;
            }
        };
        let Some(manifest) = raw.as_object() else {
            self.error(
                "",
                "Expected a JSON object",
                "Put manifest fields in a JSON object",
            );
            return;
        };
        let root = self.manifest.parent().unwrap_or(Path::new("."));
        self.unknown(
            "",
            manifest,
            &[
                "$schema",
                "id",
                "name",
                "version",
                "description",
                "icon",
                "media",
                "requirements",
                "build",
                "wasm",
                "bundleVersion",
                "experimental",
                "managerActions",
                "managerSummary",
                "actions",
                "permissions",
                "capabilities",
                "settings",
            ],
        );
        if discover::check_id(raw["id"].as_str().unwrap_or_default()).is_err() {
            self.error(
                "/id",
                "Missing or invalid plugin ID",
                "Use [a-z][a-z0-9-]*, at most 128 bytes, excluding paseo",
            );
        }
        for key in ["name", "version"] {
            if !nonempty(&raw[key]) {
                self.error(
                    &pointer("", key),
                    "Expected a non-empty string",
                    format!("Set {key} to a non-empty string"),
                );
            }
        }
        for key in ["description", "$schema"] {
            if manifest.get(key).is_some_and(|value| !nonempty(value)) {
                self.error(
                    &pointer("", key),
                    "Expected a non-empty string",
                    "Provide a string or omit the key",
                );
            }
        }
        for key in ["managerActions", "managerSummary", "actions"] {
            if manifest
                .get(key)
                .is_some_and(|value| !value.is_object() && (key != "actions" || !value.is_array()))
            {
                self.error(
                    &pointer("", key),
                    "Invalid metadata declaration",
                    "Use an object or omit the key",
                );
            }
        }
        if manifest
            .get("experimental")
            .is_some_and(|v| !v.is_boolean())
        {
            self.error("/experimental", "Expected a boolean", "Use true or false");
        }
        if manifest
            .get("bundleVersion")
            .is_some_and(|v| v.as_u64().is_none())
        {
            self.error(
                "/bundleVersion",
                "Expected a non-negative integer",
                "Use a numeric bundle version",
            );
        }
        if let Some(value) = manifest.get("settings") {
            self.settings("/settings", value);
        }
        for (key, allowed) in [("capabilities", CAPABILITIES), ("permissions", PERMISSIONS)] {
            if let Some(value) = manifest.get(key) {
                self.allowlist(&pointer("", key), value, allowed);
            }
        }
        if let Some(requirements) = manifest.get("requirements") {
            if let Some(requirements) = requirements.as_object() {
                self.unknown("/requirements", requirements, &["paseo", "app"]);
                for key in ["paseo", "app"] {
                    if requirements.get(key).is_some_and(|v| !nonempty(v)) {
                        self.error(
                            &pointer("/requirements", key),
                            "Expected a version range",
                            "Use a string such as >=0.23.0",
                        );
                    }
                }
            } else {
                self.error(
                    "/requirements",
                    "Expected an object",
                    "Use an object with paseo or app version ranges",
                );
            }
        }
        if let Some(icon) = manifest.get("icon") {
            self.file(root, "/icon", icon, Some(".png"));
        }
        if let Some(media) = manifest.get("media") {
            if let Some(items) = media.as_array() {
                for (index, item) in items.iter().enumerate() {
                    if !item.as_str().is_some_and(|path| {
                        path.parse::<ureq::http::Uri>().is_ok_and(|uri| {
                            uri.scheme_str() == Some("https") && uri.host().is_some()
                        })
                    }) {
                        self.file(root, &pointer("/media", index), item, None);
                    }
                }
            } else {
                self.error(
                    "/media",
                    "Expected an array",
                    "List package file paths or HTTPS URLs",
                );
            }
        }
        if let Some(build) = manifest.get("build") {
            if let Some(commands) = build.as_array().filter(|commands| !commands.is_empty()) {
                for (index, command) in commands.iter().enumerate() {
                    let at = pointer("/build", index);
                    if let Some(args) = command.as_array().filter(|args| !args.is_empty()) {
                        for (index, arg) in args.iter().enumerate() {
                            if !nonempty(arg) {
                                self.error(
                                    &pointer(&at, index),
                                    "Expected a non-empty string",
                                    "Use a command argument string",
                                );
                            }
                        }
                    } else {
                        self.error(
                            &at,
                            "Expected command arguments",
                            "Use a non-empty array of strings",
                        );
                    }
                }
            } else {
                self.error(
                    "/build",
                    "Expected a non-empty array",
                    "List build commands as argument arrays",
                );
            }
        }
        if let Some(wasm) = manifest.get("wasm") {
            self.wasm(root, wasm, manifest.contains_key("build"));
        } else {
            let mut found = false;
            for name in ENTRIES {
                if root.join(name).symlink_metadata().is_ok() {
                    found = true;
                    self.file(root, "", &json!(name), None);
                }
            }
            if !found {
                self.error(
                    "",
                    "Missing plugin entrypoint",
                    format!(
                        "Add one of {} or declare a WASM entry under /wasm",
                        ENTRIES.join(", ")
                    ),
                );
            }
        }
    }

    fn wasm(&mut self, root: &Path, wasm: &Json, has_build: bool) {
        if has_build {
            self.error(
                "/build",
                "WASM plugins cannot run build commands",
                "Remove build and package the compiled WASM files",
            );
        }
        let Some(wasm) = wasm.as_object() else {
            self.error(
                "/wasm",
                "Expected an object",
                "Set abi to 1 and declare a ui or server file",
            );
            return;
        };
        for key in wasm
            .keys()
            .filter(|key| !["abi", "server", "ui"].contains(&key.as_str()))
        {
            self.error(
                &pointer("/wasm", key),
                "Unknown WASM key",
                "Use abi, server, or ui",
            );
        }
        if wasm.get("abi").and_then(Json::as_u64) != Some(1) {
            self.error("/wasm/abi", "Unsupported WASM ABI", "Set abi to 1");
        }
        if !wasm.contains_key("server") && !wasm.contains_key("ui") {
            self.error(
                "/wasm",
                "Missing WASM entrypoint",
                "Declare at least one server or ui WASM file",
            );
        }
        for role in ["server", "ui"] {
            if let Some(value) = wasm.get(role) {
                self.file(root, &pointer("/wasm", role), value, Some(".wasm"));
            }
        }
    }
}

fn manifests(path: &Path) -> io::Result<Vec<PathBuf>> {
    if !path.metadata()?.is_dir() {
        return Ok(vec![path.to_owned()]);
    }
    let in_directory = |dir: &Path| {
        MANIFESTS
            .map(|file| dir.join(file))
            .into_iter()
            .filter(|file| file.symlink_metadata().is_ok())
    };
    let direct: Vec<_> = in_directory(path).collect();
    if !direct.is_empty() {
        return Ok(direct);
    }
    let mut batch = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.path().is_dir() {
            batch.extend(in_directory(&entry.path()));
        }
    }
    batch.sort();
    Ok(batch)
}

pub fn command(c: &Cli, p: &Paths) -> Result<i32> {
    let input = c
        .get("path")
        .map(expand)
        .unwrap_or_else(|| p.home.join("plugins"));
    let mut diagnostics = Vec::new();
    let paths = match manifests(&input) {
        Ok(paths) if !paths.is_empty() => paths,
        result => {
            let message = match result {
                Ok(_) => "No plugin manifests found".into(),
                Err(error) => format!("Cannot inspect validation path: {error}"),
            };
            Validator {
                manifest: &input,
                diagnostics: &mut diagnostics,
            }
            .error(
                "",
                message,
                "Pass a manifest, plugin directory, or directory containing plugin directories",
            );
            Vec::new()
        }
    };
    for manifest in &paths {
        Validator {
            manifest,
            diagnostics: &mut diagnostics,
        }
        .validate();
    }
    let valid = diagnostics
        .iter()
        .all(|diagnostic| diagnostic.severity != "error");
    let mut summary = format!("Checked {} manifest(s).", paths.len());
    for d in &diagnostics {
        write!(
            summary,
            "\n{} {}#{}: {}. Fix: {}",
            d.severity,
            d.manifest.display(),
            d.pointer,
            d.message,
            d.hint
        )
        .unwrap();
    }
    c.emit(
        json!({"valid": valid, "checked": paths.len(), "diagnostics": diagnostics}),
        summary,
    )?;
    Ok(i32::from(!valid))
}
