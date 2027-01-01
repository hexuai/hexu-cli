use super::*;

fn ids(found: &[Finding]) -> Vec<(&str, &str)> {
    found.iter().map(|f| (f.severity, f.id)).collect()
}
#[cfg(unix)]
fn paths(root: &Path) -> Paths {
    let prefix = root.join("prefix");
    Paths {
        opt: prefix.join("opt/hexu"),
        bin: prefix.join("bin"),
        prefix,
        home: root.join(".hexu/server/paseo"),
    }
}
fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn doctor_reports_truncated_connection_files_without_exposing_contents() {
    let temp = tempfile::tempdir().unwrap();
    for (name, component, valid) in [
        ("hosts.json", "hexu-server", "[]"),
        ("config.json", "hexu-ui", "{}"),
    ] {
        let path = temp.path().join(name);
        let mut found = Vec::new();
        assert_eq!(connection_file(&path, component, &mut found), Json::Null);
        assert!(found.is_empty());

        put(&path, r#"{"secret":"pairing-material"#);
        assert_eq!(connection_file(&path, component, &mut found), Json::Null);
        assert_eq!(ids(&found), [(ERROR, "hosts.file")]);
        assert!(found[0].message.starts_with(component));
        assert!(found[0].message.contains(name));
        assert!(!found[0].message.contains("pairing-material"));

        found.clear();
        put(&path, valid);
        assert_ne!(connection_file(&path, component, &mut found), Json::Null);
        assert!(found.is_empty());
    }
}

#[test]
fn relay_hosts_need_a_key() {
    let bare = "wss://relay.example:443/ws?serverId=srv_a&role=client&v=2";
    let host = |id: &str, url: &str, relay: Json, is_relay: bool| {
        json!({"id": id, "label": format!("Box {id}"), "wsUrl": url, "relayUrl": relay, "serverId": id, "isRelay": is_relay})
    };
    let link = "relay://relay.example:443/srv_a?key=c2VjcmV0&ssl=true";
    let saved = json!([{"serverId": "srv_a", "connection": link}, {"serverId": "srv_b", "connection": "10.0.0.2:6767"}]);

    let good = json!({"hosts": [
        host("local", "ws://127.0.0.1:6767/ws", Json::Null, false),
        host("srv_a", link, Json::Null, true),
        host("srv_a", bare, json!("https://app.example/#offer=abc"), true),
        host("srv_a", "https://app.example/#connect=abc", Json::Null, true),
    ]});
    assert_eq!(relay_hosts(&good, &saved), []);
    assert_eq!(relay_hosts(&Json::Null, &Json::Null), []);

    let bad = json!({"hosts": [
        host("srv_a", bare, Json::Null, true),
        host("srv_b", "wss://relay.example/ws?serverId=srv_b", Json::Null, false),
        host("srv_c", "wss://relay.example/ws?serverId=srv_c&key=", json!("https://app.example/#offer="), true),
    ]});
    let found = relay_hosts(&bad, &saved);
    assert_eq!(ids(&found), [(ERROR, "relay.missing_key"); 3]);
    assert_eq!(found[0].action, Some("repair_relay"));
    assert_eq!(found[1].action, Some("open_connection"));
    assert_eq!(found[2].action, Some("open_connection"));
    assert!(found[0].message.contains("\"Box srv_a\""), "{found:?}");
    assert!(!format!("{found:?}").contains("c2VjcmV0"), "the report must not hold keys");
}

#[test]
fn unreachable_remote_hosts_are_listed_without_secrets() {
    let saved = json!([
        {"label": "on", "status": "online", "enabled": true},
        {"label": "try", "status": "connecting", "enabled": true},
        {"label": "off", "status": "error", "enabled": false},
        {"label": "a", "status": "error", "enabled": true, "error": {"code": "auth", "message": "incorrect\npassword"}},
        {"label": "b", "status": "offline", "enabled": true, "error": null},
        {"label": null, "serverId": "srv_c", "status": "auth-failed", "error": "relay://x?key=topsecret"},
    ]);
    let found = remote_hosts(&saved);
    assert_eq!(
        ids(&found),
        [(ERROR, "host.unavailable"), (WARNING, "host.unavailable"), (ERROR, "host.unavailable")]
    );
    assert!(found[0].message.contains("error (incorrect password)"), "{found:?}");
    assert!(found[2].message.contains("srv_c") && !found[2].message.contains("topsecret"));
    assert_eq!(remote_hosts(&Json::Null), []);
}

#[test]
fn a_daemon_without_a_working_service_is_flagged() {
    let state = |enabled: &str, active: &str| json!({"unit": "hexu.service", "enabled": enabled, "active": active});
    let check = |service: &Json, running| service_state(service, None, running, true);

    let missing = check(&Json::Null, true);
    assert_eq!(ids(&missing), [(WARNING, "service.missing")]);
    assert_eq!(missing[0].fix.as_deref(), Some("hexu service install"));
    assert_eq!(missing[0].action, Some("install_service"));
    let container = service_state(&Json::Null, None, true, false);
    assert_eq!(ids(&container), [(INFO, "service.missing")]);
    assert_eq!(container[0].fix, None);
    assert_eq!(check(&Json::Null, false), []);

    assert_eq!(check(&state("enabled", "active"), true), []);
    assert_eq!(check(&state("unknown", "unknown"), true), []);
    assert_eq!(ids(&check(&state("enabled", "failed"), false)), [(ERROR, "service.failed")]);
    assert_eq!(ids(&check(&state("enabled", "inactive"), true)), [(WARNING, "service.inactive")]);
    assert_eq!(
        ids(&check(&state("disabled", "inactive"), false)),
        [(WARNING, "service.inactive"), (WARNING, "service.disabled")]
    );
    let looping = service_state(&state("enabled", "unknown"), Some("last exit code 78"), false, true);
    assert_eq!(ids(&looping), [(ERROR, "service.failed")]);
    assert!(looping[0].message.contains("last exit code 78"));

    // The unit of upstream Paseo stays disabled for switching back. It does not start hexu.
    let upstream = json!({"unit": "paseo.service", "enabled": "disabled", "active": "inactive"});
    assert_eq!(ids(&check(&upstream, true)), [(WARNING, "service.missing")]);
}

#[test]
fn launchctl_tells_why_an_agent_stopped() {
    let print = |state: &str, code: &str| {
        format!("gui/501/ai.hexu.service = {{\n\tstate = {state}\n\truns = 9\n\tlast exit code = {code}\n}}")
    };
    assert_eq!(launchd_failure(&print("not running", "78: EX_CONFIG")), Some("78"));
    assert_eq!(launchd_failure(&print("spawn scheduled", "1")), Some("1"));
    assert_eq!(launchd_failure(&print("not running", "0")), None);
    assert_eq!(launchd_failure(&print("not running", "(never exited)")), None);
    assert_eq!(launchd_failure(&print("running", "1")), None);
    assert_eq!(launchd_failure(""), None);
}

fn plist(program: &Path, home: &str, rest: &str) -> String {
    format!(
        "<plist version=\"1.0\"><dict>\n<key>Label</key><string>ai.hexu.service</string>\n<key>ProgramArguments</key>\n<array><string>{}</string><string>daemon</string><string>run</string><string>--home</string><string>{home}</string></array>\n{rest}</dict></plist>",
        program.display()
    )
}
const AGENT: &str = "<key>RunAtLoad</key><true/><key>KeepAlive</key><true/><key>EnvironmentVariables</key><dict><key>HOME</key><string>/Users/me</string><key>PATH</key><string>/Users/me/.local/bin:/opt/homebrew/bin:/usr/bin</string></dict>";

#[test]
fn launch_agents_need_keep_alive_and_a_path() {
    let temp = tempfile::tempdir().unwrap();
    let program = temp.path().join("hexu-server");
    put(&program, "");
    let upstream = Path::new("/Users/me/.paseo");
    let check = |text: &str| {
        let def = launch_agent(text, Path::new("/Users/me/.local/bin"));
        service_file("ai.hexu.service.plist", &def, true, upstream, false)
    };
    let home = "/Users/me/.hexu/server/paseo";
    assert_eq!(check(&plist(&program, home, AGENT)), []);

    let empty = check(&plist(&program, home, ""));
    assert_eq!(ids(&empty), [(WARNING, "service.incomplete_agent")]);
    assert!(empty[0].message.contains("RunAtLoad, KeepAlive, EnvironmentVariables.PATH"), "{empty:?}");
    assert!(empty[0].fix.as_ref().unwrap().contains("hexu service install"));

    let off = check(&plist(&program, home, &AGENT.replace("<key>KeepAlive</key><true/>", "<key>KeepAlive</key>\n<false/>")));
    assert!(off[0].message.contains("does not set KeepAlive,"), "{off:?}");
    // launchd also takes conditions.
    let when = AGENT.replace("<key>KeepAlive</key><true/>", "<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>");
    assert_eq!(check(&plist(&program, home, &when)), []);

    for path in ["/usr/bin:/bin", "/opt/homebrew/bin:/usr/bin", "/Users/me/.local/bin:/usr/bin"] {
        let text = AGENT.replace("/Users/me/.local/bin:/opt/homebrew/bin:/usr/bin", path);
        assert_eq!(ids(&check(&plist(&program, home, &text))), [(WARNING, "service.short_path")], "{path}");
    }
}

#[test]
fn services_with_former_names_are_flagged() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("bin dir/hexud");
    put(&old, "");
    let upstream = temp.path().join(".paseo");
    let line = format!("-\"{}\" daemon run --home %h/.paseo", old.display());
    let words = exec_words(&line, temp.path());
    assert_eq!(words, [old.to_str().unwrap(), "daemon", "run", "--home", &format!("{}/.paseo", temp.path().display())]);
    let def = Definition { words, ..Default::default() };
    assert_eq!(
        ids(&service_file("hexu.service", &def, false, &upstream, false)),
        [(WARNING, "service.legacy_program"), (WARNING, "service.legacy_home")]
    );
    let shared = service_file("hexu.service", &def, false, &upstream, true);
    assert_eq!(ids(&shared)[1], (INFO, "service.legacy_home"));
    assert!(shared.iter().all(|f| f.fix.as_deref() == Some("hexu migrate --fix")));

    let def = launch_agent(&plist(&old, upstream.to_str().unwrap(), AGENT), Path::new("/b"));
    assert_eq!(
        ids(&service_file("ai.hexu.service.plist", &def, true, &upstream, false)),
        [(WARNING, "service.legacy_program"), (WARNING, "service.legacy_home")]
    );

    let gone = Definition {
        words: exec_words(&format!("{}/gone/hexu-server daemon run --home=/srv", temp.path().display()), temp.path()),
        ..Default::default()
    };
    assert_eq!(ids(&service_file("hexu.service", &gone, false, &upstream, false)), [(ERROR, "service.missing_program")]);
}

