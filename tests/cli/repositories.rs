use super::*;

fn plugin(f: &Fixture, folder: &str, id: &str) {
    f.put(&format!("repo/{folder}/hexu-plugin.json"),&json!({"id":id,"name":"Gust","version":"1.0","description":"Tools","permissions":["disk"],"capabilities":["network"],"managerActions":{"inspect":{"effect":"read"}},"actions":["run"]}).to_string());
    f.put(&format!("repo/{folder}/index.server.ts"), "module");
}

#[cfg(unix)]
#[test]
fn git_problems_name_their_cause_without_credentials() {
    let f = Fixture::new();
    let sources = [
        &["plugin", "discover", "owner/repo"][..],
        &["skills", "install", "--all", "--from", "https://github.com/owner/repo"],
    ];
    for args in sources {
        let out = f.cmd(args).env("PATH", f.path("empty")).output().unwrap();
        let e = command_error(out, 3);
        assert_eq!(e["message"], "git is not installed", "{args:?}");
        assert_eq!(e["hint"], "install git and try again");
    }
    f.exe(
        "prefix/bin/git",
        "echo \"fatal: unable to access 'https://user:secret@example.com/r/': Could not resolve host\" >&2; exit 128",
    );
    for args in sources {
        let e = command_error(f.run(args), 9);
        let message = e["message"].as_str().unwrap();
        assert!(message.contains("unable to access <url> Could not resolve host"), "{message}");
        assert!(!message.contains("secret"), "{message}");
    }
}

#[test]
fn multi_plugin_json_orders_standard_folders_and_bounds_search() {
    let f = Fixture::new();
    for (dir, id) in [
        ("tools/gust/ui", "gust"),
        ("hexu-plugin", "primary"),
        ("plugins/n", "notes"),
        (".hexu/plugins/v", "viewer"),
        (".", "root"),
    ] {
        plugin(&f, dir, id);
    }
    for dir in [
        "a/b/c/d",
        "node_modules/example",
        "target",
        "dist",
        "build",
        ".secret",
        ".git",
    ] {
        plugin(&f, dir, "ignored");
    }
    f.put("repo/paseo-plugin/paseo-plugin.json", r#"{"id":"legacy"}"#);
    f.put("repo/paseo-plugin/index.tpui.tsx", "");
    f.put("repo/tools/gust/ui/index.hexu.ts", "");
    f.put("repo/plugins/n/index.client.js", "");
    f.put(
        "repo/.hexu/plugins/v/package.json",
        r#"{"dsh":{"client":{}},"exports":{"./client":"./ui.js"}}"#,
    );
    f.put("repo/.hexu/plugins/v/ui.js", "");
    let reply = f.data(&["plugin", "discover", "repo", "--json"]);
    assert_eq!(reply["local"], true);
    let rows = reply["plugins"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["root", "primary", "legacy", "viewer", "notes", "gust"]
    );
    assert_eq!(rows[0]["adapter"], "server-only");
    assert_eq!(rows[2]["adapter"], "tpui");
    assert_eq!(rows[3]["adapter"], "dsh");
    assert_eq!(rows[4]["adapter"], "paseo");
    let gust = &rows[5];
    assert_eq!(gust["adapter"], "hexu-ui");
    assert_eq!(gust["hasServer"], true);
    assert_eq!(gust["hasClient"], true);
    assert_eq!(gust["manifestFile"], "hexu-plugin.json");
    assert_eq!(gust["managerActions"]["inspect"]["effect"], "read");
    assert_eq!(gust["actions"][0], "run");
    assert_eq!(gust["capabilities"][0], "network");
    assert_eq!(gust["permissions"][0], "disk");
    assert_eq!(gust["relativePath"], "tools/gust/ui");
    assert_eq!(gust["installed"], false);
    assert!(!f.path("test home").exists());
    f.fails(&["plugin", "add", "repo"], 2, "usage");
    let chosen = f.data(&["plugin", "add", "repo", "--plugin", "gust", "--enable"]);
    assert_eq!(chosen["id"], "gust");
    assert_eq!(
        f.data(&["plugin", "discover", "repo?path=tools%2Fgust"])["plugins"][0]["installed"],
        true
    );
}

#[test]
fn copy_tracks_source_and_requires_force_for_local_edits() {
    let f = Fixture::new();
    plugin(&f, "contrib/gust", "gust");
    f.put(
        "test home/config.json",
        r#"{"other":{"keep":true},"plugins":{"mine":{"enabled":true}}}"#,
    );
    let added = f.data(&["plugin", "add", "repo", "--path", "contrib/gust"]);
    assert_eq!(added["linked"], false);
    let target = f.path("test home/plugins/gust");
    let file = target.join("index.server.ts");
    assert_eq!(
        read(target.join("hexu-plugin.json")),
        read(target.join("paseo-plugin.json"))
    );
    assert_eq!(read(&file), "module");
    let list = f.data(&["plugin", "list"]);
    let gust = list["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "gust")
        .unwrap();
    assert_eq!(gust["relativePath"], "contrib/gust");
    assert_eq!(gust["enabled"], false);
    assert_eq!(
        gust["source"],
        json!(f.path("repo").canonicalize().unwrap())
    );
    f.put("repo/contrib/gust/index.server.ts", "upstream");
    assert_eq!(read(&file), "module");
    f.data(&["plugin", "update", "gust"]);
    assert_eq!(read(&file), "upstream");
    fs::write(&file, "edited").unwrap();
    for args in [
        &["plugin", "add", "repo"][..],
        &["plugin", "update", "gust"],
        &["plugin", "remove", "gust"],
    ] {
        f.fails(args, 4, "conflict");
        assert_eq!(read(&file), "edited");
    }
    f.data(&["plugin", "update", "gust", "--force"]);
    assert_eq!(read(&file), "upstream");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in ["config.json", "plugins/.hexu-sources/gust/source.json"] {
            assert_eq!(
                f.path(&format!("test home/{path}"))
                    .metadata()
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
    f.data(&["plugin", "remove", "gust"]);
    assert!(!target.exists());
    assert!(f.path("repo/contrib/gust/index.server.ts").is_file());
    let cfg: Value = serde_json::from_str(&read(f.path("test home/config.json"))).unwrap();
    assert_eq!(
        cfg,
        json!({"other":{"keep":true},"plugins":{"mine":{"enabled":true}}})
    );
}

#[cfg(unix)]
#[test]
fn links_follow_changes_and_removal_leaves_both_source_formats_intact() {
    for manifest in ["hexu-plugin.json", "paseo-plugin.json"] {
        let f = Fixture::new();
        f.put(&format!("repo/{manifest}"), r#"{"id":"gust"}"#);
        f.put("repo/index.server.ts", "original");
        let result = f.data(&["plugin", "add", "repo", "--link", "--enable"]);
        let runtime = Path::new(result["path"].as_str().unwrap());
        assert!(f.path("test home/plugins/gust").is_symlink());
        assert!(runtime.join("paseo-plugin.json").is_file());
        f.put("repo/index.server.ts", "changed");
        assert_eq!(read(runtime.join("index.server.ts")), "changed");
        let cfg: Value = serde_json::from_str(&read(f.path("test home/config.json"))).unwrap();
        assert_eq!(cfg["pluginsEnabled"], true);
        assert_eq!(cfg["plugins"]["gust"]["enabled"], true);
        f.data(&["plugin", "update", "gust"]);
        f.data(&["plugin", "remove", "gust"]);
        assert_eq!(read(f.path("repo/index.server.ts")), "changed");
        assert_eq!(fs::read_dir(f.path("repo")).unwrap().count(), 2);
    }
}

#[test]
fn rejects_bad_ids_ambiguous_manifests_and_escaping_paths() {
    let f = Fixture::new();
    for id in ["../id", "A", "a/b", "a\\x", "paseo", "", "1plugin", "a."] {
        plugin(&f, ".", id);
        f.fails(&["plugin", "discover", "repo"], 2, "usage");
        f.fails(&["plugin", "remove", id], 2, "usage");
    }
    plugin(&f, ".", "good");
    for path in ["../sibling", "/abs", "C:\\outside", "x/../y"] {
        f.fails(&["plugin", "add", "repo", "--path", path], 2, "usage");
    }
    f.fails(&["plugin", "discover", "repo?path=%2E%2E"], 2, "usage");
    f.put("repo/paseo-plugin.json", r#"{"id":"other"}"#);
    f.fails(&["plugin", "discover", "repo"], 2, "usage");
    assert!(!f.path("test home/config.json").exists());
}

#[cfg(unix)]
#[test]
fn no_symlink_escape_in_subdirectory_manifest_or_payload() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    plugin(&f, ".", "gust");
    let outside = f.put("external/secret", "outside");
    symlink(f.path("external"), f.path("repo/escape")).unwrap();
    f.fails(
        &["plugin", "discover", "repo", "--path", "escape"],
        2,
        "usage",
    );
    f.fails(&["plugin", "add", "repo", "--link"], 2, "usage");
    f.fails(&["plugin", "add", "repo"], 2, "usage");
    symlink(&outside, f.path("repo/paseo-plugin.json")).unwrap();
    f.fails(&["plugin", "discover", "repo"], 2, "usage");
    assert_eq!(read(outside), "outside");
    assert!(!f.path("test home/config.json").exists());
}

#[test]
fn confirmation_is_bound_to_preview_and_staging_defers_registration() {
    let f = Fixture::new();
    plugin(&f, ".", "gust");
    let found = f.data(&["plugin", "discover", "repo"]);
    let args = [
        "plugin",
        "add",
        "repo",
        "--stage-only",
        "--expect",
        found["plugins"][0]["fingerprint"].as_str().unwrap(),
    ];
    f.put(
        "repo/hexu-plugin.json",
        r#"{"id":"gust","permissions":["all"]}"#,
    );
    f.fails(&args, 4, "conflict");
    plugin(&f, ".", "gust");
    let staged = f.data(&args);
    assert_eq!(staged["enablePlugins"], true);
    assert!(f.path("test home/plugins/gust/index.server.ts").exists());
    assert!(!f.path("test home/config.json").exists());
}

#[test]
fn unrelated_config_and_unmanaged_plugins_are_never_overwritten() {
    let f = Fixture::new();
    plugin(&f, ".", "gust");
    f.put("test home/plugins/gust/user", "keep");
    f.fails(&["plugin", "add", "repo", "--force"], 4, "conflict");
    assert_eq!(read(f.path("test home/plugins/gust/user")), "keep");
    f.put("test home/config.json", "{");
    f.fails(&["plugin", "add", "repo"], 4, "conflict");
    assert_eq!(read(f.path("test home/config.json")), "{");
}

#[test]
fn literal_local_names_survive_refresh_and_control_codes_are_rejected() {
    let f = Fixture::new();
    plugin(&f, ".", "gust");
    fs::rename(f.path("repo"), f.path("gust#dev")).unwrap();
    f.data(&["plugin", "add", "gust#dev"]);
    f.data(&["plugin", "update", "gust"]);
    f.put(
        "gust#dev/hexu-plugin.json",
        r#"{"id":"gust","name":"\u001b[31m"}"#,
    );
    f.fails(&["plugin", "discover", "gust#dev"], 2, "usage");
}