#[test]
fn service_words_keep_quoted_spaces() {
    let user = Path::new("/home/me");
    assert_eq!(exec_words("@'/a b/c' \"\"  x", user), ["/a b/c", "", "x"]);
    assert_eq!(exec_words("%h/bin/hexu-server run", user), ["/home/me/bin/hexu-server", "run"]);
    assert!(exec_words("", user).is_empty());
    let named = "<key>Program</key><string>/A &amp; B/hexud</string><key>ProgramArguments</key><array><string>x</string><string>run</string></array>";
    assert_eq!(launch_agent(named, user).words, ["/A & B/hexud", "run"]);
}

#[cfg(unix)]
#[test]
fn a_linked_program_matters_only_to_launchd() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let release = temp.path().join("opt/v1");
    put(&release.join("hexu-server"), "");
    symlink("v1", temp.path().join("opt/current")).unwrap();
    fs::create_dir(temp.path().join("bin")).unwrap();
    let link = temp.path().join("bin/hexu-server");
    symlink(temp.path().join("opt/current/hexu-server"), &link).unwrap();
    let check = |program: &Path, launchd| {
        let def = Definition { words: vec![program.display().to_string()], ..Default::default() };
        service_file("unit", &def, launchd, Path::new("/x"), false)
    };
    assert_eq!(ids(&check(&link, true)), [(WARNING, "service.linked_program")]);
    assert_eq!(check(&link, false), []);
    assert_eq!(check(&temp.path().join("opt/current/hexu-server"), true), []);
}

#[cfg(unix)]
#[test]
fn split_broken_and_earlier_homes_are_flagged() {
    use std::os::unix::fs::symlink;
    let new = || {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_owned();
        fs::create_dir_all(root.join(".hexu/server")).unwrap();
        (temp, root)
    };
    let check = |root: &Path| daemon_home(&Layout::new(root), &root.join(".hexu/paseo"));

    let (_temp, root) = new();
    assert_eq!(check(&root), []);
    fs::create_dir(root.join(".paseo")).unwrap();
    symlink(root.join(".paseo"), root.join(".hexu/paseo")).unwrap();
    assert_eq!(ids(&check(&root)), [(WARNING, "home.unmigrated")]);
    symlink(root.join(".paseo"), root.join(".hexu/server/paseo")).unwrap();
    assert_eq!(check(&root), []);
    fs::remove_dir(root.join(".paseo")).unwrap();
    assert_eq!(ids(&check(&root)), [(ERROR, "home.broken_link")]);

    let (_temp, root) = new();
    for dir in [".paseo", ".hexu/server/paseo", ".hexu/paseo"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    assert_eq!(ids(&check(&root)), [(WARNING, "home.split"), (WARNING, "home.leftover")]);
}

#[cfg(unix)]
#[test]
fn former_launchers_and_a_broken_release_are_flagged() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let p = paths(temp.path());
    assert_eq!(links(&p), []);
    put(&p.opt.join("v1/hexu-server"), "");
    symlink("v1", p.opt.join("current")).unwrap();
    fs::create_dir_all(&p.bin).unwrap();
    let target = p.opt.join("current/hexu-server");
    symlink(&target, p.bin.join("hexud")).unwrap();
    let only_old = links(&p);
    assert_eq!(ids(&only_old), [(WARNING, "links.legacy_hexud")]);
    assert_eq!(only_old[0].fix.as_deref(), Some("hexu install"));
    symlink(&target, p.bin.join("hexu-server")).unwrap();
    assert_eq!(ids(&links(&p)), [(INFO, "links.legacy_hexud")]);
    fs::remove_dir_all(p.opt.join("v1")).unwrap();
    assert_eq!(ids(&links(&p)), [(ERROR, "install.broken_current"), (WARNING, "links.stale_hexud")]);
    fs::remove_file(p.bin.join("hexud")).unwrap();
    put(&p.bin.join("hexud"), "another program");
    assert_eq!(ids(&links(&p)), [(ERROR, "install.broken_current")]);
}

#[cfg(unix)]
#[test]
fn path_needs_the_launchers_first() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let p = paths(temp.path());
    put(&p.opt.join("v1/hexu-server"), "");
    symlink("v1", p.opt.join("current")).unwrap();
    fs::create_dir_all(&p.bin).unwrap();
    for name in ["hexu-server", "paseo"] {
        symlink(p.opt.join("current/hexu-server"), p.bin.join(name)).unwrap();
    }
    let other = temp.path().join("other");
    put(&other.join("paseo"), "");
    assert_eq!(ids(&search_path(&p, std::slice::from_ref(&other))), [(WARNING, "path.missing")]);
    assert_eq!(search_path(&p, &[p.bin.clone(), other.clone()]), []);
    let found = search_path(&p, &[other.clone(), p.bin.clone()]);
    assert_eq!(ids(&found), [(WARNING, "path.shadowed")]);
    assert!(found[0].message.contains(&*other.join("paseo").to_string_lossy()));
    // A second link to the same program is no other program.
    fs::remove_file(other.join("paseo")).unwrap();
    symlink(p.bin.join("paseo"), other.join("paseo")).unwrap();
    assert_eq!(search_path(&p, &[other, p.bin.clone()]), []);
}

#[test]
fn local_copies_of_bundled_plugins_are_flagged() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("plugins");
    for name in ["alias", "manager", ".hexu-ui/manager", "notes"] {
        fs::create_dir_all(dir.join(name)).unwrap();
    }
    put(&dir.join("alias").join(plugins::MARK), "{}");
    let local = temp.path().join("checkout").join("alias");
    fs::create_dir_all(&local).unwrap();
    let bundled = ["alias".to_owned(), "manager".to_owned()];
    let entry = |path: &Path| json!({"source": "directory", "path": path, "enabled": true});
    let check = |plugins: Json| duplicate_plugins(&json!({"plugins": plugins}), &bundled, &dir);

    assert_eq!(
        check(json!({
            "alias": entry(&dir.join("alias")),
            "manager": entry(&dir.join(".hexu-ui/manager")),
            "notes": entry(&dir.join("notes")),
        })),
        []
    );
    let found = check(json!({"alias": entry(&local)}));
    assert_eq!(ids(&found), [(WARNING, "plugin.shadows_bundled")]);
    assert!(found[0].message.contains(&*local.to_string_lossy()));
    let both = check(json!({"alias": entry(&dir.join("alias")), "paseo-alias": entry(&local)}));
    assert_eq!(ids(&both), [(WARNING, "plugin.duplicate")]);
    let mut off = entry(&local);
    off["enabled"] = json!(false);
    assert_eq!(check(json!({"alias": off})), []);
    let all_off = json!({"pluginsEnabled": false, "plugins": {"alias": entry(&local)}});
    assert_eq!(duplicate_plugins(&all_off, &bundled, &dir), []);
}

#[test]
fn plugins_without_their_program_are_flagged() {
    let temp = tempfile::tempdir().unwrap();
    let freeze = temp.path().join("plugins/agent-freeze");
    put(&freeze.join("server/Cargo.toml"), "");
    let config = json!({"plugins": {
        "agent-freeze": {"path": freeze, "enabled": true},
        "parquet": {"path": temp.path().join("plugins/parquet"), "enabled": true},
    }});
    let dirs = [temp.path().join("release"), temp.path().join("cargo")];
    let found = plugin_helpers(&config, &dirs);
    assert_eq!(ids(&found), [(ERROR, "plugin.missing_helper"); 2]);
    assert!(found[0].message.contains("hexu-agent-freeze"));
    assert!(found[0].fix.as_ref().unwrap().starts_with("cargo install --locked --path"));
    assert!(found[1].message.contains("hexu-parquet"));
    assert_eq!(found[1].fix.as_deref(), Some("hexu update"));

    put(&dirs[0].join(format!("hexu-parquet{EXE}")), "");
    put(&dirs[1].join(format!("hexu-agent-freeze{EXE}")), "");
    assert_eq!(plugin_helpers(&config, &dirs), []);
    let off = json!({"plugins": {"parquet": {"enabled": false}}});
    assert_eq!(plugin_helpers(&off, &[]), []);
}

#[test]
fn plugins_that_did_not_start_are_flagged() {
    let list = [
        json!({"id": "alias", "enabled": true, "status": "running"}),
        json!({"id": "forge", "enabled": true, "status": "failed", "error": "compile\nerror"}),
        json!({"id": "yolo", "enabled": false, "status": "failed"}),
    ];
    let found = failed_plugins(&list);
    assert_eq!(ids(&found), [(ERROR, "plugin.failed")]);
    assert_eq!(found[0].message, "The plugin forge did not start: compile error");
}

#[test]
fn bundled_alias_loader_failure_points_to_reversible_upstream_recovery() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("plugins/alias");
    put(&directory.join(plugins::MARK), r#"{"version":1,"id":"alias"}"#);
    let mut alias = json!({"id": "alias", "path": directory, "enabled": true, "status": "failed",
        "error": "Plugin entry points are missing: expected index.client.ts and/or index.server.ts"});
    let finding = failed_plugins(&[alias.clone()]).remove(0);
    assert_eq!(finding.id, "plugin.failed");
    assert!(finding.message.contains("If you switched to upstream Paseo"));
    assert!(finding.message.contains("restore-the-original-alias-plugin"));
    assert!(finding.fix.is_none());

    alias["path"] = json!(temp.path().join("custom/alias"));
    assert!(!failed_plugins(&[alias.clone()])[0].message.contains("switched to upstream Paseo"));
    alias["path"] = json!(directory);
    alias["error"] = json!("compile error");
    assert!(!failed_plugins(&[alias])[0].message.contains("switched to upstream Paseo"));
}

#[test]
fn recent_crashes_are_counted_by_component() {
    let temp = tempfile::tempdir().unwrap();
    let (ui, own) = (temp.path().join("ui/crashes"), temp.path().join("crashes"));
    let now = Utc::now().timestamp();
    let old = now - RECENT - 1;
    put(&ui.join("hexu-ui-1.json"), &json!({"kind": "panic", "times": [old, now - 5, now]}).to_string());
    put(&ui.join("hexu-ui-2.json"), &json!({"kind": "panic", "message": "hexu CLI: index", "times": [now]}).to_string());
    put(&ui.join("hexu-ui-3.json"), &json!({"kind": "signal", "times": [old]}).to_string());
    put(&ui.join("paseo-4.json"), &json!({"kind": "daemon", "times": [now]}).to_string());
    put(&own.join("dump.json"), &json!({"component": "hexud"}).to_string());
    put(&ui.join("native-1-2.log"), "the app is running");
    put(&ui.join("daemon.seen"), "1");
    put(&ui.join("hexu-ui-5.json"), "not json");
    let found = crashes(&[ui, own, temp.path().join("none")], now);
    assert_eq!(ids(&found), [(WARNING, "crash.recent"); 3]);
    let text = found.iter().map(|f| f.message.as_str()).collect::<Vec<_>>().join("\n");
    for part in ["hexu CLI crashed once", "hexu-server crashed 2 times", "hexu-ui crashed 2 times"] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn earlier_issues_get_a_severity() {
    let missing = Finding::of_issue("Paseo is not installed");
    assert_eq!((missing.severity, missing.fix.as_deref()), (ERROR, Some("hexu install")));
    assert!(!missing.message.contains("Paseo"));
    assert_eq!(Finding::of_issue("Outdated local skill: x").id, "skills.outdated");
    assert_eq!(Finding::of_issue("the daemon endpoint is unreachable").severity, ERROR);
    assert_eq!(Finding::of_issue("the configured port is already in use").severity, WARNING);
    assert_eq!(missing.issue(), "hexu-server is not installed. Fix: hexu install");
}
